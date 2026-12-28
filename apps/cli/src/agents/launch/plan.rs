//! Everything a launch settles before a key is minted.

use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::Result;
use serde_json::{json, Value};

use super::group::{check_group_ready, create_group, pending_group, GroupChange, PendingGroup};
use super::session_config::{claude_settings, codex_model, slot_names, start_model, SYNC_SKILLS_ENV};
use super::{has_flag, say, LaunchArgs, CLAUDE_COMMANDS};
use crate::agents::doc::Doc;
use crate::agents::launch_config::LocalConfig;
use crate::agents::picks::{picks_path, Picks};
use crate::agents::{claude_code, AgentKind, EFFORTS};
use crate::api::{self, CatalogModel, Group, LaunchSettings};
use crate::state::StateFile;

/// A launch's own server calls are bounded: a dead network must not hold the terminal.
const AUTH_STATUS_TIMEOUT: Duration = Duration::from_secs(5);

/// What a launch adds to Claude Code: what its flags say, and where there is none what the
/// launch settings say.
pub(super) struct Features {
    pub(super) chrome: bool,
    pub(super) remote_control: bool,
    pub(super) separate_model: bool,
    /// Why a setting that is on was left out.
    pub(super) notes: Vec<String>,
}

impl Features {
    /// The settings are for a session someone sits at: a script, a print run or a
    /// subcommand starts as it did before there were any. `terminal` is whether the launch
    /// has one.
    pub(super) async fn resolve(kind: AgentKind, args: &LaunchArgs, settings: LaunchSettings, program: Option<&Path>, terminal: bool) -> Self {
        let mut features = Self { chrome: args.chrome == Some(true), remote_control: args.remote_control == Some(true), separate_model: false, notes: Vec::new() };
        let has = |flag: &str| has_flag(&args.args, flag);
        // Short flags can share a dash: `-cp`.
        let short = |letters: &[char]| args.args.iter().filter_map(|a| a.to_str()).any(|a| a.starts_with('-') && !a.starts_with("--") && a.contains(letters));
        let command = args.args.first().and_then(|a| a.to_str()).is_some_and(|a| CLAUDE_COMMANDS.contains(&a));
        if kind != AgentKind::ClaudeCode || !terminal || command || has("--print") || short(&['p', 'h', 'v']) {
            return features;
        }
        features.separate_model = settings.separate_model;
        if args.remote_control.is_none() && settings.remote_control {
            if ["--resume", "--continue", "--fork-session", "--from-pr", "--teleport"].iter().any(|flag| has(flag)) || short(&['r', 'c']) {
                features.notes.push("· no Remote Control: it needs a fresh session, and this one resumes another".into());
            } else {
                features.remote_control = true;
            }
        }
        if args.chrome.is_none() && settings.chrome {
            features.chrome = match program {
                // A dry run starts nothing, not even this question.
                _ if args.dry_run => true,
                Some(program) => signed_in_to_claude(program).await,
                None => false,
            };
            if args.dry_run {
                features.notes.push("· Chrome: left out by the launch when Claude Code on this machine is not signed in to claude.ai".into());
            } else if !features.chrome {
                features.notes.push("· no Chrome: Claude Code on this machine is not signed in to claude.ai (`claude auth login`)".into());
            }
        }
        features
    }
}

/// Whether Claude Code on this machine is signed in to claude.ai, which its Chrome server
/// needs. A gateway in the user's own settings or shell would hide the sign-in, so it is
/// blanked the way the server's entry blanks it. Reads local files only.
async fn signed_in_to_claude(program: &Path) -> bool {
    let blank = json!({ "env": { "ANTHROPIC_BASE_URL": "", "ANTHROPIC_AUTH_TOKEN": "", "ANTHROPIC_API_KEY": "" } }).to_string();
    let status = tokio::process::Command::new(program)
        .args(["--settings", &blank, "auth", "status", "--json"])
        .env_remove("ANTHROPIC_BASE_URL")
        .env_remove("ANTHROPIC_AUTH_TOKEN")
        .env_remove("ANTHROPIC_API_KEY")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .output();
    match tokio::time::timeout(AUTH_STATUS_TIMEOUT, status).await {
        Ok(Ok(output)) => serde_json::from_slice::<Value>(&output.stdout).is_ok_and(|status| status["authMethod"] == "claude.ai"),
        _ => false,
    }
}

/// What this launch hands the agent, decided before anything is minted.
pub(super) struct Plan {
    pub(super) agent: AgentPlan,
    /// Lines the launch prints about choices it made for the user.
    pub(super) notes: Vec<String>,
}

