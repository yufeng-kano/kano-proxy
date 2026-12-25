//! `model_groups` / `model_group_models` rows (docs/providers.md § Model groups). A group's
//! model set is replaced atomically, never through a visible in-between state with zero or
//! partial models.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgPool;

use crate::ids::{new_id, now_iso};

#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ModelGroupRow {
    pub id: String,
    pub user_id: String,
    /// Display name (free text, unique per user) — a label, never part of the URL.
    pub name: String,
    /// The endpoint's URL id (`/g/<slug>/…`), unique per user and mutable.
    pub slug: String,
    /// Raw column value — stored and served, not read by dispatch (`ordered` is the only
    /// strategy).
    pub strategy: String,
    pub created_at: String,
    pub updated_at: String,
    /// The group's MCP account (docs/mcp-connectors.md): one of the owner's `claude-code`
    /// rows, `None` for none. Ownership is checked on write and again on every read.
    pub mcp_account_id: Option<String>,
    #[sqlx(flatten)]
    pub launch: LaunchSettings,
}

/// What `kano-proxy agent launch claude-code` does without flags (docs/cli.md § Launch
/// settings). The field names are the wire's; the columns carry a `launch_` prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, sqlx::FromRow)]
pub struct LaunchSettings {
    #[sqlx(rename = "launch_chrome")]
    pub chrome: bool,
    #[sqlx(rename = "launch_remote_control")]
    pub remote_control: bool,
    /// Launched sessions keep a model and effort choice of their own.
    #[sqlx(rename = "launch_separate_model")]
    pub separate_model: bool,
}

impl LaunchSettings {
    /// The columns' defaults (migration 0016).
    pub const DEFAULT: Self = Self { chrome: true, remote_control: true, separate_model: false };
}

/// One callable model of a group — 1..20 per group, name unique within the group, each with
/// its own ordered target list.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ModelGroupModelRow {
    pub id: String,
    pub user_id: String,
    pub group_id: String,
    pub name: String,
    pub targets_json: String,
    pub created_at: String,
    pub updated_at: String,
}

/// Normalized target shape: `account_id` pins the target to one `upstream_accounts` row,
/// `None` for an unpinned (whole-pool) target. No FK; a deleted account just skips at
/// resolve time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GroupTarget {
    pub model: String,
    pub account_id: Option<String>,
}

/// Wire/storage shape of one group model: a callable name plus its targets.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GroupModelInput {
    pub name: String,
    pub targets: Vec<GroupTarget>,
}

pub async fn list_model_groups(db: &PgPool, user_id: &str) -> Result<Vec<ModelGroupRow>, sqlx::Error> {
    sqlx::query_as::<_, ModelGroupRow>("SELECT * FROM model_groups WHERE user_id = $1 ORDER BY created_at ASC")
        .bind(user_id)
        .fetch_all(db)
        .await
}

pub async fn get_model_group_by_id(db: &PgPool, user_id: &str, id: &str) -> Result<Option<ModelGroupRow>, sqlx::Error> {
    sqlx::query_as::<_, ModelGroupRow>("SELECT * FROM model_groups WHERE id = $1 AND user_id = $2")
        .bind(id)
        .bind(user_id)
        .fetch_optional(db)
        .await
}

/// Resolves an endpoint slug to its group, scoped to `user_id` — a slug must never resolve
/// cross-user (docs/api.md § Group endpoints).
pub async fn get_group_by_slug(db: &PgPool, user_id: &str, slug: &str) -> Result<Option<ModelGroupRow>, sqlx::Error> {
    sqlx::query_as::<_, ModelGroupRow>("SELECT * FROM model_groups WHERE user_id = $1 AND slug = $2")
        .bind(user_id)
        .bind(slug)
        .fetch_optional(db)
        .await
}

/// A group's models in insertion order — the order the caller submitted. The rows share one
/// `created_at` (they are written by a single `replace_group_models`) and the table has no sort
/// column, so physical order (`ctid`) is what reproduces it; the model list carries no priority
/// semantics (unlike each model's targets), so this is a display nicety, not correctness.
pub async fn list_models_for_group(db: &PgPool, group_id: &str) -> Result<Vec<ModelGroupModelRow>, sqlx::Error> {
    sqlx::query_as::<_, ModelGroupModelRow>(
        "SELECT * FROM model_group_models WHERE group_id = $1 ORDER BY ctid ASC",
    )
    .bind(group_id)
    .fetch_all(db)
    .await
}

