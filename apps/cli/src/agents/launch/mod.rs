//! `kano-proxy agent launch` (docs/cli.md § Command surface): start a coding
//! agent pointed at the proxy for one process. Nothing is written to the
//! agent's own config: Claude Code gets a settings file of the launch's own
//! through `--settings`, Codex gets `-c` overrides and its key in the child's
//! environment. The key is minted for the launch and revoked when the agent
//! exits; a launch that dies leaves a record the next launch sweeps.

mod dry_run;
mod group;
mod plan;
mod record;
mod session_config;
pub(crate) mod signals;
#[cfg(test)]
mod tests;

use std::ffi::OsString;
use std::fmt::Display;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use serde_json::json;

use super::launch_config::LocalConfig;
use super::picks::{picks_path, Watch};
use super::{codex, retired_note, AgentKind, EFFORTS};
use crate::api::{self, Group};
use crate::state::StateFile;

use group::GroupChange;
use plan::{own_config_path, prepare, AgentPlan, Features, Plan, Prepared};
use record::{revoke, sweep, write_new_private, Gone, Record, RecordBody};
use session_config::{codex_overrides, connectors, mcp_config, CODEX_KEY_ENV};

pub use record::{counts, forget_dead};

/// How long the agent gets to exit after the launch passed a stop signal on to it.
const STOP_GRACE: Duration = Duration::from_secs(5);
const MINT_TIMEOUT: Duration = Duration::from_secs(30);

pub struct LaunchArgs {
    pub dry_run: bool,
    /// Claude Code: bring Claude in Chrome, the user's own browser. `None` leaves it to the
    /// launch settings, as below.
    pub chrome: Option<bool>,
    /// Claude Code: keep a live session reachable from the web app (docs/remote-control.md).
    pub remote_control: Option<bool>,
    /// Codex: the name it starts with (a model the group serves).
    pub model: Option<String>,
    /// Codex: low | medium | high | xhigh.
    pub effort: Option<String>,
    /// Everything after `--`, handed to the agent untouched.
    pub args: Vec<OsString>,
}

/// How the launch leaves: with the agent's exit code, or the way a signal ended it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    Code(i32),
    Signal(i32),
}

impl AgentKind {
    /// The executable the agent installs.
    pub fn program(self) -> &'static str {
        match self {
            AgentKind::ClaudeCode => "claude",
            AgentKind::Codex => "codex",
        }
    }

    fn install_page(self) -> &'static str {
        match self {
            AgentKind::ClaudeCode => "https://code.claude.com/docs/en/setup",
            AgentKind::Codex => "https://github.com/openai/codex",
        }
    }
}

/// `<state dir>/launch/` — the per-session files, beside the state file.
pub fn launch_dir(state_path: &Path) -> PathBuf {
    state_path.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from(".")).join("launch")
}

/// A line of the launch's own, on stderr. Never a panic: after a hangup the terminal is
/// gone, and the cleanup that follows matters more than the line.
fn say(line: impl Display) {
    let _ = writeln!(std::io::stderr(), "{line}");
}

pub async fn cmd_launch(file: &StateFile, kind: AgentKind, args: LaunchArgs) -> Result<()> {
    match run(file, kind, args).await {
        Ok(Exit::Code(0)) => Ok(()),
        // The agent's own exit code, not one of ours (docs/cli.md § Runtime behavior).
        Ok(Exit::Code(code)) => std::process::exit(code),
        Ok(Exit::Signal(signal)) => signals::leave_by(signal),
        // Before the agent started, the usual codes: the device refused is 2.
        Err(e) if api::is_auth_rejection(&e) => {
            say(format_args!("error: {e:#}"));
            std::process::exit(crate::commands::EXIT_AUTH_REJECTED);
        }
        Err(e) => Err(e),
    }
}

