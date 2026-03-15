//! HTTP authentication helpers.
//!
//! The server supports two credential schemes:
//! * **HTTP Basic Auth** — `Authorization: Basic base64(user:password)`
//! * **Bearer token**   — `Authorization: Bearer <token>`
//!
//! If no `[[auth.users]]` entries are configured the server operates in
//! **open mode** and all requests are allowed unconditionally.

use axum::http::HeaderMap;
use base64::{engine::general_purpose::STANDARD as B64, Engine};

use crate::{
    config::{AuthConfig, UserConfig},
    error::Error,
};

// ─────────────────────────────────────────────────────────────────────────────
// Credential extraction

pub enum Credential {
    Basic { user: String, pass: String },
    Bearer(String),
}

pub fn extract(headers: &HeaderMap) -> Option<Credential> {
    let value = headers.get("authorization")?.to_str().ok()?;
    if let Some(enc) = value.strip_prefix("Basic ") {
        let decoded = B64.decode(enc.trim()).ok()?;
        let s = String::from_utf8(decoded).ok()?;
        let (user, pass) = s.split_once(':')?;
        return Some(Credential::Basic {
            user: user.to_string(),
            pass: pass.to_string(),
        });
    }
    if let Some(token) = value.strip_prefix("Bearer ") {
        return Some(Credential::Bearer(token.trim().to_string()));
    }
    None
}

// ─────────────────────────────────────────────────────────────────────────────
// User lookup

pub fn authenticate<'a>(cred: &Credential, cfg: &'a AuthConfig) -> Option<&'a UserConfig> {
    cfg.users.iter().find(|u| match cred {
        Credential::Basic { user, pass } => {
            u.name == *user && u.password.as_deref() == Some(pass.as_str())
        }
        Credential::Bearer(tok) => u.token.as_deref() == Some(tok.as_str()),
    })
}

// ─────────────────────────────────────────────────────────────────────────────
// Permission checks (return Error on failure)

/// Enforce read access.  No-ops when auth is not configured.
pub fn require_read(headers: &HeaderMap, auth: &AuthConfig, repo: &str) -> Result<(), Error> {
    if auth.users.is_empty() {
        return Ok(());
    }
    let user = extract(headers)
        .as_ref()
        .and_then(|c| authenticate(c, auth));

    match user {
        None => Err(Error::Unauthorized),
        Some(u) if u.can_read.iter().any(|r| r == "*" || r == repo) => Ok(()),
        _ => Err(Error::Forbidden(format!("read access denied for repo '{repo}'"))),
    }
}

/// Enforce write access.  No-ops when auth is not configured.
pub fn require_write(headers: &HeaderMap, auth: &AuthConfig, repo: &str) -> Result<(), Error> {
    if auth.users.is_empty() {
        return Ok(());
    }
    let user = extract(headers)
        .as_ref()
        .and_then(|c| authenticate(c, auth));

    match user {
        None => Err(Error::Unauthorized),
        Some(u) if u.can_write.iter().any(|r| r == "*" || r == repo) => Ok(()),
        _ => Err(Error::Forbidden(format!("write access denied for repo '{repo}'"))),
    }
}
