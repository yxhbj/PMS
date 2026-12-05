//! Lightweight Eclipse source boundary.
//!
//! This crate recognizes an Eclipse SQL snapshot or FileData-shaped root and
//! reports the source evidence still required by a parser. It intentionally
//! does not parse snapshot JSON, read DICOM, or depend on CLI and Viewer code.

// Migrated as-is from the proprietary PMS codebase; this pre-existing
// stylistic lint is preserved to avoid altering the original logic.
#![allow(clippy::unnecessary_unwrap)]

use std::fs;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;

pub const SNAPSHOT_SCHEMA: &str = "pms.eclipse.sql-snapshot";
pub const SNAPSHOT_SCHEMA_VERSION: u32 = 1;
use serde::{Deserialize, Serialize};

/// The expected Eclipse snapshot filename.
pub const SNAPSHOT_FILE_NAME: &str = "eclipse_sql_snapshot.json";

pub mod dose;
pub mod geometry;
pub mod hnbl;
pub mod image_records;
pub mod plan_beam;
pub mod plan_records;
pub mod resource_integrity;
pub mod segment_contours;
pub mod snapshot_records;
pub mod snapshot_validation;
pub mod structure_payload;
pub mod structure_records;

pub use dose::*;
pub use geometry::*;
pub use hnbl::*;
pub use image_records::*;
pub use plan_beam::*;
pub use plan_records::*;
pub use resource_integrity::validate_planning_resources;
pub use segment_contours::*;
pub use snapshot_records::*;
pub use snapshot_validation::*;
pub use structure_payload::*;
pub use structure_records::*;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct EclipseSnapshotSource {
    pub database_name: String,
    pub connected_database: String,
    pub eclipse_version: String,
    pub eclipse_version_provenance: String,
    pub database_version: u32,
    pub database_version_provenance: String,
    pub file_data_root: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct EclipseSnapshotCounts {
    pub patient_count: usize,
    pub course_count: usize,
    pub plan_count: usize,
    pub beam_count: usize,
    #[serde(default)]
    pub field_mu_count: usize,
    pub control_point_count: usize,
    pub image_count: usize,
    pub slice_count: usize,
    pub ct_slice_count: usize,
    pub structure_set_count: usize,
    pub structure_count: usize,
    pub dose_matrix_count: usize,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct EclipsePatientInventory {
    pub patient_ser: i64,
    pub patient_id: String,
    pub patient_name: String,
    pub course_count: usize,
    pub plan_count: usize,
    pub image_count: usize,
    pub ct_slice_count: usize,
    pub structure_set_count: usize,
    pub structure_count: usize,
    pub dose_matrix_count: usize,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct EclipseSnapshotDocument<Records> {
    pub schema: String,
    pub schema_version: u32,
    pub source: EclipseSnapshotSource,
    pub counts: EclipseSnapshotCounts,
    #[serde(default)]
    pub patients: Vec<EclipsePatientInventory>,
    #[serde(default)]
    pub records: Records,
}

/// Reads and deserializes a typed Eclipse snapshot document.
pub fn read_snapshot_document<Records: DeserializeOwned + Default>(
    snapshot_path: &Path,
) -> Result<EclipseSnapshotDocument<Records>, String> {
    let text = fs::read_to_string(snapshot_path).map_err(|error| {
        format!(
            "Failed to read Eclipse SQL snapshot {}: {}",
            snapshot_path.display(),
            error
        )
    })?;
    serde_json::from_str(&text).map_err(|error| {
        format!(
            "Failed to parse Eclipse SQL snapshot {}: {}",
            snapshot_path.display(),
            error
        )
    })
}

/// Resolves the FileData root declared by a snapshot relative to its file.
pub fn resolve_snapshot_file_data_root(
    snapshot_path: &Path,
    file_data_root: &str,
) -> Result<PathBuf, String> {
    let configured = PathBuf::from(file_data_root.trim());
    if configured.as_os_str().is_empty() {
        return Err("Eclipse SQL snapshot source.file_data_root is empty".to_string());
    }
    if configured.is_absolute() {
        return Ok(configured);
    }
    Ok(snapshot_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(configured))
}

/// An Eclipse source path supplied by a caller.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EclipseInput {
    path: PathBuf,
}

impl EclipseInput {
    /// Creates an input without reading or parsing the source.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Returns the caller-supplied path unchanged.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Derives stable path identity and current filesystem kind.
    pub fn identity(&self) -> EclipseInputIdentity {
        EclipseInputIdentity::from_path(&self.path)
    }
}

/// The filesystem kind observed for an Eclipse input path.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EclipseInputKind {
    /// The path points to a regular file.
    File,
    /// The path points to a directory.
    Directory,
    /// The path does not currently resolve to a file or directory.
    Missing,
}

/// Stable path metadata used to identify an Eclipse source candidate.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EclipseInputIdentity {
    /// The original, uncanonicalized input path.
    pub path: PathBuf,
    /// The observed filesystem kind.
    pub kind: EclipseInputKind,
    /// The final path component when it is valid UTF-8.
    pub file_name: Option<String>,
    /// The lowercase extension when one is present.
    pub extension: Option<String>,
}