/// Separate model & effort: what the launches picked, and what the user's own settings hold.
pub(super) struct Separate {
    pub(super) picks: Picks,
    pub(super) own: Picks,
}

pub(super) enum AgentPlan {
    ClaudeCode {
        /// The name each slot is served under, in `SLOTS` order.
        slots: Vec<String>,
        /// The model to start on, when the user's saved one is a name the group cannot serve.
        model: Option<String>,
        /// Ask for the claude.ai skills sync: unless the user set the variable themselves.
        sync_skills: bool,
        /// The launches' own effort of each model, when they keep their own.
        separate: Option<Picks>,
    },
    Codex {
        model: String,
        effort: Option<String>,
        /// The group's names — what the model catalog is kept to.
        served: Vec<String>,
    },
}

impl Plan {
    pub(super) fn new(kind: AgentKind, base_url: &str, group: &Group, catalog: &[CatalogModel], args: &LaunchArgs, separate: Option<&Separate>) -> Result<Self> {
        // The user's own config is read, never written. Unreadable is the same as absent.
        let own = Doc::load(kind.doc_kind(), &own_config_path(kind)).ok();
        let field = |name: &str| own.as_ref().and_then(|d| d.get(name)).and_then(|v| v.as_str().map(str::to_string));
        let mut notes = Vec::new();
        let agent = match kind {
            AgentKind::ClaudeCode => {
                let set_up_here = field("env.ANTHROPIC_BASE_URL").as_deref() == Some(kind.group_base(base_url).as_str());
                let written: Vec<Option<String>> =
                    claude_code::SLOTS.iter().map(|(_, _, f)| if set_up_here { field(f) } else { None }).collect();
                let (slots, borrowed) = slot_names(group, catalog, &written);
                for (index, from) in borrowed {
                    notes.push(format!(
                        "· {} slot: the group has no {} model — served by {from}",
                        claude_code::SLOTS[index].0,
                        claude_code::SLOTS[index].1
                    ));
                }
                let saved = match separate {
                    Some(kept) => kept.picks.model.clone(),
                    None => field("model"),
                };
                let mut model = start_model(saved.as_deref(), group, &slots);
                if let Some(model) = &model {
                    notes.push(format!(
                        "· starting on {model}: the model saved in your settings ({}) is not one this group serves",
                        saved.as_deref().unwrap_or_default()
                    ));
                }
                if let Some(kept) = separate {
                    // Named even when it works as it is: unnamed, the user's own would apply.
                    model = model.or(saved).or(kept.own.model.as_ref().map(|_| "opus".to_string()));
                }
                let sync_skills = field(&format!("env.{SYNC_SKILLS_ENV}")).or_else(|| std::env::var(SYNC_SKILLS_ENV).ok()).is_none_or(|v| v.is_empty());
                AgentPlan::ClaudeCode { slots, model, sync_skills, separate: separate.map(|kept| kept.picks.clone()) }
            }
            AgentKind::Codex => {
                let set_up_here = field("model_providers.kano.base_url").as_deref() == Some(kind.group_base(base_url).as_str());
                let written = if set_up_here { field("model") } else { None };
                let model = codex_model(group, catalog, args.model.as_deref(), written.as_deref())?;
                let effort = match (args.effort.clone(), field("model_reasoning_effort")) {
                    (Some(effort), _) => Some(effort),
                    (None, Some(own)) if !EFFORTS.contains(&own.as_str()) => {
                        notes.push(format!("· reasoning effort high: your config's \"{own}\" is not one the proxy accepts ({})", EFFORTS.join(", ")));
                        Some("high".to_string())
                    }
                    (None, _) => None,
                };
                AgentPlan::Codex { model, effort, served: group.models.iter().map(|m| m.name.clone()).collect() }
            }
        };
        Ok(Self { agent, notes })
    }

    /// `sessions` is where the session's hook reports its transcripts, for separate picks.
    pub(super) fn claude_settings(&self, base_url: &str, key: &str, sessions: &Path) -> Value {
        let AgentPlan::ClaudeCode { slots, model, sync_skills, separate } = &self.agent else { return Value::Null };
        let mut settings = claude_settings(base_url, slots, model.as_deref(), *sync_skills, key);
        if let Some(picks) = separate {
            let program = std::env::current_exe().unwrap_or_else(|_| "kano-proxy".into());
            settings["modelSettings"] = picks.model_settings();
            settings["hooks"] = json!({ "SessionStart": [{ "hooks": [{
                "type": "command",
                "command": program,
                "args": ["agent", "session-hook", sessions],
                "timeout": 10,
            }] }] });
        }
        settings
    }
}

