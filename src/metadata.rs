//! `maven-metadata.xml` data model, serialiser, deserialiser, and merge logic.
//!
//! ## Responsibilities
//!
//! | Concern                    | Function                  |
//! |----------------------------|---------------------------|
//! | Parse metadata from XML    | [`from_xml`]              |
//! | Render metadata to XML     | [`to_xml`]                |
//! | Update artifact-level meta | [`update_artifact_meta`]  |
//! | Update version-level meta  | [`update_snapshot_meta`]  |

use chrono::Utc;
use quick_xml::{events::Event, Reader};
use std::str;

// ─────────────────────────────────────────────────────────────────────────────
// Data model

#[derive(Debug, Clone, Default)]
pub struct Metadata {
    pub group_id:    String,
    pub artifact_id: String,
    /// Set only for version-level (SNAPSHOT) metadata.
    pub version:     Option<String>,
    pub versioning:  Versioning,
}

#[derive(Debug, Clone, Default)]
pub struct Versioning {
    /// Latest version, including snapshots.
    pub latest:            Option<String>,
    /// Latest release version.
    pub release:           Option<String>,
    /// Snapshot timestamp / build-number (version-level metadata only).
    pub snapshot:          Option<Snapshot>,
    /// All known versions (artifact-level metadata only).
    pub versions:          Vec<String>,
    /// Per-extension snapshot build descriptors (version-level only).
    pub snapshot_versions: Vec<SnapshotVersion>,
    pub last_updated:      String,
}

#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub timestamp:    String,
    pub build_number: u32,
}

#[derive(Debug, Clone, Default)]
pub struct SnapshotVersion {
    pub classifier: Option<String>,
    pub extension:  String,
    pub value:      String,
    pub updated:    String,
}

// ─────────────────────────────────────────────────────────────────────────────
// Serialisation

/// Render a `Metadata` to a Maven-compatible XML string.
pub fn to_xml(m: &Metadata) -> String {
    let mut s = String::with_capacity(512);

    s.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    s.push_str("<metadata>\n");
    push_elem(&mut s, 1, "groupId",    &m.group_id);
    push_elem(&mut s, 1, "artifactId", &m.artifact_id);
    if let Some(ref v) = m.version {
        push_elem(&mut s, 1, "version", v);
    }

    s.push_str("  <versioning>\n");
    let v = &m.versioning;

    if let Some(ref l) = v.latest  { push_elem(&mut s, 2, "latest",  l); }
    if let Some(ref r) = v.release { push_elem(&mut s, 2, "release", r); }

    if let Some(ref snap) = v.snapshot {
        s.push_str("    <snapshot>\n");
        push_elem(&mut s, 3, "timestamp",   &snap.timestamp);
        push_elem(&mut s, 3, "buildNumber", &snap.build_number.to_string());
        s.push_str("    </snapshot>\n");
    }

    if !v.versions.is_empty() {
        s.push_str("    <versions>\n");
        for ver in &v.versions { push_elem(&mut s, 3, "version", ver); }
        s.push_str("    </versions>\n");
    }

    if !v.snapshot_versions.is_empty() {
        s.push_str("    <snapshotVersions>\n");
        for sv in &v.snapshot_versions {
            s.push_str("      <snapshotVersion>\n");
            if let Some(ref cls) = sv.classifier {
                push_elem(&mut s, 4, "classifier", cls);
            }
            push_elem(&mut s, 4, "extension", &sv.extension);
            push_elem(&mut s, 4, "value",     &sv.value);
            push_elem(&mut s, 4, "updated",   &sv.updated);
            s.push_str("      </snapshotVersion>\n");
        }
        s.push_str("    </snapshotVersions>\n");
    }

    if !v.last_updated.is_empty() {
        push_elem(&mut s, 2, "lastUpdated", &v.last_updated);
    }

    s.push_str("  </versioning>\n");
    s.push_str("</metadata>\n");
    s
}

fn push_elem(buf: &mut String, depth: usize, tag: &str, text: &str) {
    let indent = "  ".repeat(depth);
    buf.push_str(&format!("{indent}<{tag}>{}</{tag}>\n", esc(text)));
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
     .replace('<', "&lt;")
     .replace('>', "&gt;")
}

// ─────────────────────────────────────────────────────────────────────────────
// Deserialisation

