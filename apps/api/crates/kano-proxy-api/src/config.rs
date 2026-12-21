//! The server binary's own process configuration: the first-party apps of `connect` and the
//! public site switch.
//!
//! The core owns everything else through `kano_proxy_core::CoreConfig`. An empty or unset
//! `CONNECT_APPS_JSON` disables app connect; a malformed one stops the process at start, so a
//! typo never ships as a silently broken connect flow (docs/app-connect.md § Registered apps).
//! `PUBLIC_SITE` is `true`, `false` or empty; anything else stops the process at start too
//! (docs/public-pages.md).

use std::env;

use anyhow::{bail, Context};
use serde::Deserialize;

#[derive(Debug, Clone, Default)]
pub struct ServerConfig {
    /// First-party apps allowed to connect; empty disables the feature.
    pub connect_apps: Vec<ConnectApp>,
    /// `PUBLIC_SITE=true`: this instance serves the public, so its usage notice names the
    /// operator's Terms of Service and Privacy Notice (docs/public-pages.md). Off by default.
    pub public_site: bool,
}

/// One entry of `CONNECT_APPS_JSON`. Only the client secret's SHA-256 is held.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectApp {
    pub id: String,
    pub name: String,
    pub redirect_uri: String,
    pub secret_sha256: [u8; 32],
}

fn opt(name: &str) -> Option<String> {
    env::var(name).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

/// Parses `CONNECT_APPS_JSON`. `None` or blank is no apps. Errors name the entry and field but
/// never echo a value.
pub fn parse_connect_apps(raw: Option<&str>) -> anyhow::Result<Vec<ConnectApp>> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Entry {
        id: String,
        name: String,
        redirect_uri: String,
        secret_sha256: String,
    }
    let Some(raw) = raw.map(str::trim).filter(|raw| !raw.is_empty()) else {
        return Ok(Vec::new());
    };
    // serde_json's message quotes what it found (`invalid type: string "…"`), and anyhow prints
    // the whole cause chain at exit, so only the position is kept.
    let entries: Vec<Entry> = serde_json::from_str(raw)
        .map_err(|error| anyhow::anyhow!("CONNECT_APPS_JSON is not a JSON array of apps (line {}, column {})", error.line(), error.column()))?;
    let mut apps: Vec<ConnectApp> = Vec::with_capacity(entries.len());
    for (index, entry) in entries.into_iter().enumerate() {
        if entry.id.trim().is_empty() || entry.name.trim().is_empty() {
            bail!("CONNECT_APPS_JSON[{index}]: id and name must not be empty");
        }
        if apps.iter().any(|app| app.id == entry.id) {
            bail!("CONNECT_APPS_JSON[{index}]: duplicate id");
        }
        // The page and the server append `code`/`error` and `state` to this URI, so it must be
        // an absolute URL without a fragment.
        match url::Url::parse(&entry.redirect_uri) {
            Ok(url) if matches!(url.scheme(), "https" | "http") && url.fragment().is_none() => {}
            _ => bail!("CONNECT_APPS_JSON[{index}]: redirect_uri must be an absolute http(s) URL without a fragment"),
        }
        let secret_sha256: [u8; 32] = hex::decode(entry.secret_sha256.trim())
            .ok()
            .and_then(|bytes| bytes.try_into().ok())
            .with_context(|| format!("CONNECT_APPS_JSON[{index}]: secret_sha256 must be 64 hex characters"))?;
        apps.push(ConnectApp { id: entry.id, name: entry.name, redirect_uri: entry.redirect_uri, secret_sha256 });
    }
    Ok(apps)
}

/// Parses `PUBLIC_SITE`. `None` or blank is off; only `true` and `false` are accepted
/// otherwise. The error names the variable but never echoes its value.
pub fn parse_public_site(raw: Option<&str>) -> anyhow::Result<bool> {
    match raw.map(str::trim).unwrap_or_default() {
        "" | "false" => Ok(false),
        "true" => Ok(true),
        _ => bail!("PUBLIC_SITE must be true, false or empty"),
    }
}

impl ServerConfig {
    pub fn from_env() -> anyhow::Result<Self> {
        Ok(Self {
            connect_apps: parse_connect_apps(opt("CONNECT_APPS_JSON").as_deref())?,
            public_site: parse_public_site(opt("PUBLIC_SITE").as_deref())?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connect_apps_are_off_when_unset_and_refuse_to_start_when_malformed() {
        assert!(parse_connect_apps(None).expect("unset").is_empty());
        assert!(parse_connect_apps(Some("  ")).expect("blank").is_empty());

        let hash = "ab".repeat(32);
        let entry = |id: &str, uri: &str, secret: &str| format!(r#"{{"id":"{id}","name":"Example App","redirect_uri":"{uri}","secret_sha256":"{secret}"}}"#);
        let apps = parse_connect_apps(Some(&format!("[{}]", entry("example-app", "https://app.test/api/kano/callback", &hash)))).expect("valid");
        assert_eq!(apps[0].id, "example-app");
        assert_eq!(apps[0].secret_sha256, [0xab; 32]);
        // Kept byte for byte: the comparison at request time is exact.
        assert_eq!(apps[0].redirect_uri, "https://app.test/api/kano/callback");

        for bad in [
            "not json".to_string(),
            r#"{"id":"example-app"}"#.to_string(),
            r#""plaintext-secret""#.to_string(),
            format!(r#"[{{"id":"a","name":"S","redirect_uri":"https://app.test/cb","secret_sha256":"{hash}","plaintext-secret":1}}]"#),
            format!("[{}]", entry("example-app", "/relative", &hash)),
            format!("[{}]", entry("example-app", "https://app.test/cb#frag", &hash)),
            format!("[{}]", entry("example-app", "javascript:alert(1)", &hash)),
            format!("[{}]", entry("example-app", "https://app.test/cb", "plaintext-secret")),
            format!("[{}]", entry("", "https://app.test/cb", &hash)),
            format!("[{},{}]", entry("a", "https://app.test/cb", &hash), entry("a", "https://app.test/cb", &hash)),
        ] {
            // Debug is what `main` prints at exit: the message and its whole cause chain.
            let error = format!("{:?}", parse_connect_apps(Some(&bad)).expect_err(&bad));
            assert!(!error.contains("plaintext-secret"), "an error never echoes a value: {error}");
        }
    }

    #[test]
    fn public_site_is_off_unless_true_and_refuses_to_start_on_anything_else() {
        assert!(!parse_public_site(None).expect("unset"));
        assert!(!parse_public_site(Some("")).expect("empty"));
        assert!(!parse_public_site(Some("  ")).expect("blank"));
        assert!(!parse_public_site(Some("false")).expect("false"));
        assert!(parse_public_site(Some("true")).expect("true"));

        for bad in ["TRUE", "True", "1", "0", "yes", "on", "off", "no", "plaintext-secret"] {
            let error = format!("{:?}", parse_public_site(Some(bad)).expect_err(bad));
            assert!(error.contains("PUBLIC_SITE"), "the error names the variable: {error}");
            assert!(!error.contains(bad), "an error never echoes the value: {error}");
        }
    }
}
