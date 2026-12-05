use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

use pms_eclipse::EclipseSnapshotRecords;

pub const SNAPSHOT_FILE_NAME: &str = "eclipse_sql_snapshot.json";
#[allow(unused_imports)]
pub use pms_eclipse::{
    resolve_file_data_path, EclipsePatientInventory, EclipseSnapshotCounts, EclipseSnapshotSource,
    SNAPSHOT_SCHEMA, SNAPSHOT_SCHEMA_VERSION,
};
pub type EclipseSqlSnapshot = pms_eclipse::EclipseSnapshotDocument<EclipseSnapshotRecords>;

pub fn resolve_existing_file_data_path(root: &Path, file_name: &str) -> Result<PathBuf, String> {
    let path = resolve_file_data_path(root, file_name)?;
    match fs::metadata(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(format!(
                "{}Referenced source payload does not exist: {}",
                crate::conversion_outcome::SOURCE_MISSING,
                path.display()
            ));
        }
        Err(error) => {
            return Err(format!(
                "Cannot inspect source payload {}: {}",
                path.display(),
                error
            ))
        }
        Ok(_) => {}
    }
    pms_eclipse::resolve_existing_file_data_path(root, file_name)
}

#[derive(Clone, Debug, Serialize)]
pub struct EclipseArchiveInventory {
    pub case_count: usize,
    #[serde(flatten)]
    pub counts: EclipseSnapshotCounts,
    pub cases: Vec<EclipsePatientInventory>,
}

#[derive(Clone, Debug, Serialize)]
pub struct EclipseArchiveProbe {
    pub is_candidate: bool,
    pub source_ready: bool,
    pub ct_export_ready: bool,
    pub reasons: Vec<String>,
    pub snapshot_path: Option<String>,
    pub file_data_root: Option<String>,
    pub inventory: Option<EclipseArchiveInventory>,
}

#[derive(Clone, Debug)]
pub struct EclipseSource {
    pub snapshot_path: PathBuf,
    pub file_data_root: PathBuf,
    pub snapshot: EclipseSqlSnapshot,
}

pub fn probe_archive(input_path: &Path) -> Result<EclipseArchiveProbe, String> {
    let metadata = fs::metadata(input_path).map_err(|error| {
        format!(
            "Failed to inspect Eclipse source candidate {}: {}",
            input_path.display(),
            error
        )
    })?;
    let snapshot_path = if metadata.is_file()
        && input_path
            .file_name()
            .and_then(|value| value.to_str())
            .is_some_and(|value| value.eq_ignore_ascii_case(SNAPSHOT_FILE_NAME))
    {
        Some(input_path.to_path_buf())
    } else if metadata.is_dir() {
        let candidate = input_path.join(SNAPSHOT_FILE_NAME);
        candidate.is_file().then_some(candidate)
    } else {
        None
    };
    let looks_like_file_data = metadata.is_dir()
        && (input_path.join("Patients").is_dir()
            || input_path
                .file_name()
                .and_then(|value| value.to_str())
                .is_some_and(|value| value.eq_ignore_ascii_case("FileData")));

    let Some(snapshot_path) = snapshot_path else {
        return Ok(EclipseArchiveProbe {
            is_candidate: looks_like_file_data,
            source_ready: false,
            ct_export_ready: false,
            reasons: if looks_like_file_data {
                vec![format!(
                    "Eclipse FileData layout was found, but {} is missing",
                    SNAPSHOT_FILE_NAME
                )]
            } else {
                Vec::new()
            },
            snapshot_path: None,
            file_data_root: looks_like_file_data.then(|| input_path.display().to_string()),
            inventory: None,
        });
    };

    let source = load_source_from_snapshot(snapshot_path)?;
    let snapshot_path = source.snapshot_path;
    let file_data_root = source.file_data_root;
    let snapshot = source.snapshot;
    let file_data_available = file_data_root.is_dir();
    let ct_export_ready = file_data_available
        && snapshot.counts.ct_slice_count > 0
        && snapshot.records.patient_records.len() == snapshot.counts.patient_count
        && !snapshot.records.studies.is_empty()
        && !snapshot.records.series.is_empty()
        && !snapshot.records.images.is_empty()
        && !snapshot.records.image_slices.is_empty()
        && !snapshot.records.slices.is_empty()
        && !snapshot.records.slice_ct.is_empty();
    let mut reasons = vec![format!(
        "{} schema v{} identifies Eclipse {} database {}",
        SNAPSHOT_FILE_NAME,
        snapshot.schema_version,
        snapshot.source.eclipse_version,
        snapshot.source.database_name
    )];
    if file_data_available {
        reasons.push("Referenced Eclipse FileData root is readable".to_string());
    } else {
        reasons.push(format!(
            "Referenced Eclipse FileData root is missing or unreadable: {}",
            file_data_root.display()
        ));
    }
    if file_data_available && !ct_export_ready {
        reasons.push(
            "Snapshot does not contain the typed image/slice records required for CT export"
                .to_string(),
        );
    }

    Ok(EclipseArchiveProbe {
        is_candidate: true,
        source_ready: file_data_available && snapshot.counts.patient_count > 0,
        ct_export_ready,
        reasons,
        snapshot_path: Some(snapshot_path.display().to_string()),
        file_data_root: Some(file_data_root.display().to_string()),
        inventory: Some(EclipseArchiveInventory {
            case_count: snapshot.patients.len(),
            counts: snapshot.counts,
            cases: snapshot.patients,
        }),
    })
}

