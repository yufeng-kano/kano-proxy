//! `api_keys` rows. Keys are stored hashed with a 20-character
//! display prefix; the plaintext exists only in the create response (docs/auth.md).

use std::collections::HashMap;

use sqlx::{PgExecutor, PgPool};

use crate::crypto::keys::create_api_key_material;
use crate::ids::{new_id, now_iso};

#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ApiKeyRow {
    pub id: String,
    pub user_id: String,
    pub name: String,
    pub key_prefix: String,
    pub key_hash: String,
    pub created_at: String,
    pub last_used_at: Option<String>,
    /// USD ceiling per window; `None` = unlimited (docs/pricing.md).
    pub spend_limit: Option<f64>,
    pub spend_limit_interval: String,
    /// 0/1 — whether builtin (subscription OAuth) traffic counts toward the limit.
    pub spend_limit_include_oauth: i32,
    /// The `cli_devices` row that minted the key through `POST /cli/v1/keys`; `None` for a key
    /// created in the web UI. Deleting the device deletes the key (docs/cli.md § Keys and groups).
    pub device_id: Option<String>,
}

/// A key as the Access page lists it: the row plus the minting device's current name, resolved
/// at read time (`None` when no device minted it).
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ApiKeyListRow {
    #[sqlx(flatten)]
    pub key: ApiKeyRow,
    pub device_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SpendLimitFields {
    pub spend_limit: Option<f64>,
    pub spend_limit_interval: String,
    pub spend_limit_include_oauth: bool,
}

pub struct CreatedKey {
    pub row: ApiKeyRow,
    pub plaintext: String,
}

pub async fn list_keys(db: &PgPool, user_id: &str) -> Result<Vec<ApiKeyRow>, sqlx::Error> {
    sqlx::query_as::<_, ApiKeyRow>(
        "SELECT id, user_id, name, key_prefix, key_hash, created_at, last_used_at,
                spend_limit, spend_limit_interval, spend_limit_include_oauth, device_id
         FROM api_keys WHERE user_id = $1 ORDER BY created_at DESC",
    )
    .bind(user_id)
    .fetch_all(db)
    .await
}

/// `list_keys` with each key's minting device name joined in (docs/auth.md § Client API keys).
pub async fn list_keys_with_devices(db: &PgPool, user_id: &str) -> Result<Vec<ApiKeyListRow>, sqlx::Error> {
    sqlx::query_as::<_, ApiKeyListRow>(
        "SELECT k.id, k.user_id, k.name, k.key_prefix, k.key_hash, k.created_at, k.last_used_at,
                k.spend_limit, k.spend_limit_interval, k.spend_limit_include_oauth, k.device_id,
                d.name AS device_name
         FROM api_keys k LEFT JOIN cli_devices d ON d.id = k.device_id
         WHERE k.user_id = $1 ORDER BY k.created_at DESC",
    )
    .bind(user_id)
    .fetch_all(db)
    .await
}

/// How many keys each of the user's devices minted that still exist — what the revoke
/// confirmation names. A device with none is absent from the map.
pub async fn key_counts_by_device(db: &PgPool, user_id: &str) -> Result<HashMap<String, i64>, sqlx::Error> {
    let rows: Vec<(String, i64)> = sqlx::query_as(
        "SELECT device_id, COUNT(*) FROM api_keys WHERE user_id = $1 AND device_id IS NOT NULL GROUP BY device_id",
    )
    .bind(user_id)
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().collect())
}

/// Takes any executor — the pool, or a caller's transaction so the key commits or rolls back
/// with the caller's own rows (docs/auth.md § Client API keys). The same holds for
/// `create_key_for_device` and `delete_key`.
pub async fn create_key(
    db: impl PgExecutor<'_>,
    user_id: &str,
    name: &str,
    limits: Option<SpendLimitFields>,
) -> Result<CreatedKey, sqlx::Error> {
    create_key_for_device(db, user_id, None, name, limits).await
}

/// A key minted by a CLI device (`POST /cli/v1/keys`): the same row, with `device_id` set so the
/// device's revocation takes the key with it. No limit fields — those are set on the Access page.
pub async fn create_key_for_device(
    db: impl PgExecutor<'_>,
    user_id: &str,
    device_id: Option<&str>,
    name: &str,
    limits: Option<SpendLimitFields>,
) -> Result<CreatedKey, sqlx::Error> {
    insert_key(db, user_id, device_id, name, limits, false).await
}

