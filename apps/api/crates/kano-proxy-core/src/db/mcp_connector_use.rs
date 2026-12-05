//! `mcp_connector_use` rows: one per launch key and claude.ai connector, counting the calls the
//! group's MCP relay passed on (docs/mcp-connectors.md § What is recorded). The key, device and
//! account ids are plain text so the record outlives the key's session and its device.

use serde::Serialize;
use sqlx::PgPool;

use crate::ids::{new_id, now_iso};

/// Who called which connector, as the relay knows it at the call.
#[derive(Debug, Clone)]
pub struct ConnectorCall<'a> {
    pub user_id: &'a str,
    pub api_key_id: &'a str,
    pub api_key_name: &'a str,
    pub device_id: Option<&'a str>,
    pub device_name: Option<&'a str>,
    pub account_id: &'a str,
    pub account_label: Option<&'a str>,
    pub server_id: &'a str,
    pub server_name: Option<&'a str>,
    pub failed: bool,
}

/// One relayed call: a new row for the key and connector, or one more call on it. The names stay
/// as they were at first use, except a connector name the row did not have yet (or a newer one).
pub async fn record_call(db: &PgPool, call: &ConnectorCall<'_>) -> Result<(), sqlx::Error> {
    let ts = now_iso();
    sqlx::query(
        "INSERT INTO mcp_connector_use (id, user_id, api_key_id, api_key_name, device_id, device_name, account_id,
                                        account_label, server_id, server_name, calls, failures, first_used_at, last_used_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 1, $11, $12, $12)
         ON CONFLICT (api_key_id, server_id) DO UPDATE SET
           calls = mcp_connector_use.calls + 1,
           failures = mcp_connector_use.failures + EXCLUDED.failures,
           last_used_at = EXCLUDED.last_used_at,
           server_name = COALESCE(EXCLUDED.server_name, mcp_connector_use.server_name)",
    )
    .bind(new_id("mcpuse"))
    .bind(call.user_id)
    .bind(call.api_key_id)
    .bind(call.api_key_name)
    .bind(call.device_id)
    .bind(call.device_name)
    .bind(call.account_id)
    .bind(call.account_label)
    .bind(call.server_id)
    .bind(call.server_name)
    .bind(i32::from(call.failed))
    .bind(&ts)
    .execute(db)
    .await?;
    Ok(())
}

/// A row as the Access page reads it: no key, device or account id ever leaves the server.
#[derive(Debug, Clone, PartialEq, Serialize, sqlx::FromRow)]
pub struct ConnectorUse {
    pub server_id: String,
    pub server_name: Option<String>,
    pub api_key_name: String,
    /// The key still exists — for a launch key, a session running now or one that died.
    pub key_live: bool,
    pub device_name: Option<String>,
    pub account_label: Option<String>,
    pub calls: i32,
    pub failures: i32,
    pub first_used_at: String,
    pub last_used_at: String,
}

/// The user's rows, latest call first, at most `limit`.
pub async fn list_for_user(db: &PgPool, user_id: &str, limit: i64) -> Result<Vec<ConnectorUse>, sqlx::Error> {
    sqlx::query_as::<_, ConnectorUse>(
        "SELECT u.server_id, u.server_name, u.api_key_name,
                EXISTS (SELECT 1 FROM api_keys k WHERE k.id = u.api_key_id) AS key_live,
                u.device_name, u.account_label, u.calls, u.failures, u.first_used_at, u.last_used_at
         FROM mcp_connector_use u
         WHERE u.user_id = $1
         ORDER BY u.last_used_at DESC, u.id
         LIMIT $2",
    )
    .bind(user_id)
    .bind(limit)
    .fetch_all(db)
    .await
}

/// Retention: rows whose last call is older than `cutoff` (an ISO timestamp) go.
pub async fn delete_idle_before(db: &PgPool, cutoff: &str) -> Result<u64, sqlx::Error> {
    Ok(sqlx::query("DELETE FROM mcp_connector_use WHERE last_used_at < $1").bind(cutoff).execute(db).await?.rows_affected())
}
