//! `--dry-run`: what the launch would do, printed.

use std::ffi::OsString;
use std::path::Path;

use anyhow::Result;

use super::plan::{AgentPlan, Prepared};
use super::session_config::{codex_overrides, mcp_config, CODEX_KEY_ENV};
use super::group::GroupChange;
use crate::agents::launch_config::Source;
use crate::agents::{retired_note, AgentKind, KEY_PLACEHOLDER};

/// An argument as a dry run prints it: quoted when a shell would split or expand it.
fn shown_arg(arg: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_=+.,:/@%".contains(c);
    if !arg.is_empty() && arg.chars().all(plain) {
        arg.to_string()
    } else {
        format!("'{}'", arg.replace('\'', "'\\''"))
    }
}

fn shown_args(args: &[String]) -> String {
    args.iter().map(|a| shown_arg(a)).collect::<Vec<_>>().join(" ")
}

#[allow(clippy::too_many_arguments)]
pub(super) fn print(
    kind: AgentKind,
    base_url: &str,
    dir: &Path,
    key_name: &str,
    program: Option<&Path>,
    agent_args: &[OsString],
    source: Source,
    prepared: &Prepared,
) -> Result<()> {
    let Prepared { group, change, plan, features, .. } = prepared;
    println!("dry run — nothing is created, minted, revoked or started\n");
    println!(
        "Group \"{}\" — {}",
        group.slug,
        match change {
            GroupChange::Created => "would be created with these models:".to_string(),
            GroupChange::Updated { names, .. } if names.is_empty() => "would be updated to:".to_string(),
            GroupChange::Updated { names, .. } => format!("would be updated, with {} added (new on your account):", names.join(", ")),
            GroupChange::None { .. } => "used as it is:".to_string(),
        }
    );
    for model in &group.models {
        let targets: Vec<&str> = model.targets.iter().map(|t| t.model.as_str()).collect();
        println!("  {:<32} → {}", model.name, targets.join(", "));
    }
    if let GroupChange::Updated { removed, .. } = change {
        if let Some(note) = retired_note(kind, removed) {
            println!("{note}");
        }
    }
    if let Some(note) = change.left_out_note(group) {
        println!("{note}");
    }
    for note in &plan.notes {
        println!("{note}");
    }
    println!("\nKey \"{key_name}\" — minted for this launch, revoked when {} exits\n", kind.label());
    let shown = program.map(|p| p.display().to_string()).unwrap_or_else(|| format!("{} (not found on PATH)", kind.program()));
    let rest = shown_args(&agent_args.iter().map(|a| a.to_string_lossy().to_string()).collect::<Vec<_>>());
    match &plan.agent {
        AgentPlan::ClaudeCode { .. } => {
            let settings = shown_arg(&dir.join("<launch-id>.settings.json").display().to_string());
            let mcp = shown_arg(&dir.join("<launch-id>.mcp.json").display().to_string());
            println!(
                "Chrome {}, Remote Control {}, separate model & effort {} (without a flag: this account's settings on the {}; `kano-proxy agent config claude-code`)\n",
                if features.chrome { "on" } else { "off" },
                if features.remote_control { "on" } else { "off" },
                if features.separate_model { "on" } else { "off" },
                if source == Source::Local { "machine" } else { "server" }
            );
            if features.chrome {
                println!("{shown} --mcp-config {mcp} --settings {settings} {rest}");
                println!("(the MCP file also gets the claude.ai connectors of the group's MCP account — read with the key, after it is minted)");
                println!("\nThe MCP file:\n{}", serde_json::to_string_pretty(&mcp_config(base_url, &group.slug, &[], KEY_PLACEHOLDER, Some(Path::new(&shown))))?);
            } else {
                println!("{shown} --settings {settings} {rest}");
                println!("(+ --mcp-config {mcp} in front when the group's MCP account has claude.ai connectors — read with the key, after it is minted)");
            }
            println!("\nThe settings file:\n{}", serde_json::to_string_pretty(&plan.claude_settings(base_url, KEY_PLACEHOLDER, &dir.join("<launch-id>.sessions")))?);
            if features.remote_control {
                let id = crate::remote_control::remote_session_id(&format!("{base_url}:{}", std::process::id()));
                println!("Remote Control: {}/remote-control (session {id})", base_url.trim_end_matches('/'));
            }
        }
        AgentPlan::Codex { model, effort, .. } => {
            let overrides = codex_overrides(base_url, model, effort.as_deref(), Some(&dir.join("<launch-id>.models.json")));
            println!("{CODEX_KEY_ENV}={KEY_PLACEHOLDER} {shown} {} {rest}", shown_args(&overrides));
        }
    }
    Ok(())
}
