//! `/api/connect/*` (docs/app-connect.md § Flow).
//!
//! `clients/:id` and `approve` serve the signed-in authorize page and sit behind the shared
//! session + Origin gate. `token` is the app backend's server-to-server call: no session, no
//! gate, client authentication by secret, OAuth-shaped error bodies. Every response is
//! `no-store`. Codes, verifiers, client secrets and keys never reach a log line.

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, Query, Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use http_body_util::BodyExt;
use kano_proxy_core::auth::session::SessionUser;
use kano_proxy_core::AppState;
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use super::store::{exchange, is_s256_challenge, issue_code, CodeGrant, ExchangeError};
use crate::config::{ServerConfig, ConnectApp};
use crate::http::errors::api_error;
use crate::http::guard::{check, no_store};

const UNAUTHORIZED: &str = "Sign in to connect an app";
const UNAVAILABLE: &str = "App connect is unavailable";
const INVALID: &str = "Invalid connect request";

pub fn connect_routes(config: Arc<ServerConfig>) -> Router<AppState> {
    let approve_config = config.clone();
    let token_config = config.clone();
    Router::new()
        .route(
            "/api/connect/clients/{id}",
            get(move |State(state): State<AppState>, Path(id): Path<String>, Query(query): Query<HashMap<String, String>>, req: Request| {
                let config = config.clone();
                async move { client(state, config, id, query, req).await }
            }),
        )
        .route(
            "/api/connect/approve",
            post(move |State(state): State<AppState>, req: Request| {
                let config = approve_config.clone();
                async move { approve(state, config, req).await }
            }),
        )
        .route(
            "/api/connect/token",
            post(move |State(state): State<AppState>, headers: HeaderMap, body: Bytes| {
                let config = token_config.clone();
                async move { token(state, config, headers, body).await }
            }),
        )
}

/// The registered app with this id, only if `redirect_uri` is its URI byte for byte.
fn registered<'a>(config: &'a ServerConfig, client_id: &str, redirect_uri: &str) -> Option<&'a ConnectApp> {
    config.connect_apps.iter().find(|app| app.id == client_id && app.redirect_uri == redirect_uri)
}

/// What the authorize page shows. Unknown app and mismatched redirect URI answer the same 404,
/// so the page shows an error and never learns a URI it could redirect to.
async fn client(state: AppState, config: Arc<ServerConfig>, id: String, query: HashMap<String, String>, mut req: Request) -> Response {
    if let Some(refusal) = check(&state, &mut req, UNAUTHORIZED).await {
        return refusal;
    }
    if config.connect_apps.is_empty() {
        return api_error(StatusCode::SERVICE_UNAVAILABLE, UNAVAILABLE);
    }
    match registered(&config, &id, query.get("redirect_uri").map(String::as_str).unwrap_or_default()) {
        Some(app) => no_store(Json(json!({ "id": app.id, "name": app.name })).into_response()),
        None => api_error(StatusCode::NOT_FOUND, INVALID),
    }
}

#[derive(Deserialize)]
struct ApproveBody {
    client_id: String,
    redirect_uri: String,
    state: String,
    code_challenge: String,
    code_challenge_method: String,
}

