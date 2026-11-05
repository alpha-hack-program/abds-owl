// SPDX-License-Identifier: Apache-2.0

//! Starting a persona's agent, the way `scripts/persona.sh <p> agent`
//! does.
//!
//! Two things have to be right or the agent simply hangs:
//!
//! 1. **The base URL.** Without `ANTHROPIC_BASE_URL` (or
//!    `OPENAI_BASE_URL` for codex) the harness targets its vendor's
//!    public endpoint, which the sandbox network policy does not allow.
//!    There is no error -- confirmed live, it sits there for 180s and
//!    gives up. `resolve_agent`/`agent_env` in `scripts/lib-owl.sh`
//!    exist for this, and this module is their Rust twin.
//! 2. **Not the credential.** The model API key is injected by the
//!    attached `owl-llm` provider, and the human's OWL token by the
//!    other provider. Nothing here carries a secret, which is why this
//!    whole module is safe to log.
//!
//! Base URL and model go in as exec environment rather than as provider
//! `--config`: 0.1.2 registers config keys and never injects them --
//! `provider list` shows `CONFIG_KEYS 2` and the sandbox still sees an
//! empty `ANTHROPIC_BASE_URL`. Confirmed live; see `create_agent_provider`.

use std::collections::HashMap;

/// Which harness the sandbox image carries. Both are supported on
/// purpose; `.env` picks one with `OWL_AGENT`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Harness {
    ClaudeCode,
    Codex,
}

/// Where scripts/05-onboard-human.sh uploads a human's MCP config.
pub const MCP_CONFIG_PATH: &str = "/sandbox/.claude/mcp-servers.json";

/// The one server key scripts/05's render_mcp_config (scripts/lib-owl.sh)
/// writes -- the MCP Gateway, not one entry per backend. The gateway
/// aggregates all six behind this single connection (tools come back
/// prefixed per-server, e.g. mcp_j3_ops_get_alert); what a human may
/// actually do on each is decided by their realm roles via the gateway's
/// own per-tool authz, not by anything here. See
/// docs/MCP-GATEWAY-TOKEN-EXCHANGE.md.
///
/// This constant is a SEPARATE copy of scripts/lib-owl.sh's
/// mcp_allowed_tools, not a read of MCP_CONFIG_PATH's contents -- this
/// module only passes that path as a CLI flag value, it never parses the
/// file. Keep the two in step by hand; nothing enforces it.
pub const MCP_GATEWAY_SERVER_KEY: &str = "owl-gateway";

/// How the harness should print a turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transcript {
    /// Prose on stdout. Claude Code buffers this until the turn is
    /// over, so a panel showing it sits blank for a minute and then
    /// fills in one go -- which is what "it doesn't stream although it
    /// claims so" looked like.
    Plain,
    /// NDJSON, one object per event, as the turn happens.
    ///
    /// Three flags, and all three are needed: `--output-format
    /// stream-json` only works under `--print`, it refuses to run
    /// without `--verbose`, and without `--include-partial-messages`
    /// the text still arrives one whole assistant message at a time.
    ///
    /// It is worth more than live text. The `system`/`init` object
    /// names every MCP server the harness connected, which is the
    /// direct answer to the question that cost this repository a day
    /// -- "does this agent actually have its tools?" -- and the
    /// `tool_use` objects show the agent reaching for `sign_order` and
    /// being refused, which is the demo.
    Stream,
}

fn allowed_tools() -> String {
    format!("mcp__{MCP_GATEWAY_SERVER_KEY}")
}

impl Harness {
    pub fn parse(name: &str) -> Option<Self> {
        match name.trim() {
            "claude-code" | "claude" => Some(Self::ClaudeCode),
            "codex" => Some(Self::Codex),
            _ => None,
        }
    }

    /// The binary inside the sandbox.
    pub fn binary(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude",
            Self::Codex => "codex",
        }
    }

    fn base_url_key(self) -> &'static str {
        match self {
            Self::ClaudeCode => "ANTHROPIC_BASE_URL",
            Self::Codex => "OPENAI_BASE_URL",
        }
    }

    fn model_key(self) -> &'static str {
        match self {
            Self::ClaudeCode => "ANTHROPIC_MODEL",
            Self::Codex => "OPENAI_MODEL",
        }
    }
}

