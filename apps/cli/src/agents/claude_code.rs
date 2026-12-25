//! Claude Code (docs/cli.md § Command surface, the docs site's Claude Code
//! page): an `env` block in the user-scope `settings.json`, pointed at the
//! `claude-code` group's Anthropic endpoint. Each of Claude Code's model
//! slots — Opus, Sonnet, Haiku, Fable — is an ordered list of targets picked
//! from the whole catalog; the name the slot is served under is derived, so
//! Claude Code always sees a real Claude id whatever the targets are.

use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

use super::{group_models, provider_ids, resolve_targets, target_candidates, AgentKind, Current, Plan, SetupArgs, KEY_PLACEHOLDER};
use crate::api::CatalogModel;
use crate::tui::{self, Nav};

pub const KEY_FIELD: &str = "env.ANTHROPIC_AUTH_TOKEN";
/// Claude Code's `/model` picker lists what the group endpoint serves (its `GET /v1/models`),
/// so every name in the group — not only the slots — can be chosen there.
pub const DISCOVERY_FIELD: &str = "env.CLAUDE_CODE_ENABLE_GATEWAY_MODEL_DISCOVERY";
/// Top-level: with the proxy's token set, Claude Code would otherwise print on every start
/// that claude.ai connectors are disabled because another auth source takes precedence.
pub const CONNECTORS_FIELD: &str = "disableClaudeAiConnectors";

/// (label, family word, env field) — Claude Code's model slots, the most capable first.
pub const SLOTS: [(&str, &str, &str); 4] = [
    ("Fable", "fable", "env.ANTHROPIC_DEFAULT_FABLE_MODEL"),
    ("Opus", "opus", "env.ANTHROPIC_DEFAULT_OPUS_MODEL"),
    ("Sonnet", "sonnet", "env.ANTHROPIC_DEFAULT_SONNET_MODEL"),
    ("Haiku", "haiku", "env.ANTHROPIC_DEFAULT_HAIKU_MODEL"),
];

#[derive(Debug, Clone)]
pub struct Picks {
    /// Per slot, in `SLOTS` order: the `provider/model` targets, first answers, the rest take
    /// over in order. Empty leaves the slot to Claude Code's own default and writes nothing.
    pub slots: Vec<Vec<String>>,
}

/// The name a slot is served under — what Claude Code sees and sends. The first target's own
/// id when it is a `claude-code` model; else this account's `claude-code` id of the slot's
/// family, so a slot routed to another provider still reports a real Claude id; else the
/// first target's upstream id as-is. `None` for a slot with no targets.
#[derive(Debug, Clone, Default)]
pub struct ClaudeAliases {
    /// Slot family (`fable`, `opus`, `sonnet`, `haiku`) → newest Claude model id.
    latest: BTreeMap<String, String>,
}

impl ClaudeAliases {
    /// Claude Code's published model catalog is the source of the versions its own aliases
    /// resolve to; the live catalog fills or upgrades any family that is missing there.
    pub fn load(catalog: &[CatalogModel]) -> Self {
        let mut aliases = Self::from_catalog(catalog);
        for document in published_model_catalogues() {
            aliases.absorb_json(&document);
        }
        aliases
    }

    pub fn from_catalog(catalog: &[CatalogModel]) -> Self {
        let mut aliases = Self::default();
        for family in ["fable", "opus", "sonnet", "haiku"] {
            if let Some(model) = latest_claude(catalog, Some(family)) {
                aliases.latest.insert(family.to_string(), model.upstream.clone());
            }
        }
        aliases
    }

    fn absorb_json(&mut self, document: &Value) {
        match document {
            Value::String(text) => {
                if let Some((family, version)) = claude_version(text) {
                    let replace = self.latest.get(&family).is_none_or(|current| claude_version(current).is_none_or(|(_, old)| version > old));
                    if replace {
                        self.latest.insert(family, text.clone());
                    }
                }
            }
            Value::Array(items) => {
                for item in items {
                    self.absorb_json(item);
                }
            }
            Value::Object(map) => {
                for value in map.values() {
                    self.absorb_json(value);
                }
            }
            _ => {}
        }
    }

