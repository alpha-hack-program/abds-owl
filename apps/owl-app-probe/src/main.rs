// SPDX-License-Identifier: Apache-2.0

//! Prove `owl-app-core` against a live gateway, with no UI in the way.
//!
//!   owl-app-probe <persona> [-- <command>...]
//!
//!   owl-app-probe amaya                     who am I, what can I see
//!   owl-app-probe amaya -- echo hello       stream one command
//!
//! WHY THIS EXISTS
//!
//! The core had never run. Not once: it compiled, it had a unit test for
//! the persona table, and the streaming exec demux -- the hard part, and
//! the reason this crate exists at all -- had never opened a socket.
//!
//! Building a window on top of that would have meant debugging two
//! unproven layers at the same time, with the UI's own failure modes
//! (nothing rendered, a spinner that never stops) sitting in front of
//! whatever the real fault was. A binary that prints what it found is
//! the cheapest way to make the lower layer true before anything stands
//! on it.
//!
//! It stays after the app is built. When the desktop app shows an empty
//! sandbox list, the first question is whether the gateway agrees, and
//! this answers it without a GUI.

use std::process::ExitCode;

use owl_app_core::{OwlClient, Scope};
use tokio_stream::StreamExt;

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (persona, command) = match split_args(&args) {
        Some(parts) => parts,
        None => {
            eprintln!("usage: owl-app-probe <persona> [-- <command>...]");
            return ExitCode::from(2);
        }
    };

    match run(persona, command).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            // The whole point is to say what failed, in the words the
            // SDK used, rather than leaving a UI to render "nothing".
            eprintln!("probe failed: {e}");
            let mut source = std::error::Error::source(&*e);
            while let Some(cause) = source {
                eprintln!("  caused by: {cause}");
                source = cause.source();
            }
            ExitCode::FAILURE
        }
    }
}

/// `<persona> [-- <command>...]`, with the command optional.
fn split_args(args: &[String]) -> Option<(&str, Vec<String>)> {
    let persona = args.first()?;
    if persona.starts_with('-') {
        return None;
    }
    let command = match args.iter().position(|a| a == "--") {
        Some(i) => args[i + 1..].to_vec(),
        None => Vec::new(),
    };
    Some((persona.as_str(), command))
}

async fn run(persona: &str, command: Vec<String>) -> Result<(), Box<dyn std::error::Error>> {
    // From a value, not from the process environment: one process is
    // several people at once, and a global XDG_CONFIG_HOME can only ever
    // be one of them. See the module docs on owl_app_core.
    let scope = Scope::from_env(persona)?;
    println!("persona   {persona}");
    println!("scope     {}", scope.gateway_dir().display());

    let client = OwlClient::connect(scope).await?;
    println!("connected");

    let workspaces = client.workspaces().await?;
    if workspaces.is_empty() {
        // Not an error. It is what a human sees after a realm re-import
        // mints new subject uuids and the workspace still holds the old
        // ones -- the membership, not the login, is what broke.
        println!("workspaces  (none -- is this identity a member of any?)");
    } else {
        for w in &workspaces {
            println!("workspace {}", w.name);
            for s in client.sandboxes(&w.name).await? {
                println!("  sandbox {} [{:?}]", s.name, s.phase);
            }
        }
    }

    if command.is_empty() {
        return Ok(());
    }

    // ExecStream is three channels, not a tagged stream: stdout, stderr
    // and a oneshot outcome. Reading them in sequence would deadlock --
    // stderr fills while nothing drains it -- so each is drained by its
    // own task and the outcome is awaited last.
    let p = owl_app_core::Persona::by_name(persona)?;
    println!("exec      {} in {}/{}", command.join(" "), p.workspace, p.sandbox);

    let stream = client
        .exec_streamed(
            p.workspace,
            p.sandbox,
            &command,
            owl_app_core::StreamedExecOptions {
                no_login_shell: true,
                ..Default::default()
            },
        )
        .await?;

    // Split the struct up front so each task owns its own channel.
    // `abort` is bound and held, not dropped: letting it fall out of
    // scope here would be harmless -- an AbortHandle has no Drop -- but
    // naming it keeps the reason it exists next to the one place that
    // deliberately does not use it. The probe reads the command to the
    // end; the router's SSE relay is the one that has to cut it short.
    let owl_app_core::ExecStream {
        mut stdout,
        mut stderr,
        outcome,
        abort: _abort,
    } = stream;

    let out = tokio::spawn(async move {
        while let Some(line) = stdout.next().await {
            print!("{line}");
        }
    });
    let err = tokio::spawn(async move {
        while let Some(line) = stderr.next().await {
            eprint!("{line}");
        }
    });
    let outcome = outcome.await?;
    let _ = tokio::join!(out, err);

    // "Exited 1" and "the transport died" are different facts, and the
    // core keeps them apart on purpose. Say which.
    if outcome.crashed {
        println!(
            "outcome   CRASHED{}",
            outcome
                .crash_reason
                .map(|r| format!(": {r}"))
                .unwrap_or_default()
        );
    } else {
        println!("outcome   exit {}", outcome.exit_code.unwrap_or(-1));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_persona_on_its_own_is_enough() {
        let a = args(&["amaya"]);
        let (persona, command) = split_args(&a).unwrap();
        assert_eq!(persona, "amaya");
        assert!(command.is_empty());
    }

    #[test]
    fn everything_after_the_separator_is_the_command() {
        // Including things that look like our own flags: `--` means the
        // rest belongs to the sandbox, which is how persona.sh behaves
        // and what anyone typing this will expect.
        let a = args(&["bruno", "--", "ls", "-la", "--color"]);
        let (persona, command) = split_args(&a).unwrap();
        assert_eq!(persona, "bruno");
        assert_eq!(command, ["ls", "-la", "--color"]);
    }

    #[test]
    fn a_missing_or_flag_like_persona_is_refused() {
        assert!(split_args(&[]).is_none());
        assert!(split_args(&args(&["--help"])).is_none());
    }
}
