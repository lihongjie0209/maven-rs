//! Axum HTTP handlers for the Maven repository protocol.
//!
//! Routes:
//! * `GET  /:repo/*path`  — download artifact / directory listing
//! * `HEAD /:repo/*path`  — existence check with ETag / Last-Modified
//! * `PUT  /:repo/*path`  — streaming deploy
//! * `DELETE /:repo/*path` — delete artifact or version directory
//! * `GET  /api/stats`    — storage statistics (JSON)

use std::sync::Arc;

use axum::{
    body::Body,
    extract::{Path, Request, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use bytes::Bytes;
use futures::TryStreamExt;
use http_body_util::BodyExt;
use serde::Serialize;

use crate::{
    auth,
    checksum,
    config::RepoKind,
    error::Error,
    metadata,
    path::{self, MavenPath},
    repo::{Repositories, Repository},
    state::AppState,
};

type S = Arc<AppState>;

// ─────────────────────────────────────────────────────────────────────────────
// GET

pub async fn get(
    State(state): State<S>,
    Path((repo_name, art_path)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, Error> {
    let inner = state.load();
    auth::require_read(&headers, &inner.auth, &repo_name)?;
    let repo  = find(&inner.repos, &repo_name)?;
    let path  = normalise(&art_path);

    // ── Directory listing ────────────────────────────────────────────────────
    if path.is_empty() || path.ends_with('/') {
        return serve_listing(&repo, &if path.is_empty() { "/".to_string() } else { path.clone() }, &repo_name).await;
    }

    // ── Try the file, fall back to directory listing if not found ────────────
    match repo.op.stat(&path).await {
        Err(e) if e.kind() == opendal::ErrorKind::NotFound => {
            // Try as directory
            let dir = format!("{path}/");
            match repo.op.list(&dir).await {
                Ok(entries) if !entries.is_empty() => {
                    return Ok(serve_listing_entries(&entries, &dir, &repo_name));
                }
                _ => return Err(Error::NotFound(path)),
            }
        }
        Err(e) => return Err(Error::Storage(e)),
        Ok(meta) => {
            // ── Conditional GET (ETag / Last-Modified) ───────────────────────
            let etag    = build_etag(&meta);
            let last_mod = meta.last_modified();

            if let Some(ref etag_val) = etag {
                if let Some(inm) = headers.get(header::IF_NONE_MATCH) {
                    if inm.to_str().unwrap_or("") == etag_val.as_str() {
                        return Ok(Response::builder()
                            .status(StatusCode::NOT_MODIFIED)
                            .body(Body::empty())
                            .unwrap());
                    }
                }
            }
            if let Some(lm) = last_mod {
                if let Some(ims) = headers.get(header::IF_MODIFIED_SINCE) {
                    if let Ok(s) = ims.to_str() {
                        if let Ok(since) = httpdate::parse_http_date(s) {
                            let lm_sys: std::time::SystemTime = lm.into();
                            if lm_sys <= since {
                                return Ok(Response::builder()
                                    .status(StatusCode::NOT_MODIFIED)
                                    .body(Body::empty())
                                    .unwrap());
                            }
                        }
                    }
                }
            }

            let total_len = meta.content_length();
            let ct = content_type(&path);

            // ── Range request ────────────────────────────────────────────────
            if let Some(range_hdr) = headers.get(header::RANGE) {
                if let Ok(range_str) = range_hdr.to_str() {
                    if let Some((start, end)) = parse_range(range_str, total_len) {
                        let buf = repo.op
                            .read_with(&path)
                            .range(start..=end)
                            .await
                            .map_err(opendal_err)?;
                        let bytes = Bytes::from(buf.to_vec());
                        let mut rb = Response::builder()
                            .status(StatusCode::PARTIAL_CONTENT)
                            .header(header::CONTENT_TYPE, ct)
                            .header(header::CONTENT_LENGTH, bytes.len().to_string())
                            .header(header::ACCEPT_RANGES, "bytes")
                            .header(
                                header::CONTENT_RANGE,
                                format!("bytes {start}-{end}/{total_len}"),
                            );
                        if let Some(ref e) = etag {
                            rb = rb.header(header::ETAG, e.as_str());
                        }
                        return Ok(rb.body(Body::from(bytes)).unwrap());
                    }
                }
            }

            // ── Full streaming response (zero-copy) ──────────────────────────
            let reader = repo.op.reader(&path).await.map_err(opendal_err)?;
            let stream = reader
                .into_bytes_stream(0..total_len)
                .await
                .map_err(opendal_err)?
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e));

            let mut rb = Response::builder()
                .header(header::CONTENT_TYPE, ct)
                .header(header::CONTENT_LENGTH, total_len.to_string())
                .header(header::ACCEPT_RANGES, "bytes");
            if let Some(ref e) = etag {
                rb = rb.header(header::ETAG, e.as_str());
            }
            if let Some(lm) = last_mod {
                rb = rb.header(header::LAST_MODIFIED, httpdate::fmt_http_date(lm.into()));
            }
            Ok(rb.body(Body::from_stream(stream)).unwrap())
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// HEAD

pub async fn head(
    State(state): State<S>,
    Path((repo_name, art_path)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, Error> {
    let inner = state.load();
    auth::require_read(&headers, &inner.auth, &repo_name)?;
    let repo = find(&inner.repos, &repo_name)?;
    let path = normalise(&art_path);

    let meta = repo.op.stat(&path).await.map_err(opendal_err)?;
    let ct   = content_type(&path);
    let etag = build_etag(&meta);

    tracing::debug!(repo = %repo_name, path = %path, "HEAD");

    let mut rb = Response::builder()
        .header(header::CONTENT_TYPE, ct)
        .header(header::CONTENT_LENGTH, meta.content_length().to_string())
        .header(header::ACCEPT_RANGES, "bytes");
    if let Some(ref e) = etag {
        rb = rb.header(header::ETAG, e.as_str());
    }
    if let Some(lm) = meta.last_modified() {
        rb = rb.header(header::LAST_MODIFIED, httpdate::fmt_http_date(lm.into()));
    }
    Ok(rb.body(Body::empty()).unwrap())
}

// ─────────────────────────────────────────────────────────────────────────────
// PUT (streaming)

pub async fn put(
    State(state): State<S>,
    Path((repo_name, art_path)): Path<(String, String)>,
    headers: HeaderMap,
    request: Request,
) -> Result<StatusCode, Error> {
    let inner = state.load();
    auth::require_write(&headers, &inner.auth, &repo_name)?;
    let repo = find(&inner.repos, &repo_name)?;
    let path = normalise(&art_path);

    let is_checksum = is_checksum_ext(&path);
    let is_meta     = path.ends_with("maven-metadata.xml");

    // ── Acquire per-artifact lock to prevent concurrent uploads ─────────────
    let artifact_lock = repo.artifact_lock_for(&path);
    let _artifact_guard = artifact_lock.lock().await;

    // ── Duplicate release detection (SHA256 immutability) ───────────────────
    if repo.kind == RepoKind::Release && !is_checksum && !is_meta {
        if repo.op.stat(&path).await.is_ok() {
            // File exists — compare SHA256 to detect content change.
            let sha256_path = format!("{path}.sha256");
            if let Ok(buf) = repo.op.read(&sha256_path).await {
                let existing_sha256 = String::from_utf8_lossy(&buf.to_vec()).trim().to_string();
                // We must buffer the body temporarily to compute its hash.
                let body_bytes = request.into_body()
                    .collect()
                    .await
                    .map_err(|e| Error::Internal(anyhow::anyhow!("read body: {e}")))?
                    .to_bytes();
                let new_sha256 = checksum::sha256_hex(&body_bytes);
                if existing_sha256 != new_sha256 {
                    return Err(Error::Conflict(format!(
                        "release artifact already exists with different content \
                         (existing SHA256: {existing_sha256})"
                    )));
                }
                // Same content — idempotent PUT, accept silently.
                return Ok(StatusCode::OK);
            }
            // No checksum on record — reject to be safe.
            return Err(Error::Conflict(format!(
                "artifact already exists in releases repo: {path}"
            )));
        }
    }

    // ── Storage quota check (uses cached counter, O(1)) ──────────────────────
    if let Some(max_bytes) = repo.max_size_bytes {
        let used = repo.used_bytes.load(std::sync::atomic::Ordering::Relaxed);
        let incoming = request.headers()
            .get(header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
        if used + incoming > max_bytes {
            return Err(Error::QuotaExceeded {
                used,
                limit: max_bytes,
            });
        }
    }

    let start = std::time::Instant::now();
    let body  = request.into_body();

    if is_checksum {
        // Checksums are tiny — buffer without overhead.
        let bytes = body
            .collect()
            .await
            .map_err(|e| Error::Internal(anyhow::anyhow!("read body: {e}")))?
            .to_bytes();
        let checksum_len = bytes.len() as u64;
        repo.op.write(&path, bytes.to_vec()).await?;
        repo.bytes_add(checksum_len);
        return Ok(StatusCode::CREATED);
    }

    // ── Stream body → storage, computing checksums on the fly ────────────────
    let (total, sha1, md5, sha256) =
        stream_to_storage(&repo.op, &path, body)
            .await
            .map_err(Error::Internal)?;

    tracing::info!(
        repo = %repo_name, path = %path,
        bytes = total, elapsed_ms = start.elapsed().as_millis(), "PUT"
    );

    // Write checksum side-cars (for every non-checksum file).
    repo.op.write(&format!("{path}.sha1"),   sha1.as_bytes().to_vec()).await?;
    repo.op.write(&format!("{path}.md5"),    md5.as_bytes().to_vec()).await?;
    repo.op.write(&format!("{path}.sha256"), sha256.as_bytes().to_vec()).await?;

    // Update quota cache: artifact + 3 checksum files.
    let checksum_bytes = (sha1.len() + md5.len() + sha256.len()) as u64;
    repo.bytes_add(total as u64 + checksum_bytes);

    // Trigger server-side maven-metadata.xml update when a POM is uploaded.
    if !is_meta && path.ends_with(".pom") {
        if let Some(mp) = path::parse(&path) {
            if let Err(e) = update_metadata_for_pom(&repo, &mp).await {
                tracing::warn!(error = %e, path = %path, "metadata update failed (non-fatal)");
            }
        }
    }

    Ok(StatusCode::CREATED)
}

// ─────────────────────────────────────────────────────────────────────────────
// DELETE

pub async fn delete(
    State(state): State<S>,
    Path((repo_name, art_path)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<StatusCode, Error> {
    let inner = state.load();
    auth::require_write(&headers, &inner.auth, &repo_name)?;
    let repo = find(&inner.repos, &repo_name)?;
    let path = normalise(&art_path);

    tracing::info!(repo = %repo_name, path = %path, "DELETE");

    if path.ends_with('/') || !path.contains('.') {
        // Treat as a directory — remove everything under it.
        let dir = if path.ends_with('/') {
            path.clone()
        } else {
            format!("{path}/")
        };
        let entries = repo.op.list_with(&dir).recursive(true).await?;
        for entry in entries {
            if entry.metadata().mode().is_file() {
                let file_size = repo.op.stat(entry.path()).await
                    .map(|m| m.content_length()).unwrap_or(0);
                if repo.op.delete(entry.path()).await.is_ok() {
                    repo.bytes_sub(file_size);
                }
            }
        }
    } else {
        let file_size = repo.op.stat(&path).await
            .map(|m| m.content_length()).unwrap_or(0);
        repo.op.delete(&path).await.map_err(opendal_err)?;
        repo.bytes_sub(file_size);
        // Best-effort: delete associated checksums.
        for suf in [".sha1", ".md5", ".sha256"] {
            let cs_path = format!("{path}{suf}");
            let cs_size = repo.op.stat(&cs_path).await
                .map(|m| m.content_length()).unwrap_or(0);
            if repo.op.delete(&cs_path).await.is_ok() {
                repo.bytes_sub(cs_size);
            }
        }
    }

    Ok(StatusCode::NO_CONTENT)
}

// ─────────────────────────────────────────────────────────────────────────────
// GET /api/stats

#[derive(Serialize, utoipa::ToSchema)]
pub struct RepoStats {
    name:       String,
    kind:       String,
    files:      u64,
    size_bytes: u64,
}

pub async fn stats(State(state): State<S>) -> Result<impl IntoResponse, Error> {
    let inner = state.load();
    let mut result: Vec<RepoStats> = Vec::new();

    for (name, repo) in inner.repos.iter() {
        let entries     = repo.op.list_with("/").recursive(true).await?;
        let mut files   = 0u64;
        let mut total   = 0u64;

        for entry in &entries {
            if entry.metadata().mode().is_file() {
                files += 1;
                if let Ok(m) = repo.op.stat(entry.path()).await {
                    total += m.content_length();
                }
            }
        }

        // Refresh the quota cache with the accurate value from this scan.
        repo.used_bytes.store(total, std::sync::atomic::Ordering::Relaxed);

        result.push(RepoStats {
            name:       name.clone(),
            kind:       format!("{:?}", repo.kind).to_lowercase(),
            files,
            size_bytes: total,
        });
    }

    result.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(Json(result))
}

// ─────────────────────────────────────────────────────────────────────────────
// GET /:repo  (repo root browse — no *path segment)

pub async fn browse_root(
    State(state): State<S>,
    Path(repo_name): Path<String>,
    headers: HeaderMap,
) -> Result<Response, Error> {
    let inner = state.load();
    auth::require_read(&headers, &inner.auth, &repo_name)?;
    let repo = find(&inner.repos, &repo_name)?;
    serve_listing(&repo, "/", &repo_name).await
}

// ─────────────────────────────────────────────────────────────────────────────
// Directory listing helpers

async fn serve_listing(repo: &Repository, dir: &str, repo_name: &str) -> Result<Response, Error> {
    let entries = repo.op.list(dir).await?;
    Ok(serve_listing_entries(&entries, dir, repo_name))
}

fn serve_listing_entries(
    entries:   &[opendal::Entry],
    dir:       &str,
    repo_name: &str,
) -> Response {
    let display = format!("/{repo_name}/{}", dir.trim_matches('/'));
    let mut rows = String::new();

    // Parent link (for everything except root)
    let norm = dir.trim_matches('/');
    if !norm.is_empty() {
        rows.push_str("  <a href=\"../\">../</a>\n");
    }

    let mut sorted: Vec<_> = entries.iter().collect();
    sorted.sort_by_key(|e| e.path());

    for entry in sorted {
        let name = entry.name();
        if name.is_empty() { continue; }
        let href = percent_encode(name);
        rows.push_str(&format!("  <a href=\"{href}\">{name}</a>\n"));
    }

    let html = format!(
        "<!DOCTYPE html>\n\
         <html><head><meta charset=\"utf-8\">\n\
         <title>Index of {display}</title>\n\
         <style>body{{font-family:monospace;padding:1em}} a{{display:block}}</style>\n\
         </head><body>\n\
         <h2>Index of {display}</h2><pre>\n\
         {rows}</pre></body></html>"
    );

    Response::builder()
        .header(header::CONTENT_TYPE, "text/html; charset=UTF-8")
        .body(Body::from(html))
        .unwrap()
}

fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b'/') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

// ─────────────────────────────────────────────────────────────────────────────
// Streaming write helper

async fn stream_to_storage(
    op:   &opendal::Operator,
    path: &str,
    body: axum::body::Body,
) -> anyhow::Result<(usize, String, String, String)> {
    use digest::Digest;
    use md5::Md5;
    use sha1::Sha1;
    use sha2::Sha256;

    let mut sha1_h   = Sha1::new();
    let mut sha256_h = Sha256::new();
    let mut md5_h    = Md5::new();
    let mut writer   = op.writer(path).await?;
    let mut total    = 0usize;

    let mut stream = body.into_data_stream();
    while let Some(chunk) = stream
        .try_next()
        .await
        .map_err(|e| anyhow::anyhow!("body stream: {e}"))?
    {
        sha1_h.update(&chunk);
        sha256_h.update(&chunk);
        md5_h.update(&chunk);
        total += chunk.len();
        writer.write(chunk).await?;
    }
    writer.close().await?;

    Ok((
        total,
        hex::encode(sha1_h.finalize()),
        hex::encode(md5_h.finalize()),
        hex::encode(sha256_h.finalize()),
    ))
}

// ─────────────────────────────────────────────────────────────────────────────
// Metadata update on POM deploy

async fn update_metadata_for_pom(repo: &Repository, maven_path: &MavenPath) -> anyhow::Result<()> {
    let (group_id, artifact_id, version, filename) = match maven_path {
        MavenPath::Artifact {
            group_id,
            artifact_id,
            version,
            filename,
            ..
        } => (group_id, artifact_id, version, filename),
        _ => return Ok(()),
    };

    let group_path = group_id.replace('.', "/");

    // Artifact-level maven-metadata.xml
    {
        let meta_path = format!("{group_path}/{artifact_id}/maven-metadata.xml");
        let lock      = repo.meta_lock_for(&meta_path);
        let _guard    = lock.lock().await;
        let existing  = read_meta(&repo.op, &meta_path).await?;
        let updated   = metadata::update_artifact_meta(existing, group_id, artifact_id, version);
        write_meta(&repo.op, &meta_path, &updated).await?;
    }

    // Version-level maven-metadata.xml (snapshots only)
    if version.ends_with("-SNAPSHOT") {
        if let Some((ts, build_num, ext, cls)) =
            path::parse_snapshot_filename(filename, artifact_id, version)
        {
            let meta_path =
                format!("{group_path}/{artifact_id}/{version}/maven-metadata.xml");
            let lock    = repo.meta_lock_for(&meta_path);
            let _guard  = lock.lock().await;
            let existing = read_meta(&repo.op, &meta_path).await?;
            let updated  = metadata::update_snapshot_meta(
                existing,
                group_id,
                artifact_id,
                version,
                &ts,
                build_num,
                cls.as_deref(),
                &ext,
            );
            write_meta(&repo.op, &meta_path, &updated).await?;
        }
    }

    Ok(())
}

// ─────────────────────────────────────────────────────────────────────────────
// Storage helpers

async fn read_meta(
    op:   &opendal::Operator,
    path: &str,
) -> anyhow::Result<Option<metadata::Metadata>> {
    match op.read(path).await {
        Ok(buf) => Ok(Some(metadata::from_xml(&buf.to_vec())?)),
        Err(e) if e.kind() == opendal::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

async fn write_meta(
    op:   &opendal::Operator,
    path: &str,
    meta: &metadata::Metadata,
) -> anyhow::Result<()> {
    let xml   = metadata::to_xml(meta);
    let bytes = xml.as_bytes();
    op.write(path, bytes.to_vec()).await?;
    op.write(&format!("{path}.sha1"),   checksum::sha1_hex(bytes).into_bytes()).await?;
    op.write(&format!("{path}.md5"),    checksum::md5_hex(bytes).into_bytes()).await?;
    op.write(&format!("{path}.sha256"), checksum::sha256_hex(bytes).into_bytes()).await?;
    Ok(())
}

// ─────────────────────────────────────────────────────────────────────────────
// Small utilities

fn find(repos: &Repositories, name: &str) -> Result<Arc<Repository>, Error> {
    repos
        .get(name)
        .ok_or_else(|| Error::RepoNotFound(name.to_string()))
}

pub fn opendal_err(e: opendal::Error) -> Error {
    if e.kind() == opendal::ErrorKind::NotFound {
        Error::NotFound(e.to_string())
    } else {
        Error::Storage(e)
    }
}

fn normalise(path: &str) -> String {
    path.trim_start_matches('/').to_string()
}

fn is_checksum_ext(path: &str) -> bool {
    path.ends_with(".sha1") || path.ends_with(".md5") || path.ends_with(".sha256")
}

fn build_etag(meta: &opendal::Metadata) -> Option<String> {
    if let Some(e) = meta.etag() {
        return Some(e.to_string());
    }
    if let Some(lm) = meta.last_modified() {
        let ms = lm.timestamp_millis();
        let sz = meta.content_length();
        return Some(format!("W/\"{sz}-{ms}\""));
    }
    None
}

/// Parse `Range: bytes=<start>-[<end>]`.  Returns `(start, end)` inclusive.
fn parse_range(header: &str, total: u64) -> Option<(u64, u64)> {
    let s     = header.strip_prefix("bytes=")?;
    let (a, b) = s.split_once('-')?;
    let start: u64 = a.trim().parse().ok()?;
    let end: u64 = if b.trim().is_empty() {
        total.saturating_sub(1)
    } else {
        b.trim().parse().ok()?
    };
    if start > end || start >= total {
        return None;
    }
    Some((start, end.min(total - 1)))
}

fn content_type(path: &str) -> &'static str {
    if path.ends_with(".pom") || path.ends_with(".xml") {
        "application/xml; charset=UTF-8"
    } else if path.ends_with(".jar")
        || path.ends_with(".war")
        || path.ends_with(".ear")
        || path.ends_with(".aar")
    {
        "application/java-archive"
    } else if is_checksum_ext(path) || path.ends_with(".asc") {
        "text/plain; charset=UTF-8"
    } else {
        "application/octet-stream"
    }
}