    pub fn get(&self, family: &str) -> Option<&str> {
        self.latest.get(family).map(String::as_str)
    }
}

fn claude_config_dir() -> Option<PathBuf> {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(|home| PathBuf::from(home).join(".claude")))
}

/// Claude Code's own published model catalogue cache, under
/// `<config>/cache/model-catalog/published-*.json`. Absent or unreadable simply contributes none.
fn published_model_catalogues() -> Vec<Value> {
    let Some(dir) = claude_config_dir().map(|dir| dir.join("cache").join("model-catalog")) else { return Vec::new() };
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut documents = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with("published-") || !name.ends_with(".json") {
            continue;
        }
        let Ok(metadata) = entry.metadata() else { continue };
        if metadata.len() > 8 * 1024 * 1024 {
            continue;
        }
        if let Ok(text) = std::fs::read_to_string(entry.path()) {
            if let Ok(value) = serde_json::from_str::<Value>(&text) {
                documents.push(value);
            }
        }
    }
    documents
}

pub fn served_name(catalog: &[CatalogModel], aliases: &ClaudeAliases, family: &str, targets: &[String]) -> Option<String> {
    let first = targets.first()?;
    let (provider, upstream) = first.split_once('/').unwrap_or(("", first));
    if provider == AgentKind::ClaudeCode.provider() {
        return Some(upstream.to_string());
    }
    if let Some(name) = aliases.get(family) {
        return Some(name.to_string());
    }
    if let Some(latest) = latest_claude(catalog, Some(family)) {
        return Some(latest.upstream.clone());
    }
    Some(upstream.to_string())
}

/// Family and numeric version of a Claude model id, e.g. `claude-opus-5-5` -> `("opus", [5, 5])`.
/// The family token is the first of Fable/Opus/Sonnet/Haiku; digits after it are the version.
fn claude_version(upstream: &str) -> Option<(String, Vec<u32>)> {
    let lower = upstream.to_lowercase();
    if !lower.starts_with("claude-") {
        return None;
    }
    let clean = lower.split('[').next().unwrap_or(&lower);
    let tokens: Vec<&str> = clean.split('-').collect();
    let position = tokens.iter().position(|token| ["fable", "opus", "sonnet", "haiku"].contains(token))?;
    let version: Vec<u32> = tokens[position + 1..].iter().map_while(|token| token.parse::<u32>().ok()).collect();
    (!version.is_empty()).then(|| (tokens[position].to_string(), version))
}

/// The newest Claude model in the live catalog, optionally only for one slot family. Ties prefer
/// a `claude-code` account's own model, then catalog order.
fn latest_claude<'a>(catalog: &'a [CatalogModel], family: Option<&str>) -> Option<&'a CatalogModel> {
    let mut best: Option<(&CatalogModel, Vec<u32>)> = None;
    for model in catalog {
        let Some((model_family, version)) = claude_version(&model.upstream) else { continue };
        if family.is_some_and(|wanted| wanted != model_family) {
            continue;
        }
        let better = match &best {
            None => true,
            Some((current, current_version)) => {
                &version > current_version
                    || (&version == current_version
                        && model.provider == AgentKind::ClaudeCode.provider()
                        && current.provider != AgentKind::ClaudeCode.provider())
            }
        };
        if better {
            best = Some((model, version));
        }
    }
    best.map(|(model, _)| model)
}

/// What a slot starts as when nothing is in place: the newest Claude model of that family from
/// the live catalog (any provider); none when no provider serves one (the slot is left unset).
pub(super) fn default_targets(catalog: &[CatalogModel], family: &str) -> Vec<String> {
    latest_claude(catalog, Some(family)).map(|model| vec![model.id.clone()]).unwrap_or_default()
}

fn targets_text(targets: &[String]) -> String {
    if targets.is_empty() {
        "not set (Claude Code's own default)".to_string()
    } else {
        targets.join(" › ")
    }
}

