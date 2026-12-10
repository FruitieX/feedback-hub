//! Client-side configuration for the CLI and the agent worker.
//!
//! Read from `$FEEDBACK_HUB_CONFIG` or `~/.config/feedback-hub/config.toml`;
//! `FEEDBACK_HUB_URL` and `FEEDBACK_HUB_TOKEN` override the file.

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::{collections::BTreeMap, path::PathBuf, process::Command};

#[derive(Debug, Default, Deserialize)]
pub struct ClientConfig {
    pub url: Option<String>,
    pub token: Option<String>,
    /// Alternative to `token`: a file containing the token.
    pub token_file: Option<String>,
    #[serde(default)]
    pub worker: WorkerConfig,
    /// Extra or overridden agent commands, keyed by agent name.
    #[serde(default)]
    pub agents: BTreeMap<String, AgentConfig>,
    /// App id → local checkout overrides.
    #[serde(default)]
    pub repos: BTreeMap<String, String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct WorkerConfig {
    pub name: Option<String>,
    pub default_agent: Option<String>,
    /// Agents this worker runs; defaults to every configured agent.
    pub agents: Option<Vec<String>>,
    pub poll_seconds: Option<u64>,
    pub max_runtime_minutes: Option<u64>,
    pub worktree_root: Option<String>,
    pub state_dir: Option<String>,
    /// Also pick up new `open` feedback without waiting for someone to queue it.
    #[serde(default)]
    pub include_open: bool,
    /// `push` (default branch), `branch` (push the feedback branch) or `pr`.
    pub delivery: Option<String>,
    /// Runs executed at the same time (default 2).
    pub max_parallel: Option<usize>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct AgentConfig {
    /// `claude`, `codex`, `hermes` (built-in adapters with streaming, model and
    /// effort selection and steering) or `command` (a plain argv template).
    /// Defaults to the agent's name for the built-ins, else `command`.
    pub kind: Option<String>,
    /// argv for `kind = "command"`; `{prompt}`, `{prompt_file}`, `{workdir}`,
    /// `{id}`, `{app}`, `{model}` and `{effort}` are substituted.
    pub command: Option<Vec<String>>,
    /// Executable for the built-in kinds (default: the kind's name).
    pub program: Option<String>,
    /// Extra arguments for the built-in kinds.
    #[serde(default)]
    pub args: Vec<String>,
    /// Fixed list of models to offer instead of asking the CLI which it has.
    pub models: Option<Vec<String>>,
    /// Reasoning efforts for a fixed `models` list or a `command` agent.
    pub efforts: Option<Vec<String>>,
    /// How many runs of this agent may run at once on this worker.
    pub max_parallel: Option<usize>,
    /// `claude` only: file holding a `claude setup-token` token, passed to the CLI
    /// as `CLAUDE_CODE_OAUTH_TOKEN`. Without it the worker's runs share the
    /// interactive login, whose rotating refresh token gets revoked when several
    /// `claude` processes refresh it at once.
    pub oauth_token_file: Option<String>,
}

const CLAUDE_TOKEN_VAR: &str = "CLAUDE_CODE_OAUTH_TOKEN";

pub const BUILTIN_AGENTS: &[&str] = &["claude", "codex", "hermes"];

impl AgentConfig {
    pub fn kind(&self, name: &str) -> String {
        match (&self.kind, &self.command) {
            (Some(kind), _) => kind.clone(),
            (None, Some(_)) => "command".into(),
            (None, None) if BUILTIN_AGENTS.contains(&name) => name.into(),
            (None, None) => "command".into(),
        }
    }

    pub fn efforts(&self, kind: &str) -> Vec<String> {
        let defaults: &[&str] = match kind {
            "claude" => &["low", "medium", "high", "xhigh", "max"],
            "codex" => &["low", "medium", "high", "xhigh"],
            "hermes" => &["none", "minimal", "low", "medium", "high", "xhigh", "max"],
            _ => &[],
        };
        self.efforts
            .clone()
            .unwrap_or_else(|| defaults.iter().map(|s| s.to_string()).collect())
    }

    /// Sets up the environment of this agent's process. The Claude token only
    /// ever reaches the official `claude` CLI, never another harness.
    pub fn apply_env(&self, kind: &str, command: &mut Command) -> Result<()> {
        if kind != "claude" {
            command.env_remove(CLAUDE_TOKEN_VAR);
        } else if let Some(file) = &self.oauth_token_file {
            let token = std::fs::read_to_string(expand_home(file))
                .with_context(|| format!("reading Claude token file {file}"))?;
            command.env(CLAUDE_TOKEN_VAR, token.trim());
        }
        Ok(())
    }
}

pub fn default_agents() -> BTreeMap<String, AgentConfig> {
    BUILTIN_AGENTS
        .iter()
        .map(|name| (name.to_string(), AgentConfig::default()))
        .collect()
}

pub fn expand_home(path: &str) -> PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => home().join(rest),
        None if path == "~" => home(),
        None => PathBuf::from(path),
    }
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

fn config_path() -> PathBuf {
    if let Some(path) = std::env::var_os("FEEDBACK_HUB_CONFIG") {
        return PathBuf::from(path);
    }
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".config"));
    base.join("feedback-hub/config.toml")
}