/// The whole launch; returns how to leave.
pub async fn run(file: &StateFile, kind: AgentKind, args: LaunchArgs) -> Result<Exit> {
    check_args(kind, &args)?;
    let config = if kind == AgentKind::ClaudeCode { LocalConfig::load(&file.path)? } else { LocalConfig::default() };
    let state = file.load()?;
    api::require_signed_in(&state)?;
    let base_url = state.base_url.clone();
    let device_id = state.device_id.clone().unwrap_or_default();
    let device_name = state.device_name.as_deref().unwrap_or("device");
    // At most 64 characters, the server's cap on a key name.
    let key_name: String = format!("{}-launch@{device_name}", kind.id()).chars().take(64).collect();
    let program = super::find_program(kind.program());
    if program.is_none() && !args.dry_run {
        bail!("no `{}` on PATH — install {} first ({})", kind.program(), kind.label(), kind.install_page());
    }
    // From here on a signal does not kill the launch outright: a key minted must be a key
    // revoked. Until there is a key, a signal simply cancels.
    let mut signals = signals::Signals::install()?;

    // Not cancellable: a rotation cut short can leave a refresh token the server has
    // already superseded. It is bounded on its own.
    let access = api::fresh_access_token(file).await?;
    // Absolute: Codex reads its catalog path against its own directory, not this one.
    let dir = launch_dir(&file.path);
    let dir = std::path::absolute(&dir).unwrap_or(dir);

    let prepare = async {
        if !args.dry_run {
            sweep(&dir, &base_url, &device_id, &access).await;
        }
        prepare(file, kind, &args, &config, program.as_deref(), &base_url, &access).await
    };
    let prepared = tokio::select! {
        prepared = prepare => prepared?,
        // Nothing is minted yet: there is nothing to undo.
        got = signals.next() => return Ok(got.cancelled()),
    };
    if args.dry_run {
        dry_run::print(kind, &base_url, &dir, &key_name, program.as_deref(), &args.args, config.source, &prepared)?;
        return Ok(Exit::Code(0));
    }
    let program = program.expect("checked above");
    say_prepared(kind, &prepared);
    let Prepared { group, plan, features, separate, .. } = prepared;
    if let Some(kept) = &separate {
        kept.picks.save(&picks_path(&file.path))?;
    }

    // The record first, locked, so a sweep running beside this launch leaves it alone.
    let mut record = Record::create(&dir, RecordBody { base_url: base_url.clone(), device_id, key_name: key_name.clone(), key_id: None })?;
    let minted = match tokio::time::timeout(MINT_TIMEOUT, api::create_launch_key(&base_url, &access, &key_name)).await {
        Ok(result) => result,
        Err(_) => Err(anyhow!("cannot reach {base_url} (no answer in {} s)", MINT_TIMEOUT.as_secs())),
    };
    let key = match minted {
        Ok(key) => key,
        Err(e) => {
            // Only an answer from the server proves there is no key.
            if !api::is_server_answer(&e) {
                say(format_args!("· the key may have been minted all the same — if \"{key_name}\" is on the Access page with no session running, revoke it there"));
            }
            record.finish(true);
            return Err(e);
        }
    };
    let outcome = match record.set_key(&key.id) {
        Err(e) => Err(e),
        Ok(()) => {
            say(format_args!("✓ key \"{}\" (revoked when {} exits)", key.name, kind.label()));
            let watch = separate.map(|kept| Watch::start(own_config_path(kind), picks_path(&file.path), record.sibling("sessions"), kept.own));
            let outcome = start(file, kind, &program, &base_url, &group, &plan, &features, &args.args, &record, &key, &mut signals).await;
            if let Some(Err(e)) = watch.map(Watch::finish) {
                say(format_args!("· a model or effort picked in this session may be saved in your own Claude Code settings: {e:#}"));
            }
            outcome
        }
    };

    // Whatever happened above, the key goes and the files with it. No signal cuts this
    // short — the Ctrl-C that ended the agent is often still on its way here — so it is
    // bounded instead: when it cannot be done now the record stays, and the next launch
    // revokes.
    let revoked = revoke(file, &record.body, &key.id).await;
    record.finish(revoked.is_ok());
    match &revoked {
        Ok(Gone::Revoked) => say(format_args!("✓ revoked key \"{}\"", key.name)),
        Ok(Gone::WithDevice) => say(format_args!("· key \"{}\" went with this device, which was signed out or revoked while the agent ran", key.name)),
        Err(why) => say(format_args!(
            "· could not revoke key \"{}\" ({why}) — the next `kano-proxy agent launch` retries, or revoke it on the Access page",
            key.name
        )),
    }
    outcome
}

