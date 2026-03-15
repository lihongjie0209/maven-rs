//! OpenAPI 3.0 schema definition for maven-rs.
//!
//! Registers all response types and path operations.
//! Swagger UI is served at `GET /swagger-ui/`.

#![allow(dead_code)]

use utoipa::OpenApi;

use crate::handler::RepoStats;

// ── Response schema types ─────────────────────────────────────────────────────

/// Health check response.
#[derive(utoipa::ToSchema, serde::Serialize)]
pub struct HealthResponse {
    pub status: String,
    pub repos:  Vec<String>,
}

// ── OpenAPI document ──────────────────────────────────────────────────────────

#[derive(OpenApi)]
#[openapi(
    info(
        title       = "maven-rs",
        version     = "0.1.0",
        description = "Lightweight Maven repository server backed by OpenDAL",
        license(name = "MIT"),
    ),
    paths(
        get_artifact,
        head_artifact,
        put_artifact,
        delete_artifact,
        get_stats,
        get_health,
        browse_repo,
    ),
    components(schemas(RepoStats, HealthResponse)),
    tags(
        (name = "artifacts",   description = "Maven artifact operations"),
        (name = "repository",  description = "Repository management"),
        (name = "observability", description = "Health and statistics"),
    )
)]
pub struct ApiDoc;

// ── Path operation stubs (used only by utoipa for schema generation) ──────────
#[allow(dead_code)]

/// Download a Maven artifact.
#[utoipa::path(
    get,
    path = "/{repo}/{path}",
    tag  = "artifacts",
    params(
        ("repo" = String, Path, description = "Repository name (e.g. releases, snapshots)"),
        ("path" = String, Path, description = "Maven artifact path (e.g. com/example/myapp/1.0/myapp-1.0.jar)"),
    ),
    responses(
        (status = 200, description = "Artifact bytes"),
        (status = 206, description = "Partial content (Range request)"),
        (status = 304, description = "Not Modified (conditional GET)"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Access denied"),
        (status = 404, description = "Artifact not found"),
    )
)]
async fn get_artifact() {}

/// Check whether an artifact exists.
#[utoipa::path(
    head,
    path = "/{repo}/{path}",
    tag  = "artifacts",
    params(
        ("repo" = String, Path, description = "Repository name"),
        ("path" = String, Path, description = "Artifact path"),
    ),
    responses(
        (status = 200, description = "Artifact exists"),
        (status = 404, description = "Not found"),
    )
)]
async fn head_artifact() {}

/// Deploy (upload) a Maven artifact.
#[utoipa::path(
    put,
    path = "/{repo}/{path}",
    tag  = "artifacts",
    params(
        ("repo" = String, Path, description = "Repository name"),
        ("path" = String, Path, description = "Artifact path"),
    ),
    responses(
        (status = 201, description = "Artifact created"),
        (status = 200, description = "Identical artifact already exists (idempotent)"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Write access denied"),
        (status = 409, description = "Conflict — release artifact exists with different content"),
        (status = 507, description = "Insufficient storage — repository quota exceeded"),
    )
)]
async fn put_artifact() {}

/// Delete an artifact or version directory.
#[utoipa::path(
    delete,
    path = "/{repo}/{path}",
    tag  = "artifacts",
    params(
        ("repo" = String, Path, description = "Repository name"),
        ("path" = String, Path, description = "Artifact path or version directory"),
    ),
    responses(
        (status = 204, description = "Deleted"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Write access denied"),
        (status = 404, description = "Not found"),
    )
)]
async fn delete_artifact() {}

/// Per-repository storage statistics.
#[utoipa::path(
    get,
    path = "/api/stats",
    tag  = "observability",
    responses(
        (status = 200, description = "Statistics", body = Vec<RepoStats>),
    )
)]
async fn get_stats() {}

/// Server health check.
#[utoipa::path(
    get,
    path = "/health",
    tag  = "observability",
    responses(
        (status = 200, description = "Server is healthy", body = HealthResponse),
    )
)]
async fn get_health() {}

/// Browse repository directory listing.
#[utoipa::path(
    get,
    path = "/{repo}",
    tag  = "repository",
    params(
        ("repo" = String, Path, description = "Repository name"),
    ),
    responses(
        (status = 200, description = "HTML directory listing"),
        (status = 404, description = "Repository not found"),
    )
)]
async fn browse_repo() {}
