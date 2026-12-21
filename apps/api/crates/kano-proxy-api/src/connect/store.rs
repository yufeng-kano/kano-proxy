//! Codes and the per-app key mapping (docs/app-connect.md § Codes, § One key per user and app).
//!
//! A code is 32 random bytes, base64url, stored as its SHA-256 only, valid for 60 seconds and
//! single use. The exchange is one transaction: consume the code, serialize on the (user, app)
//! pair, mint the key through the core, point the mapping at it and delete the previous key.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use kano_proxy_core::crypto::sha256_hex;
use kano_proxy_core::db::keys::{create_key, delete_key};
use rand::RngCore;
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use subtle::ConstantTimeEq;

use crate::config::ConnectApp;

pub const CODE_TTL_MS: i64 = 60_000;

/// What the approve step binds a code to.
pub struct CodeGrant<'a> {
    pub user_id: &'a str,
    pub client_id: &'a str,
    pub redirect_uri: &'a str,
    pub code_challenge: &'a str,
}

#[derive(Debug, thiserror::Error)]
pub enum ExchangeError {
    /// Unknown, used, expired, or bound to a different app, redirect URI or PKCE challenge.
    #[error("invalid grant")]
    InvalidGrant,
    #[error(transparent)]
    Storage(#[from] sqlx::Error),
}

/// A minted key: who it belongs to and its plaintext, which exists only in this response.
pub struct IssuedKey {
    pub user_id: String,
    pub key_id: String,
    pub plaintext: String,
}

/// An S256 challenge is base64url (no padding) of a 32-byte digest: exactly 43 characters.
pub fn is_s256_challenge(challenge: &str) -> bool {
    challenge.len() == 43 && challenge.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Stores a fresh code for `grant` and returns its plaintext, which only the redirect carries.
pub async fn issue_code(db: &PgPool, grant: &CodeGrant<'_>, now: i64) -> Result<String, sqlx::Error> {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    let code = URL_SAFE_NO_PAD.encode(bytes);
    sqlx::query(
        "INSERT INTO cloud_connect_codes (code_hash, user_id, client_id, redirect_uri, code_challenge, created_at, expires_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(sha256_hex(code.as_bytes()))
    .bind(grant.user_id)
    .bind(grant.client_id)
    .bind(grant.redirect_uri)
    .bind(grant.code_challenge)
    .bind(now)
    .bind(now + CODE_TTL_MS)
    .execute(db)
    .await?;
    Ok(code)
}

/// Exchanges `code` for a new key of `app`, replacing the user's previous key for that app.
/// Either the code is consumed and the new key, the mapping and the old key's removal all
/// commit, or nothing changes. A code presented with the wrong app, redirect URI or verifier
/// is burned without a key, since whoever holds it is not the app it was issued to.
pub async fn exchange(db: &PgPool, app: &ConnectApp, code: &str, redirect_uri: &str, code_verifier: &str, now: i64) -> Result<IssuedKey, ExchangeError> {
    let mut tx = db.begin().await?;
    // Conditional, so of two concurrent exchanges the second waits on the row and then
    // matches nothing.
    let consumed = sqlx::query(
        "UPDATE cloud_connect_codes SET used_at = $2
         WHERE code_hash = $1 AND used_at IS NULL AND expires_at > $2
         RETURNING user_id, client_id, redirect_uri, code_challenge",
    )
    .bind(sha256_hex(code.as_bytes()))
    .bind(now)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(consumed) = consumed else {
        return Err(ExchangeError::InvalidGrant);
    };
    let user_id: String = consumed.get("user_id");
    let challenge: String = consumed.get("code_challenge");
    let verified = URL_SAFE_NO_PAD.encode(Sha256::digest(code_verifier.as_bytes()));
    let bound = consumed.get::<String, _>("client_id") == app.id
        && consumed.get::<String, _>("redirect_uri") == redirect_uri
        && bool::from(verified.as_bytes().ct_eq(challenge.as_bytes()));
    if !bound {
        tx.commit().await?;
        return Err(ExchangeError::InvalidGrant);
    }

    // A transaction-scoped lock on the (user, app) pair rather than `FOR UPDATE` on its row:
    // the row does not exist before the first connect, and two first connects must still
    // serialize so the second sees and deletes the first one's key.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1 || chr(10) || $2, 0))")
        .bind(&user_id)
        .bind(&app.id)
        .execute(&mut *tx)
        .await?;
    let previous: Option<String> = sqlx::query_scalar("SELECT api_key_id FROM cloud_connect_keys WHERE user_id = $1 AND client_id = $2")
        .bind(&user_id)
        .bind(&app.id)
        .fetch_optional(&mut *tx)
        .await?;
    let created = create_key(&mut *tx, &user_id, &app.name, None).await?;
    sqlx::query(
        "INSERT INTO cloud_connect_keys (user_id, client_id, api_key_id, created_at) VALUES ($1, $2, $3, $4)
         ON CONFLICT (user_id, client_id) DO UPDATE SET api_key_id = excluded.api_key_id, created_at = excluded.created_at",
    )
    .bind(&user_id)
    .bind(&app.id)
    .bind(&created.row.id)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    if let Some(previous) = previous {
        delete_key(&mut *tx, &user_id, &previous).await?;
    }
    tx.commit().await?;
    Ok(IssuedKey { user_id, key_id: created.row.id, plaintext: created.plaintext })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connect::routes::tests::{challenge, connect_config, REDIRECT, VERIFIER};
    use crate::test_support::{test_pool, seed_user, skip_without_db};
    use kano_proxy_core::db::keys::list_keys;

    async fn code_for(pool: &PgPool, user_id: &str, now: i64) -> String {
        let challenge = challenge(VERIFIER);
        let grant = CodeGrant { user_id, client_id: "example-app", redirect_uri: REDIRECT, code_challenge: &challenge };
        issue_code(pool, &grant, now).await.expect("code")
    }

    async fn count(pool: &PgPool, sql: &str) -> i64 {
        sqlx::query_scalar(sql).fetch_one(pool).await.expect("count")
    }

    #[test]
    fn only_a_43_character_base64url_challenge_is_s256() {
        assert!(is_s256_challenge(&challenge(VERIFIER)));
        for bad in ["", "plain-verifier", &"a".repeat(44), &format!("{}=", &challenge(VERIFIER)[..42]), &format!("{}+", &challenge(VERIFIER)[..42])] {
            assert!(!is_s256_challenge(bad), "{bad}");
        }
    }

    #[tokio::test]
    async fn the_code_is_stored_only_as_its_hash() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        seed_user(&pool, "a").await;
        let code = code_for(&pool, "a", 1_000).await;
        assert_eq!(URL_SAFE_NO_PAD.decode(&code).expect("base64url").len(), 32);
        let stored: String = sqlx::query_scalar("SELECT code_hash FROM cloud_connect_codes").fetch_one(&pool).await.expect("row");
        assert_ne!(stored, code);
        assert_eq!(stored, sha256_hex(code.as_bytes()));
    }

    #[tokio::test]
    async fn concurrent_exchanges_of_one_code_mint_exactly_one_key() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        seed_user(&pool, "a").await;
        let now = 1_000;
        let code = code_for(&pool, "a", now).await;
        let app = connect_config().connect_apps[0].clone();
        let attempts = (0..8).map(|_| {
            let (pool, app, code) = (pool.clone(), app.clone(), code.clone());
            tokio::spawn(async move { exchange(&pool, &app, &code, REDIRECT, VERIFIER, now + 1).await })
        });
        let results = futures::future::join_all(attempts).await;
        let won = results.iter().filter(|r| r.as_ref().expect("task").is_ok()).count();
        let refused = results.iter().filter(|r| matches!(r.as_ref().expect("task"), Err(ExchangeError::InvalidGrant))).count();
        assert_eq!((won, refused), (1, 7));
        assert_eq!(list_keys(&pool, "a").await.expect("keys").len(), 1);
    }

    #[tokio::test]
    async fn concurrent_first_connects_leave_one_key_and_one_mapping() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        seed_user(&pool, "a").await;
        let now = 1_000;
        let app = connect_config().connect_apps[0].clone();
        let mut codes = Vec::new();
        for _ in 0..4 {
            codes.push(code_for(&pool, "a", now).await);
        }
        let attempts = codes.into_iter().map(|code| {
            let (pool, app) = (pool.clone(), app.clone());
            tokio::spawn(async move { exchange(&pool, &app, &code, REDIRECT, VERIFIER, now + 1).await })
        });
        for result in futures::future::join_all(attempts).await {
            assert!(result.expect("task").is_ok(), "every distinct code is a valid connect");
        }
        // Each later exchange revoked the one before it: no orphaned key survives.
        let keys = list_keys(&pool, "a").await.expect("keys");
        assert_eq!(keys.len(), 1);
        let mapped: String = sqlx::query_scalar("SELECT api_key_id FROM cloud_connect_keys").fetch_one(&pool).await.expect("one mapping");
        assert_eq!(mapped, keys[0].id);
    }

