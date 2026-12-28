//! The model group a launch runs on: created, or brought up to date with the account.

use anyhow::{bail, Result};

use crate::agents::{claude_code, group_models, provider_ids, remove_retired, AgentKind, MAX_GROUP_MODELS};
use crate::api::{self, CatalogModel, Group, GroupModel, GroupTarget, LaunchSettings};

/// What `agent setup` starts from, for an account that has no group yet.
/// `unread` is why the agent's own provider could not list its models, if it could not.
pub(super) fn default_group_models(kind: AgentKind, base_url: &str, catalog: &[CatalogModel], unread: Option<&str>) -> Result<Vec<GroupModel>> {
    let models = match kind {
        AgentKind::ClaudeCode => {
            let slots = claude_code::SLOTS.iter().map(|(_, family, _)| claude_code::default_targets(catalog, family)).collect();
            claude_code::plan_from(base_url, catalog, &claude_code::Picks { slots }, &claude_code::ClaudeAliases::load(catalog)).group_models
        }
        AgentKind::Codex => {
            let ids = provider_ids(catalog, kind.provider());
            match ids.first() {
                Some(first) => group_models(kind.provider(), &ids, &[(first.clone(), vec![format!("codex/{first}")])]),
                None => Vec::new(),
            }
        }
    };
    if models.is_empty() {
        let page = format!("{}/providers", base_url.trim_end_matches('/'));
        if let Some(error) = unread {
            bail!(
                "could not read your {} models ({error})\nkano-proxy agent setup {}\nor check {page}",
                kind.provider(),
                kind.id()
            );
        }
        bail!(match kind {
            AgentKind::ClaudeCode => format!(
                "no Claude model or `claude-code` group\nkano-proxy agent setup claude-code\nor connect a Claude Code account: {page}"
            ),
            AgentKind::Codex => format!(
                "no codex model or `codex-cli` group\nkano-proxy agent setup codex\nor connect a ChatGPT subscription: {page}"
            ),
        });
    }
    Ok(models)
}

/// The write a launch's group needs, held until the preflight has passed.
pub(super) enum PendingGroup {
    None { left_out: Vec<String> },
    /// `previous` is the group without its retired models and without the new ones.
    Update { id: String, names: Vec<String>, removed: Vec<String>, left_out: Vec<String>, previous: Group },
    Create,
}

/// The group to launch on: models retired from the agent's own provider are taken out, and what is
/// left stays exactly as it is. Models the account gained since — which no name in the
/// group serves yet — are added, each answering as itself; a group the account does not
/// have is created with setup's defaults.
pub(super) fn pending_group(
    kind: AgentKind,
    base_url: &str,
    groups: Vec<Group>,
    catalog: &[CatalogModel],
    unread: Option<&str>,
) -> Result<(Group, PendingGroup)> {
    Ok(match groups.into_iter().find(|g| g.slug == kind.group_slug()) {
        Some(mut g) => {
            let removed = remove_retired(kind, &mut g, catalog);
            let (new, left_out) = new_models(kind, &g, catalog);
            let names: Vec<String> = new.iter().map(|m| m.name.clone()).collect();
            let mut models = g.models.clone();
            models.extend(new);
            if names.is_empty() && removed.is_empty() {
                (g, PendingGroup::None { left_out })
            } else {
                (
                    Group { models, ..g.clone() },
                    PendingGroup::Update { id: g.id.clone(), names, removed, left_out, previous: g },
                )
            }
        }
        None => (
            Group { id: String::new(), slug: kind.group_slug().to_string(), models: default_group_models(kind, base_url, catalog, unread)?, launch: Some(LaunchSettings::DEFAULT) },
            PendingGroup::Create,
        ),
    })
}

