// SPDX-License-Identifier: Apache-2.0

//! Streaming exec in a sandbox.
//!
//! `OpenShellClient::exec` -- the curated surface -- buffers stdout and
//! stderr to completion and returns once. For a shell script that is
//! fine; for an agent turn that thinks for two minutes it means the
//! operator watches a blank panel and then gets everything at once. So
//! this drives the streaming `exec_sandbox` RPC through `raw_grpc()`
//! and demuxes it into line channels.
//!
//! The approach, and most of the shape of this file, is
//! `parrot-core/src/exec.rs` from `openshell-demos/util/parrot`, which
//! proved it against the same OpenShell 0.1.2.

use std::collections::HashMap;
use std::time::Duration;

use futures::StreamExt;
use openshell_sdk::raw::proto::exec_sandbox_event::Payload;
use openshell_sdk::raw::{proto, ExecSandboxRequest};
use openshell_sdk::SdkError;
use tokio::sync::{mpsc, oneshot};
use tokio_stream::wrappers::ReceiverStream;

use crate::client::OwlClient;
use crate::error::Result;

#[derive(Clone, Debug, Default)]
pub struct StreamedExecOptions {
    pub workdir: Option<String>,
    pub environment: HashMap<String, String>,
    pub timeout: Option<Duration>,
    /// Skip the sandbox's login shell.
    ///
    /// `persona.sh` passes `--no-login-shell` for the one-shot agent
    /// form and not for the interactive one, and so do we: the login
    /// shell is what prints the sandbox's banner, which is noise in
    /// front of an agent's answer.
    pub no_login_shell: bool,
}

/// How a stream ended. "Completed with exit 1" and "the transport died"
/// are different facts and the UI must be able to tell them apart --
/// one is the agent refusing, the other is the demo broken.
#[derive(Clone, Debug)]
pub struct ExecOutcome {
    pub exit_code: Option<i32>,
    pub crashed: bool,
    pub crash_reason: Option<String>,
}

pub struct ExecStream {
    pub stdout: ReceiverStream<String>,
    pub stderr: ReceiverStream<String>,
    pub outcome: oneshot::Receiver<ExecOutcome>,
    /// Tears the gRPC stream down, and with it the command in the
    /// sandbox.
    ///
    /// Needed because a reader that simply walks away does NOT stop
    /// the command: the demux task below ignores a closed channel --
    /// it has to, a half-read exec is still an exec that must be
    /// drained -- so it would sit there consuming output nobody wants.
    /// The router's SSE relay runs `curl -N` against a feed that never
    /// ends, and one orphan per browser reload would be a sandbox
    /// slowly filling with curls.
    ///
    /// NOT a `Drop` impl on this struct, deliberately: the natural way
    /// to use `ExecStream` is to destructure it so each channel can go
    /// to its own task, and a drop-guard field would then fire
    /// immediately and kill the exec at the moment it was set up.
    /// Hold it somewhere that outlives the read instead.
    pub abort: tokio::task::AbortHandle,
}

