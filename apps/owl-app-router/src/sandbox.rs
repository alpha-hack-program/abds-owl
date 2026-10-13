// SPDX-License-Identifier: Apache-2.0

//! Running something in the operator's own sandbox, for the two shapes
//! the router needs: one command collected to the end, and one command
//! read line by line while it runs.
//!
//! Everything the router cannot reach from the laptop goes through
//! here. That is not a stylistic choice: the six `mcp-*` Services are
//! `ClusterIP` with no Route, so the sandbox is the only host on this
//! network that can address them, and `exec` is the only way in that
//! does not need `oc`.

use std::collections::HashMap;
use std::time::Duration;

use owl_app_core::{ExecOutcome, ExecStream, StreamedExecOptions};
use tokio::sync::mpsc;
use tokio_stream::StreamExt;

use crate::App;

/// One thing that came out of a running command.
#[derive(Debug, Clone)]
pub enum Chunk {
    Out(String),
    Err(String),
    /// Always last, and always sent: a panel that is waiting for output
    /// has to be told when there will be no more.
    End(ExecOutcome),
}

/// Aborts the exec when the reader goes away.
///
/// The SSE relay is dropped the moment the browser navigates away, and
/// `curl -N` against a feed that never ends would otherwise keep
/// running in the sandbox for as long as the gateway let it. Hold one
/// of these for as long as the receiver is being read.
pub struct Running {
    pub rx: mpsc::Receiver<Chunk>,
    abort: tokio::task::AbortHandle,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.abort.abort();
    }
}

/// Start `cmd` in this persona's own sandbox and merge its three
/// channels into one.
///
/// `ExecStream` is stdout, stderr and a oneshot outcome, and each needs
/// its own task: reading them in sequence deadlocks, because stderr
/// fills while nothing drains it. That demux is the whole job of this
/// function, and the reason no handler does it itself.
pub async fn start(
    app: &App,
    cmd: Vec<String>,
    environment: HashMap<String, String>,
    timeout: Option<Duration>,
) -> anyhow::Result<Running> {
    let stream = app
        .client
        .exec_streamed(
            app.persona.workspace,
            app.persona.sandbox,
            &cmd,
            StreamedExecOptions {
                environment,
                timeout,
                // The login shell prints the sandbox's banner, which
                // would land in the middle of a JSON-RPC reply.
                no_login_shell: true,
                ..Default::default()
            },
        )
        .await?;

    let ExecStream {
        mut stdout,
        mut stderr,
        outcome,
        abort,
    } = stream;

    // 256, not 1: a one-slot channel makes the two forwarders take
    // turns, which is exactly the lockstep the demux exists to avoid.
    let (tx, rx) = mpsc::channel::<Chunk>(256);

    let out_tx = tx.clone();
    let out = tokio::spawn(async move {
        while let Some(line) = stdout.next().await {
            if out_tx.send(Chunk::Out(line)).await.is_err() {
                break;
            }
        }
    });
    let err_tx = tx.clone();
    let err = tokio::spawn(async move {
        while let Some(line) = stderr.next().await {
            if err_tx.send(Chunk::Err(line)).await.is_err() {
                break;
            }
        }
    });

    tokio::spawn(async move {
        let outcome = outcome.await.unwrap_or(ExecOutcome {
            exit_code: None,
            crashed: true,
            crash_reason: Some("the gateway closed the exec without an outcome".to_string()),
        });
        // After both forwarders, so End really is last.
        let _ = tokio::join!(out, err);
        let _ = tx.send(Chunk::End(outcome)).await;
    });

    Ok(Running { rx, abort })
}

/// What a command said, once it has finished saying it.
pub struct Collected {
    pub stdout: Vec<String>,
    pub stderr: Vec<String>,
    pub outcome: ExecOutcome,
}

impl Collected {
    /// stderr as one block, for an error message a human reads. Trimmed
    /// to something that fits in a JSON field without burying the rest
    /// of the reply.
    pub fn stderr_text(&self) -> String {
        let joined = self.stderr.join("\n");
        if joined.len() > 2000 {
            format!("{}…", &joined[..2000])
        } else {
            joined
        }
    }
}

/// Run `cmd` and wait for it.
pub async fn collect(
    app: &App,
    cmd: Vec<String>,
    environment: HashMap<String, String>,
    timeout: Option<Duration>,
) -> anyhow::Result<Collected> {
    let mut running = start(app, cmd, environment, timeout).await?;
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    while let Some(chunk) = running.rx.recv().await {
        match chunk {
            Chunk::Out(line) => stdout.push(line),
            Chunk::Err(line) => stderr.push(line),
            Chunk::End(outcome) => {
                return Ok(Collected {
                    stdout,
                    stderr,
                    outcome,
                });
            }
        }
    }
    anyhow::bail!("the exec ended without an outcome")
}