/// Parse `maven-metadata.xml` bytes into a [`Metadata`] struct.
///
/// Unknown elements are silently ignored, making the parser forward-compatible.
pub fn from_xml(data: &[u8]) -> anyhow::Result<Metadata> {
    let mut reader = Reader::from_reader(data);
    reader.config_mut().trim_text(true);

    let mut meta   = Metadata::default();
    let mut xp: Vec<String> = Vec::new(); // XPath stack
    let mut cur_sv: Option<SnapshotVersion> = None;

    loop {
        match reader.read_event()? {
            Event::Start(e) => {
                let tag = str::from_utf8(e.name().as_ref())?.to_owned();
                if tag == "snapshotVersion" {
                    cur_sv = Some(SnapshotVersion::default());
                }
                xp.push(tag);
            }

            Event::End(e) => {
                if str::from_utf8(e.name().as_ref())? == "snapshotVersion" {
                    if let Some(sv) = cur_sv.take() {
                        meta.versioning.snapshot_versions.push(sv);
                    }
                }
                xp.pop();
            }

            Event::Text(e) => {
                let text = e.unescape()?.into_owned();
                match xp.join("/").as_str() {
                    "metadata/groupId"    => meta.group_id    = text,
                    "metadata/artifactId" => meta.artifact_id = text,
                    "metadata/version"    => meta.version     = Some(text),

                    "metadata/versioning/latest"  => meta.versioning.latest  = Some(text),
                    "metadata/versioning/release" => meta.versioning.release = Some(text),

                    "metadata/versioning/versions/version" => {
                        meta.versioning.versions.push(text);
                    }

                    "metadata/versioning/snapshot/timestamp" => {
                        meta.versioning
                            .snapshot
                            .get_or_insert_with(Snapshot::default)
                            .timestamp = text;
                    }
                    "metadata/versioning/snapshot/buildNumber" => {
                        meta.versioning
                            .snapshot
                            .get_or_insert_with(Snapshot::default)
                            .build_number = text.parse().unwrap_or(0);
                    }

                    "metadata/versioning/snapshotVersions/snapshotVersion/classifier" => {
                        if let Some(sv) = cur_sv.as_mut() {
                            sv.classifier = Some(text);
                        }
                    }
                    "metadata/versioning/snapshotVersions/snapshotVersion/extension" => {
                        if let Some(sv) = cur_sv.as_mut() {
                            sv.extension = text;
                        }
                    }
                    "metadata/versioning/snapshotVersions/snapshotVersion/value" => {
                        if let Some(sv) = cur_sv.as_mut() {
                            sv.value = text;
                        }
                    }
                    "metadata/versioning/snapshotVersions/snapshotVersion/updated" => {
                        if let Some(sv) = cur_sv.as_mut() {
                            sv.updated = text;
                        }
                    }

                    "metadata/versioning/lastUpdated" => {
                        meta.versioning.last_updated = text;
                    }

                    _ => {} // forward-compatible: ignore unknown elements
                }
            }

            Event::Eof => break,
            _ => {}
        }
    }

    Ok(meta)
}

// ─────────────────────────────────────────────────────────────────────────────
// Merge / update helpers

/// Timestamp in `YYYYMMDDHHmmss` format, used for `lastUpdated` fields.
pub fn now_ts() -> String {
    Utc::now().format("%Y%m%d%H%M%S").to_string()
}

/// Merge a newly deployed `version` into the **artifact-level** metadata.
///
/// Versions are kept sorted (numerically ascending; SNAPSHOTs before their
/// corresponding release).  `<latest>` is set to the highest version seen,
/// `<release>` to the highest non-SNAPSHOT version.
pub fn update_artifact_meta(
    existing:    Option<Metadata>,
    group_id:    &str,
    artifact_id: &str,
    version:     &str,
) -> Metadata {
    let mut m = existing.unwrap_or_else(|| Metadata {
        group_id:    group_id.to_string(),
        artifact_id: artifact_id.to_string(),
        ..Default::default()
    });

    if !m.versioning.versions.contains(&version.to_string()) {
        m.versioning.versions.push(version.to_string());
    }

    // Sort versions list (ascending Maven order)
    m.versioning.versions.sort_by(|a, b| compare_versions(a, b));

    // <latest> = highest version overall (last after sort)
    m.versioning.latest = m.versioning.versions.last().cloned();

    // <release> = highest non-SNAPSHOT version
    m.versioning.release = m.versioning.versions
        .iter()
        .filter(|v| !v.ends_with("-SNAPSHOT"))
        .last()
        .cloned();

    m.versioning.last_updated = now_ts();
    m
}

