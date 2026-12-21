//! App connect (docs/app-connect.md): a first-party app obtains a Kano Proxy API key for the
//! signed-in user through the OAuth 2.0 authorization code grant with PKCE. The token it
//! receives is an ordinary project API key, minted through the core.

pub mod routes;
pub mod store;