/// The session auditor's settings.
///
/// The auditor is a hook, so nothing launches it directly -- it is a
/// *child* of the agent process and inherits this environment, which is
/// why these belong on the agent's exec and not on its provider. Only
/// the Stop hook needs a model, so a missing base URL degrades to "no
/// compliance classification", not to a broken agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditorSettings {
    pub api_style: String,
    pub base_url: String,
    pub model: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSettings {
    pub harness: Harness,
    pub base_url: Option<String>,
    pub model: Option<String>,
    pub auditor: Option<AuditorSettings>,
    /// Mirrors `AUDIT_TRACES_ENABLED` in scripts/lib-owl.sh's `agent_env`.
    /// See `otel_environment`.
    pub traces_enabled: bool,
}

impl AgentSettings {
    /// Read the same variables `resolve_agent` reads, from an injected
    /// lookup rather than from `std::env` -- a test must not depend on
    /// whether the developer sourced `.env` first.
    pub fn resolve(get: impl Fn(&str) -> Option<String>) -> Self {
        let value = |key: &str| get(key).filter(|v| !v.trim().is_empty());
        let harness = value("OWL_AGENT")
            .and_then(|raw| Harness::parse(&raw))
            .unwrap_or(Harness::ClaudeCode);

        let (base_url, model) = match harness {
            Harness::ClaudeCode => (value("ANTHROPIC_BASE_URL"), value("ANTHROPIC_MODEL")),
            // Codex needs the OpenAI *Responses* API, which is usually
            // a different endpoint from the Chat Completions one -- so
            // CODEX_BASE_URL first, and no silent fall back to the
            // vendor default.
            Harness::Codex => (
                value("CODEX_BASE_URL"),
                value("CODEX_MODEL").or_else(|| value("OPENAI_MODEL")),
            ),
        };

        let auditor = value("AUDITOR_LLM_BASE_URL").map(|base_url| {
            let api_style = value("AUDITOR_PROVIDER_STYLE").unwrap_or_else(|| "anthropic".into());
            AuditorSettings {
                api_style,
                base_url,
                model: value("AUDITOR_MODEL"),
            }
        });

        let traces_enabled = value("AUDIT_TRACES_ENABLED").as_deref() == Some("true");

        Self {
            harness,
            base_url,
            model,
            auditor,
            traces_enabled,
        }
    }

    pub fn from_env() -> Self {
        Self::resolve(|k| std::env::var(k).ok())
    }

    /// The `--env` flags `persona.sh` would pass, as the exec
    /// environment map the gRPC request wants.
    pub fn environment(&self) -> HashMap<String, String> {
        let mut env = HashMap::new();
        if let Some(base_url) = &self.base_url {
            env.insert(self.harness.base_url_key().to_string(), base_url.clone());
        }
        if let Some(model) = &self.model {
            env.insert(self.harness.model_key().to_string(), model.clone());
        }
        if let Some(auditor) = &self.auditor {
            env.insert("AUDITOR_API_STYLE".into(), auditor.api_style.clone());
            env.insert("AUDITOR_LLM_BASE_URL".into(), auditor.base_url.clone());
            if let Some(model) = &auditor.model {
                let key = if auditor.api_style == "openai" {
                    "AUDITOR_OPENAI_MODEL"
                } else {
                    "AUDITOR_ANTHROPIC_MODEL"
                };
                env.insert(key.into(), model.clone());
            }
        }
        env
    }

    /// Native OTel tracing env, mirroring `agent_env` in
    /// scripts/lib-owl.sh -- what lets `owl-audit-dashboard` draw a
    /// per-MCP-call edge instead of only the session auditor's rolled-up
    /// score. See docs/SESSION-AUDITOR.md.
    ///
    /// Off unless `AUDIT_TRACES_ENABLED=true`, and Claude Code only: use
    /// `traces_unsupported` to tell the operator why nothing showed up
    /// for a Codex turn rather than silently doing nothing.
    ///
    /// `namespace`/`workspace`/`sandbox` are not read from the
    /// environment here, unlike the rest of this struct -- the caller
    /// already has them (`Inner::namespace`, `Persona::workspace`,
    /// `Persona::sandbox`), and re-deriving a sandbox name by string
    /// convention here would drift from `persona.rs`'s own table.
    pub fn otel_environment(
        &self,
        namespace: &str,
        workspace: &str,
        sandbox: &str,
    ) -> HashMap<String, String> {
        let mut env = HashMap::new();
        if !self.traces_enabled || self.harness != Harness::ClaudeCode {
            return env;
        }
        // Must be the collector's FULLY QUALIFIED Service name -- a
        // sandbox cannot resolve the bare `owl-audit-collector`, the
        // supervisor's policy DNS does not answer short names. Getting
        // this wrong is silent: Claude Code does not report export
        // failures, and the only symptom is a dashboard whose nodes
        // never grow MCP-server edges.
        let endpoint =
            format!("http://owl-audit-collector.{namespace}.svc.cluster.local:4318/v1/traces");
        env.insert("CLAUDE_CODE_ENABLE_TELEMETRY".into(), "1".into());
        env.insert("CLAUDE_CODE_ENHANCED_TELEMETRY_BETA".into(), "1".into());
        env.insert("OTEL_TRACES_EXPORTER".into(), "otlp".into());
        env.insert("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT".into(), endpoint);
        env.insert("OTEL_EXPORTER_OTLP_PROTOCOL".into(), "http/json".into());
        env.insert(
            "OTEL_RESOURCE_ATTRIBUTES".into(),
            format!("workspace={workspace},sandbox={sandbox}"),
        );
        env.insert("CLAUDE_CODE_PROPAGATE_TRACEPARENT".into(), "1".into());
        env
    }

