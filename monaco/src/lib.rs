//! Lightweight Monaco source boundary.
//!
//! This crate recognizes Monaco-shaped files and directories while keeping
//! archive inventory and payload parsing in the future reader implementation.
//! It has no dependency on `pms-cli`, DICOM export, or Viewer code.

// Migrated as-is from the proprietary PMS codebase; these pre-existing
// stylistic lints are preserved to avoid altering the original logic.
#![allow(clippy::neg_cmp_op_on_partial_ord, clippy::too_many_arguments)]

use std::fs;
use std::path::{Path, PathBuf};

pub mod beam;
pub mod case;
pub mod dose;
pub mod grid;
pub mod hints;
pub mod inventory;
pub mod lzw;
pub mod machine;
pub mod naming;
pub mod parse;
pub mod readiness;
pub mod structure;
pub mod tel;
pub mod text;
pub mod wc;

pub use inventory::*;
pub use machine::{
    export_monaco_machine, export_monaco_machine_archive, export_monaco_machine_directory,
    probe_monaco_machine_evidence, MonacoMachineArchiveInventory, MonacoMachineEvidence,
};

/// A Monaco source path supplied by a caller.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MonacoInput {
    path: PathBuf,
}

impl MonacoInput {
    /// Creates an input without reading or parsing the source.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Returns the caller-supplied path unchanged.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Derives stable path identity and current filesystem kind.
    pub fn identity(&self) -> MonacoInputIdentity {
        MonacoInputIdentity::from_path(&self.path)
    }
}

/// The filesystem kind observed for a Monaco input path.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MonacoInputKind {
    /// The path points to a regular file.
    File,
    /// The path points to a directory.
    Directory,
    /// The path does not currently resolve to a file or directory.
    Missing,
}

/// Stable path metadata used to identify a Monaco source candidate.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MonacoInputIdentity {
    /// The original, uncanonicalized input path.
    pub path: PathBuf,
    /// The observed filesystem kind.
    pub kind: MonacoInputKind,
    /// The final path component when it is valid UTF-8.
    pub file_name: Option<String>,
    /// The lowercase extension when one is present.
    pub extension: Option<String>,
}

impl MonacoInputIdentity {
    fn from_path(path: &Path) -> Self {
        let kind = match fs::metadata(path) {
            Ok(metadata) if metadata.is_file() => MonacoInputKind::File,
            Ok(metadata) if metadata.is_dir() => MonacoInputKind::Directory,
            _ => MonacoInputKind::Missing,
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

/// Evidence that must be resolved before Monaco parsing is allowed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MonacoReadinessBlocker {
    /// The path is absent or cannot be inspected as a file or directory.
    InputDoesNotExist,
    /// A direct Monaco file is not sufficient to establish patient inventory.
    RequiresPatientDirectory,
    /// The patient inventory has not been parsed.
    RequiresPatientInventory,
    /// Referenced Monaco payloads have not been checked.
    RequiresParsedPayloadReferences,
    /// The path has no recognizable Monaco layout.
    UnsupportedLayout,
}

/// Fail-closed readiness state for a Monaco source input.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MonacoReadinessMetadata {
    /// True only when all blockers have been resolved.
    pub is_ready: bool,
    /// Evidence still required by the future parser boundary.
    pub blockers: Vec<MonacoReadinessBlocker>,
}

/// Lightweight Monaco probe output.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MonacoProbeMetadata {
    /// Path and filesystem identity observed by the probe.
    pub identity: MonacoInputIdentity,
    /// Whether the path has a recognizable Monaco shape.
    pub is_candidate: bool,
    /// Readiness is independent from candidate detection and fails closed.
    pub readiness: MonacoReadinessMetadata,
}

/// Probes a Monaco input path without parsing archive or patient payloads.
pub fn probe_path(path: impl AsRef<Path>) -> MonacoProbeMetadata {
    probe(&MonacoInput::new(path.as_ref().to_path_buf()))
}