/// The config file the agent about to start will read: its own directory override
/// (`CLAUDE_CONFIG_DIR`, `CODEX_HOME`) when the environment sets one, else the usual place.
pub(super) fn own_config_path(kind: AgentKind) -> PathBuf {
    let usual = kind.config_path();
    let variable = match kind {
        AgentKind::ClaudeCode => "CLAUDE_CONFIG_DIR",
        AgentKind::Codex => "CODEX_HOME",
    };
    match (std::env::var_os(variable).filter(|v| !v.is_empty()), usual.file_name()) {
        (Some(dir), Some(name)) => PathBuf::from(dir).join(name),
        _ => usual,
    }
}

/// What a launch settled before anything was minted.
pub(super) struct Prepared {
    pub(super) group: Group,
    pub(super) change: GroupChange,
    pub(super) plan: Plan,
    pub(super) features: Features,
    pub(super) separate: Option<Separate>,
}

/// Bring the group up to date with the account and settle what the agent is handed. A dry run
/// writes nothing.
pub(super) async fn prepare(
    file: &StateFile,
    kind: AgentKind,
    args: &LaunchArgs,
    config: &LocalConfig,
    program: Option<&Path>,
    base_url: &str,
    access: &str,
) -> Result<Prepared> {
    let api::Catalog { models: catalog, providers } = api::list_models(base_url, access).await?;
    // Providers whose model list could not be read: an account exists (the list was
    // attempted), so a target of theirs missing from the catalog proves nothing.
    let unread_providers: Vec<String> = providers.iter().filter(|p| p.error.is_some()).map(|p| p.provider.clone()).collect();
    // Why the agent's own provider listed nothing, when its list could not be read.
    let unread = providers.into_iter().find(|p| p.provider == kind.provider()).and_then(|p| p.error);
    let (group, pending) = pending_group(kind, base_url, api::list_groups(base_url, access).await?, &catalog, unread.as_deref())?;
    // Before any group is written, key minted or agent started: a group the live catalog
    // cannot serve would only start a session whose first request fails.
    check_group_ready(kind, base_url, &group, &catalog, &unread_providers)?;
    let mut plan = Plan::new(kind, base_url, &group, &catalog, args, None)?;
    let (group, change) = match pending {
        PendingGroup::None { left_out } => (group, GroupChange::None { left_out }),
        PendingGroup::Update { names, removed, left_out, .. } if args.dry_run => (group, GroupChange::Updated { names, removed, left_out }),
        PendingGroup::Update { id, names, removed, left_out, previous } => {
            match api::update_group_models(base_url, access, &id, &group.models).await {
                Ok(updated) => (updated, GroupChange::Updated { names, removed, left_out }),
                // Not worth failing a launch over when the group as it is still works.
                Err(e) => {
                    say(format_args!("· could not update the group \"{}\" ({e:#}) — launching with the group as it is", previous.slug));
                    check_group_ready(kind, base_url, &previous, &catalog, &unread_providers)?;
                    plan = Plan::new(kind, base_url, &previous, &catalog, args, None)?;
                    (previous, GroupChange::None { left_out: Vec::new() })
                }
            }
        }
        PendingGroup::Create if args.dry_run => (group, GroupChange::Created),
        PendingGroup::Create => (create_group(kind, base_url, access, &group.models).await?, GroupChange::Created),
    };
    let terminal = args.dry_run || (std::io::stdin().is_terminal() && std::io::stdout().is_terminal());
    let mut features = Features::resolve(kind, args, config.resolve(&group), program, terminal).await;
    let mut separate = None;
    if features.separate_model {
        match Doc::load(kind.doc_kind(), &own_config_path(kind)) {
            Ok(doc) => {
                let own = Picks::of(&doc);
                let picks = Picks::load(&picks_path(&file.path), &own)?;
                let kept = Separate { picks, own };
                plan = Plan::new(kind, base_url, &group, &catalog, args, Some(&kept))?;
                separate = Some(kept);
            }
            // What it holds is what a pick is put back to: unknown is not the same as none.
            Err(e) => {
                features.separate_model = false;
                features.notes.push(format!("· no separate model & effort: {e:#}"));
            }
        }
    }
    plan.notes.extend(features.notes.iter().cloned());
    if let Some(error) = unread {
        plan.notes.insert(
            0,
            format!(
                "· could not read your {} models ({error}) — new models are not in the group \"{}\"; check {}/providers",
                kind.provider(),
                group.slug,
                base_url.trim_end_matches('/')
            ),
        );
    }
    Ok(Prepared { group, change, plan, features, separate })
}