impl EclipseInputIdentity {
    fn from_path(path: &Path) -> Self {
        let kind = match fs::metadata(path) {
            Ok(metadata) if metadata.is_file() => EclipseInputKind::File,
            Ok(metadata) if metadata.is_dir() => EclipseInputKind::Directory,
            _ => EclipseInputKind::Missing,
        };
        Self {
            path: path.to_path_buf(),
            kind,
            file_name: path
                .file_name()
                .and_then(|value| value.to_str())
                .map(ToOwned::to_owned),
            extension: path
                .extension()
                .and_then(|value| value.to_str())
                .map(|value| value.to_ascii_lowercase()),
        }
    }
}

/// Evidence that must be resolved before Eclipse parsing is allowed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EclipseReadinessBlocker {
    /// The path is absent or cannot be inspected as a file or directory.
    InputDoesNotExist,
    /// The path has no recognizable Eclipse source layout.
    UnsupportedLayout,
    /// A snapshot is required for a FileData-shaped directory.
    MissingSnapshot,
    /// The snapshot's referenced FileData root has not been verified.
    MissingFileDataRoot,
    /// Typed image and CT slice records have not been parsed and checked.
    RequiresTypedCtRecords,
}

/// Fail-closed readiness state for an Eclipse source input.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EclipseReadinessMetadata {
    /// True only when all blockers have been resolved.
    pub is_ready: bool,
    /// Evidence still required by the future parser boundary.
    pub blockers: Vec<EclipseReadinessBlocker>,
}

/// Lightweight Eclipse probe output.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EclipseProbeMetadata {
    /// Path and filesystem identity observed by the probe.
    pub identity: EclipseInputIdentity,
    /// Whether the path has a recognizable Eclipse shape.
    pub is_candidate: bool,
    /// Readiness is independent from candidate detection and fails closed.
    pub readiness: EclipseReadinessMetadata,
}

/// Probes an Eclipse input path without parsing snapshot JSON or payloads.
pub fn probe_path(path: impl AsRef<Path>) -> EclipseProbeMetadata {
    probe(&EclipseInput::new(path.as_ref().to_path_buf()))
}

/// Probes a previously constructed Eclipse input.
pub fn probe(input: &EclipseInput) -> EclipseProbeMetadata {
    let identity = input.identity();
    let mut blockers = Vec::new();
    let is_candidate = match identity.kind {
        EclipseInputKind::Missing => {
            blockers.push(EclipseReadinessBlocker::InputDoesNotExist);
            false
        }
        EclipseInputKind::File if is_snapshot_name(&identity) => {
            if has_file_data_sibling(&identity.path) {
                blockers.push(EclipseReadinessBlocker::RequiresTypedCtRecords);
            } else {
                blockers.push(EclipseReadinessBlocker::MissingFileDataRoot);
            }
            true
        }
        EclipseInputKind::File => {
            blockers.push(EclipseReadinessBlocker::UnsupportedLayout);
            false
        }
        EclipseInputKind::Directory => {
            let has_snapshot = identity.path.join(SNAPSHOT_FILE_NAME).is_file();
            let has_file_data = identity.path.join("FileData").is_dir()
                || identity
                    .file_name
                    .as_deref()
                    .is_some_and(|name| name.eq_ignore_ascii_case("FileData"));
            if has_snapshot && has_file_data {
                blockers.push(EclipseReadinessBlocker::RequiresTypedCtRecords);
                true
            } else if has_snapshot {
                blockers.push(EclipseReadinessBlocker::MissingFileDataRoot);
                true
            } else if has_file_data {
                blockers.push(EclipseReadinessBlocker::MissingSnapshot);
                true
            } else {
                blockers.push(EclipseReadinessBlocker::UnsupportedLayout);
                false
            }
        }
    };

    EclipseProbeMetadata {
        identity,
        is_candidate,
        readiness: EclipseReadinessMetadata {
            is_ready: blockers.is_empty(),
            blockers,
        },
    }
}