/// The group and the choices the launch made for the user, before the key is minted.
fn say_prepared(kind: AgentKind, prepared: &Prepared) {
    let Prepared { group, change, plan, .. } = prepared;
    say(format_args!(
        "✓ group \"{}\" — {} models{}",
        group.slug,
        group.models.len(),
        match change {
            GroupChange::Created => " (created with the defaults; `kano-proxy agent setup` or the Groups page changes them)".to_string(),
            GroupChange::Updated { names, .. } if !names.is_empty() => format!(" (added {}, new on your account)", names.join(", ")),
            GroupChange::Updated { .. } | GroupChange::None { .. } => String::new(),
        }
    ));
    if let GroupChange::Updated { removed, .. } = change {
        if let Some(note) = retired_note(kind, removed) {
            say(note);
        }
    }
    if let Some(note) = change.left_out_note(group) {
        say(note);
    }
    for note in &plan.notes {
        say(note);
    }
}

/// What can be refused before anything is read or minted.
fn check_args(kind: AgentKind, args: &LaunchArgs) -> Result<()> {
    let has = |flag: &str| has_flag(&args.args, flag);
    match kind {
        AgentKind::ClaudeCode => {
            if args.model.is_some() || args.effort.is_some() {
                bail!("--model and --effort are for codex — hand Claude Code its own flag instead: `kano-proxy agent launch claude-code -- --model <name>`");
            }
            if has("--settings") {
                bail!("--settings cannot be passed to a launched Claude Code: the launch passes its own, and two would fight");
            }
            if has("--chrome") {
                bail!("Claude Code turns its own --chrome off when it runs on the proxy's key — put the launch's before the `--`: `kano-proxy agent launch claude-code --chrome`");
            }
            if has("--remote-control") {
                bail!("put the launch's --remote-control before the `--`: `kano-proxy agent launch claude-code --remote-control`");
            }
            if has("--bg") || has("--background") {
                bail!("a launched Claude Code cannot run in the background: its key is revoked when this command returns");
            }
            if args.remote_control == Some(true) {
                for flag in ["--resume", "-r", "--continue", "-c", "--fork-session", "--print", "-p", "--bg", "--background"] {
                    if has(flag) {
                        bail!("--remote-control runs a fresh interactive session: {flag} cannot be combined with it");
                    }
                }
            }
        }
        AgentKind::Codex => {
            if args.chrome.is_some() {
                bail!("--chrome and --no-chrome are for claude-code");
            }
            if args.remote_control.is_some() {
                bail!("--remote-control and --no-remote-control are for claude-code");
            }
            if let Some(effort) = args.effort.as_deref() {
                if !EFFORTS.contains(&effort) {
                    bail!("--effort {effort}: use one of {}", EFFORTS.join(", "));
                }
            }
            for flag in ["--oss", "--local-provider", "--remote"] {
                if has(flag) {
                    bail!("{flag} takes Codex off the proxy — start `codex` itself for that");
                }
            }
        }
    }
    Ok(())
}

/// Claude Code's subcommands and the flags that answer and exit: no session starts.
const CLAUDE_COMMANDS: [&str; 24] = [
    "accept-program", "agents", "attach", "auth", "auto-mode", "doctor", "gateway", "import", "install", "kill", "logs", "mcp", "plugin", "plugins",
    "purge", "respawn", "rm", "setup-token", "stop", "ultrareview", "update", "upgrade", "--help", "--version",
];

fn has_flag(args: &[OsString], flag: &str) -> bool {
    args.iter().filter_map(|a| a.to_str()).any(|a| a == flag || a.strip_prefix(flag).is_some_and(|rest| rest.starts_with('=')))
}

fn claude_session_arg(args: &[OsString]) -> Option<String> {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let text = arg.to_str()?;
        if text == "--session-id" {
            return iter.next().and_then(|v| v.to_str()).map(str::to_string);
        }
        if let Some(value) = text.strip_prefix("--session-id=") {
            return Some(value.to_string());
        }
    }
    None
}