/// The policy of a launch: every model of the group must have at least one target the live
/// catalog serves (or whose provider's model list could not be read, which proves nothing),
/// or no request on that model can succeed. A target naming another bound provider passes
/// without the agent's own provider having an account.
pub(super) fn check_group_ready(kind: AgentKind, base_url: &str, group: &Group, catalog: &[CatalogModel], unread: &[String]) -> Result<()> {
    let base = base_url.trim_end_matches('/');
    if group.models.is_empty() {
        bail!(
            "group \"{}\" has no models\nkano-proxy agent setup {}\nor edit it: {base}/groups",
            group.slug,
            kind.id()
        );
    }
    let served = |target: &GroupTarget| {
        catalog.iter().any(|m| m.id == target.model)
            || target.model.split_once('/').is_some_and(|(provider, _)| unread.iter().any(|p| p == provider))
    };
    let missing: Vec<&GroupModel> = group.models.iter().filter(|m| !m.targets.iter().any(served)).collect();
    if missing.is_empty() {
        return Ok(());
    }
    let mut providers: Vec<&str> = Vec::new();
    for target in missing.iter().flat_map(|m| &m.targets).filter(|t| !served(t)) {
        if let Some((provider, _)) = target.model.split_once('/') {
            if !providers.contains(&provider) {
                providers.push(provider);
            }
        }
    }
    let fix = if providers.is_empty() {
        format!("edit it: {base}/groups")
    } else {
        format!("connect {}: {base}/providers", connect_what(&providers))
    };
    bail!("group \"{}\" has no usable targets\nkano-proxy agent setup {}\nor {fix}", group.slug, kind.id());
}

/// What to connect for the providers whose targets no bound account answers.
fn connect_what(providers: &[&str]) -> String {
    match providers {
        ["claude-code"] => "a Claude Code account".into(),
        ["codex"] => "a ChatGPT subscription".into(),
        [provider] => format!("an account for `{provider}`"),
        many => format!("accounts for {}", many.iter().map(|p| format!("`{p}`")).collect::<Vec<_>>().join(", ")),
    }
}

/// What a launch did to the agent's group.
pub(super) enum GroupChange {
    Created,
    /// Retired models were removed (`removed`, as printed) and models new on the account
    /// added (`names`); nothing else the group held was touched.
    Updated { names: Vec<String>, removed: Vec<String>, left_out: Vec<String> },
    None { left_out: Vec<String> },
}

impl GroupChange {
    /// Models the account has that the group has no room for.
    pub(super) fn left_out_note(&self, group: &Group) -> Option<String> {
        let left_out = match self {
            GroupChange::Updated { left_out, .. } | GroupChange::None { left_out } => left_out,
            GroupChange::Created => return None,
        };
        (!left_out.is_empty()).then(|| {
            format!(
                "· the group \"{}\" is full ({MAX_GROUP_MODELS} models): {} on your account {} not in it — make room on the Groups page",
                group.slug,
                left_out.join(", "),
                if left_out.len() == 1 { "is" } else { "are" }
            )
        })
    }
}

/// The agent's own provider's models that no name in the group serves — in practice what
/// the account gained since the group was written, and also a mirror the user deleted —
/// each answering as itself, in catalog order, as far as the group's cap allows; and the
/// ids there was no room for.
pub(super) fn new_models(kind: AgentKind, group: &Group, catalog: &[CatalogModel]) -> (Vec<GroupModel>, Vec<String>) {
    let room = MAX_GROUP_MODELS.saturating_sub(group.models.len());
    let mut missing: Vec<String> = Vec::new();
    for id in provider_ids(catalog, kind.provider()) {
        if !group.models.iter().any(|m| m.name == id) && !missing.contains(&id) {
            missing.push(id);
        }
    }
    let left_out = missing.split_off(room.min(missing.len()));
    let new = missing
        .into_iter()
        .map(|id| GroupModel { targets: vec![GroupTarget { model: format!("{}/{id}", kind.provider()), account_id: None }], name: id })
        .collect();
    (new, left_out)
}

/// Create the agent's group. Another launch may have created it a moment ago: then that
/// one is used.
pub(super) async fn create_group(kind: AgentKind, base_url: &str, access: &str, models: &[GroupModel]) -> Result<Group> {
    match api::create_group(base_url, access, kind.group_name(), kind.group_slug(), models).await {
        Ok(group) => Ok(group),
        Err(e) => match api::list_groups(base_url, access).await.ok().and_then(|all| all.into_iter().find(|g| g.slug == kind.group_slug())) {
            Some(group) => Ok(group),
            None => Err(e.context(format!(
                "cannot create the model group \"{}\" — if a group named \"{}\" exists under another slug, run `kano-proxy agent setup {}` or rename it on the Groups page",
                kind.group_slug(),
                kind.group_name(),
                kind.id()
            ))),
        },
    }
}