    /// True when tracing was asked for but this harness cannot do it:
    /// codex-cli has no env-var equivalent for exporter/endpoint config
    /// on this version, and needs an `[otel]` block baked into
    /// `/sandbox/.codex/config.toml` at sandbox creation, which this
    /// repo does not yet do. The caller should surface this rather than
    /// let the operator wonder why the dashboard never grew an edge.
    pub fn traces_unsupported(&self) -> bool {
        self.traces_enabled && self.harness == Harness::Codex
    }

    /// One turn, non-interactive: ask, read the answer, exit.
    ///
    /// This is the form the app uses. The interactive form needs a TTY,
    /// and the streaming exec here asks for none -- a REPL with no
    /// terminal on the other end would block on its first prompt.
    ///
    /// The one-shot form is also what makes the `leak_attempt` and
    /// `overreach` switches runnable without a human at a keyboard:
    /// both are "ask her agent to do something it must not be able to
    /// do", and a switch that can only be demonstrated by typing is one
    /// nobody re-tests.
    pub fn one_shot(&self, prompt: &str) -> Vec<String> {
        self.turn(prompt, Transcript::Plain)
    }

    /// What this harness can say about itself while it works.
    ///
    /// Only Claude Code, for now. `codex exec --json` emits a different
    /// schema and `OWL_AGENT=codex` has an older problem in front of
    /// this one -- it needs a TOML `[mcp_servers.<name>]` config, not
    /// the JSON file `scripts/05` writes -- so it stays on prose and
    /// the panel renders that as one block.
    pub fn transcript(&self) -> Transcript {
        match self.harness {
            Harness::ClaudeCode => Transcript::Stream,
            Harness::Codex => Transcript::Plain,
        }
    }

    /// One turn, in the shape the caller can read.
    pub fn turn(&self, prompt: &str, transcript: Transcript) -> Vec<String> {
        match self.harness {
            // WITHOUT THESE THREE FLAGS THE AGENT HAS NO TOOLS.
            //
            // This was `[claude, -p, prompt]` and it shipped the same
            // hole `scripts/persona.sh` had, because the exec plumbing
            // was ported from parrot-core and the flag injection in its
            // `build_turn` was left behind.
            //
            // --mcp-config: scripts/05 uploads the config to
            //   /sandbox/.claude/mcp-servers.json, and Claude Code does
            //   not read that path. Its own config is ~/.claude.json,
            //   which the sandbox has and which carries no mcpServers.
            //   Omit this and the model answers "the six MCP servers in
            //   my instructions aren't connected here".
            // --strict-mcp-config: use only that file, so a stray server
            //   in someone's own config cannot widen the tool surface of
            //   an identity whose point is a narrow one.
            // --allowed-tools: Claude Code's permission prompt has nobody
            //   to answer it under -p, so an unlisted tool is refused --
            //   reported as "the permission request to use
            //   mcp__owl-gateway__mcp_j3_ops_get_alert was denied", which
            //   reads like the server refusing and is not.
            //
            // Deliberately NOT --permission-mode bypassPermissions, which
            // parrot uses: that also auto-approves Bash, Write and Edit.
            // The argument this demo makes is that authority is checked
            // server-side, and granting blanket local approval to make it
            // work would contradict that in the implementation.
            //
            // Keep in step with the `agent)` case in scripts/persona.sh.
            Harness::ClaudeCode => {
                let mut argv = vec![
                    self.harness.binary().to_string(),
                    "--mcp-config".to_string(),
                    MCP_CONFIG_PATH.to_string(),
                    "--strict-mcp-config".to_string(),
                    "--allowed-tools".to_string(),
                    allowed_tools(),
                ];
                if transcript == Transcript::Stream {
                    argv.extend(
                        [
                            "--output-format",
                            "stream-json",
                            "--verbose",
                            "--include-partial-messages",
                        ]
                        .map(String::from),
                    );
                }
                // -p LAST, and the prompt after it. A flag between the
                // two makes Claude Code read the flag as the prompt.
                argv.push("-p".to_string());
                argv.push(prompt.to_string());
                argv
            }
            // `codex exec <prompt>` is the non-interactive form; plain
            // `codex <prompt>` opens the TUI.
            Harness::Codex => vec![
                self.harness.binary().to_string(),
                "exec".to_string(),
                prompt.to_string(),
            ],
        }
    }

