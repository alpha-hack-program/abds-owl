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

        Self {
            harness,
            base_url,
            model,
            auditor,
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
        match self.harness {
            Harness::ClaudeCode => vec![
                self.harness.binary().to_string(),
                "-p".to_string(),
                prompt.to_string(),
            ],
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
}
