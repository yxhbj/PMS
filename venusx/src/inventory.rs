//! VenusX backup inventory.

use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::backup::{probe_backup_file, BackupProbe};
use crate::detect_backup_directory;
use crate::manifest::{parse_patient_manifest, VenusxPatientManifest};

/// One backup container with its probe result.
#[derive(Clone, Debug, Serialize)]
pub struct VenusxBackupEntry {
    pub file_name: String,
    pub size_bytes: u64,
    pub probe: BackupProbe,
    /// Manifest rows that name this container.
    pub manifest_patients: Vec<String>,
}

/// Inventory for one VenusX backup directory.
#[derive(Clone, Debug, Serialize)]
pub struct VenusxInventory {
    pub input_path: String,
    pub case_count: usize,
    pub total_files: u64,
    pub total_bytes: u64,
    pub manifests: Vec<VenusxPatientManifest>,
    pub backups: Vec<VenusxBackupEntry>,
    pub warnings: Vec<String>,
    pub blockers: Vec<String>,
}

/// Result of probing a VenusX path.
#[derive(Clone, Debug, Serialize)]
pub struct VenusxProbe {
    pub input_path: String,
    pub detection: VenusxDetection,
    pub inventory: Option<VenusxInventory>,
}

#[derive(Clone, Debug, Serialize)]
pub struct VenusxDetection {
    pub is_candidate: bool,
    pub reasons: Vec<String>,
}

/// Inventories a VenusX backup directory or a root containing such directories.
pub fn probe_root(path: &Path) -> Result<VenusxProbe, String> {
    let report = detect_backup_directory(path);
    let mut reasons = report.reasons.clone();
    let mut directories = Vec::new();
    if report.is_candidate {
        directories.push(path.to_path_buf());
    } else if path.is_dir() {
        let mut entries = fs::read_dir(path)
            .map_err(|error| format!("Failed to read VenusX root {}: {}", path.display(), error))?
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|child| child.is_dir() && detect_backup_directory(child).is_candidate)
            .collect::<Vec<_>>();
        entries.sort();
        if !entries.is_empty() {
            reasons.push(format!(
                "{} VenusX backup directorie(s) found under the root",
                entries.len()
            ));
        }
        directories = entries;
    }
    let is_candidate = !directories.is_empty();
    let inventory = if is_candidate {
        Some(build_inventory(path, &directories)?)
    } else {
        None
    };
    Ok(VenusxProbe {
        input_path: path.display().to_string(),
        detection: VenusxDetection {
            is_candidate,
            reasons,
        },
        inventory,
    })
}

/// Inventories one backup directory.
pub fn probe_backup_directory(path: &Path) -> Result<VenusxInventory, String> {
    let mut inventory = inventory_directory(path, &[])?;
    inventory.input_path = path.display().to_string();
    Ok(inventory)
}

fn build_inventory(root: &Path, directories: &[PathBuf]) -> Result<VenusxInventory, String> {
    let mut manifests = Vec::new();
    let mut backups = Vec::new();
    let mut warnings = Vec::new();
    let mut total_files = 0u64;
    let mut total_bytes = 0u64;
    for directory in directories {
        let single = inventory_directory(directory, &[])?;
        manifests.extend(single.manifests);
        backups.extend(single.backups);
        warnings.extend(single.warnings);
        total_files += single.total_files;
        total_bytes += single.total_bytes;
    }
    Ok(VenusxInventory {
        input_path: root.display().to_string(),
        case_count: directories.len(),
        total_files,
        total_bytes,
        manifests,
        backups,
        warnings,
        blockers: standard_blockers(),
    })
}