impl ClientConfig {
    pub fn load() -> Result<Self> {
        let path = config_path();
        let mut config: ClientConfig = match std::fs::read_to_string(&path) {
            Ok(text) => {
                toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(err) => return Err(err).with_context(|| format!("reading {}", path.display())),
        };
        if let Ok(url) = std::env::var("FEEDBACK_HUB_URL") {
            config.url = Some(url);
        }
        if let Ok(token) = std::env::var("FEEDBACK_HUB_TOKEN") {
            config.token = Some(token);
        }
        if config.token.is_none()
            && let Some(file) = &config.token_file
        {
            let token = std::fs::read_to_string(expand_home(file))
                .with_context(|| format!("reading token file {file}"))?;
            config.token = Some(token.trim().to_string());
        }
        if config.url.as_deref().is_none_or(str::is_empty) {
            bail!(
                "no feedback-hub URL configured; set FEEDBACK_HUB_URL or `url` in {}",
                config_path().display()
            );
        }
        Ok(config)
    }

    pub fn url(&self) -> String {
        self.url
            .clone()
            .unwrap_or_default()
            .trim_end_matches('/')
            .to_string()
    }

    pub fn token(&self) -> Result<String> {
        match &self.token {
            Some(token) if !token.is_empty() => Ok(token.clone()),
            _ => bail!(
                "no feedback-hub token configured; set FEEDBACK_HUB_TOKEN or `token` in {}",
                config_path().display()
            ),
        }
    }

    /// The built-in agents plus configured ones (which replace a built-in of the same name).
    pub fn agents(&self) -> BTreeMap<String, AgentConfig> {
        let mut agents = default_agents();
        for (name, agent) in &self.agents {
            agents.insert(name.clone(), agent.clone());
        }
        agents
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(command: &Command) -> Vec<(String, Option<String>)> {
        command
            .get_envs()
            .map(|(k, v)| {
                let value = v.map(|v| v.to_string_lossy().into_owned());
                (k.to_string_lossy().into_owned(), value)
            })
            .collect()
    }

    #[test]
    fn example_config_parses() {
        let config: ClientConfig = toml::from_str(include_str!("../config.example.toml")).unwrap();
        assert_eq!(config.url.as_deref(), Some("https://feedback.example.com"));
        assert_eq!(config.worker.default_agent.as_deref(), Some("claude"));
        assert_eq!(config.worker.poll_seconds, Some(10));
        assert_eq!(config.worker.max_parallel, Some(2));
        assert_eq!(config.worker.delivery.as_deref(), Some("push"));
        assert!(!config.worker.include_open);
    }

    #[test]
    fn claude_token_only_reaches_claude() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("token");
        std::fs::write(&file, "sk-ant-oat01-test\n").unwrap();
        let agent = AgentConfig {
            oauth_token_file: Some(file.to_string_lossy().into()),
            ..Default::default()
        };

        let mut claude = Command::new("claude");
        agent.apply_env("claude", &mut claude).unwrap();
        assert_eq!(
            env(&claude),
            [(CLAUDE_TOKEN_VAR.into(), Some("sk-ant-oat01-test".into()))]
        );

        let mut hermes = Command::new("hermes");
        agent.apply_env("hermes", &mut hermes).unwrap();
        assert_eq!(env(&hermes), [(CLAUDE_TOKEN_VAR.into(), None)]);
    }
}
