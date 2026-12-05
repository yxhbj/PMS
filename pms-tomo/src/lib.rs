//! Lightweight TOMO source boundary.
//!
//! This crate recognizes TOMO-shaped directories and archive names and owns
//! patient XML and binary payload parsing. It does not depend on the CLI,
//! DICOM export, or Viewer layers.

use std::fs;
use std::path::{Path, PathBuf};

pub mod case;
pub mod inventory;
pub mod naming;
pub mod payload;
pub mod pixels;
pub mod xml;

pub use inventory::*;

/// A TOMO source path supplied by a caller.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TomoInput {
    path: PathBuf,
}

impl TomoInput {
    /// Creates an input without reading or parsing the source.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Returns the caller-supplied path unchanged.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Derives stable path identity and current filesystem kind.
    pub fn identity(&self) -> TomoInputIdentity {
        TomoInputIdentity::from_path(&self.path)
    }
}

/// The filesystem kind observed for a TOMO input path.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TomoInputKind {
    /// The path points to a regular file.
    File,
    /// The path points to a directory.
    Directory,
    /// The path does not currently resolve to a file or directory.
    Missing,
}

/// Stable path metadata used to identify a TOMO source candidate.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TomoInputIdentity {
    /// The original, uncanonicalized input path.
    pub path: PathBuf,
    /// The observed filesystem kind.
    pub kind: TomoInputKind,
    /// The final path component when it is valid UTF-8.
    pub file_name: Option<String>,
    /// The lowercase extension when one is present.
    pub extension: Option<String>,
}

impl TomoInputIdentity {
    fn from_path(path: &Path) -> Self {
        let kind = match fs::metadata(path) {
            Ok(metadata) if metadata.is_file() => TomoInputKind::File,
            Ok(metadata) if metadata.is_dir() => TomoInputKind::Directory,
            _ => TomoInputKind::Missing,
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

/// Evidence that must be resolved before TOMO parsing is allowed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TomoReadinessBlocker {
    /// The path is absent or cannot be inspected as a file or directory.
    InputDoesNotExist,
    /// The path has no recognizable TOMO layout.
    UnsupportedLayout,
    /// TOMO patient XML has not been found and parsed.
    RequiresPatientXml,
    /// The SIN/IMG/DPE payload family has not been verified.
    RequiresPayloadFamilies,
}

/// Fail-closed readiness state for a TOMO source input.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TomoReadinessMetadata {
    /// True only when all blockers have been resolved.
    pub is_ready: bool,
    /// Evidence still required by the future parser boundary.
    pub blockers: Vec<TomoReadinessBlocker>,
}

/// Lightweight TOMO probe output.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TomoProbeMetadata {
    /// Path and filesystem identity observed by the probe.
    pub identity: TomoInputIdentity,
    /// Whether the path has a recognizable TOMO shape.
    pub is_candidate: bool,
    /// Readiness is independent from candidate detection and fails closed.
    pub readiness: TomoReadinessMetadata,
}

/// Probes a TOMO input path without parsing archive or patient payloads.
pub fn probe_path(path: impl AsRef<Path>) -> TomoProbeMetadata {
    probe(&TomoInput::new(path.as_ref().to_path_buf()))
}

/// Probes a previously constructed TOMO input.
pub fn probe(input: &TomoInput) -> TomoProbeMetadata {
    let identity = input.identity();
    let mut blockers = Vec::new();
    let is_candidate = match identity.kind {
        TomoInputKind::Missing => {
            blockers.push(TomoReadinessBlocker::InputDoesNotExist);
            false
        }
        TomoInputKind::File
            if matches!(
                identity.extension.as_deref(),
                Some("tomo" | "tomotherapy" | "accuray")
            ) =>
        {
            blockers.push(TomoReadinessBlocker::RequiresPatientXml);
            blockers.push(TomoReadinessBlocker::RequiresPayloadFamilies);
            true
        }
        TomoInputKind::File => {
            blockers.push(TomoReadinessBlocker::UnsupportedLayout);
            false
        }
        TomoInputKind::Directory => {
            if directory_has_tomo_marker(&identity.path) {
                blockers.push(TomoReadinessBlocker::RequiresPatientXml);
                blockers.push(TomoReadinessBlocker::RequiresPayloadFamilies);
                true
            } else {
                blockers.push(TomoReadinessBlocker::UnsupportedLayout);
                false
            }
        }
    };

    TomoProbeMetadata {
        identity,
        is_candidate,
        readiness: TomoReadinessMetadata {
            is_ready: blockers.is_empty(),
            blockers,
        },
    }
}

fn directory_has_tomo_marker(path: &Path) -> bool {
    let Ok(entries) = fs::read_dir(path) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let entry_path = entry.path();
        if entry_path.is_file() {
            return is_tomo_file_name(&entry_path);
        }
        entry_path.is_dir()
            && fs::read_dir(entry_path).is_ok_and(|children| {
                children
                    .flatten()
                    .any(|child| child.path().is_file() && is_tomo_file_name(&child.path()))
            })
    })
}

fn is_tomo_file_name(path: &Path) -> bool {
    let lower_name = path
        .file_name()
        .and_then(|value| value.to_str())
        .map(|value| value.to_ascii_lowercase())
        .unwrap_or_default();
    lower_name.ends_with("_patient.xml")
        || matches!(
            path.extension()
                .and_then(|value| value.to_str())
                .map(|value| value.to_ascii_lowercase())
                .as_deref(),
            Some("sin" | "img" | "dpe")
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!("pms-tomo-reader-{}-{}", label, std::process::id()))
    }

    #[test]
    fn input_preserves_path_and_derives_archive_identity() {
        let path = temp_path("case").with_extension("TOMO");
        let _ = fs::remove_file(&path);
        fs::write(&path, b"candidate").unwrap();

        let input = TomoInput::new(&path);
        let identity = input.identity();
        assert_eq!(input.path(), path.as_path());
        assert_eq!(identity.path, path);
        assert_eq!(identity.kind, TomoInputKind::File);
        assert_eq!(identity.extension.as_deref(), Some("tomo"));

        fs::remove_file(input.path()).unwrap();
    }

    #[test]
    fn candidate_archive_fails_closed_without_patient_payload_evidence() {
        let path = temp_path("incomplete").with_extension("tomo");
        let _ = fs::remove_file(&path);
        fs::write(&path, b"not a parsed archive").unwrap();

        let probe = probe_path(&path);
        assert!(probe.is_candidate);
        assert!(!probe.readiness.is_ready);
        assert_eq!(
            probe.readiness.blockers,
            vec![
                TomoReadinessBlocker::RequiresPatientXml,
                TomoReadinessBlocker::RequiresPayloadFamilies,
            ]
        );

        fs::remove_file(path).unwrap();
    }
}