/// Resolves an Eclipse FileData token without allowing traversal outside the
/// configured root.
pub fn resolve_file_data_path(file_data_root: &Path, source_path: &str) -> Result<PathBuf, String> {
    let normalized = source_path.trim().trim_matches('"').replace('/', "\\");
    let relative = if let Some(rest) = normalized.strip_prefix("%%") {
        rest.find('\\')
            .map(|index| &rest[index + 1..])
            .ok_or_else(|| format!("Invalid Eclipse FileData token path: {}", source_path))?
    } else {
        normalized.trim_start_matches('\\')
    };
    let mut resolved = file_data_root.to_path_buf();
    for component in relative.split('\\').filter(|value| !value.is_empty()) {
        if component == "." || component == ".." || component.contains(':') {
            return Err(format!(
                "Unsafe Eclipse FileData path component {:?} in {}",
                component, source_path
            ));
        }
        resolved.push(component);
    }
    if resolved == file_data_root {
        return Err(format!("Eclipse FileData path is empty: {}", source_path));
    }
    Ok(resolved)
}

/// Resolves and canonicalizes an existing FileData payload while enforcing
/// that it remains below the configured FileData root.
pub fn resolve_existing_file_data_path(
    file_data_root: &Path,
    source_path: &str,
) -> Result<PathBuf, String> {
    let resolved = resolve_file_data_path(file_data_root, source_path)?;
    let canonical_root = fs::canonicalize(file_data_root).map_err(|error| {
        format!(
            "Failed to resolve Eclipse FileData root {}: {}",
            file_data_root.display(),
            error
        )
    })?;
    let canonical_path = fs::canonicalize(&resolved).map_err(|error| {
        format!(
            "Failed to resolve Eclipse FileData payload {}: {}",
            resolved.display(),
            error
        )
    })?;
    if !canonical_path.starts_with(&canonical_root) {
        return Err(format!(
            "Eclipse FileData payload resolves outside the configured root: {}",
            source_path
        ));
    }
    Ok(canonical_path)
}

fn is_snapshot_name(identity: &EclipseInputIdentity) -> bool {
    identity
        .file_name
        .as_deref()
        .is_some_and(|name| name.eq_ignore_ascii_case(SNAPSHOT_FILE_NAME))
}

fn has_file_data_sibling(path: &Path) -> bool {
    path.parent()
        .map(|parent| parent.join("FileData").is_dir())
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "pms-eclipse-reader-{}-{}",
            label,
            std::process::id()
        ))
    }

    #[test]
    fn input_preserves_path_and_derives_snapshot_identity() {
        let root = temp_path("identity");
        let path = root.join(SNAPSHOT_FILE_NAME);
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        fs::write(&path, b"candidate").unwrap();

        let input = EclipseInput::new(&path);
        let identity = input.identity();
        assert_eq!(input.path(), path.as_path());
        assert_eq!(identity.path, path);
        assert_eq!(identity.kind, EclipseInputKind::File);
        assert_eq!(identity.file_name.as_deref(), Some(SNAPSHOT_FILE_NAME));

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn snapshot_candidate_fails_closed_without_file_data_root() {
        let root = temp_path("incomplete");
        let path = root.join(SNAPSHOT_FILE_NAME);
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        fs::write(&path, b"not a parsed snapshot").unwrap();

        let probe = probe_path(&path);
        assert!(probe.is_candidate);
        assert!(!probe.readiness.is_ready);
        assert_eq!(
            probe.readiness.blockers,
            vec![EclipseReadinessBlocker::MissingFileDataRoot]
        );

        fs::remove_dir_all(root).unwrap();
    }
}