fn inventory_directory(
    directory: &Path,
    _unused: &[VenusxPatientManifest],
) -> Result<VenusxInventory, String> {
    let mut manifests = Vec::new();
    let mut warnings = Vec::new();
    let mut backup_paths = Vec::new();
    let mut total_files = 0u64;
    let mut total_bytes = 0u64;
    for entry in fs::read_dir(directory)
        .map_err(|error| {
            format!(
                "Failed to read VenusX backup directory {}: {}",
                directory.display(),
                error
            )
        })?
        .filter_map(Result::ok)
    {
        let path = entry.path();
        let metadata = match entry.metadata() {
            Ok(metadata) => metadata,
            Err(_) => continue,
        };
        if !metadata.is_file() {
            continue;
        }
        total_files += 1;
        total_bytes += metadata.len();
        let name = path
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if name == "bakpatient.xml" {
            match parse_patient_manifest(&path) {
                Ok(patients) => manifests.extend(patients),
                Err(error) => warnings.push(error),
            }
        } else if name.ends_with(".bak") {
            backup_paths.push(path);
        }
    }
    backup_paths.sort();
    let mut backups = Vec::with_capacity(backup_paths.len());
    for path in backup_paths {
        let probe = probe_backup_file(&path)?;
        let file_name = probe.file_name.clone();
        let manifest_patients = manifests
            .iter()
            .filter(|patient| patient.backup_file.eq_ignore_ascii_case(&file_name))
            .map(|patient| {
                format!(
                    "{} ({})",
                    patient.name,
                    if patient.patient_id.is_empty() {
                        "no id"
                    } else {
                        patient.patient_id.as_str()
                    }
                )
            })
            .collect::<Vec<_>>();
        backups.push(VenusxBackupEntry {
            file_name,
            size_bytes: probe.size_bytes,
            probe,
            manifest_patients,
        });
    }
    if manifests.is_empty() {
        warnings.push("No bakPatient.xml manifest row was decoded".to_string());
    }
    Ok(VenusxInventory {
        input_path: directory.display().to_string(),
        case_count: 1,
        total_files,
        total_bytes,
        manifests,
        backups,
        warnings,
        blockers: standard_blockers(),
    })
}

fn standard_blockers() -> Vec<String> {
    vec![
        "Restore this SQL Server backup in an isolated instance and set the restored source database READ_ONLY".to_string(),
        "Use scripts/export_venusx_sql_snapshot.ps1 with the matching original backup and bakPatient.xml to produce a source-bound venusx_sql_snapshot.json and binary payloads".to_string(),
        "DB10 clinical CT/RTSTRUCT/RTPLAN/PLAN-dose conversion is conditional on source geometry, delivery and accessory checks. Unknown optional machine fields are omitted or empty; official DICOM is comparison-only, not conversion input".to_string(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const MANIFEST: &str = r#"<?xml version="1.0" standalone="yes"?>
<NewDataSet>
  <BakPatient>
    <Bak_ID>1</Bak_ID>
    <Bak_File>2020.01.02.030405.006.bak</Bak_File>
    <PatientID>FIXTURE-001</PatientID>
    <Name>Fixture^Patient</Name>
    <DBVersion>10</DBVersion>
  </BakPatient>
</NewDataSet>"#;

    fn temp_dir(label: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "pms-venusx-inventory-{}-{}",
            label,
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn inventories_the_manifest_and_backup_together() {
        let dir = temp_dir("case");
        fs::write(dir.join("bakPatient.xml"), MANIFEST).unwrap();
        let mut file = fs::File::create(dir.join("2020.01.02.030405.006.bak")).unwrap();
        file.write_all(b"TAPE").unwrap();
        file.write_all(&[0u8; 64]).unwrap();

        let inventory = probe_backup_directory(&dir).unwrap();
        assert_eq!(inventory.case_count, 1);
        assert_eq!(inventory.manifests.len(), 1);
        assert_eq!(inventory.backups.len(), 1);
        assert_eq!(
            inventory.backups[0].manifest_patients,
            vec!["Fixture^Patient (FIXTURE-001)".to_string()]
        );
        assert!(!inventory.blockers.is_empty());

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn probes_a_root_with_a_nested_backup_directory() {
        let root = temp_dir("root");
        let case_dir = root.join("VenusX-1B");
        fs::create_dir_all(&case_dir).unwrap();
        fs::write(case_dir.join("bakPatient.xml"), MANIFEST).unwrap();
        let mut file = fs::File::create(case_dir.join("2020.01.02.030405.006.bak")).unwrap();
        file.write_all(b"TAPE").unwrap();

        let probe = probe_root(&root).unwrap();
        assert!(probe.detection.is_candidate);
        let inventory = probe.inventory.unwrap();
        assert_eq!(inventory.case_count, 1);
        assert_eq!(inventory.manifests[0].patient_id, "FIXTURE-001");

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn rejects_a_folder_without_a_manifest() {
        let dir = temp_dir("empty");
        assert!(!crate::is_backup_directory(&dir));
        let _ = fs::remove_dir_all(dir);
    }
}