async fn approve(state: AppState, config: Arc<ServerConfig>, mut req: Request) -> Response {
    if let Some(refusal) = check(&state, &mut req, UNAUTHORIZED).await {
        return refusal;
    }
    let user = req.extensions().get::<SessionUser>().cloned().expect("check inserted the session").user;
    if config.connect_apps.is_empty() {
        return api_error(StatusCode::SERVICE_UNAVAILABLE, UNAVAILABLE);
    }
    let Ok(bytes) = req.into_body().collect().await.map(|body| body.to_bytes()) else {
        return api_error(StatusCode::BAD_REQUEST, INVALID);
    };
    let Ok(body) = serde_json::from_slice::<ApproveBody>(&bytes) else {
        return api_error(StatusCode::BAD_REQUEST, INVALID);
    };
    let Some(app) = registered(&config, &body.client_id, &body.redirect_uri) else {
        return api_error(StatusCode::BAD_REQUEST, INVALID);
    };
    if body.state.is_empty() || body.code_challenge_method != "S256" || !is_s256_challenge(&body.code_challenge) {
        return api_error(StatusCode::BAD_REQUEST, INVALID);
    }
    let grant = CodeGrant { user_id: &user.id, client_id: &app.id, redirect_uri: &app.redirect_uri, code_challenge: &body.code_challenge };
    let code = match issue_code(state.pool(), &grant, state.now_ms()).await {
        Ok(code) => code,
        Err(error) => {
            tracing::error!(%error, client_id = %app.id, user_id = %user.id, "app connect: storing the code failed");
            return api_error(StatusCode::SERVICE_UNAVAILABLE, "Try again shortly");
        }
    };
    // The registered URI parsed at start, so this cannot fail.
    let mut redirect = url::Url::parse(&app.redirect_uri).expect("validated at start");
    redirect.query_pairs_mut().append_pair("code", &code).append_pair("state", &body.state);
    tracing::info!(client_id = %app.id, user_id = %user.id, "app connect: approved");
    no_store(Json(json!({ "redirect_to": redirect.as_str() })).into_response())
}

fn oauth_error(status: StatusCode, error: &str) -> Response {
    no_store((status, Json(json!({ "error": error }))).into_response())
}

/// The registered app whose secret's SHA-256 matches, compared in constant time.
fn authenticate<'a>(config: &'a ServerConfig, client_id: Option<&str>, client_secret: Option<&str>) -> Option<&'a ConnectApp> {
    let app = config.connect_apps.iter().find(|app| Some(app.id.as_str()) == client_id)?;
    let presented = Sha256::digest(client_secret?.as_bytes());
    bool::from(presented.as_slice().ct_eq(&app.secret_sha256)).then_some(app)
}

