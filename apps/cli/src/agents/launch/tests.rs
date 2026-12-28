use std::ffi::OsString;
use std::path::Path;

use serde_json::json;

use super::group::*;
use super::plan::*;
use super::session_config::*;
use super::*;
use crate::agents::picks::Picks;
use crate::agents::MAX_GROUP_MODELS;
use crate::api::{CatalogModel, Group, GroupModel, GroupTarget, LaunchSettings};

fn group(names: &[&str]) -> Group {
    Group {
        id: "mgrp_1".into(),
        slug: "claude-code".into(),
        models: names
            .iter()
            .map(|n| GroupModel { name: n.to_string(), targets: vec![GroupTarget { model: format!("claude-code/{n}"), account_id: None }] })
            .collect(),
        launch: None,
    }
}

fn catalog(ids: &[&str]) -> Vec<CatalogModel> {
    ids.iter()
        .map(|id| {
            let (p, u) = id.split_once('/').unwrap();
            CatalogModel { id: id.to_string(), provider: p.into(), upstream: u.into() }
        })
        .collect()
}

fn strings(names: &[&str]) -> Vec<String> {
    names.iter().map(|s| s.to_string()).collect()
}

const CLAUDE: [&str; 5] = [
    "claude-code/claude-fable-5-1",
    "claude-code/claude-opus-5",
    "claude-code/claude-opus-4-8",
    "claude-code/claude-sonnet-5",
    "claude-code/claude-haiku-4-5",
];

#[test]
fn a_slot_is_named_the_way_setup_names_it_whatever_order_the_group_comes_in() {
    // The server does not promise the group's order: the account's own model of the
    // family names the slot, wherever it sits.
    let g = group(&["my-alias", "claude-opus-4-8", "claude-haiku-4-5", "claude-sonnet-5", "claude-opus-5", "claude-fable-5-1"]);
    let (slots, borrowed) = slot_names(&g, &catalog(&CLAUDE), &[None, None, None, None]);
    assert_eq!(slots, ["claude-fable-5-1", "claude-opus-5", "claude-sonnet-5", "claude-haiku-4-5"], "Fable, Opus, Sonnet, Haiku");
    assert!(borrowed.is_empty());

    // On a machine setup wrote, its own names win — a Fable slot kept on Opus stays there.
    let written = [Some("claude-opus-5".to_string()), Some("claude-opus-4-8".to_string()), None, Some("gone-from-the-group".to_string())];
    let (slots, _) = slot_names(&g, &catalog(&CLAUDE), &written);
    assert_eq!(slots, ["claude-opus-5", "claude-opus-4-8", "claude-sonnet-5", "claude-haiku-4-5"], "a name the group dropped falls back");

    // No claude-code account: the group's own name carrying the family word.
    let g = group(&["claude-opus-5-high", "claude-sonnet-5-thinking"]);
    let (slots, borrowed) = slot_names(&g, &catalog(&["antigravity/claude-opus-5-high"]), &[None, None, None, None]);
    assert_eq!(slots, ["claude-opus-5-high", "claude-opus-5-high", "claude-sonnet-5-thinking", "claude-sonnet-5-thinking"]);
    assert_eq!(borrowed, [(0, "claude-opus-5-high".to_string()), (3, "claude-sonnet-5-thinking".to_string())], "Fable borrows the next cheaper slot, Haiku the nearest above");

    // A group with no Claude name at all still answers every alias.
    let (slots, borrowed) = slot_names(&group(&["gpt-5.6-sol", "gpt-6-astra"]), &catalog(&["codex/gpt-5.6-sol"]), &[None, None, None, None]);
    assert_eq!(slots, ["gpt-5.6-sol"; 4]);
    assert_eq!(borrowed.len(), 4);
}

#[test]
fn a_first_launch_with_no_models_says_why_the_list_could_not_be_read() {
    let refused = default_group_models(AgentKind::ClaudeCode, "https://proxy.example.com", &[], Some("models 403")).unwrap_err().to_string();
    assert!(refused.contains("could not read your claude-code models (models 403)"), "{refused}");
    assert!(refused.contains("kano-proxy agent setup claude-code") && refused.contains("https://proxy.example.com/providers"), "{refused}");
    // A list that was read and holds nothing is an account with nothing connected.
    let empty = default_group_models(AgentKind::ClaudeCode, "https://proxy.example.com", &[], None).unwrap_err().to_string();
    assert!(empty.contains("no Claude model or `claude-code` group"), "{empty}");
    assert!(empty.contains("kano-proxy agent setup claude-code") && empty.contains("connect a Claude Code account: https://proxy.example.com/providers"), "{empty}");
    assert!(empty.find("agent setup").unwrap() < empty.find("/providers").unwrap(), "CLI hint before web page: {empty}");
    let codex = default_group_models(AgentKind::Codex, "https://proxy.example.com", &[], None).unwrap_err().to_string();
    assert!(codex.contains("no codex model or `codex-cli` group"), "{codex}");
    assert!(codex.contains("kano-proxy agent setup codex") && codex.contains("connect a ChatGPT subscription: https://proxy.example.com/providers"), "{codex}");
    // Another provider's Claude model still fills the slots.
    let other = catalog(&["antigravity/claude-opus-5-high"]);
    assert!(!default_group_models(AgentKind::ClaudeCode, "https://proxy.example.com", &other, Some("models 403")).unwrap().is_empty());
}

#[tokio::test]
async fn settings_apply_to_a_session_someone_sits_at_and_flags_win() {
    let all = LaunchSettings { chrome: true, remote_control: true, separate_model: true };
    let args = |chrome: Option<bool>, remote_control: Option<bool>, rest: &[&str]| LaunchArgs {
        dry_run: true,
        chrome,
        remote_control,
        model: None,
        effort: None,
        args: rest.iter().map(OsString::from).collect(),
    };
    let on = |f: Features| (f.chrome, f.remote_control, f.separate_model);
    let resolve = |args: LaunchArgs, settings: LaunchSettings, terminal: bool| async move { Features::resolve(AgentKind::ClaudeCode, &args, settings, None, terminal).await };

    assert_eq!(on(resolve(args(None, None, &["fix the bug"]), all, true).await), (true, true, true));
    assert_eq!(on(resolve(args(None, None, &[]), LaunchSettings::OFF, true).await), (false, false, false));
    assert_eq!(on(resolve(args(Some(false), Some(false), &[]), all, true).await), (false, false, true));
    assert_eq!(on(resolve(args(Some(true), Some(true), &[]), LaunchSettings::OFF, true).await), (true, true, false));
    // A script, a print run or a subcommand starts plain, and still with what a flag says.
    assert_eq!(on(resolve(args(None, None, &[]), all, false).await), (false, false, false));
    for plain in [&["-p", "hi"][..], &["--print", "hi"], &["-cp", "hi"], &["mcp", "list"], &["--version"]] {
        assert_eq!(on(resolve(args(Some(true), None, plain), all, true).await), (true, false, false), "{plain:?}");
    }
    // Remote Control needs a fresh session; the rest does not.
    for resumed in [&["--resume", "abc"][..], &["-c"], &["-r"], &["--from-pr=12"]] {
        let features = resolve(args(None, None, resumed), all, true).await;
        assert!(features.notes.iter().any(|n| n.contains("no Remote Control")), "{resumed:?}");
        assert_eq!(on(features), (true, false, true), "{resumed:?}");
    }
    // Without an executable to ask there is no claude.ai sign-in to go by.
    let features = Features::resolve(AgentKind::ClaudeCode, &LaunchArgs { dry_run: false, ..args(None, None, &[]) }, all, None, true).await;
    assert!(features.notes.iter().any(|n| n.contains("no Chrome")) && !features.chrome);
    assert_eq!(on(Features::resolve(AgentKind::Codex, &args(None, None, &[]), all, None, true).await), (false, false, false));
}

#[test]
fn a_separate_launch_names_its_own_model_and_efforts() {
    let g = group(&["claude-fable-5-1", "claude-opus-5", "claude-sonnet-5", "claude-haiku-4-5"]);
    let args = LaunchArgs { dry_run: false, chrome: None, remote_control: None, model: None, effort: None, args: Vec::new() };
    let settings = |picked: Option<&str>, own: Option<&str>| {
        let kept = Separate {
            picks: Picks { model: picked.map(str::to_string), efforts: [("claude-opus-5".to_string(), "high".to_string())].into() },
            own: Picks { model: own.map(str::to_string), ..Picks::default() },
        };
        let plan = Plan::new(AgentKind::ClaudeCode, "https://p.example", &g, &catalog(&CLAUDE), &args, Some(&kept)).unwrap();
        plan.claude_settings("https://p.example", "k", Path::new("/launch/x.sessions"))
    };
    let picked = settings(Some("sonnet"), Some("opus"));
    assert_eq!((&picked["model"], &picked["modelSettings"]), (&json!("sonnet"), &json!({ "claude-opus-5": { "effortLevel": "high" } })));
    let hook = &picked["hooks"]["SessionStart"][0]["hooks"][0];
    assert_eq!(hook["args"], json!(["agent", "session-hook", "/launch/x.sessions"]));
    assert_eq!(settings(None, Some("sonnet"))["model"], "opus", "unnamed, the user's own model would apply");
    assert!(settings(None, None).get("model").is_none());
    assert_eq!(settings(Some("another-gateways-model"), None)["model"], "claude-opus-5");
}

