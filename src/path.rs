//! Maven path parsing.
//!
//! A Maven storage path (relative, no leading `/`, no repo prefix) always
//! follows one of these patterns:
//!
//! ```text
//! {groupPath}/{artifactId}/maven-metadata.xml          ← artifact-level meta
//! {groupPath}/{artifactId}/{version}/maven-metadata.xml ← version-level meta
//! {groupPath}/{artifactId}/{version}/{filename}         ← regular artifact
//! ```
//!
//! `groupPath` is the groupId with dots replaced by slashes:
//! `com.example` → `com/example`.

// ─────────────────────────────────────────────────────────────────────────────
// Public types

/// Structural classification of a Maven path.
#[derive(Debug, Clone)]
pub enum MavenPath {
    /// `{groupPath}/{artifactId}/maven-metadata.xml[.{checksum}]`
    ArtifactMeta {
        group_id:    String,
        artifact_id: String,
    },
    /// `{groupPath}/{artifactId}/{version}/maven-metadata.xml[.{checksum}]`
    VersionMeta {
        group_id:    String,
        artifact_id: String,
        version:     String,
    },
    /// `{groupPath}/{artifactId}/{version}/{filename}`
    Artifact {
        group_id:    String,
        artifact_id: String,
        version:     String,
        filename:    String,
        file_kind:   FileKind,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileKind {
    /// `.pom` – triggers server-side `maven-metadata.xml` update.
    Pom,
    /// `.pom.sha1` / `.pom.md5` / `.pom.sha256`
    PomChecksum,
    /// Other checksum (`.sha1`, `.md5`, `.sha256`).
    Checksum,
    /// Anything else: `.jar`, `.war`, `.aar`, sources jar, …
    Other,
}

// ─────────────────────────────────────────────────────────────────────────────
// Parsing

/// Parse a storage-relative path into its Maven structural components.
///
/// Returns `None` if the path is too short to be a valid Maven path.
pub fn parse(path: &str) -> Option<MavenPath> {
    let path = path.trim_start_matches('/');
    let parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let file = *parts.last()?;

    if is_meta_file(file) {
        parse_meta(&parts)
    } else {
        parse_artifact(&parts)
    }
}

fn is_meta_file(name: &str) -> bool {
    name == "maven-metadata.xml"
        || name == "maven-metadata.xml.sha1"
        || name == "maven-metadata.xml.md5"
        || name == "maven-metadata.xml.sha256"
}

fn parse_meta(parts: &[&str]) -> Option<MavenPath> {
    // Minimum: groupPart / artifactId / filename  (3 parts)
    if parts.len() < 3 {
        return None;
    }
    let candidate = parts[parts.len() - 2];
    if looks_like_version(candidate) {
        // version-level: need groupPart / artifactId / version / filename (≥4)
        if parts.len() < 4 {
            return None;
        }
        Some(MavenPath::VersionMeta {
            group_id:    parts[..parts.len() - 3].join("."),
            artifact_id: parts[parts.len() - 3].to_string(),
            version:     candidate.to_string(),
        })
    } else {
        // artifact-level: candidate IS the artifact_id
        Some(MavenPath::ArtifactMeta {
            group_id:    parts[..parts.len() - 2].join("."),
            artifact_id: candidate.to_string(),
        })
    }
}

fn parse_artifact(parts: &[&str]) -> Option<MavenPath> {
    // Need at least: groupPart / artifactId / version / filename  (≥4)
    if parts.len() < 4 {
        return None;
    }
    let file     = parts[parts.len() - 1];
    let version  = parts[parts.len() - 2].to_string();
    let art_id   = parts[parts.len() - 3].to_string();
    let group_id = parts[..parts.len() - 3].join(".");

    Some(MavenPath::Artifact {
        group_id,
        artifact_id: art_id,
        version,
        filename:    file.to_string(),
        file_kind:   classify(file),
    })
}

// ─────────────────────────────────────────────────────────────────────────────
// Helpers

/// Heuristic: does this string look like a Maven version identifier?
///
/// Covers `1.0.0`, `1.0.0-SNAPSHOT`, `2.0.0-RELEASE`, `3.0.0-GA`, etc.
pub fn looks_like_version(s: &str) -> bool {
    s.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false)
        || s.ends_with("-SNAPSHOT")
        || s.ends_with("-RELEASE")
        || s.ends_with("-GA")
}

fn classify(filename: &str) -> FileKind {
    if filename.ends_with(".pom.sha1")
        || filename.ends_with(".pom.md5")
        || filename.ends_with(".pom.sha256")
    {
        FileKind::PomChecksum
    } else if filename.ends_with(".sha1")
        || filename.ends_with(".md5")
        || filename.ends_with(".sha256")
    {
        FileKind::Checksum
    } else if filename.ends_with(".pom") {
        FileKind::Pom
    } else {
        FileKind::Other
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Snapshot filename parser

/// Extract `(timestamp, build_number, extension, classifier)` from a
/// timestamped snapshot filename.
///
/// Pattern:  
/// `{artifactId}-{baseVersion}-{timestamp}-{buildNumber}[-{classifier}].{ext}`
///
/// Example:  
/// `myapp-1.0.0-20240314.123456-1-sources.jar` → `("20240314.123456", 1, "jar", Some("sources"))`
pub fn parse_snapshot_filename(
    filename:    &str,
    artifact_id: &str,
    version:     &str, // e.g. "1.0.0-SNAPSHOT"
) -> Option<(String, u32, String, Option<String>)> {
    let base   = version.trim_end_matches("-SNAPSHOT");
    let prefix = format!("{artifact_id}-{base}-");
    let rest   = filename.strip_prefix(&prefix)?;

    // Separate extension (last `.`)
    let dot  = rest.rfind('.')?;
    let ext  = rest[dot + 1..].to_string();
    let body = &rest[..dot]; // e.g. "20240314.123456-1" or "20240314.123456-1-sources"

    // Split on `-` into at most 3 tokens so a classifier with dashes is kept intact
    let parts: Vec<&str> = body.splitn(3, '-').collect();
    match parts.as_slice() {
        [ts, bn]       => Some((ts.to_string(), bn.parse().ok()?,            ext, None)),
        [ts, bn, cls]  => Some((ts.to_string(), bn.parse().ok()?, ext, Some(cls.to_string()))),
        _              => None,
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Unit tests

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_artifact() {
        let p = parse("com/example/myapp/1.0.0/myapp-1.0.0.jar").unwrap();
        let MavenPath::Artifact { group_id, artifact_id, version, filename, file_kind } = p else {
            panic!("wrong variant");
        };
        assert_eq!(group_id,    "com.example");
        assert_eq!(artifact_id, "myapp");
        assert_eq!(version,     "1.0.0");
        assert_eq!(filename,    "myapp-1.0.0.jar");
        assert_eq!(file_kind,   FileKind::Other);
    }

    #[test]
    fn release_pom() {
        let p = parse("com/example/myapp/1.0.0/myapp-1.0.0.pom").unwrap();
        let MavenPath::Artifact { file_kind, .. } = p else { panic!() };
        assert_eq!(file_kind, FileKind::Pom);
    }

    #[test]
    fn artifact_meta() {
        let p = parse("com/example/myapp/maven-metadata.xml").unwrap();
        let MavenPath::ArtifactMeta { group_id, artifact_id } = p else { panic!() };
        assert_eq!(group_id,    "com.example");
        assert_eq!(artifact_id, "myapp");
    }

    #[test]
    fn version_meta() {
        let p = parse("com/example/myapp/1.0.0-SNAPSHOT/maven-metadata.xml").unwrap();
        let MavenPath::VersionMeta { group_id, artifact_id, version } = p else { panic!() };
        assert_eq!(group_id,    "com.example");
        assert_eq!(artifact_id, "myapp");
        assert_eq!(version,     "1.0.0-SNAPSHOT");
    }

    #[test]
    fn snapshot_filename_no_classifier() {
        let r = parse_snapshot_filename(
            "myapp-1.0.0-20240314.123456-3.jar",
            "myapp",
            "1.0.0-SNAPSHOT",
        ).unwrap();
        assert_eq!(r, ("20240314.123456".to_string(), 3, "jar".to_string(), None));
    }

    #[test]
    fn snapshot_filename_with_classifier() {
        let r = parse_snapshot_filename(
            "myapp-1.0.0-20240314.123456-3-sources.jar",
            "myapp",
            "1.0.0-SNAPSHOT",
        ).unwrap();
        assert_eq!(r, (
            "20240314.123456".to_string(),
            3,
            "jar".to_string(),
            Some("sources".to_string()),
        ));
    }
}
