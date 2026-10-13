// SPDX-License-Identifier: Apache-2.0

//! The router with no window.
//!
//!   owl-app-serve <persona>
//!
//! Step one of the build, and it stays after the window exists for the
//! same reason `owl-app-probe` stays after the router does: when the
//! Tauri window shows nothing, the first question is whether the thing
//! behind it is answering, and this answers it with `curl` and an
//! ordinary browser.
//!
//!   owl-app-serve amaya &
//!   curl -s localhost:8765/api/me | jq .can
//!   open http://127.0.0.1:8765
//!
//! Run it through `scripts/owl-app.sh`, which loads `.env` first --
//! CLUSTER_APPS_DOMAIN for the audit dashboard, ANTHROPIC_BASE_URL for
//! the agent.

use std::process::ExitCode;

#[tokio::main]
async fn main() -> ExitCode {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .init();

    let Some(persona) = std::env::args().nth(1).filter(|a| !a.starts_with('-')) else {
        eprintln!("usage: owl-app-serve <persona>   (admin, amaya, bruno, sentinel)");
        return ExitCode::from(2);
    };

    match run(&persona).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            // The whole point is to say what failed, in the words the
            // layer below used, rather than leaving a window to render
            // "nothing".
            eprintln!("owl-app-serve: {e}");
            for cause in e.chain().skip(1) {
                eprintln!("  caused by: {cause}");
            }
            ExitCode::FAILURE
        }
    }
}

async fn run(persona: &str) -> anyhow::Result<()> {
    let app = owl_app_router::connect(persona, |k| std::env::var(k).ok()).await?;
    tracing::info!(
        persona = app.persona.name,
        workspace = app.persona.workspace,
        sandbox = app.persona.sandbox,
        gateway = %app.gateway.endpoint,
        "connected"
    );
    if app.inner().agents_url.is_none() {
        // Not fatal: the heartbeat panel says so itself. Worth one line
        // here because the usual cause is running this without .env.
        tracing::warn!("no CLUSTER_APPS_DOMAIN: the heartbeat panel will have nothing to read");
    }

    let requested = owl_app_router::resolve_bind_address(|k| std::env::var(k).ok());
    let listener = tokio::net::TcpListener::bind(&requested).await?;
    // The BOUND address, not the requested one: the default asks for
    // port 0 and that string still says ":0" afterwards.
    let addr = listener.local_addr()?;
    tracing::info!(%addr, "open http://{addr} as {persona}");
    axum::serve(listener, owl_app_router::router(app)).await?;
    Ok(())
}