/// The interactive root page (docs/cli.md § Navigation): one row per slot with its targets,
/// starting from what is in place — the targets the group holds for the name the config has
/// for that slot, else the family default. Enter edits a row into the draft; Tab saves; Esc
/// twice exits, asking first when the draft differs from what is set up now.
pub fn collect_picks(base_url: &str, args: &SetupArgs, catalog: &[CatalogModel], current: &Current, aliases: &ClaudeAliases) -> Result<Picks> {
    let kind = AgentKind::ClaudeCode;
    if catalog.is_empty() {
        bail!(
            "no models on this account\nkano-proxy agent setup claude-code\nor connect a provider: {}/providers",
            base_url.trim_end_matches('/')
        );
    }
    if args.no_tui {
        let flags = [&args.fable, &args.opus, &args.sonnet, &args.haiku];
        if flags.iter().all(|f| f.is_none()) {
            bail!("--fable/--opus/--sonnet/--haiku <provider/model[,provider/model…]>: at least one slot is required with --no-tui");
        }
        let mut slots = Vec::new();
        for ((label, _, _), flag) in SLOTS.iter().zip(flags) {
            let list: Vec<String> = flag
                .as_deref()
                .map(|s| s.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect())
                .unwrap_or_default();
            slots.push(resolve_targets(catalog, kind.provider(), &list).with_context(|| format!("--{}", label.to_lowercase()))?);
        }
        return Ok(Picks { slots });
    }

    tui::require_tty()?;
    let title = "kano-proxy agent setup claude-code";
    let candidates = target_candidates(catalog);
    let mut slots: Vec<Vec<String>> = SLOTS
        .iter()
        .map(|(_, family, field)| {
            current
                .field(field)
                .and_then(|name| current.targets(&name))
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| default_targets(catalog, family))
        })
        .collect();
    // What is set up now — the draft is compared against it. None: not set up on this
    // machine yet, so saving would change everything.
    let baseline = current.configured.then(|| slots.clone());
    const SEES: &str = "Claude Code sees";
    let mut cursor = 0usize;
    loop {
        // Two columns inside the value: the name Claude Code sees, then who answers.
        let names: Vec<String> = SLOTS.iter().zip(&slots).map(|((_, family, _), t)| served_name(catalog, aliases, family, t).unwrap_or_else(|| "—".into())).collect();
        let name_width = names.iter().map(|n| n.chars().count()).max().unwrap_or(0).max(SEES.chars().count());
        let header = format!("{SEES:<name_width$}   Answered by, in order");
        let mut rows = Vec::new();
        let mut changes = Vec::new();
        for (slot, (label, _, _)) in SLOTS.iter().enumerate() {
            let changed = baseline.as_ref().is_some_and(|b| b[slot] != slots[slot]);
            let value = format!("{:<name_width$}   {}", names[slot], targets_text(&slots[slot]));
            rows.push(tui::RootRow { label: (*label).to_string(), value, changed });
            match &baseline {
                Some(b) => {
                    if changed {
                        changes.push(format!("  {label}: {} → {}", targets_text(&b[slot]), targets_text(&slots[slot])));
                    }
                }
                None => changes.push(format!("  {label}: {}", targets_text(&slots[slot]))),
            }
        }
        if baseline.is_none() {
            changes.insert(0, "Claude Code is not set up on this machine — saving sets it up with:".into());
        }
        let status = match (&baseline, changes.len()) {
            (None, _) => "Not set up on this machine yet — Tab sets it up with these choices".to_string(),
            (Some(_), 0) => "No changes — this is what is set up now".to_string(),
            (Some(_), n) => format!("{n} unsaved change{} — Tab saves", if n == 1 { "" } else { "s" }),
        };
        let note = [
            "Which models on the proxy answer for each of Claude Code's model slots. The first answers; the rest take over, in order, when it is benched or out of quota.",
            "Claude Code always sees a real Claude id, whoever answers. Haiku also runs Claude Code's background work, so keep it cheap.",
        ];
        let (action, at) = tui::root(title, &note, Some(("Slot", &header)), &rows, cursor, &status)?;
        cursor = at;
        match action {
            tui::RootAction::Save => return Ok(Picks { slots }),
            tui::RootAction::Exit => {
                if tui::exit_decision(title, &changes)? {
                    return Ok(Picks { slots });
                }
            }
            tui::RootAction::Edit(slot) => {
                let (label, _, _) = SLOTS[slot];
                let note = [
                    &*format!("Targets for Claude Code's {label} slot — the first answers, the rest take over in order when it is benched or out of quota."),
                    "Space toggles (the order toggled on is the order tried) · none leaves the slot to Claude Code's default · Enter applies to the draft (nothing is saved until Tab on the main page).",
                ];
                if let Nav::Next(picked) = tui::pick_ordered(title, &note, &candidates, &slots[slot])? {
                    slots[slot] = picked;
                }
            }
        }
    }
}