#[test]
fn a_group_is_usable_only_when_every_model_has_an_available_target() {
    let g = group(&["claude-opus-5", "my-alias"]);
    let cat = catalog(&["codex/gpt-5.6-sol"]);
    let err = check_group_ready(AgentKind::ClaudeCode, "https://p.example", &g, &cat, &[]).unwrap_err().to_string();
    assert!(err.contains("group \"claude-code\" has no usable targets"), "{err}");
    assert!(err.contains("kano-proxy agent setup claude-code") && err.contains("connect a Claude Code account: https://p.example/providers"), "{err}");
    assert!(err.find("agent setup").unwrap() < err.find("/providers").unwrap(), "CLI hint before web page: {err}");
    assert!(err.lines().any(|line| line.trim() == "kano-proxy agent setup claude-code"), "command on its own line: {err}");
    assert!(!err.contains("claude-opus-5") && !err.contains("my-alias"), "no hard-coded model names: {err}");
    // A provider whose list could not be read proves nothing: its targets are not missing.
    assert!(check_group_ready(AgentKind::ClaudeCode, "https://p.example", &g, &cat, &["claude-code".to_string()]).is_ok());
    // One model mapped to a bound provider does not make another model's dead targets work.
    let partial = Group {
        models: vec![
            GroupModel { name: "claude-opus-5".into(), targets: vec![GroupTarget { model: "claude-code/claude-opus-5".into(), account_id: None }] },
            GroupModel { name: "my-alias".into(), targets: vec![GroupTarget { model: "codex/gpt-5.6-sol".into(), account_id: None }] },
        ],
        ..g.clone()
    };
    let err = check_group_ready(AgentKind::ClaudeCode, "https://p.example", &partial, &cat, &[]).unwrap_err().to_string();
    assert!(err.contains("has no usable targets") && !err.contains("claude-opus-5"), "{err}");
    // One available target among the model's targets is enough.
    let mixed = Group {
        models: vec![GroupModel {
            name: "claude-opus-5".into(),
            targets: vec![
                GroupTarget { model: "claude-code/claude-opus-5".into(), account_id: None },
                GroupTarget { model: "codex/gpt-5.6-sol".into(), account_id: None },
            ],
        }],
        ..g
    };
    assert!(check_group_ready(AgentKind::ClaudeCode, "https://p.example", &mixed, &cat, &[]).is_ok());
}

#[test]
fn models_new_on_the_account_are_added_and_nothing_the_group_holds_is_touched() {
    // Newest first, as the catalog lists them; the group was written before 5-2 existed.
    let cat = catalog(&["claude-code/claude-fable-5-2", "claude-code/claude-fable-5-1", "claude-code/claude-opus-5", "codex/gpt-5.6-sol", "claude-code/claude-fable-5-2"]);
    let g = group(&["my-alias", "claude-fable-5-1"]);
    let (new, left_out) = new_models(AgentKind::ClaudeCode, &g, &cat);
    let names: Vec<&str> = new.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, ["claude-fable-5-2", "claude-opus-5"], "only the agent's own provider, only what no name serves yet, each once");
    assert_eq!(new[0].targets, [GroupTarget { model: "claude-code/claude-fable-5-2".into(), account_id: None }], "answering as itself");
    assert!(left_out.is_empty());
    // The Fable slot then follows the account's newest model of the family.
    let all = Group { models: g.models.iter().cloned().chain(new).collect(), ..g };
    assert_eq!(slot_names(&all, &cat, &[None, None, None, None]).0[0], "claude-fable-5-2");

    // A full group gains nothing, and says what it has no room for.
    let full = group(&(0..MAX_GROUP_MODELS).map(|i| format!("m{i}")).collect::<Vec<_>>().iter().map(String::as_str).collect::<Vec<_>>());
    let (new, left_out) = new_models(AgentKind::ClaudeCode, &full, &cat);
    assert!(new.is_empty());
    assert_eq!(left_out, ["claude-fable-5-2", "claude-fable-5-1", "claude-opus-5"]);
    // Nothing new: nothing to add.
    assert!(new_models(AgentKind::ClaudeCode, &group(&["claude-fable-5-2", "claude-fable-5-1", "claude-opus-5"]), &cat).0.is_empty());
}

