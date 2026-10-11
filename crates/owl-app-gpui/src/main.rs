// SPDX-License-Identifier: Apache-2.0

//! The OWL desktop app.
//!
//! One window, acting as one of the scene's identities: who you are,
//! what sandboxes that identity can see, and a prompt that runs a turn
//! of their agent and streams it back. `scripts/persona.sh amaya agent`
//! with the terminal taken away.
//!
//! It does not replace `owl-console`. Celia and Diego hold no
//! `openshell-user` role and no sandbox; they approve from a browser.
//! This app drives sandboxes, which is exactly what they do not have.
//!
//! `--probe` is the same thing without a window, and is how this gets
//! tested against a real gateway from a script.

mod app;

use std::sync::Arc;

use gpui::{px, size, App, AppContext as _, Application, Bounds, WindowBounds, WindowOptions};
use owl_app_core::{AgentSettings, OwlClient, Scope};
use tokio::runtime::Runtime;
use tokio_stream::StreamExt as _;

use app::OwlWindow;

const USAGE: &str = "\
owl-app -- drive your OWL sandbox

  owl-app [--persona <name>] [--prompt <text>] [--probe]

  --persona <name>   admin, amaya (default), bruno or sentinel
  --prompt <text>    run one agent turn immediately
  --probe            no window: print identity and sandboxes, run
                     --prompt if given, then exit
  --help

Log in first (all three personas, no browser):  scripts/headless-login.sh";

struct Args {
    persona: String,
    prompt: Option<String>,
    probe: bool,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        // Amaya by default: the J2 officer is who this app was built
        // for, and starting as the admin would invite driving the clock
        // by accident.
        persona: "amaya".to_string(),
        prompt: None,
        probe: false,
    };
    let mut argv = std::env::args().skip(1);
    while let Some(arg) = argv.next() {
        match arg.as_str() {
            "--persona" => {
                args.persona = argv.next().ok_or("--persona needs a name")?;
            }
            "--prompt" => {
                args.prompt = Some(argv.next().ok_or("--prompt needs some text")?);
            }
            "--probe" => args.probe = true,
            "--help" | "-h" => {
                println!("{USAGE}");
                std::process::exit(0);
            }
            other => return Err(format!("unknown option {other}\n\n{USAGE}")),
        }
    }
    Ok(args)
}

fn main() {
    let args = parse_args().unwrap_or_else(|e| {
        eprintln!("owl-app: {e}");
        std::process::exit(2);
    });

    // The core is Tokio-based and gpui's executor does not drive it, so
    // the runtime is owned here for the life of the app and every turn
    // is spawned onto it. Connecting synchronously first means a stale
    // login fails on the command line, where the message is readable,
    // rather than inside an empty window.
    let runtime = Arc::new(Runtime::new().expect("tokio runtime"));
    let scope = Scope::from_env(&args.persona).unwrap_or_else(|e| {
        eprintln!("owl-app: {e}");
        std::process::exit(1);
    });
    let settings = AgentSettings::from_env();
    let client = runtime
        .block_on(OwlClient::connect(scope))
        .unwrap_or_else(|e| {
            eprintln!("owl-app: {e}");
            std::process::exit(1);
        });

    if args.probe {
        std::process::exit(probe(&runtime, &client, &settings, args.prompt.as_deref()));
    }

    let client = Arc::new(client);
    let prompt = args.prompt.clone();
    Application::new().run(move |cx: &mut App| {
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        let bounds = Bounds::centered(None, size(px(1100.0), px(760.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            move |window, cx| {
                cx.new(|cx| {
                    OwlWindow::new(client, runtime, settings, prompt, window, cx)
                })
            },
        )
        .expect("failed to open the OWL window");
        cx.activate(true);
    });
}

/// Headless: the same calls the window makes, printed.
///
/// This exists so the connection, the identity and one real agent turn
/// can be checked against a live gateway from a terminal or a script.
/// A GUI that can only be verified by a human looking at it is one
/// nobody re-verifies.
fn probe(
    runtime: &Runtime,
    client: &OwlClient,
    settings: &AgentSettings,
    prompt: Option<&str>,
) -> i32 {
    let persona = client.scope.persona;
    println!("persona    {} -- {}", persona.name, persona.role);
    println!("identity   {}", client.identity.label());
    if !client.identity.roles.is_empty() {
        let mut roles = client.identity.roles.clone();
        roles.sort();
        println!("roles      {}", roles.join(" "));
    }
    println!(
        "gateway    {} {}",
        client.gateway.name, client.gateway.endpoint
    );

    runtime.block_on(async {
        match client.workspaces().await {
            Ok(workspaces) => {
                let names: Vec<&str> = workspaces.iter().map(|w| w.name.as_str()).collect();
                println!("workspaces {}", names.join(" "));
            }
            Err(e) => println!("workspaces failed: {e}"),
        }
        match client.own_sandboxes().await {
            Ok(sandboxes) => {
                for sandbox in sandboxes {
                    println!("sandbox    {} {:?}", sandbox.name, sandbox.phase);
                }
            }
            Err(e) => println!("sandboxes failed: {e}"),
        }
    });

    let Some(prompt) = prompt else {
        return 0;
    };
    let command = settings.one_shot(prompt);
    println!("\n$ {}\n", command.join(" "));
    runtime.block_on(async {
        let mut exec = match client
            .exec_streamed(
                persona.workspace,
                persona.sandbox,
                &command,
                settings.exec_options(),
            )
            .await
        {
            Ok(exec) => exec,
            Err(e) => {
                eprintln!("owl-app: {e}");
                return 1;
            }
        };
        let mut stdout_done = false;
        let mut stderr_done = false;
        loop {
            tokio::select! {
                biased;
                line = exec.stdout.next(), if !stdout_done => match line {
                    Some(line) => println!("{line}"),
                    None => stdout_done = true,
                },
                line = exec.stderr.next(), if !stderr_done => match line {
                    Some(line) => eprintln!("{line}"),
                    None => stderr_done = true,
                },
                else => break,
            }
        }
        match exec.outcome.await {
            Ok(outcome) if outcome.crashed => {
                eprintln!(
                    "owl-app: the stream died: {}",
                    outcome.crash_reason.unwrap_or_default()
                );
                1
            }
            Ok(outcome) => outcome.exit_code.unwrap_or(0),
            Err(_) => 1,
        }
    })
}
