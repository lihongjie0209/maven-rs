use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
};

use dashmap::DashMap;
use opendal::Operator;
use tokio::sync::Mutex;

use crate::config::{Config, RepoKind, RepositoryConfig};

// ─────────────────────────────────────────────────────────────────────────────
// Repository

/// A single configured Maven repository (releases **or** snapshots).
pub struct Repository {
    pub name:           String,
    pub kind:           RepoKind,
    /// Max snapshot builds to retain per coordinate (0 = unlimited).
    pub keep_snapshots: u32,
    /// Delete snapshot builds older than this many days (0 = disabled).
    pub keep_days:      u32,
    /// Maximum repository size in bytes (None = unlimited).
    pub max_size_bytes: Option<u64>,
    pub op:             Operator,
    /// Cached total bytes used; updated on every successful PUT / DELETE.
    /// Initialised by scanning storage at startup (see `init_quota_cache`).
    pub used_bytes:     AtomicU64,
    /// Fine-grained per-path locks for `maven-metadata.xml` updates.
    meta_locks:     DashMap<String, Arc<Mutex<()>>>,
    /// Per-artifact-path locks that cover the entire PUT operation, preventing
    /// concurrent uploads to the same path from racing each other.
    artifact_locks: DashMap<String, Arc<Mutex<()>>>,
}

impl Repository {
    pub fn new(config: RepositoryConfig, op: Operator) -> Self {
        Self {
            name:           config.name,
            kind:           config.kind,
            keep_snapshots: config.keep_snapshots,
            keep_days:      config.keep_days,
            max_size_bytes: config.max_size_bytes,
            op,
            used_bytes:     AtomicU64::new(0),
            meta_locks:     DashMap::new(),
            artifact_locks: DashMap::new(),
        }
    }

    /// Return (or lazily create) the `Mutex` for the given metadata path.
    pub fn meta_lock_for(&self, path: &str) -> Arc<Mutex<()>> {
        Arc::clone(
            self.meta_locks
                .entry(path.to_string())
                .or_insert_with(|| Arc::new(Mutex::new(())))
                .value(),
        )
    }

    /// Return (or lazily create) the `Mutex` for the given artifact path.
    ///
    /// Checksum file extensions (`.sha1`, `.md5`, `.sha256`) are stripped so
    /// that the artifact and all its checksums share the same lock, preventing
    /// interleaved writes from different concurrent PUT requests.
    pub fn artifact_lock_for(&self, path: &str) -> Arc<Mutex<()>> {
        let key = artifact_key(path);
        Arc::clone(
            self.artifact_locks
                .entry(key.to_string())
                .or_insert_with(|| Arc::new(Mutex::new(())))
                .value(),
        )
    }

    /// Add `n` bytes to the cached usage counter (after a successful upload).
    pub fn bytes_add(&self, n: u64) {
        self.used_bytes.fetch_add(n, Ordering::Relaxed);
    }

    /// Subtract `n` bytes from the cached usage counter (after a delete),
    /// clamping to zero so the counter never wraps around.
    pub fn bytes_sub(&self, n: u64) {
        let mut cur = self.used_bytes.load(Ordering::Relaxed);
        loop {
            let next = cur.saturating_sub(n);
            match self.used_bytes.compare_exchange_weak(
                cur, next, Ordering::Relaxed, Ordering::Relaxed,
            ) {
                Ok(_)  => return,
                Err(c) => cur = c,
            }
        }
    }

    /// Scan the repository's storage to initialise the `used_bytes` counter.
    ///
    /// Called once at startup (and again after each hot-reload) so that quota
    /// enforcement is accurate even across server restarts.
    pub async fn init_quota_cache(&self) -> anyhow::Result<u64> {
        let entries = self.op.list_with("/").recursive(true).await?;
        let mut total = 0u64;
        for entry in &entries {
            if entry.metadata().mode().is_file() {
                if let Ok(m) = self.op.stat(entry.path()).await {
                    total += m.content_length();
                }
            }
        }
        self.used_bytes.store(total, Ordering::Relaxed);
        Ok(total)
    }
}

/// Strip checksum extensions so the artifact and its sidecar files share one lock.
fn artifact_key(path: &str) -> &str {
    for ext in [".sha256", ".sha1", ".md5"] {
        if let Some(base) = path.strip_suffix(ext) {
            return base;
        }
    }
    path
}

// ─────────────────────────────────────────────────────────────────────────────
// Repositories

/// All repositories, keyed by name.
pub struct Repositories(HashMap<String, Arc<Repository>>);

impl Repositories {
    /// Build from a full [`Config`].
    ///
    /// Priority: per-repo `[repositories.storage]` > global `[storage]`.  
    /// If neither is present the repository definition is rejected with an error.
    pub fn from_config(config: Config) -> anyhow::Result<Self> {
        let global = config.storage.as_ref();
        let mut map = HashMap::new();

        for cfg in config.repositories {
            let op = match &cfg.storage {
                // Repository has its own storage block → use verbatim.
                Some(repo_storage) => crate::storage::build(repo_storage)?,

                // Fall back to the global storage block, namespaced by repo name.
                None => match global {
                    Some(g) => crate::storage::build_for_repo(g, &cfg.name)?,
                    None => anyhow::bail!(
                        "repository '{}' has no storage config and no global [storage] is defined",
                        cfg.name
                    ),
                },
            };

            let name = cfg.name.clone();
            map.insert(name, Arc::new(Repository::new(cfg, op)));
        }

        Ok(Self(map))
    }

    pub fn get(&self, name: &str) -> Option<Arc<Repository>> {
        self.0.get(name).cloned()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&String, &Arc<Repository>)> {
        self.0.iter()
    }
}