// ─────────────────────────────────────────────────────────────────────────────
// Version comparison (simple numeric / lexicographic Maven-style)

/// Compare two Maven version strings.
///
/// Splits on `.` and `-` and compares segments left-to-right:
/// * Purely numeric segments are compared as `u64`.
/// * `SNAPSHOT` is treated as lower than any release qualifier.
/// * Everything else is compared lexicographically.
pub fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;

    let segments = |s: &str| -> Vec<String> {
        s.split(['.', '-'])
            .filter(|p| !p.is_empty())
            .map(|p| p.to_string())
            .collect()
    };

    let sa = segments(a);
    let sb = segments(b);

    for (x, y) in sa.iter().zip(sb.iter()) {
        let ord = match (x.parse::<u64>(), y.parse::<u64>()) {
            (Ok(nx), Ok(ny)) => nx.cmp(&ny),
            _ => match (x == "SNAPSHOT", y == "SNAPSHOT") {
                (true, false) => Ordering::Less,
                (false, true) => Ordering::Greater,
                _ => x.cmp(y),
            },
        };
        if ord != Ordering::Equal {
            return ord;
        }
    }
    sa.len().cmp(&sb.len())
}

/// Merge a snapshot deployment into the **version-level** metadata.
///
/// * Replaces the `<snapshot>` block with the new timestamp / buildNumber.
/// * Replaces the `<snapshotVersion>` entry matching the same
///   `extension + classifier` pair (keeps entries for other classifiers).
pub fn update_snapshot_meta(
    existing:     Option<Metadata>,
    group_id:     &str,
    artifact_id:  &str,
    version:      &str,  // e.g. "1.0.0-SNAPSHOT"
    timestamp:    &str,  // e.g. "20240314.123456"
    build_number: u32,
    classifier:   Option<&str>,
    extension:    &str,
) -> Metadata {
    let ts       = now_ts();
    let base     = version.trim_end_matches("-SNAPSHOT");
    let sv_value = format!("{base}-{timestamp}-{build_number}");

    let mut m = existing.unwrap_or_else(|| Metadata {
        group_id:    group_id.to_string(),
        artifact_id: artifact_id.to_string(),
        version:     Some(version.to_string()),
        ..Default::default()
    });

    m.versioning.snapshot = Some(Snapshot {
        timestamp:    timestamp.to_string(),
        build_number,
    });

    // Replace the entry for this extension + classifier, keep the rest.
    m.versioning.snapshot_versions.retain(|sv| {
        sv.extension != extension || sv.classifier.as_deref() != classifier
    });
    m.versioning.snapshot_versions.push(SnapshotVersion {
        classifier: classifier.map(str::to_string),
        extension:  extension.to_string(),
        value:      sv_value,
        updated:    ts.clone(),
    });

    m.versioning.last_updated = ts;
    m
}

// ─────────────────────────────────────────────────────────────────────────────
// Unit tests

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_artifact_meta() {
        let mut m = Metadata {
            group_id:    "com.example".into(),
            artifact_id: "myapp".into(),
            ..Default::default()
        };
        m.versioning.versions.push("1.0.0".into());
        m.versioning.release = Some("1.0.0".into());
        m.versioning.latest  = Some("1.0.0".into());
        m.versioning.last_updated = "20240314123456".into();

        let xml  = to_xml(&m);
        let back = from_xml(xml.as_bytes()).unwrap();

        assert_eq!(back.group_id,    "com.example");
        assert_eq!(back.artifact_id, "myapp");
        assert_eq!(back.versioning.versions, vec!["1.0.0"]);
        assert_eq!(back.versioning.release,  Some("1.0.0".into()));
    }

    #[test]
    fn roundtrip_snapshot_meta() {
        let m = update_snapshot_meta(
            None,
            "com.example", "myapp", "1.0.0-SNAPSHOT",
            "20240314.123456", 3, None, "jar",
        );
        let xml  = to_xml(&m);
        let back = from_xml(xml.as_bytes()).unwrap();

        let snap = back.versioning.snapshot.unwrap();
        assert_eq!(snap.timestamp,    "20240314.123456");
        assert_eq!(snap.build_number, 3);
        assert_eq!(back.versioning.snapshot_versions.len(), 1);
        assert_eq!(back.versioning.snapshot_versions[0].value,
                   "1.0.0-20240314.123456-3");
    }
}
