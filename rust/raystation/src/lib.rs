//! RayStation source boundary.
//!
//! This crate owns the RayStation archive header summaries and the case
//! metadata model. It intentionally does not parse SQLite/XML/payload sources
//! itself, depend on the conversion pipeline, or create DICOM.

// Migrated as-is from the proprietary PMS codebase; these pre-existing
// stylistic lints are preserved to avoid altering the original logic.
#![allow(
    clippy::if_same_then_else,
    clippy::needless_range_loop,
    clippy::obfuscated_if_else,
    clippy::type_complexity
)]

use std::fs;
use std::path::{Path, PathBuf};

pub mod archive;
pub mod dicom_util;
pub mod header;
pub mod image_decode;
pub mod image_payload;
pub mod legacy_archive;
pub mod model;
pub mod payload_io;
pub mod raystation;
pub mod sqlite;
pub mod sqlite_load;
pub mod zip_archive;

pub use archive::*;

/// A RayStation source path supplied by a caller.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RayStationInput {
    path: PathBuf,
}

impl RayStationInput {
    /// Creates an input from a filesystem path without reading the source.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Returns the caller-supplied path unchanged.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Derives stable path identity and current filesystem kind.
    pub fn identity(&self) -> RayStationInputIdentity {
        RayStationInputIdentity::from_path(&self.path)
    }
}

/// The filesystem kind observed for a RayStation input path.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RayStationInputKind {
    /// The path points to a regular file.
    File,
    /// The path points to a directory.
    Directory,
    /// The path does not currently resolve to a file or directory.
    Missing,
}

/// Stable path metadata used to identify a RayStation source candidate.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RayStationInputIdentity {
    /// The original, uncanonicalized input path.
    pub path: PathBuf,
    /// The observed filesystem kind.
    pub kind: RayStationInputKind,
    /// The final path component when it is valid UTF-8.
    pub file_name: Option<String>,
    /// The lowercase extension when one is present.
    pub extension: Option<String>,
}

impl RayStationInputIdentity {
    fn from_path(path: &Path) -> Self {
        let kind = match fs::metadata(path) {
            Ok(metadata) if metadata.is_file() => RayStationInputKind::File,
            Ok(metadata) if metadata.is_dir() => RayStationInputKind::Directory,
            _ => RayStationInputKind::Missing,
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

/// Evidence that must be resolved before RayStation parsing is allowed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RayStationReadinessBlocker {
    /// The path is absent or cannot be inspected as a file or directory.
    InputDoesNotExist,
    /// RayStation backups must be supplied as archive files.
    InputMustBeFile,
    /// The path does not use the supported backup extension.
    UnsupportedExtension,
    /// The archive header has not been verified.
    MissingArchiveHeader,
    /// A readable SQLite payload has not been verified.
    MissingSqlitePayload,
}

/// Fail-closed readiness state for a RayStation source input.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RayStationReadinessMetadata {
    /// True only when all blockers have been resolved.
    pub is_ready: bool,
    /// Evidence still required by the future parser boundary.
    pub blockers: Vec<RayStationReadinessBlocker>,
}

/// Lightweight RayStation probe output.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RayStationProbeMetadata {
    /// Path and filesystem identity observed by the probe.
    pub identity: RayStationInputIdentity,
    /// Whether the path has a recognizable RayStation shape.
    pub is_candidate: bool,
    /// Readiness is independent from candidate detection and fails closed.
    pub readiness: RayStationReadinessMetadata,
}

/// Probes a RayStation input path without parsing its archive contents.
pub fn probe_path(path: impl AsRef<Path>) -> RayStationProbeMetadata {
    probe(&RayStationInput::new(path.as_ref().to_path_buf()))
}

/// Probes a previously constructed RayStation input.
pub fn probe(input: &RayStationInput) -> RayStationProbeMetadata {
    let identity = input.identity();
    let mut blockers = Vec::new();
    let is_candidate = match identity.kind {
        RayStationInputKind::Missing => {
            blockers.push(RayStationReadinessBlocker::InputDoesNotExist);
            false
        }
        RayStationInputKind::Directory => {
            blockers.push(RayStationReadinessBlocker::InputMustBeFile);
            false
        }
        RayStationInputKind::File if identity.extension.as_deref() != Some("rsbak") => {
            blockers.push(RayStationReadinessBlocker::UnsupportedExtension);
            false
        }
        RayStationInputKind::File => {
            blockers.push(RayStationReadinessBlocker::MissingArchiveHeader);
            blockers.push(RayStationReadinessBlocker::MissingSqlitePayload);
            true
        }
    };

    RayStationProbeMetadata {
        identity,
        is_candidate,
        readiness: RayStationReadinessMetadata {
            is_ready: blockers.is_empty(),
            blockers,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "pms-raystation-reader-{}-{}",
            label,
            std::process::id()
        ))
    }

    #[test]
    fn input_preserves_path_and_derives_archive_identity() {
        let path = temp_path("identity").with_extension("RSBAK");
        let _ = fs::remove_file(&path);
        fs::write(&path, b"candidate").unwrap();

        let input = RayStationInput::new(&path);
        let identity = input.identity();
        assert_eq!(input.path(), path.as_path());
        assert_eq!(identity.path, path);
        assert_eq!(identity.kind, RayStationInputKind::File);
        assert_eq!(identity.extension.as_deref(), Some("rsbak"));

        fs::remove_file(input.path()).unwrap();
    }

    #[test]
    fn candidate_archive_is_not_ready_without_archive_evidence() {
        let path = temp_path("incomplete").with_extension("rsbak");
        let _ = fs::remove_file(&path);
        fs::write(&path, b"not a parsed archive").unwrap();

        let probe = probe_path(&path);
        assert!(probe.is_candidate);
        assert!(!probe.readiness.is_ready);
        assert_eq!(
            probe.readiness.blockers,
            vec![
                RayStationReadinessBlocker::MissingArchiveHeader,
                RayStationReadinessBlocker::MissingSqlitePayload,
            ]
        );

        fs::remove_file(path).unwrap();
    }
}
