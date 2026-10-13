// SPDX-License-Identifier: Apache-2.0

//! The window.
//!
//!   owl-app-shell <persona>
//!
//! Deliberately almost empty. Everything the operator sees is served by
//! `owl-app-router` on loopback, inside this same process; this crate
//! starts that router, opens a window on it, and does nothing else.
//!
//! WHY THERE ARE NO TAURI COMMANDS HERE
//!
//! The page is `owl-console`'s, unmodified, and every call it makes is
//! a relative HTTP fetch. Reaching the same data through
//! `window.__TAURI__.invoke` would mean rewriting all of them and then
//! maintaining a second copy of a UI that already works. Keeping the
//! contract HTTP also means the whole app is debuggable with `curl` and
//! an ordinary browser -- `scripts/owl-app.sh serve amaya` is the same
//! router with no window in front of it, and it is how everything below
//! was proven before this file existed.
//!
//! A consequence worth naming: because no command is exposed, the
//! remote origin needs no Tauri capability grant. The webview can reach
//! nothing but the loopback port.
//!
//! WHY THE ROUTER IS IN-PROCESS
//!
//! So there is nothing to start first and nothing left running when the
//! window closes. An operator who force-quits the window does not leave
//! an authenticated API on their laptop.

use std::process::ExitCode;

use tauri::{WebviewUrl, WebviewWindowBuilder};

fn main() -> ExitCode {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .init();

    let Some(persona) = std::env::args().nth(1).filter(|a| !a.starts_with('-')) else {
        eprintln!("usage: owl-app-shell <persona>   (admin, amaya, bruno, sentinel)");
        return ExitCode::from(2);
    };

    match start(&persona) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            // Before the window exists there is nowhere to render an
            // error, and a window that opens on a dead port shows a
            // blank page with no clue in it. Fail on the terminal
            // instead, with the command that fixes it.
            eprintln!("owl-app-shell: {e}");
            for cause in e.chain().skip(1) {
                eprintln!("  caused by: {cause}");
            }
            ExitCode::FAILURE
        }
    }
}

fn start(persona: &str) -> anyhow::Result<()> {
    // Built by hand rather than with #[tokio::main]: Tauri's event loop
    // owns the main thread and must not be inside an async context.
    let runtime = tokio::runtime::Runtime::new()?;

    // Connect and bind BEFORE opening a window. A persona who is not
    // logged in, or a port already taken by a second copy of the app,
    // is a message on the terminal here and a blank window if it is
    // left until later.
    let (app, listener, addr) = runtime.block_on(async {
        let app = owl_app_router::connect(persona, |k| std::env::var(k).ok()).await?;
        let requested = owl_app_router::resolve_bind_address(|k| std::env::var(k).ok());
        let listener = tokio::net::TcpListener::bind(&requested).await.map_err(|e| {
            anyhow::anyhow!(
                "cannot bind {requested}: {e}.\n  \
                 The default is an ephemeral port, so this only happens when \
                 OWL_APP_BIND names one that is taken."
            )
        })?;
        // The BOUND address. The requested one is "127.0.0.1:0" by
        // default, and a window opened on that is blank.
        let addr = listener.local_addr()?;
        Ok::<_, anyhow::Error>((app, listener, addr))
    })?;

    let title = format!(
        "ABDS OWL — {} · {}/{}",
        app.persona.name, app.persona.workspace, app.persona.sandbox
    );
    let url: tauri::Url = format!("http://{addr}/").parse()?;
    tracing::info!(%addr, persona, "serving the operator's window");

    let router = owl_app_router::router(app);
    runtime.spawn(async move {
        if let Err(e) = axum::serve(listener, router).await {
            tracing::error!(error = %e, "the local router stopped");
        }
    });

    tauri::Builder::default()
        .setup(move |handle| {
            WebviewWindowBuilder::new(handle, "main", WebviewUrl::External(url.clone()))
                .title(&title)
                // The console's layout gives the map a column and the
                // panels a 560px one; narrower than this and it drops
                // to the single-column phone layout.
                .inner_size(1480.0, 940.0)
                .min_inner_size(900.0, 600.0)
                .build()?;
            Ok(())
        })
        .run(tauri::generate_context!())?;
    Ok(())
}
