//! The builtin providers' ids, apart from the adapters so that converters and helpers can name a
//! provider without depending on one.

/// Builtin provider ids.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum ProviderId {
    #[serde(rename = "claude-code")]
    ClaudeCode,
    #[serde(rename = "codex")]
    Codex,
    #[serde(rename = "grok")]
    Grok,
    #[serde(rename = "antigravity")]
    Antigravity,
    #[serde(rename = "opencode-go")]
    OpencodeGo,
}

pub const PROVIDERS: [ProviderId; 5] =
    [ProviderId::ClaudeCode, ProviderId::Codex, ProviderId::Grok, ProviderId::Antigravity, ProviderId::OpencodeGo];

impl ProviderId {
    pub fn as_str(self) -> &'static str {
        match self {
            ProviderId::ClaudeCode => "claude-code",
            ProviderId::Codex => "codex",
            ProviderId::Grok => "grok",
            ProviderId::Antigravity => "antigravity",
            ProviderId::OpencodeGo => "opencode-go",
        }
    }
    pub fn parse(s: &str) -> Option<ProviderId> {
        PROVIDERS.into_iter().find(|p| p.as_str() == s)
    }
}

impl std::fmt::Display for ProviderId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}
