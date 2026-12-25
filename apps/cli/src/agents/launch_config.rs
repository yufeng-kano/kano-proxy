//! `kano-proxy agent config claude-code` (docs/cli.md § Command surface): what `agent
//! launch claude-code` does without flags. The settings live on the account's `claude-code`
//! group; a machine can keep its own instead.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use clap::ValueEnum;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::doc::write_private;
use super::AgentKind;
use crate::api::{self, Group, LaunchSettings};
use crate::state::StateFile;
use crate::tui::{self, RootAction, RootRow};

/// Whose settings a launch on this machine follows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    #[default]
    Server,
    Local,
}

impl Source {
    fn label(self) -> &'static str {
        match self {
            Source::Server => "server (shared by every machine)",
            Source::Local => "local (this machine only)",
        }
    }
}

/// `<state dir>/claude-code-launch.json`. Not in `state.json`: that one is rewritten by
/// every token refresh of every running command.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalConfig {
    #[serde(default)]
    pub source: Source,
    /// Absent until the machine first goes local.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<LaunchSettings>,
}

impl LocalConfig {
    pub fn path(state_path: &Path) -> PathBuf {
        state_path.with_file_name("claude-code-launch.json")
    }

    pub fn load(state_path: &Path) -> Result<Self> {
        let path = Self::path(state_path);
        match fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).with_context(|| format!("{} is not valid; fix it or delete it to follow the server", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
        }
    }

    fn save(&self, state_path: &Path) -> Result<()> {
        write_private(&Self::path(state_path), format!("{}\n", serde_json::to_string_pretty(self)?).as_bytes())
    }

    /// The settings a launch with this group follows.
    pub fn resolve(&self, group: &Group) -> LaunchSettings {
        match self.source {
            Source::Local => self.settings.or(group.launch),
            Source::Server => group.launch,
        }
        .unwrap_or(LaunchSettings::OFF)
    }
}

pub struct ConfigArgs {
    pub no_tui: bool,
    pub source: Option<Source>,
    pub chrome: Option<bool>,
    pub remote_control: Option<bool>,
    pub separate_model: Option<bool>,
}

/// Both sides as they are stored, or as the command wants them.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Draft {
    source: Source,
    server: LaunchSettings,
    local: LaunchSettings,
}

impl Draft {
    fn active(&mut self) -> &mut LaunchSettings {
        match self.source {
            Source::Server => &mut self.server,
            Source::Local => &mut self.local,
        }
    }
}

fn on_off(on: bool) -> &'static str {
    if on {
        "on"
    } else {
        "off"
    }
}