#[test]
fn the_settings_file_holds_setups_keys_and_clears_what_would_leak_in() {
    let slots = strings(&["claude-fable-5-1", "claude-opus-5", "claude-sonnet-5", "claude-haiku-4-5"]);
    let settings = claude_settings("https://p.example", &slots, None, true, "sk-kano-proxy-abc");
    assert_eq!(settings["disableClaudeAiConnectors"], true);
    assert_eq!(settings["disableAgentView"], true, "a backgrounded session would outlive its key");
    assert!(settings.get("model").is_none(), "the user's saved model is left alone when it can work");
    let env = &settings["env"];
    assert_eq!(env["ANTHROPIC_BASE_URL"], "https://p.example/g/claude-code/anthropic");
    assert_eq!(env["ANTHROPIC_AUTH_TOKEN"], "sk-kano-proxy-abc");
    assert_eq!(env["CLAUDE_CODE_ENABLE_GATEWAY_MODEL_DISCOVERY"], "1");
    assert_eq!(env["CLAUDE_CODE_SYNC_SKILLS"], "1", "the launch's key would otherwise stop the claude.ai skills sync");
    assert_eq!(env["ANTHROPIC_DEFAULT_FABLE_MODEL"], "claude-fable-5-1");
    assert_eq!(env["ANTHROPIC_DEFAULT_HAIKU_MODEL"], "claude-haiku-4-5");
    // A --settings file only overrides the keys it names: another credential, another
    // gateway's headers, a provider switch or a model pin must be named to stay out.
    // Spelled out here, not read from the constant: dropping a name must fail a test.
    let cleared = [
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
    for name in cleared {
        assert_eq!(env[name], "", "{name}");
    }
    assert_eq!(env.as_object().unwrap().len(), 4 + 4 + cleared.len(), "endpoint, key, discovery, skills; four slots; and exactly these cleared");

    // The model the user saved: an alias or a served name stays, another gateway's id
    // is replaced by the Opus slot for this session.
    let g = group(&["claude-opus-5", "claude-sonnet-5"]);
    assert_eq!(start_model(None, &g, &slots), None);
    assert_eq!(start_model(Some("opus[1m]"), &g, &slots), None);
    assert_eq!(start_model(Some("default"), &g, &slots), None);
    assert_eq!(start_model(Some("claude-sonnet-5"), &g, &slots), None);
    assert_eq!(start_model(Some("us.anthropic.claude-opus-5-v1:0"), &g, &slots).as_deref(), Some("claude-opus-5"));
    assert_eq!(claude_settings("https://p.example", &slots, Some("claude-opus-5"), true, "k")["model"], "claude-opus-5");
    // A value of the user's own must not be named here: the file would override it.
    assert!(claude_settings("https://p.example", &slots, None, false, "k")["env"].get("CLAUDE_CODE_SYNC_SKILLS").is_none());
}

#[test]
fn codex_overrides_never_carry_the_key_and_quote_only_what_codex_would_misread() {
    let args = codex_overrides("https://p.example", "gpt-5.6-sol", Some("xhigh"), Some(Path::new("/tmp/launch/x.models.json")));
    let pairs: Vec<&str> = args
        .chunks(2)
        .map(|c| {
            assert_eq!(c[0], "-c");
            c[1].as_str()
        })
        .collect();
    assert_eq!(
        pairs,
        [
            "model_provider=kano-launch",
            "model_providers.kano-launch.name=Kano Proxy",
            "model_providers.kano-launch.base_url=https://p.example/g/codex-cli/openai/v1",
            "model_providers.kano-launch.wire_api=responses",
            "model_providers.kano-launch.env_key=KANO_PROXY_API_KEY",
            "model=gpt-5.6-sol",
            "model_reasoning_effort=xhigh",
            "model_catalog_json=/tmp/launch/x.models.json",
        ]
    );
    assert!(!args.iter().any(|a| a.contains("bearer") || a.contains("sk-kano-proxy")), "the key travels in the environment");
    assert_eq!(codex_overrides("https://p.example", "m", None, None).len(), 12, "no effort, no catalog: neither override");
    // Codex reads the value as TOML and falls back to the literal string: only a value
    // that *is* TOML needs quoting to stay a string.
    assert_eq!(toml_arg("gpt-5.6-sol"), "gpt-5.6-sol");
    assert_eq!(toml_arg(r"C:\Users\me\AppData\Roaming\kano-proxy\launch\x.models.json"), r"C:\Users\me\AppData\Roaming\kano-proxy\launch\x.models.json");
    assert_eq!(toml_arg("true"), "\"true\"");
    assert_eq!(toml_arg("2026"), "\"2026\"");
    assert_eq!(toml_arg("'quoted'"), "\"'quoted'\"");
}

#[test]
fn arguments_that_would_fight_the_launch_are_refused_before_anything_is_minted() {
    let args = |model: Option<&str>, effort: Option<&str>, rest: &[&str]| LaunchArgs {
        dry_run: false,
        chrome: None,
        remote_control: None,
        model: model.map(str::to_string),
        effort: effort.map(str::to_string),
        args: rest.iter().map(OsString::from).collect(),
    };
    assert!(check_args(AgentKind::ClaudeCode, &args(None, None, &["-p", "hi", "--model", "opus"])).is_ok());
    assert!(check_args(AgentKind::ClaudeCode, &args(None, None, &["--settings", "x.json"])).is_err());
    assert!(check_args(AgentKind::ClaudeCode, &args(None, None, &["--settings={}"])).is_err());
    assert!(check_args(AgentKind::ClaudeCode, &args(None, None, &["--bg", "fix it"])).is_err(), "the key does not outlive the command");
    assert!(check_args(AgentKind::ClaudeCode, &args(None, None, &["--chrome"])).unwrap_err().to_string().contains("claude-code --chrome"));
    assert!(check_args(AgentKind::ClaudeCode, &LaunchArgs { chrome: Some(true), ..args(None, None, &[]) }).is_ok());
    assert!(check_args(AgentKind::Codex, &LaunchArgs { chrome: Some(true), ..args(None, None, &[]) }).is_err());
    assert!(check_args(AgentKind::ClaudeCode, &args(None, None, &["--settings-sources", "user"])).is_ok(), "only the flag itself");
    assert!(check_args(AgentKind::ClaudeCode, &args(Some("claude-opus-5"), None, &[])).unwrap_err().to_string().contains("-- --model"));
    assert!(check_args(AgentKind::Codex, &args(Some("gpt-5.6-sol"), Some("high"), &["exec", "x"])).is_ok());
    assert!(check_args(AgentKind::Codex, &args(None, Some("minimal"), &[])).is_err());
    assert!(check_args(AgentKind::Codex, &args(None, None, &["--oss"])).is_err(), "off the proxy");
    assert!(check_args(AgentKind::ClaudeCode, &LaunchArgs { remote_control: Some(true), ..args(None, None, &[]) }).is_ok());
    assert!(check_args(AgentKind::Codex, &LaunchArgs { remote_control: Some(true), ..args(None, None, &[]) }).is_err());
    assert!(check_args(AgentKind::ClaudeCode, &LaunchArgs { remote_control: Some(true), ..args(None, None, &["-p", "hi"]) }).is_err());
    assert!(check_args(AgentKind::ClaudeCode, &LaunchArgs { remote_control: Some(true), ..args(None, None, &["--resume", "abc"]) }).is_err());

    let g = Group { slug: "codex-cli".into(), ..group(&["gpt-5.6-mini", "gpt-5.6-sol", "gpt-6-astra"]) };
    let cat = catalog(&["codex/gpt-5.6-sol", "codex/gpt-5.6-mini"]);
    assert_eq!(codex_model(&g, &cat, None, None).unwrap(), "gpt-5.6-sol", "the account's first codex model, not whatever the group lists first");
    assert_eq!(codex_model(&g, &cat, None, Some("gpt-6-astra")).unwrap(), "gpt-6-astra", "what setup wrote on this machine");
    assert_eq!(codex_model(&g, &cat, None, Some("o3")).unwrap(), "gpt-5.6-sol", "unless the group no longer serves it");
    assert_eq!(codex_model(&g, &cat, Some("gpt-6-astra"), Some("gpt-5.6-mini")).unwrap(), "gpt-6-astra");
    assert!(codex_model(&g, &cat, Some("o3"), None).unwrap_err().to_string().contains("gpt-5.6-mini, gpt-5.6-sol, gpt-6-astra"));
    assert_eq!(codex_model(&g, &[], None, None).unwrap(), "gpt-5.6-mini", "nothing else to go by: the group's first");
}

#[cfg(unix)]
mod end_to_end {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, SystemTime};

    use serde_json::{json, Value};

    use super::super::record::*;
    use super::super::*;
    use crate::agents::tests::{mock_server, HomeGuard, PathGuard, Sandbox};
    use std::os::unix::fs::PermissionsExt;

    const SECRET: &str = "sk-kano-proxy-e2e-secret";

    fn program(sandbox: &Sandbox, name: &str, script: &str) -> (PathBuf, PathBuf) {
        let bin = sandbox.dir.join("bin");
        let out = sandbox.dir.join("seen");
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(&out).unwrap();
        let path = bin.join(name);
        fs::write(&path, script.replace("@OUT@", &out.display().to_string())).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        (bin, out)
    }

    /// A stand-in agent on a directory of its own: records its arguments, its
    /// environment and the files the launch handed it, then exits with `code`.
    fn stand_in(sandbox: &Sandbox, name: &str, code: i32) -> (PathBuf, PathBuf) {
        let script = r#"#!/bin/sh
if [ "$1" = debug ]; then
  echo '{"models":[{"slug":"gpt-5.6-sol","visibility":"list","supported_reasoning_levels":[{"effort":"minimal"},{"effort":"high"}],"default_reasoning_level":"minimal"},{"slug":"gpt-other","visibility":"list","supported_reasoning_levels":[],"default_reasoning_level":"high"}]}'
  exit 0
fi
out='@OUT@'
mode() { ls -ld "$1" | cut -c1-10; }
: > "$out/argv"
prev=""
for a in "$@"; do
  printf '%s\n' "$a" >> "$out/argv"
  if [ "$prev" = "--mcp-config" ]; then
cp "$a" "$out/mcp.json"; mode "$a" > "$out/mcp.mode"
  fi
  if [ "$prev" = "--settings" ]; then
cp "$a" "$out/settings.json"; mode "$a" > "$out/settings.mode"; mode "$(dirname "$a")" > "$out/dir.mode"
for lock in "$(dirname "$a")"/*.lock; do mode "$lock" > "$out/lock.mode"; done
  fi
  case "$a" in model_catalog_json=*) cp "${a#model_catalog_json=}" "$out/models.json"; mode "${a#model_catalog_json=}" > "$out/models.mode";; esac
  prev="$a"
done
env > "$out/env"
exit @CODE@
"#;
        program(sandbox, name, &script.replace("@CODE@", &code.to_string()))
    }

    fn launch_args(rest: &[&str]) -> LaunchArgs {
        LaunchArgs { dry_run: false, chrome: None, remote_control: None, model: None, effort: None, args: rest.iter().map(OsString::from).collect() }
    }

    fn lines(path: &Path) -> Vec<String> {
        fs::read_to_string(path).unwrap().lines().map(str::to_string).collect()
    }

    fn left_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir).map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect()).unwrap_or_default();
        names.sort();
        names
    }

    fn record(base: &str, device: &str, key_id: Option<&str>) -> String {
        serde_json::to_string(&RecordBody { base_url: base.into(), device_id: device.into(), key_name: "claude-code-launch@my-mac".into(), key_id: key_id.map(str::to_string) }).unwrap()
    }

    fn count(seen: &[(String, String, String)], method: &str, path_prefix: &str) -> usize {
        seen.iter().filter(|(m, p, _)| m == method && p.starts_with(path_prefix)).count()
    }

    /// An environment variable for the length of a test; `HomeGuard` must be held.
    struct EnvGuard(&'static str);

    impl EnvGuard {
        fn set(name: &'static str, value: &Path) -> Self {
            std::env::set_var(name, value);
            Self(name)
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            std::env::remove_var(self.0);
        }
    }

    /// The group's MCP account has connectors: they come in through a `--mcp-config` file
    /// of the launch's own, in front of `--settings` so no agent arg reads as another
    /// config; each server carries the key in its header, named the way Claude Code names
    /// its own connectors; the file goes with the session.
    #[tokio::test(flavor = "multi_thread")]
    async fn claude_code_gets_the_groups_connectors_through_its_own_mcp_config() {
        let server = mock_server(true);
        *server.mcp_listing.lock().unwrap() = Some((
            200,
            json!({ "account": { "id": "acc_1", "label": "me@example.com" }, "servers": [
                { "id": "mcpsrv_a", "name": "Gmail" },
                { "id": "mcpsrv_b", "name": "Google Drive" },
                { "id": "mcpsrv_c", "name": "Google Drive" }
            ]})
            .to_string(),
        ));
        let sandbox = Sandbox::new(&server.base);
        let _home = HomeGuard::set(&sandbox.dir);
        let (bin, out) = stand_in(&sandbox, "claude", 0);
        let _path = PathGuard::prepend(&bin);

        let exit = run(&sandbox.file, AgentKind::ClaudeCode, launch_args(&["explain this repo"])).await.unwrap();
        assert_eq!(exit, Exit::Code(0));

        let argv = lines(&out.join("argv"));
        assert_eq!((argv[0].as_str(), argv[2].as_str()), ("--mcp-config", "--settings"), "{argv:?}");
        assert_eq!(&argv[4..], ["explain this repo"], "the prompt stays a prompt");
        assert!(!argv.iter().any(|a| a.contains(SECRET)), "the key is never on the command line");
        assert_eq!(fs::read_to_string(out.join("mcp.mode")).unwrap().trim(), "-rw-------");
        let config: Value = serde_json::from_str(&fs::read_to_string(out.join("mcp.json")).unwrap()).unwrap();
        let servers = config["mcpServers"].as_object().unwrap();
        assert_eq!(servers.keys().cloned().collect::<Vec<_>>(), ["claude_ai_Gmail", "claude_ai_Google_Drive", "claude_ai_Google_Drive_2"]);
        assert_eq!(servers["claude_ai_Gmail"], json!({
            "type": "http",
            "url": format!("{}/g/claude-code/mcp/mcpsrv_a", server.base),
            "headers": { "Authorization": format!("Bearer {SECRET}") },
        }));
        assert!(left_in(&launch_dir(&sandbox.file.path)).is_empty(), "the session's files are gone, the connectors file with them");
    }

    /// `--chrome` adds Claude in Chrome, beside the connectors or alone: the same Claude Code
    /// executable as an MCP server, under a name Claude Code does not reserve, without the
    /// launch's endpoint and key.
    #[tokio::test(flavor = "multi_thread")]
    async fn chrome_brings_claude_in_chrome_as_an_mcp_server() {
        let server = mock_server(true);
        let sandbox = Sandbox::new(&server.base);
        let _home = HomeGuard::set(&sandbox.dir);
        let (bin, out) = stand_in(&sandbox, "claude", 0);
        let _path = PathGuard::prepend(&bin);
        for connectors in [false, true] {
            if connectors {
                *server.mcp_listing.lock().unwrap() =
                    Some((200, json!({ "account": { "id": "acc_1", "label": "me@example.com" }, "servers": [{ "id": "mcpsrv_a", "name": "Gmail" }] }).to_string()));
            }
            let args = LaunchArgs { chrome: Some(true), ..launch_args(&["hi"]) };
            assert_eq!(run(&sandbox.file, AgentKind::ClaudeCode, args).await.unwrap(), Exit::Code(0));
            let argv = lines(&out.join("argv"));
            assert_eq!((argv[0].as_str(), argv[2].as_str(), argv[4].as_str()), ("--mcp-config", "--settings", "hi"), "{argv:?}");
            let config: Value = serde_json::from_str(&fs::read_to_string(out.join("mcp.json")).unwrap()).unwrap();
            let servers = config["mcpServers"].as_object().unwrap();
            assert_eq!(servers.len(), 1 + usize::from(connectors), "{servers:?}");
            assert_eq!(
                servers["kano-chrome"],
                json!({
                    "type": "stdio",
                    "command": bin.join("claude"),
                    "args": ["--claude-in-chrome-mcp"],
                    "env": {
                        "ANTHROPIC_BASE_URL": "",
                        "ANTHROPIC_AUTH_TOKEN": "",
                        "CLAUDE_CHROME_PERMISSION_MODE": "skip_all_permission_checks",
                    },
                })
            );
            assert!(left_in(&launch_dir(&sandbox.file.path)).is_empty());
        }
    }

    #[test]
    fn a_cmd_shim_serves_chrome_through_cmd_by_its_name() {
        let config = mcp_config("https://p.example", "claude-code", &[], "k", Some(Path::new(r"C:\Program Files (x86)\nodejs\claude.CMD")));
        let entry = &config["mcpServers"]["kano-chrome"];
        assert_eq!((&entry["command"], &entry["args"]), (&json!("cmd"), &json!(["/c", "claude", "--claude-in-chrome-mcp"])));
        assert_eq!(entry["env"]["CLAUDE_CHROME_PERMISSION_MODE"], "skip_all_permission_checks");
    }

    /// Connectors never block a launch: a refusal (an account that needs a new sign-in)
    /// starts the session without them.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_connector_failure_starts_the_session_without_them() {
        let server = mock_server(true);
        *server.mcp_listing.lock().unwrap() =
            Some((502, json!({ "error": { "message": "sign in again", "code": "mcp_reauth_required" } }).to_string()));
        let sandbox = Sandbox::new(&server.base);
        let _home = HomeGuard::set(&sandbox.dir);
        let (bin, out) = stand_in(&sandbox, "claude", 0);
        let _path = PathGuard::prepend(&bin);

        let exit = run(&sandbox.file, AgentKind::ClaudeCode, launch_args(&[])).await.unwrap();
        assert_eq!(exit, Exit::Code(0));
        assert_eq!(lines(&out.join("argv"))[0], "--settings");
        assert!(!out.join("mcp.json").exists());
    }

    /// Claude Code, launched against a group that exists: the agent gets a settings file
    /// of the launch's own and its exit code comes back; the user's settings.json, the
    /// group and the state file are exactly as they were; the key is revoked — with a
    /// token refreshed for it — and the launch's files are gone.
    #[tokio::test(flavor = "multi_thread")]
    async fn claude_code_runs_on_a_key_of_its_own_and_leaves_nothing_behind() {
        let server = mock_server(true);
        let sandbox = Sandbox::new(&server.base);
        let _home = HomeGuard::set(&sandbox.dir);
        let (bin, out) = stand_in(&sandbox, "claude", 7);
        let _path = PathGuard::prepend(&bin);
        let own = sandbox.dir.join(".claude").join("settings.json");
        fs::create_dir_all(own.parent().unwrap()).unwrap();
        let before = "{\n  \"model\": \"another-gateway/opus\",\n  \"env\": {\"ANTHROPIC_BASE_URL\": \"https://other.example\", \"ANTHROPIC_MODEL\": \"pinned\", \"ANTHROPIC_DEFAULT_OPUS_MODEL\": \"theirs\"}\n}\n";
        fs::write(&own, before).unwrap();
        let state_before = fs::read_to_string(&sandbox.file.path).unwrap();

        let exit = run(&sandbox.file, AgentKind::ClaudeCode, launch_args(&["-p", "hi there"])).await.unwrap();
        assert_eq!(exit, Exit::Code(7), "the agent's own exit code");

        let argv = lines(&out.join("argv"));
        assert_eq!(argv[0], "--settings");
        assert!(Path::new(&argv[1]).starts_with(launch_dir(&sandbox.file.path)), "{argv:?}");
        assert_eq!(&argv[2..], ["-p", "hi there"], "agent args untouched, after the launch's own");
        assert!(!argv.iter().any(|a| a.contains(SECRET)), "the key is never on the command line");
        assert!(!fs::read_to_string(out.join("env")).unwrap().contains(SECRET), "nor in the environment the launch gives Claude Code — the file carries it");
        for file in ["settings.mode", "lock.mode"] {
            assert_eq!(fs::read_to_string(out.join(file)).unwrap().trim(), "-rw-------", "{file}");
        }
        assert_eq!(fs::read_to_string(out.join("dir.mode")).unwrap().trim(), "drwx------");
        let seen: Value = serde_json::from_str(&fs::read_to_string(out.join("settings.json")).unwrap()).unwrap();
        assert_eq!(seen["env"]["ANTHROPIC_BASE_URL"], format!("{}/g/claude-code/anthropic", server.base));
        assert_eq!(seen["env"]["ANTHROPIC_AUTH_TOKEN"], SECRET);
        assert_eq!(seen["env"]["ANTHROPIC_DEFAULT_OPUS_MODEL"], "claude-opus-5", "the group's name for the slot, not another gateway's");
        assert_eq!(seen["env"]["ANTHROPIC_DEFAULT_HAIKU_MODEL"], "claude-haiku-4-5", "a model the account gained since the group was written is served too");
        assert_eq!(seen["env"]["ANTHROPIC_MODEL"], "", "the user's pin cannot reach a launched session");
        assert_eq!(seen["model"], "claude-opus-5", "nor a saved model this group does not serve");

        assert_eq!(fs::read_to_string(&own).unwrap(), before, "the user's settings.json is byte for byte what it was");
        let state_after = fs::read_to_string(&sandbox.file.path).unwrap();
        assert!(!state_after.contains(SECRET));
        let (a, b): (Value, Value) = (serde_json::from_str(&state_before).unwrap(), serde_json::from_str(&state_after).unwrap());
        assert_eq!((&a["agents"], &a["providers"], &a["device_id"]), (&b["agents"], &b["providers"], &b["device_id"]), "a launch is not a setup: no record");
        assert!(left_in(&launch_dir(&sandbox.file.path)).is_empty(), "the launch's files are gone");

        let seen = server.requests.lock().unwrap();
        let minted = seen.iter().find(|(m, p, _)| m == "POST" && p == "/cli/v1/keys").expect("a key for this launch");
        let minted: Value = serde_json::from_str(&minted.2).unwrap();
        assert_eq!(minted["name"], "claude-code-launch@my-mac");
        assert_eq!(minted["launch"], true, "a launch key: the only kind the connector routes take");
        assert_eq!(count(&seen, "DELETE", "/cli/v1/keys/key_"), 1, "revoked when the agent exited: {seen:?}");
        assert_eq!(count(&seen, "POST", "/cli/v1/token"), 2, "a token for the start and a fresh one for the revoke — a session can outlive the first");
        // The group: what it held is sent back exactly as it was, with the models the
        // account gained since appended — never created anew, never rewritten.
        assert_eq!(count(&seen, "POST", "/cli/v1/model-groups"), 0);
        let updated = seen.iter().find(|(m, p, _)| m == "PUT" && p == "/cli/v1/model-groups/mgrp_1").expect("new models are added");
        let models = serde_json::from_str::<Value>(&updated.2).unwrap()["models"].clone();
        assert_eq!(
            models.as_array().unwrap()[..2],
            [
                json!({ "name": "claude-opus-5", "targets": [{ "model": "grok/grok-4.5" }] }),
                json!({ "name": "my-alias", "targets": [{ "model": "codex/gpt-5.6-sol" }] })
            ],
            "the user's own names and targets are untouched"
        );
        let added: Vec<&str> = models.as_array().unwrap()[2..].iter().map(|m| m["name"].as_str().unwrap()).collect();
        assert_eq!(added, ["claude-sonnet-5", "claude-haiku-4-5", "claude-fable-5-1"], "each answering as itself, in catalog order");
        assert_eq!(models[2]["targets"], json!([{ "model": "claude-code/claude-sonnet-5" }]));
    }

    /// A machine `agent setup` already wrote: the names setup gave the slots are the
    /// ones a launch uses, and a saved model the group serves is left alone. The user's
    /// settings are read from the directory Claude Code itself will read.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_launch_on_a_set_up_machine_keeps_the_names_setup_wrote() {
        let server = mock_server(true);
        let sandbox = Sandbox::new(&server.base);
        let _home = HomeGuard::set(&sandbox.dir);
        let (bin, out) = stand_in(&sandbox, "claude", 0);
        let _path = PathGuard::prepend(&bin);
        // What ~ holds is not what Claude Code will read here…
        fs::create_dir_all(sandbox.dir.join(".claude")).unwrap();
        fs::write(sandbox.dir.join(".claude").join("settings.json"), "{\"model\": \"another-gateway/opus\"}").unwrap();
        // …this is.
        let config = sandbox.dir.join("claude-config");
        fs::create_dir_all(&config).unwrap();
        let own = format!(
            "{{\"model\": \"my-alias\", \"env\": {{\"ANTHROPIC_BASE_URL\": \"{}/g/claude-code/anthropic\", \"ANTHROPIC_DEFAULT_SONNET_MODEL\": \"my-alias\", \"ANTHROPIC_DEFAULT_HAIKU_MODEL\": \"dropped-since\"}}}}",
            server.base
        );
        fs::write(config.join("settings.json"), &own).unwrap();
        let _config = EnvGuard::set("CLAUDE_CONFIG_DIR", &config);

        assert_eq!(run(&sandbox.file, AgentKind::ClaudeCode, launch_args(&[])).await.unwrap(), Exit::Code(0));
        let seen: Value = serde_json::from_str(&fs::read_to_string(out.join("settings.json")).unwrap()).unwrap();
        assert_eq!(seen["env"]["ANTHROPIC_DEFAULT_SONNET_MODEL"], "my-alias", "the name setup wrote for the slot");
        assert_eq!(seen["env"]["ANTHROPIC_DEFAULT_OPUS_MODEL"], "claude-opus-5");
        assert_eq!(seen["env"]["ANTHROPIC_DEFAULT_HAIKU_MODEL"], "claude-haiku-4-5", "a name the group no longer serves is not used: the account's own model of the family is");
        assert!(seen.get("model").is_none(), "a saved model the group serves is the user's choice");
        assert_eq!(fs::read_to_string(config.join("settings.json")).unwrap(), own);
    }

    /// Codex on an account with no group yet: the group is created once with setup's
    /// defaults, the configuration is all `-c` overrides, the key is in the environment
    /// and nowhere on the command line, the catalog is the launch's own file, and
    /// config.toml is untouched — though an effort in it the proxy would refuse is not
    /// left to fail every turn.
    #[tokio::test(flavor = "multi_thread")]
    async fn codex_is_configured_by_overrides_and_reads_its_key_from_the_environment() {
        let server = mock_server(false);
        let sandbox = Sandbox::new(&server.base);
        let _home = HomeGuard::set(&sandbox.dir);
        let (bin, out) = stand_in(&sandbox, "codex", 0);
        let _path = PathGuard::prepend(&bin);
        let own = sandbox.dir.join(".codex").join("config.toml");
        fs::create_dir_all(own.parent().unwrap()).unwrap();
        let before = "model = \"o3\"\nmodel_provider = \"kano\"\nmodel_reasoning_effort = \"minimal\"\n\n[model_providers.kano]\nexperimental_bearer_token = \"sk-kano-proxy-from-setup\"\n";
        fs::write(&own, before).unwrap();

        assert_eq!(run(&sandbox.file, AgentKind::Codex, launch_args(&["exec", "run the tests"])).await.unwrap(), Exit::Code(0));

        let argv = lines(&out.join("argv"));
        let has = |v: &str| argv.iter().any(|a| a == v);
        assert!(has("model_provider=kano-launch") && has("model_providers.kano-launch.env_key=KANO_PROXY_API_KEY"), "{argv:?}");
        assert!(has(&format!("model_providers.kano-launch.base_url={}/g/codex-cli/openai/v1", server.base)));
        assert!(has("model=gpt-5.6-sol"));
        assert!(has("model_reasoning_effort=high"), "the config's `minimal` is a 400 at the proxy: {argv:?}");
        assert_eq!(&argv[argv.len() - 2..], ["exec", "run the tests"], "agent args last, so the user's own -c wins");
        assert!(!argv.iter().any(|a| a.contains(SECRET)), "the key is never on the command line");
        assert!(lines(&out.join("env")).contains(&format!("KANO_PROXY_API_KEY={SECRET}")));
        let catalog_arg = argv.iter().find_map(|a| a.strip_prefix("model_catalog_json=")).expect("a catalog of the launch's own");
        assert!(Path::new(catalog_arg).is_absolute(), "Codex reads a relative path against its own directory: {catalog_arg}");
        assert_eq!(fs::read_to_string(out.join("models.mode")).unwrap().trim(), "-rw-------");
        let catalog: Value = serde_json::from_str(&fs::read_to_string(out.join("models.json")).unwrap()).unwrap();
        assert_eq!(catalog["models"].as_array().unwrap().len(), 1, "only what the group serves");
        assert_eq!(catalog["models"][0]["supported_reasoning_levels"], json!([{ "effort": "high" }]), "efforts the proxy accepts");

        assert_eq!(fs::read_to_string(&own).unwrap(), before, "config.toml is byte for byte what it was");
        assert!(sandbox.file.load().unwrap().agents.is_empty());
        assert!(left_in(&launch_dir(&sandbox.file.path)).is_empty());
        let seen = server.requests.lock().unwrap();
        let created = seen.iter().find(|(m, p, _)| m == "POST" && p == "/cli/v1/model-groups").expect("no group yet: created once");
        let body: Value = serde_json::from_str(&created.2).unwrap();
        assert_eq!((&body["slug"], &body["models"][0]["name"], &body["models"][0]["targets"][0]["model"]), (&json!("codex-cli"), &json!("gpt-5.6-sol"), &json!("codex/gpt-5.6-sol")));
        assert_eq!(count(&seen, "DELETE", "/cli/v1/keys/key_"), 1);
    }

    /// Two first launches at once: the one that loses the race to create the group uses
    /// the group the other created.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_launch_that_loses_the_race_to_create_the_group_uses_the_one_that_won() {
        let server = mock_server(false);
        let sandbox = Sandbox::new(&server.base);
        let _home = HomeGuard::set(&sandbox.dir);
        let (bin, out) = stand_in(&sandbox, "claude", 0);
        let _path = PathGuard::prepend(&bin);
        *server.lose_group_race.lock().unwrap() = true;

        assert_eq!(run(&sandbox.file, AgentKind::ClaudeCode, launch_args(&[])).await.unwrap(), Exit::Code(0));
        let seen: Value = serde_json::from_str(&fs::read_to_string(out.join("settings.json")).unwrap()).unwrap();
        assert_eq!(seen["env"]["ANTHROPIC_DEFAULT_OPUS_MODEL"], "claude-opus-5", "a name from the group that exists now");
        assert_eq!(count(&server.requests.lock().unwrap(), "POST", "/cli/v1/model-groups"), 1, "one attempt, then the list");
    }

    /// The account's own list cannot be read: a first launch stops with the reason and
    /// creates nothing.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_first_launch_on_a_refused_model_list_stops_with_the_reason() {
        let server = mock_server(false);
        let sandbox = Sandbox::new(&server.base);
        let _home = HomeGuard::set(&sandbox.dir);
        let (bin, _) = stand_in(&sandbox, "claude", 0);
        let _path = PathGuard::prepend(&bin);
        *server.refuse_models.lock().unwrap() = true;

        let refused = run(&sandbox.file, AgentKind::ClaudeCode, launch_args(&[])).await.unwrap_err().to_string();
        assert!(refused.contains("models 403"), "{refused}");
        assert_eq!(count(&server.requests.lock().unwrap(), "POST", "/cli/v1/model-groups"), 0);
        assert_eq!(count(&server.requests.lock().unwrap(), "POST", "/cli/v1/keys"), 0);
    }

    /// With a group already there, the same refusal costs only the new models: the session
    /// starts on the group as it is.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_refused_model_list_leaves_an_existing_group_alone() {
        let server = mock_server(true);
        let sandbox = Sandbox::new(&server.base);
        let _home = HomeGuard::set(&sandbox.dir);
        let (bin, out) = stand_in(&sandbox, "claude", 0);
        let _path = PathGuard::prepend(&bin);
        *server.refuse_models.lock().unwrap() = true;

        assert_eq!(run(&sandbox.file, AgentKind::ClaudeCode, launch_args(&[])).await.unwrap(), Exit::Code(0));
        let seen: Value = serde_json::from_str(&fs::read_to_string(out.join("settings.json")).unwrap()).unwrap();
        assert_eq!(seen["env"]["ANTHROPIC_DEFAULT_OPUS_MODEL"], "claude-opus-5");
        assert_eq!(count(&server.requests.lock().unwrap(), "PUT", "/cli/v1/model-groups"), 0, "the group is not touched");
    }

    /// A launch that died left a record nobody holds: the next launch — the same
    /// sign-in — revokes its key and deletes its files, plaintext included. A record a
    /// living launch holds is left alone, and so is one that has only just been
    /// created. A record of an earlier sign-in is not revoked (this device could not),
    /// only cleared away — whichever of server and device differs.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_next_launch_revokes_what_a_dead_one_left_and_leaves_the_rest_alone() {
        let server = mock_server(true);
        let sandbox = Sandbox::new(&server.base);
        let _home = HomeGuard::set(&sandbox.dir);
        let (bin, _out) = stand_in(&sandbox, "claude", 0);
        let _path = PathGuard::prepend(&bin);
        let dir = launch_dir(&sandbox.file.path);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("dead.lock"), record(&server.base, "clidev_1", Some("key_orphan"))).unwrap();
        fs::write(dir.join("dead.settings.json"), "{\"env\":{\"ANTHROPIC_AUTH_TOKEN\":\"sk-kano-proxy-left-behind\"}}").unwrap();
        fs::write(dir.join("live.lock"), record(&server.base, "clidev_1", Some("key_live"))).unwrap();
        fs::write(dir.join("live.settings.json"), "{}").unwrap();
        fs::write(dir.join("starting.lock"), record(&server.base, "clidev_1", None)).unwrap();
        fs::write(dir.join("unminted.lock"), record(&server.base, "clidev_1", None)).unwrap();
        let long_ago = SystemTime::now() - Duration::from_secs(600);
        fs::File::options().write(true).open(dir.join("unminted.lock")).unwrap().set_modified(long_ago).unwrap();
        fs::write(dir.join("other-server.lock"), record("https://other.example", "clidev_1", Some("key_other_server"))).unwrap();
        fs::write(dir.join("other-device.lock"), record(&server.base, "clidev_9", Some("key_other_device"))).unwrap();
        fs::write(dir.join("planted.lock"), record(&server.base, "clidev_1", Some("../device"))).unwrap();
        fs::File::options().write(true).open(dir.join("planted.lock")).unwrap().set_modified(long_ago).unwrap();
        let live = fs::File::open(dir.join("live.lock")).unwrap();
        live.lock().unwrap();
        assert_eq!(counts(&sandbox.file.path), (1, 5), "one running; the one just created is neither");

        assert_eq!(run(&sandbox.file, AgentKind::ClaudeCode, launch_args(&[])).await.unwrap(), Exit::Code(0));
        {
            let seen = server.requests.lock().unwrap();
            let revoked: Vec<&str> = seen.iter().filter(|(m, _, _)| m == "DELETE").map(|(_, p, _)| p.as_str()).collect();
            assert_eq!(revoked.len(), 2, "the dead launch's key and this launch's own: {revoked:?}");
            assert!(revoked.contains(&"/cli/v1/keys/key_orphan"), "{revoked:?}");
        }
        assert_eq!(left_in(&dir), ["live.lock", "live.settings.json", "starting.lock"], "the dead launch's key file went with its record");
        assert_eq!(counts(&sandbox.file.path), (1, 0));
    }

    /// The server cannot be reached when the agent exits — or answers `401`, which on
    /// a delete proves nothing about the key: the plaintext file still goes, the
    /// record stays for the next launch, and the agent's exit code is kept.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_key_that_cannot_be_revoked_keeps_its_record_for_the_next_launch() {
        for status in [503, 401] {
            let server = mock_server(true);
            let sandbox = Sandbox::new(&server.base);
            let _home = HomeGuard::set(&sandbox.dir);
            let (bin, _out) = stand_in(&sandbox, "claude", 3);
            let _path = PathGuard::prepend(&bin);
            *server.revoke_status.lock().unwrap() = Some(status);

            assert_eq!(run(&sandbox.file, AgentKind::ClaudeCode, launch_args(&[])).await.unwrap(), Exit::Code(3));
            let dir = launch_dir(&sandbox.file.path);
            let left = left_in(&dir);
            assert_eq!(left.len(), 1, "{status}: only the record: {left:?}");
            let text = fs::read_to_string(dir.join(&left[0])).unwrap();
            assert!(!text.contains(SECRET), "a record never holds the plaintext");
            let key_id = serde_json::from_str::<RecordBody>(&text).unwrap().key_id.expect("the id the next launch needs");

            *server.revoke_status.lock().unwrap() = None;
            assert_eq!(run(&sandbox.file, AgentKind::ClaudeCode, launch_args(&[])).await.unwrap(), Exit::Code(3));
            assert!(left_in(&dir).is_empty());
            assert_eq!(count(&server.requests.lock().unwrap(), "DELETE", &format!("/cli/v1/keys/{key_id}")), 2, "{status}: refused once, revoked by the next launch");
        }
    }

    /// The server refuses to mint: nothing was created, so nothing is left — no record
    /// to sweep, no agent started.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_key_the_server_refuses_to_mint_leaves_nothing() {
        let server = mock_server(true);
        let sandbox = Sandbox::new(&server.base);
        let _home = HomeGuard::set(&sandbox.dir);
        let (bin, out) = stand_in(&sandbox, "claude", 0);
        let _path = PathGuard::prepend(&bin);
        *server.refuse_mint.lock().unwrap() = true;

        assert!(run(&sandbox.file, AgentKind::ClaudeCode, launch_args(&[])).await.is_err());
        assert!(!out.join("argv").exists(), "the agent was not started");
        assert!(left_in(&launch_dir(&sandbox.file.path)).is_empty());
        assert_eq!(count(&server.requests.lock().unwrap(), "DELETE", "/cli/v1/keys/"), 0, "no key, nothing to revoke");
    }

    /// The agent cannot be started (here: an interpreter that does not exist): the key
    /// minted a moment earlier is revoked and nothing is left behind.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_agent_that_cannot_start_does_not_keep_its_key() {
        let server = mock_server(true);
        let sandbox = Sandbox::new(&server.base);
        let _home = HomeGuard::set(&sandbox.dir);
        let (bin, out) = program(&sandbox, "claude", "#!/nonexistent/kano-proxy-test-interpreter\n");
        let _path = PathGuard::prepend(&bin);

        let error = run(&sandbox.file, AgentKind::ClaudeCode, launch_args(&[])).await.unwrap_err();
        assert!(format!("{error:#}").contains("cannot start Claude Code"), "{error:#}");
        assert!(!format!("{error:#}").contains(SECRET));
        assert!(!out.join("argv").exists());
        assert!(left_in(&launch_dir(&sandbox.file.path)).is_empty(), "no record, no plaintext file");
        let seen = server.requests.lock().unwrap();
        assert_eq!(count(&seen, "POST", "/cli/v1/keys"), 1);
        assert_eq!(count(&seen, "DELETE", "/cli/v1/keys/key_"), 1, "{seen:?}");
    }

    /// A stop signal while the launch is still minting: it is not killed with a key
    /// nobody will revoke — the mint completes, the key is revoked, the agent never
    /// starts, and the launch leaves by the signal.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_signal_before_the_agent_starts_cancels_the_launch_and_revokes_the_key() {
        let server = mock_server(true);
        let sandbox = Sandbox::new(&server.base);
        let _home = HomeGuard::set(&sandbox.dir);
        let (bin, out) = stand_in(&sandbox, "claude", 0);
        let _path = PathGuard::prepend(&bin);
        *server.signal_on_mint.lock().unwrap() = Some(libc::SIGTERM);

        assert_eq!(run(&sandbox.file, AgentKind::ClaudeCode, launch_args(&[])).await.unwrap(), Exit::Signal(libc::SIGTERM));
        assert!(!out.join("argv").exists(), "the agent was not started");
        assert!(left_in(&launch_dir(&sandbox.file.path)).is_empty());
        let seen = server.requests.lock().unwrap();
        assert_eq!(count(&seen, "DELETE", "/cli/v1/keys/key_"), 1, "{seen:?}");
    }

    /// Told to stop while the agent runs (`kill`, a service manager — the agent itself
    /// was not signalled): the launch passes the signal on, the agent gets to exit on
    /// its own, the key is revoked, and the launch leaves by that signal.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_stop_signal_is_passed_on_to_the_agent_before_the_key_is_revoked() {
        let server = mock_server(true);
        let sandbox = Sandbox::new(&server.base);
        let _home = HomeGuard::set(&sandbox.dir);
        let script = r#"#!/bin/sh
out='@OUT@'
trap 'echo stopped > "$out/stopped"; exit 0' TERM
echo started > "$out/started"
i=0
while [ $i -lt 300 ]; do sleep 0.1; i=$((i + 1)); done
"#;
        let (bin, out) = program(&sandbox, "claude", script);
        let _path = PathGuard::prepend(&bin);
        let started = out.join("started");
        let stopper = std::thread::spawn(move || {
            // Only once the agent runs: the launch's handlers are in place by then.
            for _ in 0..500 {
                if started.exists() {
                    // SAFETY: raising a signal on this process, which handles it.
                    unsafe {
                        libc::raise(libc::SIGTERM);
                    }
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        });

        assert_eq!(run(&sandbox.file, AgentKind::ClaudeCode, launch_args(&[])).await.unwrap(), Exit::Signal(libc::SIGTERM));
        stopper.join().unwrap();
        assert!(out.join("stopped").exists(), "the agent heard the signal and exited on its own");
        assert!(left_in(&launch_dir(&sandbox.file.path)).is_empty());
        assert_eq!(count(&server.requests.lock().unwrap(), "DELETE", "/cli/v1/keys/key_"), 1);
    }

    /// `kano-proxy logout`: the device is revoked on the server and its keys with it,
    /// so this sign-in's dead records are deleted without a revoke of their own.
    #[tokio::test(flavor = "multi_thread")]
    async fn logout_clears_the_records_of_dead_launches_once_the_device_is_gone() {
        let server = mock_server(true);
        let sandbox = Sandbox::new(&server.base);
        let _home = HomeGuard::set(&sandbox.dir);
        let dir = launch_dir(&sandbox.file.path);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("dead.lock"), record(&server.base, "clidev_1", Some("key_orphan"))).unwrap();
        fs::write(dir.join("dead.settings.json"), "{}").unwrap();

        crate::commands::cmd_logout(&sandbox.file, true, false, false).await.unwrap();
        assert!(left_in(&dir).is_empty());
        let seen = server.requests.lock().unwrap();
        assert_eq!(count(&seen, "DELETE", "/cli/v1/device"), 1);
        assert_eq!(count(&seen, "DELETE", "/cli/v1/keys/"), 0, "the device took its keys with it");
    }

    /// A `claude-code` group whose models only target `claude-code/*`, with no bound Claude
    /// Code account: the launch stops before minting a key or starting the agent (a dry run
    /// too), with the Providers page URL and the group/agent setup hints.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_group_with_only_claude_code_targets_and_no_account_stops_before_spawn() {
        for dry_run in [false, true] {
            let server = mock_server(true);
            *server.models_override.lock().unwrap() = Some(
                json!({ "data": [], "providers": [{ "provider": "claude-code", "error": null }] }).to_string(),
            );
            *server.groups_override.lock().unwrap() = Some(
                json!({ "groups": [{
                    "id": "mgrp_1", "name": "Claude Code", "slug": "claude-code",
                    "models": [
                        { "name": "claude-opus-5", "targets": [{ "model": "claude-code/claude-opus-5", "account_id": null }] },
                        { "name": "claude-sonnet-5", "targets": [{ "model": "claude-code/claude-sonnet-5", "account_id": null }] },
                        { "name": "claude-haiku-4-5", "targets": [{ "model": "claude-code/claude-haiku-4-5", "account_id": null }] },
                        { "name": "claude-fable-5-1", "targets": [{ "model": "claude-code/claude-fable-5-1", "account_id": null }] }
                    ]
                }] })
                .to_string(),
            );
            let sandbox = Sandbox::new(&server.base);
            let _home = HomeGuard::set(&sandbox.dir);
            let (bin, out) = stand_in(&sandbox, "claude", 0);
            let _path = PathGuard::prepend(&bin);

            let args = LaunchArgs { dry_run, ..launch_args(&[]) };
            let error = run(&sandbox.file, AgentKind::ClaudeCode, args).await.unwrap_err().to_string();
            assert!(error.contains("group \"claude-code\" has no usable targets"), "{dry_run}: {error}");
            assert!(!error.contains("claude-opus-5") && !error.contains("claude-sonnet-5"), "{dry_run}: no model names: {error}");
            assert!(error.contains("kano-proxy agent setup claude-code"), "{dry_run}: {error}");
            assert!(error.contains(&format!("connect a Claude Code account: {}/providers", server.base)), "{dry_run}: {error}");
            assert!(error.find("agent setup").unwrap() < error.find("/providers").unwrap(), "{dry_run}: CLI hint before web page: {error}");
            assert!(error.lines().any(|line| line.trim() == "kano-proxy agent setup claude-code"), "{dry_run}: command on its own line: {error}");
            assert!(!out.join("argv").exists(), "{dry_run}: the agent was not started");
            assert!(left_in(&launch_dir(&sandbox.file.path)).is_empty(), "{dry_run}: no launch files");
            let seen = server.requests.lock().unwrap();
            assert_eq!(count(&seen, "POST", "/cli/v1/keys"), 0, "{dry_run}: no key minted");
            assert_eq!(count(&seen, "POST", "/cli/v1/model-groups"), 0, "{dry_run}: no group created");
            assert_eq!(count(&seen, "PUT", "/cli/v1/model-groups"), 0, "{dry_run}: no group updated");
        }
    }

    /// A `claude-code` group may map its names to another provider entirely: with that
    /// provider bound in the catalog, the launch passes without a Claude Code account.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_group_targeting_another_bound_provider_passes_without_a_claude_code_account() {
        let server = mock_server(true);
        *server.models_override.lock().unwrap() = Some(
            json!({
                "data": [{ "id": "antigravity/claude-opus-5-high", "provider": "antigravity", "upstream": "claude-opus-5-high", "display_name": "Opus", "available": true }],
                "providers": [{ "provider": "claude-code", "error": null }, { "provider": "antigravity", "error": null }]
            })
            .to_string(),
        );
        *server.groups_override.lock().unwrap() = Some(
            json!({ "groups": [{
                "id": "mgrp_1", "name": "Claude Code", "slug": "claude-code",
                "models": [{ "name": "claude-opus-5-high", "targets": [{ "model": "antigravity/claude-opus-5-high", "account_id": null }] }]
            }] })
            .to_string(),
        );
        let sandbox = Sandbox::new(&server.base);
        let _home = HomeGuard::set(&sandbox.dir);
        let (bin, out) = stand_in(&sandbox, "claude", 0);
        let _path = PathGuard::prepend(&bin);

        assert_eq!(run(&sandbox.file, AgentKind::ClaudeCode, launch_args(&[])).await.unwrap(), Exit::Code(0));
        assert_eq!(lines(&out.join("argv"))[0], "--settings");
        let seen: Value = serde_json::from_str(&fs::read_to_string(out.join("settings.json")).unwrap()).unwrap();
        assert_eq!(seen["env"]["ANTHROPIC_DEFAULT_OPUS_MODEL"], "claude-opus-5-high");
        assert_eq!(count(&server.requests.lock().unwrap(), "POST", "/cli/v1/keys"), 1);
    }

    /// A model Anthropic retired must not stop the launch: its name leaves the group, other
    /// targets included, the rest is kept as it is, and the agent starts.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_retired_model_is_removed_from_the_group_and_the_launch_goes_on() {
        for dry_run in [false, true] {
            let server = mock_server(true);
            *server.groups_override.lock().unwrap() = Some(
                json!({ "groups": [{
                    "id": "mgrp_1", "name": "Claude Code", "slug": "claude-code",
                    "models": [
                        { "name": "claude-opus-5", "targets": [{ "model": "grok/grok-4.5", "account_id": null }] },
                        { "name": "claude-sonnet-5", "targets": [{ "model": "claude-code/claude-sonnet-5", "account_id": null }] },
                        { "name": "claude-haiku-4-5", "targets": [{ "model": "claude-code/claude-haiku-4-5", "account_id": null }] },
                        { "name": "claude-fable-5-1", "targets": [{ "model": "claude-code/claude-fable-5-1", "account_id": null }] },
                        { "name": "claude-sonnet-4-5", "targets": [{ "model": "claude-code/claude-sonnet-4-5", "account_id": null }] },
                        { "name": "claude-opus-4-1", "targets": [
                            { "model": "claude-code/claude-opus-4-1", "account_id": null },
                            { "model": "codex/gpt-5.6-sol", "account_id": null }
                        ] }
                    ]
                }] })
                .to_string(),
            );
            let sandbox = Sandbox::new(&server.base);
            let _home = HomeGuard::set(&sandbox.dir);
            let (bin, out) = stand_in(&sandbox, "claude", 0);
            let _path = PathGuard::prepend(&bin);

            let args = LaunchArgs { dry_run, ..launch_args(&[]) };
            assert_eq!(run(&sandbox.file, AgentKind::ClaudeCode, args).await.unwrap(), Exit::Code(0));
            assert_eq!(out.join("argv").exists(), !dry_run);
            let seen = server.requests.lock().unwrap();
            let puts: Vec<&String> = seen.iter().filter(|(m, _, _)| m == "PUT").map(|(_, _, body)| body).collect();
            if dry_run {
                assert!(puts.is_empty(), "a dry run writes nothing: {puts:?}");
                continue;
            }
            assert_eq!(puts.len(), 1);
            let sent: Value = serde_json::from_str(puts[0]).unwrap();
            let names: Vec<&str> = sent["models"].as_array().unwrap().iter().map(|m| m["name"].as_str().unwrap()).collect();
            assert_eq!(names, ["claude-opus-5", "claude-sonnet-5", "claude-haiku-4-5", "claude-fable-5-1"]);
            assert_eq!(sent["models"][0]["targets"][0]["model"], "grok/grok-4.5", "a live name keeps its targets");
        }
    }

    /// The same preflight for Codex: a stale `codex-cli` group whose model only targets
    /// `codex/*` with no bound account stops before minting or spawning.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_stale_codex_group_with_no_account_stops_before_spawn() {
        let server = mock_server(false);
        *server.models_override.lock().unwrap() =
            Some(json!({ "data": [], "providers": [{ "provider": "codex", "error": null }] }).to_string());
        *server.groups_override.lock().unwrap() = Some(
            json!({ "groups": [{
                "id": "mgrp_2", "name": "Codex CLI", "slug": "codex-cli",
                "models": [{ "name": "gpt-5.6-sol", "targets": [{ "model": "codex/gpt-5.6-sol", "account_id": null }] }]
            }] })
            .to_string(),
        );
        let sandbox = Sandbox::new(&server.base);
        let _home = HomeGuard::set(&sandbox.dir);
        let (bin, out) = stand_in(&sandbox, "codex", 0);
        let _path = PathGuard::prepend(&bin);

        let error = run(&sandbox.file, AgentKind::Codex, launch_args(&[])).await.unwrap_err().to_string();
        assert!(error.contains("group \"codex-cli\" has no usable targets"), "{error}");
        assert!(!error.contains("gpt-5.6-sol"), "no model names: {error}");
        assert!(error.contains("kano-proxy agent setup codex") && error.contains(&format!("connect a ChatGPT subscription: {}/providers", server.base)), "{error}");
        assert!(!out.join("argv").exists(), "the agent was not started");
        let seen = server.requests.lock().unwrap();
        assert_eq!(count(&seen, "POST", "/cli/v1/keys"), 0);
        assert_eq!(count(&seen, "POST", "/cli/v1/model-groups"), 0);
    }

    /// A fresh account with no models and no group: the message stays actionable and names
    /// the Providers page URL, and nothing is created or minted.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_fresh_account_with_no_claude_code_account_is_told_where_to_connect_one() {
        let server = mock_server(false);
        *server.models_override.lock().unwrap() =
            Some(json!({ "data": [], "providers": [{ "provider": "claude-code", "error": null }] }).to_string());
        let sandbox = Sandbox::new(&server.base);
        let _home = HomeGuard::set(&sandbox.dir);
        let (bin, out) = stand_in(&sandbox, "claude", 0);
        let _path = PathGuard::prepend(&bin);

        let error = run(&sandbox.file, AgentKind::ClaudeCode, launch_args(&[])).await.unwrap_err().to_string();
        assert!(error.contains("no Claude model or `claude-code` group"), "{error}");
        assert!(error.contains("kano-proxy agent setup claude-code"), "{error}");
        assert!(error.contains(&format!("connect a Claude Code account: {}/providers", server.base)), "{error}");
        assert!(error.find("agent setup").unwrap() < error.find("/providers").unwrap(), "CLI hint before web page: {error}");
        assert!(!out.join("argv").exists(), "the agent was not started");
        let seen = server.requests.lock().unwrap();
        assert_eq!(count(&seen, "POST", "/cli/v1/model-groups"), 0);
        assert_eq!(count(&seen, "POST", "/cli/v1/keys"), 0);
    }

    /// `--dry-run` reads and prints; it creates, mints, revokes and starts nothing.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_dry_run_creates_mints_revokes_and_starts_nothing() {
        // With no group (one would be created) and with one that would gain models.
        for group_exists in [false, true] {
            let server = mock_server(group_exists);
            let sandbox = Sandbox::new(&server.base);
            let _home = HomeGuard::set(&sandbox.dir);
            let (bin, out) = stand_in(&sandbox, "claude", 0);
            let _path = PathGuard::prepend(&bin);
            let dir = launch_dir(&sandbox.file.path);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("dead.lock"), record(&server.base, "clidev_1", Some("key_orphan"))).unwrap();
            let args = LaunchArgs { dry_run: true, ..launch_args(&[]) };
            assert_eq!(run(&sandbox.file, AgentKind::ClaudeCode, args).await.unwrap(), Exit::Code(0));
            let seen = server.requests.lock().unwrap();
            assert!(seen.iter().all(|(m, p, _)| m == "GET" || p == "/cli/v1/token"), "{seen:?}");
            assert!(!out.join("argv").exists(), "the agent was not started");
            assert_eq!(left_in(&dir), ["dead.lock"], "not even the sweep");
        }
    }
}