/// Write the launch's files, start the agent and wait for it.
#[allow(clippy::too_many_arguments)]
async fn start(
    file: &StateFile,
    kind: AgentKind,
    program: &Path,
    base_url: &str,
    group: &Group,
    plan: &Plan,
    features: &Features,
    agent_args: &[OsString],
    record: &Record,
    key: &api::CreatedKey,
    signals: &mut signals::Signals,
) -> Result<Exit> {
    let mut argv: Vec<OsString> = Vec::new();
    let mut codex_key = false;
    match &plan.agent {
        AgentPlan::ClaudeCode { separate, .. } => {
            // `--mcp-config` takes several values: `--settings` right behind it ends the list,
            // so an agent arg after them is never read as one more config file.
            let servers = connectors(base_url, &key.key).await;
            if features.chrome || !servers.is_empty() {
                let path = record.sibling("mcp.json");
                let config = mcp_config(base_url, kind.group_slug(), &servers, &key.key, features.chrome.then_some(program));
                write_new_private(&path, format!("{}\n", serde_json::to_string_pretty(&config)?).as_bytes())?;
                argv.push("--mcp-config".into());
                argv.push(path.into());
            }
            let sessions = record.sibling("sessions");
            if separate.is_some() {
                write_new_private(&sessions, b"")?;
            }
            let path = record.sibling("settings.json");
            let text = format!("{}\n", serde_json::to_string_pretty(&plan.claude_settings(base_url, &key.key, &sessions))?);
            write_new_private(&path, text.as_bytes())?;
            argv.push("--settings".into());
            argv.push(path.into());
            if features.remote_control {
                let seed = format!("{base_url}:{}:{}:{}", key.id, record.path.display(), program.display());
                let remote_id = crate::remote_control::remote_session_id(&seed);
                let claude_id = match claude_session_arg(agent_args) {
                    Some(id) => id,
                    None => {
                        let id = crate::remote_control::claude_session_id(&seed);
                        argv.push("--session-id".into());
                        argv.push(id.clone().into());
                        id
                    }
                };
                argv.extend(agent_args.iter().cloned());
                if let Some(got) = signals.arrived() {
                    return Ok(got.cancelled());
                }
                let mut full = vec![program.as_os_str().to_os_string()];
                full.extend(argv);
                say(format_args!("· Remote Control: {}/remote-control (session {})", base_url.trim_end_matches('/'), remote_id));
                return crate::remote_control::run_pty(&file.path, base_url, full, &remote_id, &claude_id, crate::remote_control::session_models(group), signals).await;
            }
        }
        AgentPlan::Codex { model, effort, served } => {
            let catalog = match codex::bundled_catalog() {
                Ok(bundled) => {
                    let path = record.sibling("models.json");
                    let text = format!("{}\n", serde_json::to_string_pretty(&json!({ "models": codex::transform_catalog(&bundled, served) }))?);
                    write_new_private(&path, text.as_bytes())?;
                    Some(path)
                }
                Err(e) => {
                    say(format_args!("· no model catalog: {e:#} — Codex runs on its fallback metadata, which is harmless"));
                    None
                }
            };
            for arg in codex_overrides(base_url, model, effort.as_deref(), catalog.as_deref()) {
                argv.push(arg.into());
            }
            codex_key = true;
        }
    }
    argv.extend(agent_args.iter().cloned());
    // Stopped before the agent started — a Ctrl-C it never saw: nothing runs, the key goes.
    if let Some(got) = signals.arrived() {
        return Ok(got.cancelled());
    }
    let mut command = tokio::process::Command::new(program);
    command.args(&argv);
    if codex_key {
        command.env(CODEX_KEY_ENV, &key.key);
    }
    let mut child = command.spawn().with_context(|| format!("cannot start {}", kind.label()))?;
    loop {
        tokio::select! {
            status = child.wait() => return Ok(exit_of(status?)),
            got = signals.next() => match got {
                // Ctrl-C and Ctrl-\ are the agent's: the terminal sent them to it too.
                signals::Got::Agents(_) => {}
                // Told to stop: pass it on, give the agent a moment, then end it.
                signals::Got::Stop(signal) => {
                    signals::forward(&child, signal);
                    if tokio::time::timeout(STOP_GRACE, child.wait()).await.is_err() {
                        let _ = child.start_kill();
                        let _ = child.wait().await;
                    }
                    return Ok(Exit::Signal(signal));
                }
            },
        }
    }
}

/// The agent's exit code as it gave it, or the signal that ended it.
fn exit_of(status: ExitStatus) -> Exit {
    if let Some(code) = status.code() {
        return Exit::Code(code);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return Exit::Signal(signal);
        }
    }
    Exit::Code(1)
}
