//! Background task: delete old timestamped SNAPSHOT builds.
//!
//! Two independent retention policies (both are applied when configured):
//! * `keep_snapshots` — keep at most N build numbers per coordinate
//! * `keep_days`      — delete builds whose timestamp is older than N days

use std::{collections::HashMap, sync::Arc, time::Duration};

use crate::{path, repo::Repository, state::AppState};

// ─────────────────────────────────────────────────────────────────────────────

pub async fn run(state: Arc<AppState>) {
    loop {
        let interval = {
            let inner = state.load();
            let secs = inner.cleanup_interval_secs;
            if secs == 0 { 3600 } else { secs }
        };
        tokio::time::sleep(Duration::from_secs(interval)).await;

        let inner = state.load();
        for (name, repo) in inner.repos.iter() {
            let needs_cleanup = repo.keep_snapshots > 0 || repo.keep_days > 0;
            if !needs_cleanup {
                continue;
            }
            match cleanup_repo(repo).await {
                Ok(n) if n > 0 => {
                    tracing::info!(repo = %name, deleted = n, "snapshot cleanup");
                }
                Err(e) => {
                    tracing::warn!(repo = %name, error = %e, "snapshot cleanup failed");
                }
                _ => {}
            }
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────────

/// Scan a snapshot repository and prune old builds.
/// Returns the number of files deleted.
async fn cleanup_repo(repo: &Repository) -> anyhow::Result<u64> {
    let keep_count = repo.keep_snapshots as usize;
    let keep_days  = repo.keep_days;

    // Cut-off timestamp string: "YYYYMMDD.HHMMSS"
    let cutoff_ts: Option<String> = if keep_days > 0 {
        let cutoff = chrono::Utc::now() - chrono::Duration::days(keep_days as i64);
        Some(cutoff.format("%Y%m%d.%H%M%S").to_string())
    } else {
        None
    };

    let entries = repo.op.list_with("/").recursive(true).await?;

    // Key   = (version_storage_path, ext, classifier)
    // Value = (timestamp_str, build_number, file_path)
    type Key   = (String, String, Option<String>);
    type Build = (String, u32, String); // (ts, build_num, path)
    let mut groups: HashMap<Key, Vec<Build>> = HashMap::new();

    for entry in &entries {
        if !entry.metadata().mode().is_file() {
            continue;
        }
        let file_path = entry.path();
        let name = entry.name();

        if name.starts_with("maven-metadata") { continue; }
        if name.ends_with(".sha1") || name.ends_with(".md5") || name.ends_with(".sha256") {
            continue;
        }

        if let Some(path::MavenPath::Artifact { group_id, artifact_id, version, filename, .. }) =
            path::parse(file_path)
        {
            if !version.ends_with("-SNAPSHOT") { continue; }
            if let Some((ts, build_num, ext, cls)) =
                path::parse_snapshot_filename(&filename, &artifact_id, &version)
            {
                let group_path = group_id.replace('.', "/");
                let key = (format!("{group_path}/{artifact_id}/{version}"), ext, cls);
                groups.entry(key).or_default().push((ts, build_num, file_path.to_string()));
            }
        }
    }

    let mut deleted = 0u64;

    for (_key, mut builds) in groups {
        // Sort ascending by build_number — oldest first.
        builds.sort_by_key(|(_, bn, _)| *bn);

        let to_remove: Vec<String> = builds
            .iter()
            .enumerate()
            .filter_map(|(i, (ts, _, path))| {
                // Policy 1: too many builds
                let over_count = keep_count > 0 && i < builds.len().saturating_sub(keep_count);
                // Policy 2: timestamp older than cutoff
                let too_old = cutoff_ts.as_ref().map(|c| ts < c).unwrap_or(false);
                if over_count || too_old {
                    Some(path.clone())
                } else {
                    None
                }
            })
            .collect();

        for path in to_remove {
            for suffix in ["", ".sha1", ".md5", ".sha256"] {
                let p = format!("{path}{suffix}");
                if let Err(e) = repo.op.delete(&p).await {
                    tracing::debug!(path = %p, error = %e, "delete failed (may not exist)");
                } else {
                    deleted += 1;
                }
            }
        }
    }

    Ok(deleted)
}