/// A key a CLI device minted for one `agent launch` session (`POST /cli/v1/keys` with
/// `"launch": true`): the only kind the claude.ai connector routes accept (docs/mcp-connectors.md).
pub async fn create_launch_key(db: impl PgExecutor<'_>, user_id: &str, device_id: &str, name: &str) -> Result<CreatedKey, sqlx::Error> {
    insert_key(db, user_id, Some(device_id), name, None, true).await
}

async fn insert_key(
    db: impl PgExecutor<'_>,
    user_id: &str,
    device_id: Option<&str>,
    name: &str,
    limits: Option<SpendLimitFields>,
    launch: bool,
) -> Result<CreatedKey, sqlx::Error> {
    let launch = i32::from(launch);
    let material = create_api_key_material();
    let id = new_id("key");
    let ts = now_iso();
    let spend_limit = limits.as_ref().and_then(|l| l.spend_limit);
    let interval = limits.as_ref().map(|l| l.spend_limit_interval.clone()).unwrap_or_else(|| "monthly".to_string());
    // No limits block at all means the column default (1), not "excluded".
    let include_oauth = match &limits {
        Some(l) => i32::from(l.spend_limit_include_oauth),
        None => 1,
    };
    sqlx::query(
        "INSERT INTO api_keys (id, user_id, name, key_prefix, key_hash, created_at, last_used_at,
                               spend_limit, spend_limit_interval, spend_limit_include_oauth, device_id, launch)
         VALUES ($1, $2, $3, $4, $5, $6, NULL, $7, $8, $9, $10, $11)",
    )
    .bind(&id)
    .bind(user_id)
    .bind(name)
    .bind(&material.prefix)
    .bind(&material.hash)
    .bind(&ts)
    .bind(spend_limit)
    .bind(&interval)
    .bind(include_oauth)
    .bind(device_id)
    .bind(launch)
    .execute(db)
    .await?;
    Ok(CreatedKey {
        plaintext: material.plaintext,
        row: ApiKeyRow {
            id,
            user_id: user_id.to_string(),
            name: name.to_string(),
            key_prefix: material.prefix,
            key_hash: material.hash,
            created_at: ts,
            last_used_at: None,
            spend_limit,
            spend_limit_interval: interval,
            spend_limit_include_oauth: include_oauth,
            device_id: device_id.map(str::to_string),
        },
    })
}

/// Rename and/or replace the limit fields in one statement, returning the stored row. Unlike
/// the COALESCE convention elsewhere, the limit fields are written verbatim when `limits` is
/// given — `spend_limit: None` must *clear* a limit, which COALESCE cannot express. `None`
/// means no such key for this user.
pub async fn update_key(
    db: &PgPool,
    user_id: &str,
    key_id: &str,
    name: Option<&str>,
    limits: Option<SpendLimitFields>,
) -> Result<Option<ApiKeyRow>, sqlx::Error> {
    sqlx::query_as::<_, ApiKeyRow>(
        "UPDATE api_keys SET
           name = COALESCE($1, name),
           spend_limit = CASE WHEN $2 THEN $3 ELSE spend_limit END,
           spend_limit_interval = CASE WHEN $2 THEN $4 ELSE spend_limit_interval END,
           spend_limit_include_oauth = CASE WHEN $2 THEN $5 ELSE spend_limit_include_oauth END
         WHERE id = $6 AND user_id = $7
         RETURNING id, user_id, name, key_prefix, key_hash, created_at, last_used_at,
                   spend_limit, spend_limit_interval, spend_limit_include_oauth, device_id",
    )
    .bind(name)
    .bind(limits.is_some())
    .bind(limits.as_ref().and_then(|l| l.spend_limit))
    .bind(limits.as_ref().map(|l| l.spend_limit_interval.as_str()))
    .bind(limits.as_ref().map(|l| i32::from(l.spend_limit_include_oauth)))
    .bind(key_id)
    .bind(user_id)
    .fetch_optional(db)
    .await
}

pub async fn delete_key(db: impl PgExecutor<'_>, user_id: &str, key_id: &str) -> Result<bool, sqlx::Error> {
    let r = sqlx::query("DELETE FROM api_keys WHERE id = $1 AND user_id = $2")
        .bind(key_id)
        .bind(user_id)
        .execute(db)
        .await?;
    Ok(r.rows_affected() > 0)
}

/// Revoke a key **this device minted** (`DELETE /cli/v1/keys/:id`): a key another device or the
/// web UI created is `false` here, exactly like a foreign user's key.
pub async fn delete_key_for_device(db: &PgPool, user_id: &str, device_id: &str, key_id: &str) -> Result<bool, sqlx::Error> {
    let r = sqlx::query("DELETE FROM api_keys WHERE id = $1 AND user_id = $2 AND device_id = $3")
        .bind(key_id)
        .bind(user_id)
        .bind(device_id)
        .execute(db)
        .await?;
    Ok(r.rows_affected() > 0)
}

