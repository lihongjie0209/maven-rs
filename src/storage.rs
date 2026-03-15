use anyhow::Context;
use opendal::{services, Operator};

use crate::config::StorageConfig;

/// Build an OpenDAL [`Operator`] scoped to a specific repository.
///
/// * For `Fs`  storage the repo name is appended to the root path so each
///   repository gets an isolated sub-directory.
/// * For `S3`  storage the repo name is used as a key prefix so each
///   repository gets an isolated "folder" in the bucket.
/// * A per-repo `storage` block can still override the global default — in
///   that case `repo_name` is NOT appended (the block is used verbatim).
pub fn build_for_repo(config: &StorageConfig, repo_name: &str) -> anyhow::Result<Operator> {
    build_inner(config, Some(repo_name))
}

/// Build an operator exactly as configured (no automatic namespacing).
/// Used when a repository supplies its own `[repositories.storage]` block.
pub fn build(config: &StorageConfig) -> anyhow::Result<Operator> {
    build_inner(config, None)
}

fn build_inner(config: &StorageConfig, repo_name: Option<&str>) -> anyhow::Result<Operator> {
    match config {
        StorageConfig::Fs { root } => {
            let dir = match repo_name {
                Some(n) => format!("{root}/{n}"),
                None    => root.clone(),
            };
            std::fs::create_dir_all(&dir)
                .with_context(|| format!("create storage dir '{dir}'"))?;
            Ok(Operator::new(services::Fs::default().root(&dir))?.finish())
        }

        StorageConfig::S3 { bucket, region, endpoint, access_key, secret_key, prefix } => {
            // Combine explicit prefix + optional repo namespace
            let effective_prefix = {
                let base = prefix.as_deref().unwrap_or("");
                match repo_name {
                    Some(n) => format!("{base}{n}/"),
                    None    => base.to_string(),
                }
            };

            let mut b = services::S3::default()
                .bucket(bucket)
                .region(region)
                .root(&format!("/{effective_prefix}"));

            if let Some(ep) = endpoint {
                b = b.endpoint(ep);
            }
            if let (Some(ak), Some(sk)) = (access_key, secret_key) {
                b = b.access_key_id(ak).secret_access_key(sk);
            }
            Ok(Operator::new(b)?.finish())
        }

        StorageConfig::Memory => Ok(Operator::new(services::Memory::default())?.finish()),
    }
}