async fn token(state: AppState, config: Arc<ServerConfig>, headers: HeaderMap, body: Bytes) -> Response {
    let form_encoded = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(';').next().unwrap_or_default().trim().eq_ignore_ascii_case("application/x-www-form-urlencoded"));
    if !form_encoded {
        return oauth_error(StatusCode::BAD_REQUEST, "invalid_request");
    }
    // RFC 6749 § 3.2: a parameter sent twice is a malformed request, not "the last one wins".
    let mut form: HashMap<String, String> = HashMap::new();
    for (name, value) in url::form_urlencoded::parse(&body) {
        if form.insert(name.into_owned(), value.into_owned()).is_some() {
            return oauth_error(StatusCode::BAD_REQUEST, "invalid_request");
        }
    }
    let param = |name: &str| form.get(name).map(String::as_str).filter(|v| !v.is_empty());

    match param("grant_type") {
        None => return oauth_error(StatusCode::BAD_REQUEST, "invalid_request"),
        Some("authorization_code") => {}
        Some(_) => return oauth_error(StatusCode::BAD_REQUEST, "unsupported_grant_type"),
    }
    let Some(app) = authenticate(&config, param("client_id"), param("client_secret")) else {
        tracing::warn!("app connect: client authentication failed");
        return oauth_error(StatusCode::UNAUTHORIZED, "invalid_client");
    };
    let (Some(code), Some(redirect_uri), Some(verifier)) = (param("code"), param("redirect_uri"), param("code_verifier")) else {
        return oauth_error(StatusCode::BAD_REQUEST, "invalid_request");
    };
    match exchange(state.pool(), app, code, redirect_uri, verifier, state.now_ms()).await {
        Ok(issued) => {
            tracing::info!(client_id = %app.id, user_id = %issued.user_id, key_id = %issued.key_id, "app connect: key issued");
            no_store(Json(json!({ "access_token": issued.plaintext, "token_type": "bearer" })).into_response())
        }
        Err(ExchangeError::InvalidGrant) => {
            tracing::warn!(client_id = %app.id, "app connect: invalid grant");
            oauth_error(StatusCode::BAD_REQUEST, "invalid_grant")
        }
        Err(ExchangeError::Storage(error)) => {
            tracing::error!(%error, client_id = %app.id, "app connect: exchange failed");
            oauth_error(StatusCode::INTERNAL_SERVER_ERROR, "server_error")
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::test_support::{test_pool, mock_state, seed_user, session_for, skip_without_db, TEST_APP_URL};
    use axum::body::Body;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use base64::Engine;
    use kano_proxy_core::crypto::keys::hash_api_key;
    use kano_proxy_core::db::keys::{delete_key, find_key_by_hash, list_keys};
    use serde_json::Value;
    use sqlx::PgPool;
    use tower::ServiceExt;

    pub const REDIRECT: &str = "https://example-app.example.test/api/kano/callback";
    pub const SECRET: &str = "example-app-client-secret";
    pub const OTHER_SECRET: &str = "other-client-secret";
    pub const VERIFIER: &str = "a-verifier-of-at-least-forty-three-characters-0123456789";

    pub fn challenge(verifier: &str) -> String {
        URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
    }

    pub fn connect_config() -> ServerConfig {
        let app = |id: &str, name: &str, redirect: &str, secret: &str| ConnectApp {
            id: id.into(),
            name: name.into(),
            redirect_uri: redirect.into(),
            secret_sha256: Sha256::digest(secret.as_bytes()).into(),
        };
        ServerConfig {
            connect_apps: vec![
                app("example-app", "Example App", REDIRECT, SECRET),
                app("other", "Other", "https://other.example.test/callback", OTHER_SECRET),
            ],
            ..Default::default()
        }
    }

    fn router(state: AppState, config: ServerConfig, user: Option<SessionUser>) -> Router {
        connect_routes(Arc::new(config))
            .layer(axum::middleware::from_fn(move |mut req: Request, next: axum::middleware::Next| {
                let user = user.clone();
                async move {
                    if let Some(user) = user {
                        req.extensions_mut().insert(user);
                    }
                    next.run(req).await
                }
            }))
            .with_state(state)
    }

    async fn body_of(response: Response) -> Value {
        let bytes = response.into_body().collect().await.expect("body").to_bytes();
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    }

    fn approve_request(origin: Option<&str>, body: Value) -> Request {
        let mut builder = Request::post("/api/connect/approve").header("content-type", "application/json");
        if let Some(origin) = origin {
            builder = builder.header("origin", origin);
        }
        builder.body(Body::from(body.to_string())).expect("request")
    }

    fn approve_body(client_id: &str, redirect_uri: &str) -> Value {
        json!({
            "client_id": client_id,
            "redirect_uri": redirect_uri,
            "state": "opaque-state",
            "code_challenge": challenge(VERIFIER),
            "code_challenge_method": "S256",
        })
    }

    /// Approves as `user` and returns the code from the redirect, after checking the redirect
    /// goes to the registered URI with the caller's state.
    async fn approve_code(state: &AppState, user: &kano_proxy_core::db::users::UserRow) -> String {
        let response = router(state.clone(), connect_config(), Some(session_for(user)))
            .oneshot(approve_request(Some(TEST_APP_URL), approve_body("example-app", REDIRECT)))
            .await
            .expect("response");
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers().get("cache-control").expect("header"), "no-store");
        let redirect = url::Url::parse(body_of(response).await["redirect_to"].as_str().expect("redirect_to")).expect("url");
        assert!(redirect.as_str().starts_with(&format!("{REDIRECT}?")));
        let query: HashMap<String, String> = redirect.query_pairs().into_owned().collect();
        assert_eq!(query.get("state").map(String::as_str), Some("opaque-state"));
        query.get("code").cloned().expect("code")
    }

    fn token_request(pairs: &[(&str, &str)]) -> Request {
        let body = url::form_urlencoded::Serializer::new(String::new()).extend_pairs(pairs).finish();
        Request::post("/api/connect/token")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from(body))
            .expect("request")
    }

    fn token_pairs(code: &str) -> Vec<(&str, &str)> {
        vec![
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", REDIRECT),
            ("client_id", "example-app"),
            ("client_secret", SECRET),
            ("code_verifier", VERIFIER),
        ]
    }

    fn with<'a>(mut pairs: Vec<(&'a str, &'a str)>, name: &'a str, value: &'a str) -> Vec<(&'a str, &'a str)> {
        pairs.iter_mut().filter(|(n, _)| *n == name).for_each(|pair| pair.1 = value);
        pairs
    }

    /// Calls the token route with no session at all, as the app's backend does.
    async fn exchange_with(state: &AppState, pairs: &[(&str, &str)]) -> (StatusCode, Value) {
        let response = router(state.clone(), connect_config(), None).oneshot(token_request(pairs)).await.expect("response");
        assert_eq!(response.headers().get("cache-control").expect("header"), "no-store");
        (response.status(), body_of(response).await)
    }

    async fn authenticates(pool: &PgPool, plaintext: &str) -> bool {
        find_key_by_hash(pool, &hash_api_key(plaintext)).await.expect("lookup").is_some()
    }

    async fn count(pool: &PgPool, sql: &str) -> i64 {
        sqlx::query_scalar(sql).fetch_one(pool).await.expect("count")
    }

    #[tokio::test]
    async fn approve_requires_the_session_and_the_app_origin_and_stores_nothing_otherwise() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let user = seed_user(&pool, "a").await;
        let (state, _) = mock_state(pool.clone());
        let body = approve_body("example-app", REDIRECT);

        let anonymous = router(state.clone(), connect_config(), None).oneshot(approve_request(Some(TEST_APP_URL), body.clone())).await.expect("response");
        assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);
        for origin in [None, Some("https://evil.example")] {
            let refused = router(state.clone(), connect_config(), Some(session_for(&user))).oneshot(approve_request(origin, body.clone())).await.expect("response");
            assert_eq!(refused.status(), StatusCode::FORBIDDEN, "origin {origin:?}");
        }
        assert_eq!(count(&pool, "SELECT COUNT(*) FROM cloud_connect_codes").await, 0);
    }

    #[tokio::test]
    async fn an_unknown_app_or_a_mismatched_redirect_never_yields_a_redirect() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let user = seed_user(&pool, "a").await;
        let (state, _) = mock_state(pool.clone());
        let signed_in = || router(state.clone(), connect_config(), Some(session_for(&user)));
        let lookup = |id: &str, redirect: &str| {
            let uri = format!("/api/connect/clients/{id}?{}", url::form_urlencoded::Serializer::new(String::new()).append_pair("redirect_uri", redirect).finish());
            Request::get(uri).body(Body::empty()).expect("request")
        };

        let found = signed_in().oneshot(lookup("example-app", REDIRECT)).await.expect("response");
        assert_eq!(found.status(), StatusCode::OK);
        assert_eq!(body_of(found).await, json!({ "id": "example-app", "name": "Example App" }));
        let anonymous = router(state.clone(), connect_config(), None).oneshot(lookup("example-app", REDIRECT)).await.expect("response");
        assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);

        // Exact match only: a prefix, a suffix or another app's URI is not the registered one.
        for (id, redirect) in [
            ("unknown", REDIRECT),
            ("example-app", "https://evil.example/api/kano/callback"),
            ("example-app", "https://example-app.example.test/api/kano/callback/../../evil"),
            ("example-app", "https://example-app.example.test/api/kano/callback?next=evil"),
            ("example-app", "https://other.example.test/callback"),
        ] {
            let response = signed_in().oneshot(lookup(id, redirect)).await.expect("response");
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{id} {redirect}");
            assert!(body_of(response).await.get("name").is_none());

            let response = signed_in().oneshot(approve_request(Some(TEST_APP_URL), approve_body(id, redirect))).await.expect("response");
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{id} {redirect}");
            assert!(body_of(response).await.get("redirect_to").is_none());
        }
        // A missing state or a method other than S256 is refused the same way.
        for (field, value) in [("state", json!("")), ("code_challenge_method", json!("plain")), ("code_challenge", json!("short"))] {
            let mut body = approve_body("example-app", REDIRECT);
            body[field] = value;
            let response = signed_in().oneshot(approve_request(Some(TEST_APP_URL), body)).await.expect("response");
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{field}");
            assert!(body_of(response).await.get("redirect_to").is_none());
        }
        assert_eq!(count(&pool, "SELECT COUNT(*) FROM cloud_connect_codes").await, 0);

        // Unconfigured: the page says unavailable and the token route knows no client.
        let off = router(state.clone(), ServerConfig::default(), Some(session_for(&user))).oneshot(lookup("example-app", REDIRECT)).await.expect("response");
        assert_eq!(off.status(), StatusCode::SERVICE_UNAVAILABLE);
        let response = router(state, ServerConfig::default(), None).oneshot(token_request(&token_pairs("any"))).await.expect("response");
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(body_of(response).await, json!({ "error": "invalid_client" }));
    }

    #[tokio::test]
    async fn a_code_buys_one_working_key_once() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let user = seed_user(&pool, "a").await;
        let (state, _) = mock_state(pool.clone());
        let code = approve_code(&state, &user).await;
        // Approval alone mints nothing.
        assert!(list_keys(&pool, "a").await.expect("keys").is_empty());

        let (status, body) = exchange_with(&state, &token_pairs(&code)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["token_type"], "bearer");
        assert!(body.get("refresh_token").is_none() && body.get("expires_in").is_none());
        let key = body["access_token"].as_str().expect("key").to_string();
        assert!(authenticates(&pool, &key).await);
        let keys = list_keys(&pool, "a").await.expect("keys");
        assert_eq!(keys.len(), 1);
        assert_eq!((keys[0].name.as_str(), keys[0].spend_limit, keys[0].spend_limit_include_oauth), ("Example App", None, 1));

        let (status, body) = exchange_with(&state, &token_pairs(&code)).await;
        assert_eq!((status, body), (StatusCode::BAD_REQUEST, json!({ "error": "invalid_grant" })));
        assert_eq!(list_keys(&pool, "a").await.expect("keys").len(), 1);
    }

    #[tokio::test]
    async fn an_expired_code_is_refused_and_mints_nothing() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let user = seed_user(&pool, "a").await;
        let (state, _) = mock_state(pool.clone());
        let code = approve_code(&state, &user).await;
        sqlx::query("UPDATE cloud_connect_codes SET expires_at = $1").bind(state.now_ms()).execute(&pool).await.expect("age");
        let (status, body) = exchange_with(&state, &token_pairs(&code)).await;
        assert_eq!((status, body), (StatusCode::BAD_REQUEST, json!({ "error": "invalid_grant" })));
        assert_eq!(count(&pool, "SELECT COUNT(*) FROM api_keys").await, 0);
    }

    #[tokio::test]
    async fn a_mismatched_exchange_mints_nothing_and_only_client_authentication_spares_the_code() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let user = seed_user(&pool, "a").await;
        let (state, _) = mock_state(pool.clone());

        // A wrong secret fails client authentication before the code is looked at.
        let code = approve_code(&state, &user).await;
        for (name, value) in [("client_secret", "wrong"), ("client_secret", ""), ("client_id", "unknown")] {
            let (status, body) = exchange_with(&state, &with(token_pairs(&code), name, value)).await;
            assert_eq!((status, body), (StatusCode::UNAUTHORIZED, json!({ "error": "invalid_client" })), "{name}={value}");
        }
        assert_eq!(exchange_with(&state, &token_pairs(&code)).await.0, StatusCode::OK, "client authentication failures leave the code usable");

        // Another registered app, a different redirect URI or the wrong verifier: refused, and
        // the code is burned, so the right parameters afterwards are refused too.
        let other = [("client_id", "other"), ("client_secret", OTHER_SECRET)];
        for mismatch in [
            other.to_vec(),
            vec![("redirect_uri", "https://example-app.example.test/api/kano/callback/")],
            vec![("code_verifier", "another-verifier-of-at-least-forty-three-characters")],
        ] {
            let code = approve_code(&state, &user).await;
            let pairs = mismatch.iter().fold(token_pairs(&code), |pairs, (name, value)| with(pairs, name, value));
            let (status, body) = exchange_with(&state, &pairs).await;
            assert_eq!((status, body), (StatusCode::BAD_REQUEST, json!({ "error": "invalid_grant" })), "{mismatch:?}");
            assert_eq!(exchange_with(&state, &token_pairs(&code)).await.0, StatusCode::BAD_REQUEST, "{mismatch:?} burns the code");
        }
        assert_eq!(count(&pool, "SELECT COUNT(*) FROM api_keys").await, 1, "only the first, correct exchange minted a key");
        assert_eq!(count(&pool, "SELECT COUNT(*) FROM cloud_connect_keys").await, 1);
    }

    #[tokio::test]
    async fn malformed_token_requests_get_oauth_errors() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let (state, _) = mock_state(pool);
        let code = "unused";
        let mut missing = token_pairs(code);
        missing.retain(|(name, _)| *name != "code_verifier");
        let mut duplicated = token_pairs(code);
        duplicated.push(("code", "second"));
        for (pairs, expected) in [
            (with(token_pairs(code), "grant_type", "refresh_token"), "unsupported_grant_type"),
            (with(token_pairs(code), "grant_type", ""), "invalid_request"),
            (missing, "invalid_request"),
            (duplicated, "invalid_request"),
        ] {
            let (status, body) = exchange_with(&state, &pairs).await;
            assert_eq!((status, body), (StatusCode::BAD_REQUEST, json!({ "error": expected })), "{pairs:?}");
        }
        // JSON is not the token endpoint's encoding.
        let json_body = Request::post("/api/connect/token")
            .header("content-type", "application/json")
            .body(Body::from(json!({ "grant_type": "authorization_code" }).to_string()))
            .expect("request");
        let response = router(state, connect_config(), None).oneshot(json_body).await.expect("response");
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(body_of(response).await, json!({ "error": "invalid_request" }));
    }

    #[tokio::test]
    async fn reconnecting_replaces_the_key_and_deleting_it_drops_the_mapping() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let user = seed_user(&pool, "a").await;
        let (state, _) = mock_state(pool.clone());
        let connect = || async {
            let code = approve_code(&state, &user).await;
            let (status, body) = exchange_with(&state, &token_pairs(&code)).await;
            assert_eq!(status, StatusCode::OK);
            body["access_token"].as_str().expect("key").to_string()
        };

        let first = connect().await;
        let second = connect().await;
        assert!(!authenticates(&pool, &first).await, "the previous key is revoked");
        assert!(authenticates(&pool, &second).await);
        let keys = list_keys(&pool, "a").await.expect("keys");
        assert_eq!(keys.len(), 1);
        let mapped: String = sqlx::query_scalar("SELECT api_key_id FROM cloud_connect_keys WHERE user_id = 'a' AND client_id = 'example-app'")
            .fetch_one(&pool)
            .await
            .expect("one mapping row");
        assert_eq!(mapped, keys[0].id);

        // Deleting the key on the Access page goes through the same core function.
        assert!(delete_key(&pool, "a", &keys[0].id).await.expect("delete"));
        assert_eq!(count(&pool, "SELECT COUNT(*) FROM cloud_connect_keys").await, 0);
        let third = connect().await;
        assert!(authenticates(&pool, &third).await);
        assert_eq!(list_keys(&pool, "a").await.expect("keys").len(), 1);
    }
}