/// Probes a previously constructed Monaco input.
pub fn probe(input: &MonacoInput) -> MonacoProbeMetadata {
    let identity = input.identity();
    let mut blockers = Vec::new();
    let is_candidate = match identity.kind {
        MonacoInputKind::Missing => {
            blockers.push(MonacoReadinessBlocker::InputDoesNotExist);
            false
        }
        MonacoInputKind::File => {
            let extension_candidate = matches!(
                identity.extension.as_deref(),
                Some("monaco" | "mcp" | "tel" | "hyp")
            );
            let name_candidate = identity
                .file_name
                .as_deref()
                .map(|name| {
                    let lower = name.to_ascii_lowercase();
                    lower.contains("monaco") || lower.contains("elekta")
                })
                .unwrap_or(false);
            if extension_candidate || name_candidate {
                blockers.push(MonacoReadinessBlocker::RequiresPatientDirectory);
                blockers.push(MonacoReadinessBlocker::RequiresPatientInventory);
                true
            } else {
                blockers.push(MonacoReadinessBlocker::UnsupportedLayout);
                false
            }
        }
        MonacoInputKind::Directory => {
            let evidence = directory_has_monaco_marker(&identity.path);
            if evidence {
                blockers.push(MonacoReadinessBlocker::RequiresPatientInventory);
                blockers.push(MonacoReadinessBlocker::RequiresParsedPayloadReferences);
                true
            } else {
                blockers.push(MonacoReadinessBlocker::UnsupportedLayout);
                false
            }
        }
    };

    MonacoProbeMetadata {
        identity,
        is_candidate,
        readiness: MonacoReadinessMetadata {
            is_ready: blockers.is_empty(),
            blockers,
        },
    }
}

fn directory_has_monaco_marker(path: &Path) -> bool {
    let Ok(entries) = fs::read_dir(path) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let entry_path = entry.path();
        if entry_path.is_file() {
            return is_monaco_file_name(&entry_path);
        }
        entry_path.is_dir()
            && fs::read_dir(entry_path).is_ok_and(|children| {
                children
                    .flatten()
                    .any(|child| child.path().is_file() && is_monaco_file_name(&child.path()))
            })
    })
}

fn is_monaco_file_name(path: &Path) -> bool {
    let lower_name = path
        .file_name()
        .and_then(|value| value.to_str())
        .map(|value| value.to_ascii_lowercase())
        .unwrap_or_default();
    matches!(
        path.extension()
            .and_then(|value| value.to_str())
            .map(|value| value.to_ascii_lowercase())
            .as_deref(),
        Some("hyp" | "tel")
    ) || lower_name.contains("monaco")
        || lower_name.contains("elekta")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "pms-monaco-reader-{}-{}",
            label,
            std::process::id()
        ))
    }

    #[test]
    fn input_preserves_path_and_derives_file_identity() {
        let path = temp_path("identity").with_extension("HYP");
        let _ = fs::remove_file(&path);
        fs::write(&path, b"candidate").unwrap();

        let input = MonacoInput::new(&path);
        let identity = input.identity();
        assert_eq!(input.path(), path.as_path());
        assert_eq!(identity.path, path);
        assert_eq!(identity.kind, MonacoInputKind::File);
        assert_eq!(identity.extension.as_deref(), Some("hyp"));

        fs::remove_file(input.path()).unwrap();
    }

    #[test]
    fn candidate_file_fails_closed_without_patient_inventory() {
        let path = temp_path("candidate").with_extension("hyp");
        let _ = fs::remove_file(&path);
        fs::write(&path, b"not a parsed plan").unwrap();

        let probe = probe_path(&path);
        assert!(probe.is_candidate);
        assert!(!probe.readiness.is_ready);
        assert_eq!(
            probe.readiness.blockers,
            vec![
                MonacoReadinessBlocker::RequiresPatientDirectory,
                MonacoReadinessBlocker::RequiresPatientInventory,
            ]
        );

        fs::remove_file(path).unwrap();
    }
}
