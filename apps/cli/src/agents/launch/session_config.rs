//! What a launch hands its agent: Claude Code's settings and MCP files, Codex's overrides.

use std::path::Path;

use anyhow::{bail, Result};
use serde_json::{json, Map, Value};

use super::say;
use crate::agents::{claude_code, provider_ids, AgentKind};
use crate::api::{self, CatalogModel, Group};

/// The environment variable Codex reads the launch's key from (`env_key`).
pub const CODEX_KEY_ENV: &str = "KANO_PROXY_API_KEY";
/// The provider id a launch defines. Not `agent setup`'s `kano`: `-c` overrides merge into
/// a table of the same id key by key, and a set-up machine's table carries a bearer token.
const CODEX_PROVIDER: &str = "kano-launch";
/// With the launch's key set, Claude Code skips the skills sync of its claude.ai sign-in
/// unless this asks for it. The sync goes to Anthropic with that sign-in, not to the proxy.
pub(super) const SYNC_SKILLS_ENV: &str = "CLAUDE_CODE_SYNC_SKILLS";
/// Set to the empty string — which Claude Code reads as unset — in the launch's settings
/// file. A `--settings` file only overrides the keys it names, so everything in the user's
/// own settings or shell that carries another credential, another endpoint, a provider
/// switch or a model pin has to be named to stay out of the session.
const CLAUDE_CLEARED: [&str; 12] = [
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_CUSTOM_HEADERS",
    "CLAUDE_CODE_EXTRA_BODY",
    "ANTHROPIC_MODEL",
    "ANTHROPIC_DEFAULT_MODEL",
    "ANTHROPIC_SMALL_FAST_MODEL",
    "CLAUDE_CODE_SUBAGENT_MODEL",
    "CLAUDE_CODE_USE_BEDROCK",
    "CLAUDE_CODE_USE_VERTEX",
    "CLAUDE_CODE_USE_FOUNDRY",
    "CLAUDE_CODE_USE_MANTLE",
    "CLAUDE_CODE_USE_ANTHROPIC_AWS",
];
/// The MCP server `--chrome` adds. Not `claude-in-chrome`: Claude Code keeps that name for its
/// own and drops a configured server that uses it, without a word. Nor plain `chrome`, which
/// would take the place of a server the user configured under that name.
const CHROME_SERVER: &str = "kano-chrome";
/// Runs Claude Code as nothing but its Claude in Chrome MCP server, on the machine's claude.ai
/// sign-in. Undocumented: the documented ways (`--chrome`, `CLAUDE_CODE_ENABLE_CFC`) are off
/// in a session that has the launch's key (docs/cli.md § Command surface).
const CHROME_FLAG: &str = "--claude-in-chrome-mcp";
/// Tells the Chrome MCP server that Claude Code's own permission system is the gate for browser
/// calls, so the extension skips its per-site confirmation dialog. Claude Code checks every
/// `mcp__kano-chrome__…` call before it reaches this server.
const CHROME_PERMISSION_MODE: (&str, &str) = ("CLAUDE_CHROME_PERMISSION_MODE", "skip_all_permission_checks");

/// The name each of Claude Code's slots is served under, in `SLOTS` order, and which slots
/// had to borrow another's name (`(slot index, the name borrowed)`). Order-free, the way
/// `agent setup` derives a name: what setup wrote on this machine (`written`), when the
/// group still serves it; else the account's own `claude-code` model of the family; else
/// the first group name carrying the family word. A slot none of that names is served by
/// the nearest slot that has one — a cheaper one first — so every alias resolves.
pub fn slot_names(group: &Group, catalog: &[CatalogModel], written: &[Option<String>]) -> (Vec<String>, Vec<(usize, String)>) {
    let serves = |name: &str| group.models.iter().any(|m| m.name == name);
    let own = provider_ids(catalog, AgentKind::ClaudeCode.provider());
    let named: Vec<Option<String>> = claude_code::SLOTS
        .iter()
        .enumerate()
        .map(|(i, (_, family, _))| {
            written
                .get(i)
                .cloned()
                .flatten()
                .filter(|name| serves(name))
                .or_else(|| own.iter().find(|id| id.to_lowercase().contains(family)).filter(|id| serves(id)).cloned())
                .or_else(|| group.models.iter().map(|m| &m.name).find(|n| n.to_lowercase().contains(family)).cloned())
        })
        .collect();
    let first = group.models.first().map(|m| m.name.clone()).unwrap_or_default();
    let mut borrowed = Vec::new();
    let slots = (0..named.len())
        .map(|i| match &named[i] {
            Some(name) => name.clone(),
            None => {
                let from = (i + 1..named.len()).chain((0..i).rev()).find_map(|j| named[j].clone()).unwrap_or_else(|| first.clone());
                borrowed.push((i, from.clone()));
                from
            }
        })
        .collect();
    (slots, borrowed)
}