fn rows(settings: LaunchSettings) -> [(&'static str, bool); 3] {
    [("Chrome", settings.chrome), ("Remote Control", settings.remote_control), ("Separate model & effort", settings.separate_model)]
}

pub async fn cmd_config(file: &StateFile, kind: AgentKind, args: ConfigArgs) -> Result<()> {
    if kind != AgentKind::ClaudeCode {
        bail!("`agent config` is for claude-code: {} has no launch settings", kind.label());
    }
    let config = LocalConfig::load(&file.path)?;
    let flags = args.source.is_some() || args.chrome.is_some() || args.remote_control.is_some() || args.separate_model.is_some();
    let interactive = !args.no_tui && !flags;
    if interactive {
        tui::require_tty()?;
    }

    // A machine that stays on settings of its own needs no server for them.
    let local_only = !interactive && args.source.unwrap_or(config.source) == Source::Local && config.settings.is_some();
    let state = file.load()?;
    let mut access = String::new();
    let mut group = None;
    if !local_only {
        api::require_signed_in(&state)?;
        access = api::fresh_access_token(file).await?;
        group = api::list_groups(&state.base_url, &access).await?.into_iter().find(|g| g.slug == kind.group_slug());
    }
    let server = group.as_ref().and_then(|g| g.launch);
    let shown = server.unwrap_or(if group.is_some() { LaunchSettings::OFF } else { LaunchSettings::DEFAULT });
    let stored = Draft { source: config.source, server: shown, local: config.settings.unwrap_or(shown) };

    let mut draft = stored;
    if interactive {
        draft = edit(stored)?;
    } else {
        draft.source = args.source.unwrap_or(draft.source);
        let settings = draft.active();
        settings.chrome = args.chrome.unwrap_or(settings.chrome);
        settings.remote_control = args.remote_control.unwrap_or(settings.remote_control);
        settings.separate_model = args.separate_model.unwrap_or(settings.separate_model);
    }

    if draft.server != stored.server {
        match (&group, server) {
            (Some(group), Some(_)) => {
                let changes = [
                    ("chrome", draft.server.chrome, stored.server.chrome),
                    ("remote_control", draft.server.remote_control, stored.server.remote_control),
                    ("separate_model", draft.server.separate_model, stored.server.separate_model),
                ];
                let launch = changes.into_iter().filter(|(_, now, was)| now != was).map(|(name, now, _)| (name.to_string(), json!(now))).collect();
                api::update_group_launch(&state.base_url, &access, &group.id, &launch).await?;
            }
            (Some(_), None) => bail!("{} does not have launch settings yet: update the server, or use --source local", state.base_url),
            (None, _) => bail!(
                "no `{}` group on the server yet: run `kano-proxy agent setup claude-code` or `kano-proxy agent launch claude-code` first, or use --source local",
                kind.group_slug()
            ),
        }
    }
    if draft.source != stored.source || draft.local != stored.local {
        let settings = if draft.source == Source::Local || draft.local != stored.local { Some(draft.local) } else { config.settings };
        LocalConfig { source: draft.source, settings }.save(&file.path)?;
    }

    println!("Claude Code launches follow the {} settings:", if draft.source == Source::Server { "server's" } else { "local" });
    for (label, on) in rows(*draft.active()) {
        println!("  {label:<24} {}", on_off(on));
    }
    if draft.source == Source::Server && server.is_none() {
        println!("{}", if group.is_some() { "(the server does not have launch settings yet)" } else { "(the defaults: the group is created by the first launch or setup)" });
    }
    Ok(())
}

/// The root page: Enter toggles a row, Tab saves.
fn edit(stored: Draft) -> Result<Draft> {
    let title = "Claude Code launch settings";
    let mut draft = stored;
    let mut cursor = 0;
    loop {
        let mut changes = Vec::new();
        if draft.source != stored.source {
            changes.push(format!("Settings: {}", draft.source.label()));
        }
        let mut before = Draft { source: draft.source, ..stored };
        for ((label, on), (_, was)) in rows(*draft.active()).into_iter().zip(rows(*before.active())) {
            if on != was {
                changes.push(format!("{label}: {}", on_off(on)));
            }
        }
        let mut page = vec![RootRow { label: "Settings".into(), value: draft.source.label().into(), changed: draft.source != stored.source }];
        page.extend(rows(*draft.active()).into_iter().zip(rows(*before.active())).map(|((label, on), (_, was))| RootRow {
            label: label.into(),
            value: on_off(on).into(),
            changed: on != was,
        }));
        let status = if changes.is_empty() { "Nothing to save" } else { "Not saved yet" };
        let note = ["What `kano-proxy agent launch claude-code` does without flags. Enter switches a row."];
        let (action, at) = tui::root(title, &note, None, &page, cursor, status)?;
        cursor = at;
        match action {
            // One side is edited at a time: a change the page no longer shows is not saved.
            RootAction::Edit(0) => draft = Draft { source: if draft.source == Source::Server { Source::Local } else { Source::Server }, ..stored },
            RootAction::Edit(row) => {
                let settings = draft.active();
                let field = match row {
                    1 => &mut settings.chrome,
                    2 => &mut settings.remote_control,
                    _ => &mut settings.separate_model,
                };
                *field = !*field;
            }
            RootAction::Save => return Ok(draft),
            RootAction::Exit => {
                if tui::exit_decision(title, &changes)? {
                    return Ok(draft);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::tests::{mock_server, Sandbox};
    use serde_json::Value;

    fn args() -> ConfigArgs {
        ConfigArgs { no_tui: true, source: None, chrome: None, remote_control: None, separate_model: None }
    }

    fn group(launch: Value) -> String {
        json!({ "groups": [{ "id": "mgrp_1", "slug": "claude-code", "models": [], "launch": launch }] }).to_string()
    }

    #[tokio::test]
    async fn a_change_goes_to_the_settings_the_machine_follows() {
        let server = mock_server(true);
        let sandbox = Sandbox::new(&server.base);
        let stored = LaunchSettings { chrome: true, remote_control: false, separate_model: false };
        *server.groups_override.lock().unwrap() = Some(group(json!(stored)));
        let puts = || server.requests.lock().unwrap().iter().filter(|(m, ..)| m == "PUT").map(|(_, _, body)| serde_json::from_str::<Value>(body).unwrap()).collect::<Vec<_>>();
        let follows = || {
            let group = Group { id: String::new(), slug: "claude-code".into(), models: Vec::new(), launch: Some(stored) };
            LocalConfig::load(&sandbox.file.path).unwrap().resolve(&group)
        };

        // Reading changes nothing; the server is what a machine follows until told otherwise.
        cmd_config(&sandbox.file, AgentKind::ClaudeCode, args()).await.unwrap();
        assert_eq!((puts(), follows()), (vec![], stored));
        assert!(!LocalConfig::path(&sandbox.file.path).exists());

        cmd_config(&sandbox.file, AgentKind::ClaudeCode, ConfigArgs { separate_model: Some(true), ..args() }).await.unwrap();
        assert_eq!(puts(), [json!({ "launch": { "separate_model": true } })], "only what changed");

        // Going local starts from the server's values and leaves the server alone from then on.
        cmd_config(&sandbox.file, AgentKind::ClaudeCode, ConfigArgs { source: Some(Source::Local), chrome: Some(false), ..args() }).await.unwrap();
        assert_eq!(follows(), LaunchSettings::OFF);
        let asked = server.requests.lock().unwrap().len();
        cmd_config(&sandbox.file, AgentKind::ClaudeCode, ConfigArgs { remote_control: Some(true), ..args() }).await.unwrap();
        assert_eq!(follows(), LaunchSettings { remote_control: true, ..LaunchSettings::OFF });
        assert_eq!(server.requests.lock().unwrap().len(), asked, "no server call");

        cmd_config(&sandbox.file, AgentKind::ClaudeCode, ConfigArgs { source: Some(Source::Server), ..args() }).await.unwrap();
        assert_eq!(follows(), stored);
        assert!(LocalConfig::load(&sandbox.file.path).unwrap().settings.unwrap().remote_control, "kept for the next time");
    }

    #[tokio::test]
    async fn a_server_with_nothing_to_edit_says_what_to_do() {
        let server = mock_server(false);
        let sandbox = Sandbox::new(&server.base);
        let edit = || ConfigArgs { chrome: Some(false), ..args() };
        let none = cmd_config(&sandbox.file, AgentKind::ClaudeCode, edit()).await.unwrap_err().to_string();
        assert!(none.contains("no `claude-code` group") && none.contains("--source local"), "{none}");
        // A server that predates the settings: everything is off there, and a change is refused.
        *server.groups_override.lock().unwrap() = Some(group(Value::Null));
        let old = cmd_config(&sandbox.file, AgentKind::ClaudeCode, ConfigArgs { chrome: Some(true), ..args() }).await.unwrap_err().to_string();
        assert!(old.contains("update the server"), "{old}");
        assert!(cmd_config(&sandbox.file, AgentKind::Codex, args()).await.is_err());

        std::fs::write(LocalConfig::path(&sandbox.file.path), "{").unwrap();
        assert!(LocalConfig::load(&sandbox.file.path).unwrap_err().to_string().contains("claude-code-launch.json"), "never a silent default");
    }
}