/// Resolves a request's `model` on a group endpoint: exact, case-sensitive match against the
/// group's model names. Indexed point lookup via `UNIQUE(group_id, name)`, never a JSON scan.
pub async fn get_group_model_by_name(
    db: &PgPool,
    group_id: &str,
    name: &str,
) -> Result<Option<ModelGroupModelRow>, sqlx::Error> {
    sqlx::query_as::<_, ModelGroupModelRow>("SELECT * FROM model_group_models WHERE group_id = $1 AND name = $2")
        .bind(group_id)
        .bind(name)
        .fetch_optional(db)
        .await
}

/// Atomic replace of a group's whole model set: delete the current rows and insert the new
/// list in one transaction. Callers validate first; this function trusts its input.
pub async fn replace_group_models(
    db: &PgPool,
    user_id: &str,
    group_id: &str,
    models: &[GroupModelInput],
) -> Result<(), sqlx::Error> {
    let ts = now_iso();
    let mut tx = db.begin().await?;
    sqlx::query("DELETE FROM model_group_models WHERE group_id = $1").bind(group_id).execute(&mut *tx).await?;
    for model in models {
        sqlx::query(
            "INSERT INTO model_group_models (id, user_id, group_id, name, targets_json, created_at, updated_at)
             VALUES ($1, $2, $3, $4, $5, $6, $6)",
        )
        .bind(new_id("mgmodel"))
        .bind(user_id)
        .bind(group_id)
        .bind(&model.name)
        .bind(serde_json::to_string(&model.targets).expect("targets serialize"))
        .bind(&ts)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await
}

pub async fn insert_model_group(
    db: &PgPool,
    user_id: &str,
    name: &str,
    slug: &str,
    strategy: Option<&str>,
) -> Result<ModelGroupRow, sqlx::Error> {
    let id = new_id("mgrp");
    let ts = now_iso();
    let strategy = strategy.unwrap_or("ordered").to_string();
    sqlx::query_as::<_, ModelGroupRow>(
        "INSERT INTO model_groups (id, user_id, name, slug, strategy, created_at, updated_at)
         VALUES ($1, $2, $3, $4, $5, $6, $6) RETURNING *",
    )
    .bind(&id)
    .bind(user_id)
    .bind(name)
    .bind(slug)
    .bind(&strategy)
    .bind(&ts)
    .fetch_one(db)
    .await
}

/// Sets or clears the group's MCP account. Callers validate the account first.
pub async fn set_group_mcp_account(db: &PgPool, id: &str, account_id: Option<&str>) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE model_groups SET mcp_account_id = $1, updated_at = $2 WHERE id = $3")
        .bind(account_id)
        .bind(now_iso())
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}

/// Replaces the group's launch settings.
pub async fn set_group_launch(db: &PgPool, id: &str, launch: LaunchSettings) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE model_groups SET launch_chrome = $1, launch_remote_control = $2, launch_separate_model = $3, updated_at = $4 WHERE id = $5",
    )
    .bind(launch.chrome)
    .bind(launch.remote_control)
    .bind(launch.separate_model)
    .bind(now_iso())
    .bind(id)
    .execute(db)
    .await?;
    Ok(())
}

/// Partial update — an omitted field keeps its stored value via COALESCE.
pub async fn update_model_group_fields(
    db: &PgPool,
    id: &str,
    name: Option<&str>,
    slug: Option<&str>,
    strategy: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE model_groups SET
           name = COALESCE($1, name),
           slug = COALESCE($2, slug),
           strategy = COALESCE($3, strategy),
           updated_at = $4
         WHERE id = $5",
    )
    .bind(name)
    .bind(slug)
    .bind(strategy)
    .bind(now_iso())
    .bind(id)
    .execute(db)
    .await?;
    Ok(())
}

/// Deletes the group; `model_group_models.group_id` is `ON DELETE CASCADE`, so its model rows
/// go in the same statement.
pub async fn delete_model_group(db: &PgPool, user_id: &str, id: &str) -> Result<bool, sqlx::Error> {
    let r = sqlx::query("DELETE FROM model_groups WHERE id = $1 AND user_id = $2")
        .bind(id)
        .bind(user_id)
        .execute(db)
        .await?;
    Ok(r.rows_affected() > 0)
}