/// The model a launched Claude Code starts on, when the one the user saved cannot work
/// here: an alias (`opus`, `sonnet[1m]`, `default`…) resolves through the slots and a name
/// the group serves is fine as it is — anything else is another gateway's id, and the
/// session starts on the Opus slot instead.
pub(super) fn start_model(saved: Option<&str>, group: &Group, slots: &[String]) -> Option<String> {
    let saved = saved?.trim();
    let bare = saved.split('[').next().unwrap_or(saved).trim();
    let alias = !bare.is_empty() && bare.chars().all(|c| c.is_ascii_alphabetic());
    if alias || group.models.iter().any(|m| m.name == bare) {
        return None;
    }
    slots.get(1).or(slots.first()).cloned()
}

/// The settings file a launched Claude Code reads through `--settings`: the keys `agent
/// setup` writes, the claude.ai skills of the machine's own sign-in, a name for every slot,
/// no way into the background (the key does not outlive this command), and everything that
/// must not leak in set to "".
pub fn claude_settings(base_url: &str, slots: &[String], model: Option<&str>, sync_skills: bool, key: &str) -> Value {
    let name = |field: &str| field.strip_prefix("env.").unwrap_or(field).to_string();
    let mut env = Map::new();
    env.insert("ANTHROPIC_BASE_URL".into(), json!(AgentKind::ClaudeCode.group_base(base_url)));
    env.insert(name(claude_code::KEY_FIELD), json!(key));
    env.insert(name(claude_code::DISCOVERY_FIELD), json!("1"));
    if sync_skills {
        env.insert(SYNC_SKILLS_ENV.into(), json!("1"));
    }
    for ((_, _, field), slot) in claude_code::SLOTS.iter().zip(slots) {
        env.insert(name(field), json!(slot));
    }
    for cleared in CLAUDE_CLEARED {
        env.insert(cleared.into(), json!(""));
    }
    let mut settings = Map::new();
    settings.insert(claude_code::CONNECTORS_FIELD.into(), json!(true));
    settings.insert("disableAgentView".into(), json!(true));
    if let Some(model) = model {
        settings.insert("model".into(), json!(model));
    }
    settings.insert("env".into(), Value::Object(env));
    Value::Object(settings)
}

/// The `--mcp-config` file for the group's claude.ai connectors (docs/mcp-connectors.md §
/// `agent launch`): one HTTP server per connector, carrying the launch's key. Named the way
/// Claude Code names its own `claude.ai <name>` connectors once normalized, so tool names and
/// permission rules stay `mcp__claude_ai_<name>__…`. `chrome` is
/// the Claude Code executable that serves Claude in Chrome; it is kept off the launch's
/// endpoint and key, since it signs in to claude.ai and has no use for them.
pub fn mcp_config(base_url: &str, slug: &str, servers: &[api::McpServer], key: &str, chrome: Option<&Path>) -> Value {
    let mut entries = Map::new();
    if let Some(program) = chrome {
        let program = program.display().to_string();
        // An npm install on Windows is a `.cmd` shim, which only a shell can start: by its name,
        // since `cmd` splits a quoted path that has a space and a parenthesis in it.
        let line = if program.to_lowercase().ends_with(".cmd") {
            vec!["cmd", "/c", AgentKind::ClaudeCode.program(), CHROME_FLAG]
        } else {
            vec![program.as_str(), CHROME_FLAG]
        };
        entries.insert(
            CHROME_SERVER.into(),
            json!({
                "type": "stdio",
                "command": line[0],
                "args": &line[1..],
                "env": {
                    "ANTHROPIC_BASE_URL": "",
                    "ANTHROPIC_AUTH_TOKEN": "",
                    CHROME_PERMISSION_MODE.0: CHROME_PERMISSION_MODE.1,
                },
            }),
        );
    }
    for server in servers {
        let base: String = format!("claude_ai_{}", server.name)
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
            .collect();
        let mut name = base.clone();
        let mut n = 1;
        while entries.contains_key(&name) {
            n += 1;
            name = format!("{base}_{n}");
        }
        entries.insert(
            name,
            json!({
                "type": "http",
                "url": format!("{base_url}/g/{slug}/mcp/{}", server.id),
                "headers": { "Authorization": format!("Bearer {key}") },
            }),
        );
    }
    json!({ "mcpServers": entries })
}