pub fn load_source(input_path: &Path) -> Result<EclipseSource, String> {
    let snapshot_path = locate_snapshot_path(input_path)?.ok_or_else(|| {
        format!(
            "Eclipse source {} does not contain {}",
            input_path.display(),
            SNAPSHOT_FILE_NAME
        )
    })?;
    load_source_from_snapshot(snapshot_path)
}

fn locate_snapshot_path(input_path: &Path) -> Result<Option<PathBuf>, String> {
    let metadata = fs::metadata(input_path).map_err(|error| {
        format!(
            "Failed to inspect Eclipse source candidate {}: {}",
            input_path.display(),
            error
        )
    })?;
    if metadata.is_file()
        && input_path
            .file_name()
            .and_then(|value| value.to_str())
            .is_some_and(|value| value.eq_ignore_ascii_case(SNAPSHOT_FILE_NAME))
    {
        return Ok(Some(input_path.to_path_buf()));
    }
    if metadata.is_dir() {
        let candidate = input_path.join(SNAPSHOT_FILE_NAME);
        return Ok(candidate.is_file().then_some(candidate));
    }
    Ok(None)
}

fn load_source_from_snapshot(snapshot_path: PathBuf) -> Result<EclipseSource, String> {
    let snapshot: EclipseSqlSnapshot = pms_eclipse::read_snapshot_document(&snapshot_path)?;
    pms_eclipse::validate_snapshot_metadata(&snapshot)?;
    pms_eclipse::validate_snapshot_record_counts(&snapshot)?;
    pms_eclipse::validate_snapshot_records(&snapshot)?;
    let file_data_root = pms_eclipse::resolve_snapshot_file_data_root(
        &snapshot_path,
        &snapshot.source.file_data_root,
    )?;
    Ok(EclipseSource {
        snapshot_path,
        file_data_root,
        snapshot,
    })
}