/// Tolerant parse of the stored `{model, account_id?}` objects (the write path normalizes the
/// wire's bare-string shorthand before storing). Anything else is dropped rather than failing,
/// so a malformed row degrades to fewer targets instead of a 500.
pub fn parse_group_targets(json: Option<&str>) -> Vec<GroupTarget> {
    let Some(json) = json.filter(|s| !s.is_empty()) else { return Vec::new() };
    let Ok(Value::Array(entries)) = serde_json::from_str::<Value>(json) else { return Vec::new() };
    let mut out = Vec::new();
    for entry in entries {
        let Some(model) = entry.get("model").and_then(Value::as_str) else { continue };
        let account_id = entry.get("account_id").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
        out.push(GroupTarget { model: model.to_string(), account_id });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::test_support::{insert_user, skip_without_db, test_pool};

    #[test]
    fn targets_parse_tolerantly() {
        assert!(parse_group_targets(None).is_empty());
        assert!(parse_group_targets(Some("not json")).is_empty());
        assert!(parse_group_targets(Some(r#"{"model":"x"}"#)).is_empty(), "a non-array is no targets");
        let parsed = parse_group_targets(Some(
            r#"["codex/gpt-5", {"model":"claude-code/opus","account_id":"acc_1"}, {"model":"g/m","account_id":null}, {"model":"g/m2","account_id":""}, {"nope":1}, 7]"#,
        ));
        assert_eq!(
            parsed,
            vec![
                GroupTarget { model: "claude-code/opus".into(), account_id: Some("acc_1".into()) },
                GroupTarget { model: "g/m".into(), account_id: None },
                GroupTarget { model: "g/m2".into(), account_id: None },
            ]
        );
    }

    #[tokio::test]
    async fn groups_and_their_models() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let user = insert_user(&pool, "mg@example.com").await;
        let group = insert_model_group(&pool, &user.id, "Prod", "prod", None).await.unwrap();
        assert!(group.id.starts_with("mgrp_"));
        assert_eq!(group.strategy, "ordered");
        assert_eq!(get_group_by_slug(&pool, &user.id, "prod").await.unwrap().unwrap(), group);
        assert!(get_group_by_slug(&pool, "someone-else", "prod").await.unwrap().is_none());
        assert!(get_model_group_by_id(&pool, "someone-else", &group.id).await.unwrap().is_none());

        let models = vec![
            GroupModelInput { name: "fast".into(), targets: vec![GroupTarget { model: "codex/gpt-5".into(), account_id: None }] },
            GroupModelInput { name: "smart".into(), targets: vec![GroupTarget { model: "claude-code/opus".into(), account_id: Some("acc_1".into()) }] },
        ];
        replace_group_models(&pool, &user.id, &group.id, &models).await.unwrap();
        let stored = list_models_for_group(&pool, &group.id).await.unwrap();
        assert_eq!(stored.iter().map(|m| m.name.clone()).collect::<Vec<_>>(), vec!["fast", "smart"]);
        let smart = get_group_model_by_name(&pool, &group.id, "smart").await.unwrap().unwrap();
        assert_eq!(parse_group_targets(Some(&smart.targets_json))[0].account_id.as_deref(), Some("acc_1"));
        assert!(get_group_model_by_name(&pool, &group.id, "SMART").await.unwrap().is_none(), "exact, case-sensitive");

        // Replace is a whole-set swap, never additive.
        replace_group_models(&pool, &user.id, &group.id, &models[..1]).await.unwrap();
        assert_eq!(list_models_for_group(&pool, &group.id).await.unwrap().len(), 1);

        update_model_group_fields(&pool, &group.id, Some("Renamed"), None, Some("round-robin")).await.unwrap();
        let stored = get_model_group_by_id(&pool, &user.id, &group.id).await.unwrap().unwrap();
        assert_eq!(stored.name, "Renamed");
        assert_eq!(stored.slug, "prod", "an omitted field keeps its value");
        assert_eq!(stored.strategy, "round-robin");

        assert!(!delete_model_group(&pool, "someone-else", &group.id).await.unwrap());
        assert!(delete_model_group(&pool, &user.id, &group.id).await.unwrap());
        assert!(list_models_for_group(&pool, &group.id).await.unwrap().is_empty());
        assert!(list_model_groups(&pool, &user.id).await.unwrap().is_empty());
    }
}