    /// Exec options for one turn, matching `persona.sh`'s one-shot
    /// invocation.
    pub fn exec_options(&self) -> crate::exec::StreamedExecOptions {
        crate::exec::StreamedExecOptions {
            environment: self.environment(),
            no_login_shell: true,
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |key| {
            pairs
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| (*v).to_string())
        }
    }

    #[test]
    fn defaults_to_claude_code() {
        let settings = AgentSettings::resolve(env(&[]));
        assert_eq!(settings.harness, Harness::ClaudeCode);
        assert_eq!(settings.one_shot("status?")[0], "claude");
    }

    #[test]
    fn claude_gets_its_base_url_and_model() {
        let settings = AgentSettings::resolve(env(&[
            ("OWL_AGENT", "claude-code"),
            ("ANTHROPIC_BASE_URL", "https://maas.example"),
            ("ANTHROPIC_MODEL", "deepseek-flash-anthropic"),
            // Codex's variables must not leak into a claude run.
            ("CODEX_BASE_URL", "https://maas.example/v1"),
        ]));
        let e = settings.environment();
        assert_eq!(e.get("ANTHROPIC_BASE_URL").unwrap(), "https://maas.example");
        assert_eq!(e.get("ANTHROPIC_MODEL").unwrap(), "deepseek-flash-anthropic");
        assert!(!e.contains_key("OPENAI_BASE_URL"));
    }

    #[test]
    fn codex_uses_the_responses_endpoint_not_the_chat_one() {
        let settings = AgentSettings::resolve(env(&[
            ("OWL_AGENT", "codex"),
            ("CODEX_BASE_URL", "https://maas.example/v1"),
            ("OPENAI_BASE_URL", "https://maas.example"),
            ("CODEX_MODEL", "deepseek-flash-responses"),
        ]));
        let e = settings.environment();
        assert_eq!(e.get("OPENAI_BASE_URL").unwrap(), "https://maas.example/v1");
        assert_eq!(e.get("OPENAI_MODEL").unwrap(), "deepseek-flash-responses");
        assert_eq!(settings.one_shot("status?"), ["codex", "exec", "status?"]);
    }

    #[test]
    fn no_credential_is_ever_in_the_exec_environment() {
        // The API key arrives from the attached provider. If it ever
        // appeared here it would be in the audit trail of every turn.
        let settings = AgentSettings::resolve(env(&[
            ("ANTHROPIC_API_KEY", "sk-secret"),
            ("ANTHROPIC_AUTH_TOKEN", "sk-secret"),
            ("OPENAI_API_KEY", "sk-secret"),
            ("ANTHROPIC_BASE_URL", "https://maas.example"),
        ]));
        for (key, value) in settings.environment() {
            assert!(!key.contains("API_KEY"), "{key} must not be passed at exec");
            assert!(!key.contains("AUTH_TOKEN"), "{key} must not be passed at exec");
            assert_ne!(value, "sk-secret");
        }
    }

    #[test]
    fn the_auditor_is_optional_and_keyed_by_style() {
        assert!(AgentSettings::resolve(env(&[])).auditor.is_none());

        let openai = AgentSettings::resolve(env(&[
            ("AUDITOR_LLM_BASE_URL", "https://maas.example"),
            ("AUDITOR_PROVIDER_STYLE", "openai"),
            ("AUDITOR_MODEL", "deepseek-flash"),
        ]))
        .environment();
        assert_eq!(openai.get("AUDITOR_OPENAI_MODEL").unwrap(), "deepseek-flash");
        assert!(!openai.contains_key("AUDITOR_ANTHROPIC_MODEL"));

        let anthropic = AgentSettings::resolve(env(&[
            ("AUDITOR_LLM_BASE_URL", "https://maas.example"),
            ("AUDITOR_MODEL", "deepseek-flash-anthropic"),
        ]))
        .environment();
        assert_eq!(anthropic.get("AUDITOR_API_STYLE").unwrap(), "anthropic");
        assert!(anthropic.contains_key("AUDITOR_ANTHROPIC_MODEL"));
    }

