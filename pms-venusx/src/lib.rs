//! VenusX (LinaTech TiGRT) source boundary.
//!
//! VenusX keeps patient data in a SQL Server database and exports a patient
//! backup as one Microsoft Tape Format (MTF) container plus an ADO.NET
//! `bakPatient.xml` data set that describes it. This crate recognizes that pair
//! and inventories it. Clinical records are read from a source-bound, read-only
//! SQL snapshot; this crate never connects to or restores a database.

use std::fs;
use std::path::{Path, PathBuf};

pub mod backup;
pub mod inventory;
pub mod manifest;
pub mod payload;
pub mod plan;
pub mod source;

pub use backup::{probe_backup_file, BackupProbe, MtfDescriptor};
pub use inventory::{
    probe_backup_directory, probe_root, VenusxBackupEntry, VenusxInventory, VenusxProbe,
};
pub use manifest::{parse_patient_manifest, VenusxPatientManifest};
pub use source::{load_snapshot, snapshot_paths, VenusxSnapshot, SNAPSHOT_FILE_NAME};

/// A VenusX source path supplied by a caller.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VenusxInput {
    path: PathBuf,
}

impl VenusxInput {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Why a folder was or was not accepted as a VenusX backup directory.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct VenusxCandidateReport {
    pub is_candidate: bool,
    pub reasons: Vec<String>,
}

/// Recognizes a VenusX backup directory without reading the backup payload.
pub fn detect_backup_directory(path: &Path) -> VenusxCandidateReport {
    let mut report = VenusxCandidateReport::default();
    if !path.is_dir() {
        return report;
    }
    let mut has_manifest = false;
    let mut backup_count = 0usize;
    if let Ok(entries) = fs::read_dir(path) {
        for entry in entries.filter_map(Result::ok) {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if name == "bakpatient.xml" {
                has_manifest = true;
            } else if name.ends_with(".bak") {
                backup_count += 1;
            }
        }
    }
    if has_manifest {
        report
            .reasons
            .push("bakPatient.xml backup manifest found".to_string());
    }
    if backup_count > 0 {
        report
            .reasons
            .push(format!("{backup_count} .bak container(s) found"));
    }
    report.is_candidate = has_manifest && backup_count > 0;
    report
}

/// Returns true when the path holds a VenusX backup directory.
pub fn is_backup_directory(path: &Path) -> bool {
    detect_backup_directory(path).is_candidate
}