/// Loads an Eclipse source from `input_path` (a snapshot file or a directory
/// containing one), overriding the snapshot's declared FileData root with the
/// caller-provided `file_data_root`.
pub fn load_source_with_root(
    input_path: &Path,
    file_data_root: &Path,
) -> Result<EclipseSource, String> {
    let snapshot_path = locate_snapshot_path(input_path)?.ok_or_else(|| {
        format!(
            "Eclipse source {} does not contain {}",
            input_path.display(),
            SNAPSHOT_FILE_NAME
        )
    })?;
    let snapshot: EclipseSqlSnapshot = pms_eclipse::read_snapshot_document(&snapshot_path)?;
    pms_eclipse::validate_snapshot_metadata(&snapshot)?;
    pms_eclipse::validate_snapshot_record_counts(&snapshot)?;
    pms_eclipse::validate_snapshot_records(&snapshot)?;
    Ok(EclipseSource {
        snapshot_path,
        file_data_root: file_data_root.to_path_buf(),
        snapshot,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_root(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!("pms-eclipse-{}-{}", label, std::process::id()))
    }

    fn write_snapshot(root: &Path, file_data_root: &str) {
        let snapshot = serde_json::json!({
            "schema": SNAPSHOT_SCHEMA,
            "schema_version": SNAPSHOT_SCHEMA_VERSION,
            "source": {
                "database_name": "variansystem",
                "connected_database": "fixture_variansystem",
                "eclipse_version": "13.6",
                "eclipse_version_provenance": "synthetic fixture",
                "database_version": 782,
                "database_version_provenance": "synthetic fixture",
                "file_data_root": file_data_root
            },
            "counts": {
                "patient_count": 1,
                "course_count": 0,
                "plan_count": 0,
                "beam_count": 0,
                "control_point_count": 0,
                "image_count": 0,
                "slice_count": 0,
                "ct_slice_count": 0,
                "structure_set_count": 0,
                "structure_count": 0,
                "dose_matrix_count": 0
            },
            "patients": [{
                "patient_ser": 42,
                "patient_id": "ECL-001",
                "patient_name": "Eclipse^Fixture",
                "course_count": 0,
                "plan_count": 0,
                "image_count": 0,
                "ct_slice_count": 0,
                "structure_set_count": 0,
                "structure_count": 0,
                "dose_matrix_count": 0
            }],
            "records": {
                "patients": [{
                    "PatientSer": 42,
                    "PatientId": "ECL-001",
                    "PatientId2": null,
                    "PatientUID": null,
                    "FirstName": "Fixture",
                    "MiddleName": null,
                    "LastName": "Eclipse",
                    "DateOfBirth": null,
                    "Sex": "Other",
                    "PatientIdIssuer": null,
                    "FileDataSiteID": null
                }]
            }
        });
        fs::write(
            root.join(SNAPSHOT_FILE_NAME),
            serde_json::to_vec_pretty(&snapshot).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn probe_requires_snapshot_and_file_data() {
        let root = fixture_root("source-contract");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("FileData").join("Patients")).unwrap();
        write_snapshot(&root, "FileData");

        let ready = probe_archive(&root).unwrap();
        assert!(ready.is_candidate);
        assert!(ready.source_ready);
        assert!(!ready.ct_export_ready);
        assert_eq!(ready.inventory.unwrap().counts.patient_count, 1);

        fs::remove_dir_all(root.join("FileData")).unwrap();
        let missing = probe_archive(&root).unwrap();
        assert!(missing.is_candidate);
        assert!(!missing.source_ready);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn file_data_directory_without_snapshot_is_only_a_candidate() {
        let root = fixture_root("filedata-only");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("Patients")).unwrap();

        let probe = probe_archive(&root).unwrap();
        assert!(probe.is_candidate);
        assert!(!probe.source_ready);
        assert!(probe.inventory.is_none());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn empty_source_patient_is_no_data_even_with_all_modalities_requested() {
        let root = fixture_root("no-data-outcome");
        fs::create_dir_all(root.join("FileData")).unwrap();
        write_snapshot(&root, "FileData");
        let lines = std::sync::Mutex::new(Vec::new());
        let options = crate::ExportOptions {
            modalities: vec![
                "CT".into(),
                "RTSTRUCT".into(),
                "RTPLAN".into(),
                "RTDOSE".into(),
            ],
            ..Default::default()
        };
        let status = crate::eclipse_export::export_eclipse_archive(
            &root,
            &root.join("output"),
            &options,
            &|line| lines.lock().unwrap().push(line.to_string()),
        )
        .unwrap();
        assert_eq!(status, 0);
        let lines = lines.lock().unwrap();
        let result = lines
            .iter()
            .find_map(|line| line.strip_prefix("[conversion-result] "))
            .unwrap();
        let result: serde_json::Value = serde_json::from_str(result).unwrap();
        assert_eq!(result["status"], "no_data");
        assert_eq!(result["outputCount"], 0);
        assert!(result["objectIssues"]
            .as_array()
            .unwrap()
            .iter()
            .all(|issue| issue["category"] == "source_missing"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn missing_file_is_source_absence_but_path_escape_is_an_error() {
        let root = fixture_root("missing-file-outcome");
        fs::create_dir_all(&root).unwrap();
        assert!(resolve_existing_file_data_path(&root, "absent.dat")
            .unwrap_err()
            .starts_with(crate::conversion_outcome::SOURCE_MISSING));
        assert!(!resolve_existing_file_data_path(&root, r"..\outside.dat")
            .unwrap_err()
            .starts_with(crate::conversion_outcome::SOURCE_MISSING));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn resolves_tokenized_file_data_paths_without_allowing_escape() {
        let root = Path::new(r"D:\Varian\Data\FileData");
        assert_eq!(
            resolve_file_data_path(root, r"%%IMAGEDIR1\Patients\P0001\SliceCT\slice-1").unwrap(),
            root.join("Patients")
                .join("P0001")
                .join("SliceCT")
                .join("slice-1")
        );
        assert!(resolve_file_data_path(root, r"%%IMAGEDIR1\..\System\secret").is_err());
    }

    #[test]
    fn resolves_existing_payload_only_within_canonical_file_data_root() {
        let root = fixture_root("canonical-payload");
        let _ = fs::remove_dir_all(&root);
        let file_data = root.join("FileData");
        let payload = file_data.join("Patients").join("P1").join("slice");
        fs::create_dir_all(payload.parent().unwrap()).unwrap();
        fs::write(&payload, b"fixture").unwrap();
        assert_eq!(
            resolve_existing_file_data_path(&file_data, r"%%IMAGEDIR1\Patients\P1\slice").unwrap(),
            fs::canonicalize(&payload).unwrap()
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn rejects_same_count_patient_identity_tampering() {
        let root = fixture_root("identity-tamper");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("FileData").join("Patients")).unwrap();
        write_snapshot(&root, "FileData");
        let path = root.join(SNAPSHOT_FILE_NAME);
        let mut snapshot: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        snapshot["patients"][0]["patient_id"] = serde_json::json!("ECL-TAMPERED");
        fs::write(&path, serde_json::to_vec_pretty(&snapshot).unwrap()).unwrap();

        assert!(probe_archive(&root).unwrap_err().contains("inventory ID"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn rejects_tampered_per_patient_inventory_counts() {
        let root = fixture_root("patient-count-tamper");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("FileData").join("Patients")).unwrap();
        write_snapshot(&root, "FileData");
        let path = root.join(SNAPSHOT_FILE_NAME);
        let mut snapshot: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        snapshot["patients"][0]["ct_slice_count"] = serde_json::json!(1);
        fs::write(&path, serde_json::to_vec_pretty(&snapshot).unwrap()).unwrap();
        assert!(probe_archive(&root)
            .unwrap_err()
            .contains("inventory counts"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn rejects_tampered_field_mu_count() {
        let root = fixture_root("field-mu-count-tamper");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("FileData").join("Patients")).unwrap();
        write_snapshot(&root, "FileData");
        let path = root.join(SNAPSHOT_FILE_NAME);
        let mut snapshot: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        snapshot["counts"]["field_mu_count"] = serde_json::json!(1);
        fs::write(&path, serde_json::to_vec_pretty(&snapshot).unwrap()).unwrap();

        assert!(probe_archive(&root).unwrap_err().contains("field_mu_count"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn rejects_unsupported_eclipse_release_contract() {
        let root = fixture_root("version-contract");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("FileData").join("Patients")).unwrap();
        write_snapshot(&root, "FileData");
        let path = root.join(SNAPSHOT_FILE_NAME);
        let mut snapshot: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        snapshot["source"]["eclipse_version"] = serde_json::json!("13.7.0");
        fs::write(&path, serde_json::to_vec_pretty(&snapshot).unwrap()).unwrap();
        assert!(probe_archive(&root)
            .unwrap_err()
            .contains("Unsupported Eclipse release"));

        snapshot["source"]["eclipse_version"] = serde_json::json!("15.6");
        fs::write(&path, serde_json::to_vec_pretty(&snapshot).unwrap()).unwrap();
        assert!(probe_archive(&root)
            .unwrap_err()
            .contains("Unsupported Eclipse release"));

        snapshot["source"]["eclipse_version"] = serde_json::json!("13.6.46");
        snapshot["source"]["database_version"] = serde_json::json!(999);
        fs::write(&path, serde_json::to_vec_pretty(&snapshot).unwrap()).unwrap();
        assert!(probe_archive(&root)
            .unwrap_err()
            .contains("database version"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn accepts_eclipse_16_1_variant_database_name() {
        let root = fixture_root("eclipse-16-contract");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("FileData").join("Patients")).unwrap();
        write_snapshot(&root, "FileData");
        let path = root.join(SNAPSHOT_FILE_NAME);
        let mut snapshot: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        snapshot["source"]["database_name"] = serde_json::json!("VARIAN");
        snapshot["source"]["eclipse_version"] = serde_json::json!("16.1.5.49");
        snapshot["source"]["eclipse_version_provenance"] =
            serde_json::json!("Varian ProgramData VersionInfo.txt");
        fs::write(&path, serde_json::to_vec_pretty(&snapshot).unwrap()).unwrap();
        assert!(probe_archive(&root).is_ok());

        snapshot["source"]["database_name"] = serde_json::json!("otherdb");
        fs::write(&path, serde_json::to_vec_pretty(&snapshot).unwrap()).unwrap();
        assert!(probe_archive(&root).unwrap_err().contains("database_name"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn probes_checked_in_non_phi_snapshot_fixture() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("test")
            .join("fixtures")
            .join("eclipse");
        let probe = probe_archive(&root).unwrap();
        assert!(probe.is_candidate);
        assert!(probe.source_ready);
        assert!(!probe.ct_export_ready);
        let inventory = probe.inventory.unwrap();
        assert_eq!(inventory.case_count, 1);
        assert_eq!(inventory.cases[0].patient_id, "ECL-FIXTURE-001");
    }
}
