//! Shared application state, designed for lock-free hot-reload.
//!
//! [`AppState`] is the axum `State` type.  It wraps an [`arc_swap::ArcSwap`]
//! so handlers can load the current [`StateInner`] without blocking, and a
//! background task can atomically swap in new configuration without stopping
//! in-flight requests.

use std::sync::Arc;

use arc_swap::ArcSwap;

use crate::{config::AuthConfig, repo::Repositories};

// ─────────────────────────────────────────────────────────────────────────────

/// Immutable snapshot of the server's runtime configuration.
///
/// Each hot-reload produces a **new** `StateInner`; in-flight handlers keep
/// a `Guard` pointing to the old snapshot until they finish.
pub struct StateInner {
    pub repos:                 Repositories,
    pub auth:                  AuthConfig,
    pub cleanup_interval_secs: u64,
}

// ─────────────────────────────────────────────────────────────────────────────

/// Top-level axum state — cheap to clone (`Arc` inside).
pub struct AppState {
    /// Hot-swappable inner state.
    pub inner:       ArcSwap<StateInner>,
    /// Path to the TOML config file, used by the hot-reload task.
    pub config_path: String,
}

impl AppState {
    pub fn new(inner: StateInner, config_path: String) -> Arc<Self> {
        Arc::new(Self {
            inner: ArcSwap::from_pointee(inner),
            config_path,
        })
    }

    /// Load the current inner state (lock-free).
    pub fn load(&self) -> arc_swap::Guard<Arc<StateInner>> {
        self.inner.load()
    }
}