    #[tokio::test]
    async fn a_failure_after_minting_rolls_back_the_key_and_keeps_the_code() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        seed_user(&pool, "a").await;
        let now = 1_000;
        let code = code_for(&pool, "a", now).await;
        let app = connect_config().connect_apps[0].clone();
        // Fail the step after the key insert, inside this throwaway database only.
        sqlx::raw_sql(
            "CREATE FUNCTION refuse() RETURNS trigger AS $$ BEGIN RAISE EXCEPTION 'refused'; END $$ LANGUAGE plpgsql;
             CREATE TRIGGER refuse BEFORE INSERT ON cloud_connect_keys FOR EACH ROW EXECUTE FUNCTION refuse();",
        )
        .execute(&pool)
        .await
        .expect("trigger");

        assert!(matches!(exchange(&pool, &app, &code, REDIRECT, VERIFIER, now + 1).await, Err(ExchangeError::Storage(_))));
        assert_eq!(count(&pool, "SELECT COUNT(*) FROM api_keys").await, 0, "the minted key rolled back with the mapping");
        assert_eq!(count(&pool, "SELECT COUNT(*) FROM cloud_connect_codes WHERE used_at IS NULL").await, 1, "the code was not spent");

        sqlx::raw_sql("DROP TRIGGER refuse ON cloud_connect_keys").execute(&pool).await.expect("drop");
        assert!(exchange(&pool, &app, &code, REDIRECT, VERIFIER, now + 2).await.is_ok());
    }
}