/// The CLI device that minted the key, `None` for a key made on the Access page (or a key
/// that is gone).
/// What the connector routes need of a launch key: its name and its minting device's id and
/// name. `None` = no such key, or not a launch key (docs/mcp-connectors.md § Routes).
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct LaunchKey {
    pub name: String,
    pub device_id: Option<String>,
    pub device_name: Option<String>,
}

pub async fn launch_key(db: &PgPool, key_id: &str) -> Result<Option<LaunchKey>, sqlx::Error> {
    sqlx::query_as::<_, LaunchKey>(
        "SELECT k.name, k.device_id, d.name AS device_name
         FROM api_keys k LEFT JOIN cli_devices d ON d.id = k.device_id
         WHERE k.id = $1 AND k.launch = 1 AND k.device_id IS NOT NULL",
    )
    .bind(key_id)
    .fetch_optional(db)
    .await
}

pub async fn find_key_by_hash(db: &PgPool, hash: &str) -> Result<Option<ApiKeyRow>, sqlx::Error> {
    sqlx::query_as::<_, ApiKeyRow>("SELECT * FROM api_keys WHERE key_hash = $1")
        .bind(hash)
        .fetch_optional(db)
        .await
}

/// Stamps `last_used_at`; runs off the request path, in a background task.
pub async fn touch_key(db: &PgPool, key_id: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE api_keys SET last_used_at = $1 WHERE id = $2")
        .bind(now_iso())
        .bind(key_id)
        .execute(db)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::keys::hash_api_key;
    use crate::db::test_support::{insert_user, skip_without_db, test_pool};

    #[tokio::test]
    async fn create_list_update_delete() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let user = insert_user(&pool, "k@example.com").await;
        let created = create_key(&pool, &user.id, "first", None).await.unwrap();
        assert!(created.row.id.starts_with("key_"));
        assert_eq!(created.row.spend_limit, None);
        assert_eq!(created.row.spend_limit_interval, "monthly");
        assert_eq!(created.row.spend_limit_include_oauth, 1);
        assert_eq!(created.row.key_hash, hash_api_key(&created.plaintext));

        let found = find_key_by_hash(&pool, &created.row.key_hash).await.unwrap().unwrap();
        assert_eq!(found.id, created.row.id);
        assert_eq!(found.last_used_at, None);
        touch_key(&pool, &created.row.id).await.unwrap();
        assert!(find_key_by_hash(&pool, &created.row.key_hash).await.unwrap().unwrap().last_used_at.is_some());

        // Limits are written verbatim: an explicit None clears.
        let limits = SpendLimitFields { spend_limit: Some(25.0), spend_limit_interval: "weekly".into(), spend_limit_include_oauth: false };
        assert!(update_key(&pool, &user.id, &created.row.id, Some("renamed"), Some(limits)).await.unwrap().is_some());
        let rows = list_keys(&pool, &user.id).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "renamed");
        assert_eq!(rows[0].spend_limit, Some(25.0));
        assert_eq!(rows[0].spend_limit_include_oauth, 0);
        let cleared = SpendLimitFields { spend_limit: None, spend_limit_interval: "monthly".into(), spend_limit_include_oauth: true };
        update_key(&pool, &user.id, &created.row.id, None, Some(cleared)).await.unwrap();
        assert_eq!(list_keys(&pool, &user.id).await.unwrap()[0].spend_limit, None);

        // Another user's key is invisible to both update and delete.
        let other = insert_user(&pool, "other@example.com").await;
        assert!(update_key(&pool, &other.id, &created.row.id, Some("hijack"), None).await.unwrap().is_none());
        assert!(!delete_key(&pool, &other.id, &created.row.id).await.unwrap());
        assert_eq!(list_keys(&pool, &user.id).await.unwrap()[0].name, "renamed");
        assert!(delete_key(&pool, &user.id, &created.row.id).await.unwrap());
        assert!(list_keys(&pool, &user.id).await.unwrap().is_empty());
    }

    /// A device-minted key names its device on the list, can be revoked only by that device
    /// through the device path, and dies with the device (docs/cli.md § Keys and groups).
    #[tokio::test]
    async fn device_keys_follow_their_device() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let user = insert_user(&pool, "devkeys@example.com").await;
        let device = crate::db::cli::insert_cli_device(&pool, &user.id, "my-mac", "h1").await.unwrap();
        let other = crate::db::cli::insert_cli_device(&pool, &user.id, "other-box", "h2").await.unwrap();
        let minted = create_key_for_device(&pool, &user.id, Some(&device.id), "claude-code@my-mac", None).await.unwrap();
        let manual = create_key(&pool, &user.id, "manual", None).await.unwrap();
        assert_eq!(minted.row.device_id.as_deref(), Some(device.id.as_str()));
        assert_eq!(manual.row.device_id, None);

        let listed = list_keys_with_devices(&pool, &user.id).await.unwrap();
        let by_id = |id: &str| listed.iter().find(|k| k.key.id == id).unwrap();
        assert_eq!(by_id(&minted.row.id).device_name.as_deref(), Some("my-mac"));
        assert_eq!(by_id(&manual.row.id).device_name, None);
        let counts = key_counts_by_device(&pool, &user.id).await.unwrap();
        assert_eq!(counts.get(&device.id), Some(&1));
        assert_eq!(counts.get(&other.id), None);

        // Only the minting device may delete it through the device path; a manual key never.
        assert!(!delete_key_for_device(&pool, &user.id, &other.id, &minted.row.id).await.unwrap());
        assert!(!delete_key_for_device(&pool, &user.id, &device.id, &manual.row.id).await.unwrap());
        assert_eq!(list_keys(&pool, &user.id).await.unwrap().len(), 2);

        // Revoking the device cascades to its key and nothing else.
        assert!(crate::db::cli::revoke_cli_device(&pool, &user.id, &device.id).await.unwrap());
        let left = list_keys(&pool, &user.id).await.unwrap();
        assert_eq!(left.iter().map(|k| k.id.as_str()).collect::<Vec<_>>(), vec![manual.row.id.as_str()]);
        assert!(find_key_by_hash(&pool, &minted.row.key_hash).await.unwrap().is_none());
    }

    /// What the API-key middleware does with a presented key: hash it and look the row up.
    async fn authenticates(pool: &PgPool, plaintext: &str) -> bool {
        find_key_by_hash(pool, &hash_api_key(plaintext)).await.unwrap().is_some()
    }

    /// Minting and revoking run inside a caller's transaction and take effect only when it
    /// commits: a rolled-back mint never authenticates, a rolled-back revoke leaves the key
    /// working (docs/auth.md § Client API keys).
    #[tokio::test]
    async fn key_writes_follow_the_callers_transaction() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let user = insert_user(&pool, "tx@example.com").await;

        let mut tx = pool.begin().await.unwrap();
        let rolled_back = create_key(&mut *tx, &user.id, "rolled back", None).await.unwrap();
        tx.rollback().await.unwrap();
        assert!(!authenticates(&pool, &rolled_back.plaintext).await);
        assert!(list_keys(&pool, &user.id).await.unwrap().is_empty());

        let mut tx = pool.begin().await.unwrap();
        let committed = create_key(&mut *tx, &user.id, "committed", None).await.unwrap();
        // Not visible outside the transaction until it commits.
        assert!(!authenticates(&pool, &committed.plaintext).await);
        tx.commit().await.unwrap();
        assert!(authenticates(&pool, &committed.plaintext).await);

        let mut tx = pool.begin().await.unwrap();
        assert!(delete_key(&mut *tx, &user.id, &committed.row.id).await.unwrap());
        tx.rollback().await.unwrap();
        assert!(authenticates(&pool, &committed.plaintext).await);

        let mut tx = pool.begin().await.unwrap();
        assert!(delete_key(&mut *tx, &user.id, &committed.row.id).await.unwrap());
        tx.commit().await.unwrap();
        assert!(!authenticates(&pool, &committed.plaintext).await);
    }

    #[tokio::test]
    async fn list_is_newest_first() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let user = insert_user(&pool, "order@example.com").await;
        let a = create_key(&pool, &user.id, "a", None).await.unwrap().row;
        let b = create_key(&pool, &user.id, "b", None).await.unwrap().row;
        // created_at has millisecond resolution; force a distinguishable order.
        sqlx::query("UPDATE api_keys SET created_at = $1 WHERE id = $2")
            .bind("2020-01-01T00:00:00.000Z")
            .bind(&a.id)
            .execute(&pool)
            .await
            .unwrap();
        let rows = list_keys(&pool, &user.id).await.unwrap();
        assert_eq!(rows.iter().map(|r| r.id.clone()).collect::<Vec<_>>(), vec![b.id, a.id]);
    }
}
