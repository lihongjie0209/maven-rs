use serde::Deserialize;

// ─────────────────────────────────────────────────────────────────────────────
// Top-level config

#[derive(Debug, Deserialize, Clone, schemars::JsonSchema)]
pub struct Config {
    #[serde(default = "default_listen")]
    pub listen: String,

    /// Global storage backend shared by all repositories that omit their own
    /// `[repositories.storage]` block.
    pub storage: Option<StorageConfig>,

    /// Authentication configuration.  If omitted the server is fully open.
    #[serde(default)]
    pub auth: AuthConfig,

    /// How often (seconds) the snapshot-cleanup task runs.  0 = disabled.
    #[serde(default = "default_cleanup_interval")]
    pub cleanup_interval_secs: u64,

    /// Log a WARN when a request takes longer than this many milliseconds.
    /// Set to 0 to disable slow-request warnings.
    #[serde(default = "default_slow_request_threshold_ms")]
    pub slow_request_threshold_ms: u64,

    pub repositories: Vec<RepositoryConfig>,
}

fn default_listen() -> String {
    "0.0.0.0:8080".to_string()
}

fn default_cleanup_interval() -> u64 {
    3600
}

fn default_slow_request_threshold_ms() -> u64 {
    5000
}

// ─────────────────────────────────────────────────────────────────────────────
// Repository config

#[derive(Debug, Deserialize, Clone, schemars::JsonSchema)]
pub struct RepositoryConfig {
    pub name: String,
    /// `release` or `snapshot`
    #[serde(rename = "type")]
    pub kind: RepoKind,
    /// Per-repository storage override.  Falls back to the global `[storage]`
    /// section when absent.
    pub storage: Option<StorageConfig>,
    /// Maximum snapshot builds to keep per coordinate (0 = unlimited).
    #[serde(default)]
    pub keep_snapshots: u32,
    /// Delete snapshot builds older than this many days (0 = disabled).
    #[serde(default)]
    pub keep_days: u32,
    /// Maximum total storage for this repository in bytes (None = unlimited).
    /// PUT returns 507 Insufficient Storage when exceeded.
    #[serde(default)]
    pub max_size_bytes: Option<u64>,
}

#[derive(Debug, Deserialize, Clone, PartialEq, Eq, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum RepoKind {
    Release,
    Snapshot,
}

// ─────────────────────────────────────────────────────────────────────────────
// Storage config

#[derive(Debug, Deserialize, Clone, schemars::JsonSchema)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum StorageConfig {
    /// Local filesystem.
    Fs { root: String },

    /// AWS S3 or any S3-compatible object store (MinIO, Cloudflare R2, …).
    ///
    /// Credentials can also be supplied via environment variables:
    /// `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, `AWS_REGION`.
    S3 {
        bucket: String,
        #[serde(default = "default_region")]
        region: String,
        endpoint: Option<String>,
        access_key: Option<String>,
        secret_key: Option<String>,
        /// Optional key prefix (e.g. `"maven/"`).  Repo name is appended
        /// automatically when using global storage.
        #[serde(default)]
        prefix: Option<String>,
    },

    /// In-process memory (unit tests only).
    Memory,
}

fn default_region() -> String {
    "us-east-1".to_string()
}

// ─────────────────────────────────────────────────────────────────────────────
// Auth config

/// Authentication / authorisation configuration.
///
/// If `users` is empty the server operates in **open mode** (no credentials
/// required for any operation).  This preserves backward compatibility.
#[derive(Debug, Deserialize, Clone, Default, schemars::JsonSchema)]
pub struct AuthConfig {
    #[serde(default)]
    pub users: Vec<UserConfig>,
}

#[derive(Debug, Deserialize, Clone, schemars::JsonSchema)]
pub struct UserConfig {
    /// Login name (sent in HTTP Basic Auth username field).
    pub name: String,

    /// Plain-text password for HTTP Basic Auth (`Authorization: Basic …`).
    pub password: Option<String>,

    /// Bearer / API token (`Authorization: Bearer …`).
    pub token: Option<String>,

    /// Repositories this user may **read**.  `["*"]` = all repos (default).
    #[serde(default = "all_repos")]
    pub can_read: Vec<String>,

    /// Repositories this user may **write** (PUT / DELETE).
    /// Default is empty — users are read-only unless explicitly granted.
    #[serde(default)]
    pub can_write: Vec<String>,
}

fn all_repos() -> Vec<String> {
    vec!["*".to_string()]
}