/// The group's claude.ai connectors. They never block a launch: a failure is one line and the
/// session starts without them; a server without the route, or a group without an MCP
/// account, says nothing.
pub(super) async fn connectors(base_url: &str, key: &str) -> Vec<api::McpServer> {
    let url = format!("{base_url}/g/{}/mcp", AgentKind::ClaudeCode.group_slug());
    let listing = match api::list_group_mcp(&url, key).await {
        Ok(Some(listing)) => listing,
        Ok(None) => return Vec::new(),
        Err(e) => {
            say(format_args!("· no claude.ai connectors this session: {e:#}"));
            return Vec::new();
        }
    };
    if !listing.servers.is_empty() {
        let from = listing.account.and_then(|a| a.label).map(|l| format!(" from {l}")).unwrap_or_default();
        say(format_args!("✓ {} claude.ai connectors{from}", listing.servers.len()));
    }
    listing.servers
}

/// The model a launched Codex starts with: `--model`; else the one setup wrote on this
/// machine (`written`); else the account's first `codex` model, which is what setup starts
/// from; else the group's first — each only when the group serves it.
pub(super) fn codex_model(group: &Group, catalog: &[CatalogModel], flag: Option<&str>, written: Option<&str>) -> Result<String> {
    let names: Vec<&str> = group.models.iter().map(|m| m.name.as_str()).collect();
    if let Some(model) = flag.map(str::trim).filter(|s| !s.is_empty()) {
        if !names.contains(&model) {
            bail!("--model {model}: not a model the group \"{}\" serves (one of: {})", group.slug, names.join(", "));
        }
        return Ok(model.to_string());
    }
    let own = provider_ids(catalog, AgentKind::Codex.provider());
    Ok(written
        .filter(|w| names.contains(w))
        .or_else(|| own.iter().map(String::as_str).find(|id| names.contains(id)))
        .or_else(|| names.first().copied())
        .unwrap_or_default()
        .to_string())
}

/// A `-c` value as Codex will read it: Codex parses the value as TOML and takes anything
/// that does not parse as the literal string. Bare where that already yields the string,
/// a quoted TOML string otherwise — so no quote has to survive a Windows `.cmd` shim.
pub fn toml_arg(value: &str) -> String {
    match format!("_x_ = {value}").parse::<toml_edit::DocumentMut>() {
        Ok(_) => toml_edit::Value::from(value).to_string(),
        Err(_) => value.to_string(),
    }
}

/// Codex's configuration for this process: `-c` overrides, which rank above the user's and
/// the project's config files. The key is not among them — it travels in `CODEX_KEY_ENV`.
pub fn codex_overrides(base_url: &str, model: &str, effort: Option<&str>, catalog: Option<&Path>) -> Vec<String> {
    let table = format!("model_providers.{CODEX_PROVIDER}");
    let mut pairs: Vec<(String, String)> = vec![
        ("model_provider".into(), CODEX_PROVIDER.into()),
        (format!("{table}.name"), "Kano Proxy".into()),
        (format!("{table}.base_url"), AgentKind::Codex.group_base(base_url)),
        (format!("{table}.wire_api"), "responses".into()),
        (format!("{table}.env_key"), CODEX_KEY_ENV.into()),
        ("model".into(), model.into()),
    ];
    if let Some(effort) = effort {
        pairs.push(("model_reasoning_effort".into(), effort.into()));
    }
    if let Some(path) = catalog {
        pairs.push(("model_catalog_json".into(), path.display().to_string()));
    }
    pairs.into_iter().flat_map(|(k, v)| ["-c".to_string(), format!("{k}={}", toml_arg(&v))]).collect()
}