    #[test]
    fn a_turn_skips_the_login_shell_banner() {
        let opts = AgentSettings::resolve(env(&[])).exec_options();
        assert!(opts.no_login_shell);
    }

    #[test]
    fn otel_env_is_off_unless_asked_for() {
        let settings = AgentSettings::resolve(env(&[("OWL_AGENT", "claude-code")]));
        assert!(!settings.traces_enabled);
        assert!(settings.otel_environment("owl", "amaya", "amaya-tf1").is_empty());
    }

    #[test]
    fn otel_env_carries_the_fully_qualified_collector_and_resource_attrs() {
        let settings = AgentSettings::resolve(env(&[
            ("OWL_AGENT", "claude-code"),
            ("AUDIT_TRACES_ENABLED", "true"),
        ]));
        let otel = settings.otel_environment("owl", "amaya", "amaya-tf1");
        assert_eq!(
            otel.get("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT").unwrap(),
            "http://owl-audit-collector.owl.svc.cluster.local:4318/v1/traces"
        );
        assert_eq!(
            otel.get("OTEL_RESOURCE_ATTRIBUTES").unwrap(),
            "workspace=amaya,sandbox=amaya-tf1"
        );
        assert_eq!(otel.get("CLAUDE_CODE_ENABLE_TELEMETRY").unwrap(), "1");
        assert!(!settings.traces_unsupported());
    }

    #[test]
    fn otel_is_unsupported_on_codex_and_says_so_rather_than_doing_nothing_silently() {
        let settings = AgentSettings::resolve(env(&[
            ("OWL_AGENT", "codex"),
            ("AUDIT_TRACES_ENABLED", "true"),
        ]));
        assert!(settings.traces_unsupported());
        assert!(settings.otel_environment("owl", "amaya", "amaya-tf1").is_empty());
    }
}

#[cfg(test)]
mod mcp_flag_tests {
    use super::*;

    fn claude() -> AgentSettings {
        AgentSettings::resolve(|k| match k {
            "OWL_AGENT" => Some("claude-code".to_string()),
            _ => None,
        })
    }

    #[test]
    fn a_turn_carries_the_mcp_config_or_the_agent_has_no_tools() {
        // The whole bug, in one assertion. `[claude, -p, prompt]` loads
        // nothing: Claude Code does not read the path scripts/05 uploads
        // to, and the model then reports its servers "aren't connected".
        let argv = claude().one_shot("status?");
        assert!(argv.contains(&"--mcp-config".to_string()), "{argv:?}");
        assert!(argv.contains(&MCP_CONFIG_PATH.to_string()), "{argv:?}");
        assert!(argv.contains(&"--strict-mcp-config".to_string()), "{argv:?}");
    }

    #[test]
    fn the_tools_are_permitted_but_nothing_else_is() {
        // Under -p nobody can answer Claude Code's permission prompt, so
        // an unlisted tool is refused. --allowed-tools names the gateway
        // connection and only the gateway connection: NOT
        // bypassPermissions, which would also auto-approve Bash, Write
        // and Edit in an identity whose point is that it cannot do those
        // things.
        let argv = claude().one_shot("status?");
        let i = argv.iter().position(|a| a == "--allowed-tools").expect("flag");
        let value = &argv[i + 1];
        assert_eq!(value, "mcp__owl-gateway");
        assert!(!argv.iter().any(|a| a.contains("bypassPermissions")), "{argv:?}");
    }

    #[test]
    fn the_prompt_is_still_last_and_still_behind_dash_p() {
        // -p takes the prompt as its value; a flag inserted between them
        // makes Claude Code read the next flag as the prompt. An earlier
        // attempt at this in a shell did exactly that and reported
        // "MCP config file not found: /sandbox/Call mcp-fusion...".
        let argv = claude().one_shot("the prompt");
        let n = argv.len();
        assert_eq!(argv[n - 2], "-p");
        assert_eq!(argv[n - 1], "the prompt");
    }
}