impl OwlClient {
    /// Run `cmd` in `sandbox` in `workspace`, streaming output as it
    /// arrives.
    ///
    /// `workspace` is not optional here, unlike in the SDK: an unscoped
    /// request resolves against the workspace literally named
    /// `default`, not "any workspace the caller can see", and every
    /// persona in this scene owns their own. Omitting it produces
    /// `not a member of workspace 'default'`, which reads like a
    /// permissions bug and is not one.
    pub async fn exec_streamed(
        &self,
        workspace: &str,
        sandbox: &str,
        cmd: &[String],
        opts: StreamedExecOptions,
    ) -> Result<ExecStream> {
        // Fail fast, with the gateway's own "no such sandbox" / "not a
        // member" error, before opening a stream that would otherwise
        // die halfway with a bare transport message.
        self.sdk().workspace(workspace).get_sandbox(sandbox).await?;

        let request = ExecSandboxRequest {
            sandbox: sandbox.to_string(),
            workspace_scope: Some(proto::workspace_selector(workspace)),
            command: cmd.to_vec(),
            workdir: opts.workdir.unwrap_or_default(),
            environment: opts.environment,
            execution_timeout: opts.timeout.map(|d| prost_types::Duration {
                seconds: i64::try_from(d.as_secs()).unwrap_or(i64::MAX),
                nanos: i32::try_from(d.subsec_nanos()).unwrap_or(0),
            }),
            no_login_shell: opts.no_login_shell,
            stdin: Vec::new(),
            tty: false,
            cols: 0,
            rows: 0,
            ..Default::default()
        };

        // Retry once on Unauthenticated, the same policy the curated
        // `exec()` uses when opening its stream: an access token that
        // expired between connect and exec is routine over a demo that
        // runs for an hour. Mid-stream rotation is not handled, same as
        // upstream.
        let mut grpc = self.sdk().raw_grpc_fresh().await?;
        let mut response = grpc.exec_sandbox(request.clone()).await;
        if let Err(status) = &response
            && status.code() == tonic::Code::Unauthenticated
            && self.sdk().force_refresh().await.unwrap_or(false)
        {
            let mut grpc = self.sdk().raw_grpc();
            response = grpc.exec_sandbox(request).await;
        }
        let mut stream = response
            .map_err(|status| SdkError::connect(status.to_string()))?
            .into_inner();

        let (stdout_tx, stdout_rx) = mpsc::channel::<String>(64);
        let (stderr_tx, stderr_rx) = mpsc::channel::<String>(64);
        let (outcome_tx, outcome_rx) = oneshot::channel();

        let demux = tokio::spawn(async move {
            let mut stdout_buf: Vec<u8> = Vec::new();
            let mut stderr_buf: Vec<u8> = Vec::new();
            let mut exit_code = None;
            let mut crashed = false;
            let mut crash_reason = None;

            loop {
                match stream.next().await {
                    Some(Ok(event)) => match event.payload {
                        Some(Payload::Stdout(chunk)) => {
                            drain_lines(&mut stdout_buf, &chunk.data, &stdout_tx).await;
                        }
                        Some(Payload::Stderr(chunk)) => {
                            drain_lines(&mut stderr_buf, &chunk.data, &stderr_tx).await;
                        }
                        Some(Payload::Exit(exit)) => exit_code = Some(exit.exit_code),
                        _ => {}
                    },
                    Some(Err(status)) => {
                        crashed = true;
                        crash_reason = Some(status.to_string());
                        break;
                    }
                    None => break,
                }
            }

            // A final line with no trailing newline is the agent's last
            // word often enough to matter.
            flush_remainder(stdout_buf, &stdout_tx).await;
            flush_remainder(stderr_buf, &stderr_tx).await;

            let _ = outcome_tx.send(ExecOutcome {
                exit_code,
                crashed,
                crash_reason,
            });
        });

        Ok(ExecStream {
            stdout: ReceiverStream::new(stdout_rx),
            stderr: ReceiverStream::new(stderr_rx),
            outcome: outcome_rx,
            abort: demux.abort_handle(),
        })
    }
}

/// Chunks do not arrive on line boundaries, so hold the tail back until
/// its newline shows up rather than emitting half a line.
async fn drain_lines(buf: &mut Vec<u8>, chunk: &[u8], tx: &mpsc::Sender<String>) {
    buf.extend_from_slice(chunk);
    while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
        let line: Vec<u8> = buf.drain(..=pos).collect();
        let line = String::from_utf8_lossy(&line[..line.len() - 1]).into_owned();
        let _ = tx.send(line).await;
    }
}

async fn flush_remainder(buf: Vec<u8>, tx: &mpsc::Sender<String>) {
    if !buf.is_empty() {
        let _ = tx.send(String::from_utf8_lossy(&buf).into_owned()).await;
    }
}