#[cfg(test)]
pub fn plan(base_url: &str, catalog: &[CatalogModel], args: &SetupArgs, current: &Current) -> Result<Plan> {
    let aliases = ClaudeAliases::from_catalog(catalog);
    Ok(plan_from(base_url, catalog, &collect_picks(base_url, args, catalog, current, &aliases)?, &aliases))
}

pub fn plan_from(base_url: &str, catalog: &[CatalogModel], picks: &Picks, aliases: &ClaudeAliases) -> Plan {
    let kind = AgentKind::ClaudeCode;
    let ids = provider_ids(catalog, kind.provider());
    let named: Vec<(&str, &str, String, &Vec<String>)> = SLOTS
        .iter()
        .zip(&picks.slots)
        .filter_map(|((label, family, field), targets)| served_name(catalog, aliases, family, targets).map(|n| (*label, *field, n, targets)))
        .collect();
    let primary: Vec<(String, Vec<String>)> = named.iter().map(|(_, _, n, t)| (n.clone(), (*t).clone())).collect();
    let models = group_models(kind.provider(), &ids, &primary);
    let base = kind.group_base(base_url);
    // No `ANTHROPIC_MODEL`: it would override the default the user saves with `/model`.
    let mut fields: Vec<(String, Value)> = vec![
        ("env.ANTHROPIC_BASE_URL".into(), json!(base)),
        (KEY_FIELD.into(), json!(KEY_PLACEHOLDER)),
        (DISCOVERY_FIELD.into(), json!("1")),
        (CONNECTORS_FIELD.into(), json!(true)),
    ];
    let mut summary = vec![format!("Claude Code → {base}")];
    for (label, field, name, targets) in &named {
        fields.push(((*field).into(), json!(name)));
        summary.push(format!("{label}: {name}  ← {}", targets.join(" › ")));
    }
    Plan { group_models: models, fields, summary, catalog: None }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: Current<'static> = Current { doc: None, group: None, configured: false };

    fn catalog() -> Vec<CatalogModel> {
        [
            "claude-code/claude-opus-5",
            "claude-code/claude-sonnet-5",
            "claude-code/claude-haiku-4-5",
            "claude-code/claude-fable-5-1",
            "antigravity/claude-opus-5-high",
            "codex/gpt-5.6-sol",
        ]
        .iter()
        .map(|id| {
            let (p, u) = id.split_once('/').unwrap();
            CatalogModel { id: id.to_string(), provider: p.into(), upstream: u.into() }
        })
        .collect()
    }

    fn args(opus: Option<&str>, sonnet: Option<&str>, haiku: Option<&str>, fable: Option<&str>) -> SetupArgs {
        SetupArgs {
            no_tui: true,
            dry_run: false,
            opus: opus.map(str::to_string),
            sonnet: sonnet.map(str::to_string),
            haiku: haiku.map(str::to_string),
            fable: fable.map(str::to_string),
            model: None,
            effort: None,
            target: vec![],
        }
    }

    #[test]
    fn the_plan_writes_the_group_endpoint_and_the_slots_it_was_given() {
        let plan = plan(
            "https://p.example",
            &catalog(),
            &args(Some("antigravity/claude-opus-5-high, claude-opus-5"), Some("claude-sonnet-5"), Some("codex/gpt-5.6-sol"), None),
            &NONE,
        )
        .unwrap();
        let get = |f: &str| plan.fields.iter().find(|(k, _)| k == f).map(|(_, v)| v.clone());
        assert_eq!(get("env.ANTHROPIC_BASE_URL"), Some(json!("https://p.example/g/claude-code/anthropic")));
        assert_eq!(get("env.ANTHROPIC_AUTH_TOKEN"), Some(json!(KEY_PLACEHOLDER)));
        assert_eq!(get(DISCOVERY_FIELD), Some(json!("1")));
        assert_eq!(get(CONNECTORS_FIELD), Some(json!(true)));
        assert_eq!(get("env.ANTHROPIC_MODEL"), None, "never pinned — /model's saved default must win");
        // A slot routed elsewhere first is still served under the account's Claude id of its family.
        assert_eq!(get("env.ANTHROPIC_DEFAULT_OPUS_MODEL"), Some(json!("claude-opus-5")));
        assert_eq!(get("env.ANTHROPIC_DEFAULT_HAIKU_MODEL"), Some(json!("claude-haiku-4-5")));
        assert_eq!(get("env.ANTHROPIC_DEFAULT_FABLE_MODEL"), None, "a slot without targets is left to Claude Code");
        let opus = &plan.group_models[0];
        assert_eq!(opus.name, "claude-opus-5");
        assert_eq!(opus.targets.iter().map(|t| t.model.as_str()).collect::<Vec<_>>(), ["antigravity/claude-opus-5-high", "claude-code/claude-opus-5"]);
        let haiku = plan.group_models.iter().find(|m| m.name == "claude-haiku-4-5").unwrap();
        assert_eq!(haiku.targets.iter().map(|t| t.model.as_str()).collect::<Vec<_>>(), ["codex/gpt-5.6-sol"]);
        // Every claude-code id is mirrored under its bare name.
        assert!(plan.group_models.iter().any(|m| m.name == "claude-fable-5-1"));
        assert!(plan.group_models.iter().all(|m| !m.name.contains('/')));
    }

    #[test]
    fn no_tui_requires_catalog_ids_and_at_least_one_slot() {
        assert!(plan("https://p.example", &catalog(), &args(Some("nope"), None, None, None), &NONE).is_err());
        assert!(plan("https://p.example", &catalog(), &args(Some("grok/grok-4.5"), None, None, None), &NONE).is_err());
        assert!(plan("https://p.example", &catalog(), &args(None, None, None, None), &NONE).is_err());
        assert!(plan("https://p.example", &catalog(), &args(None, None, None, Some("claude-fable-5-1")), &NONE).is_ok());
        let err = plan("https://p.example", &[], &args(Some("claude-opus-5"), None, None, None), &NONE).unwrap_err();
        assert!(err.to_string().contains("no models on this account"));
        assert!(err.to_string().contains("kano-proxy agent setup claude-code"));
        assert!(err.to_string().contains("https://p.example/providers"));
    }

    #[test]
    fn served_names_and_defaults_follow_the_family() {
        let cat = catalog();
        let t = |s: &[&str]| s.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(served_name(&cat, &ClaudeAliases::from_catalog(&cat), "opus", &t(&["claude-code/claude-opus-5"])).as_deref(), Some("claude-opus-5"));
        assert_eq!(served_name(&cat, &ClaudeAliases::from_catalog(&cat), "opus", &t(&["antigravity/claude-opus-5-high"])).as_deref(), Some("claude-opus-5"));
        assert_eq!(served_name(&cat, &ClaudeAliases::from_catalog(&cat), "fable", &t(&["codex/gpt-5.6-sol"])).as_deref(), Some("claude-fable-5-1"));
        assert_eq!(served_name(&cat, &ClaudeAliases::from_catalog(&cat), "opus", &[]), None);
        // No claude-code account: the first target's own id is what Claude Code sees.
        let other: Vec<CatalogModel> = cat.iter().filter(|m| m.provider != "claude-code").cloned().collect();
        assert_eq!(served_name(&other, &ClaudeAliases::from_catalog(&other), "opus", &t(&["antigravity/claude-opus-5-high"])).as_deref(), Some("claude-opus-5-high"));
        assert_eq!(default_targets(&cat, "opus"), ["claude-code/claude-opus-5"]);
        assert_eq!(default_targets(&other, "opus"), ["antigravity/claude-opus-5-high"]);
        assert!(default_targets(&other, "haiku").is_empty(), "no same-family Claude model");
        assert!(default_targets(&cat.iter().filter(|m| !m.upstream.contains("claude")).cloned().collect::<Vec<_>>(), "opus").is_empty());

        // Newest version wins over catalog order, and any provider's Claude model can name a slot.
        let versions: Vec<CatalogModel> = ["claude-code/claude-opus-5", "opencode-go/claude-opus-5-5", "opencode-go/claude-opus-5-6", "opencode-go/claude-haiku-5-5"]
            .iter()
            .map(|id| {
                let (p, u) = id.split_once('/').unwrap();
                CatalogModel { id: id.to_string(), provider: p.into(), upstream: u.into() }
            })
            .collect();
        assert_eq!(default_targets(&versions, "opus"), ["opencode-go/claude-opus-5-6"]);
        assert!(default_targets(&versions, "fable").is_empty(), "no Fable model");
        assert_eq!(default_targets(&versions, "haiku"), ["opencode-go/claude-haiku-5-5"]);
    }

    #[test]
    fn slot_aliases_use_the_latest_claude_family_ids_even_for_other_providers() {
        let opencode: Vec<CatalogModel> = ["opencode-go/kimi-k3.1-pro", "opencode-go/gemini-4-argon", "opencode-go/deepseek-v4.1-flash", "opencode-go/claude-haiku-5-5"]
            .iter()
            .map(|id| {
                let (p, u) = id.split_once('/').unwrap();
                CatalogModel { id: id.to_string(), provider: p.into(), upstream: u.into() }
            })
            .collect();
        let aliases = ClaudeAliases::from_catalog(&opencode);
        let t = |s: &str| vec![s.to_string()];
        // No Opus/Fable/Sonnet Claude model in the live catalog: the non-Claude target keeps its own name.
        assert_eq!(served_name(&opencode, &aliases, "opus", &t("opencode-go/kimi-k3.1-pro")).as_deref(), Some("kimi-k3.1-pro"));
        assert_eq!(served_name(&opencode, &aliases, "haiku", &t("opencode-go/claude-haiku-5-5")).as_deref(), Some("claude-haiku-5-5"));
        // Claude Code's published catalog supplies the latest ids for every family.
        let mut with_cache = aliases;
        with_cache.absorb_json(&json!({"document":{"surfaces":{"cc":{"model_selector_config":[{"models":[
            {"id":"claude-fable-5-2","runtime":{"family":"fable"}},
            {"id":"claude-opus-5-6","runtime":{"family":"opus"}},
            {"id":"claude-sonnet-5-6","runtime":{"family":"sonnet"}},
            {"id":"claude-haiku-5-5","runtime":{"family":"haiku"}}
        ]}]}}}}));
        assert_eq!(served_name(&opencode, &with_cache, "fable", &t("opencode-go/gemini-4-argon")).as_deref(), Some("claude-fable-5-2"));
        assert_eq!(served_name(&opencode, &with_cache, "opus", &t("opencode-go/kimi-k3.1-pro")).as_deref(), Some("claude-opus-5-6"));
        assert_eq!(served_name(&opencode, &with_cache, "sonnet", &t("opencode-go/deepseek-v4.1-flash")).as_deref(), Some("claude-sonnet-5-6"));
        assert_eq!(served_name(&opencode, &with_cache, "haiku", &t("opencode-go/claude-haiku-5-5")).as_deref(), Some("claude-haiku-5-5"));
    }
}
