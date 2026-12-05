//! `bakPatient.xml` parsing.
//!
//! VenusX writes an ADO.NET data set whose schema block is followed by one
//! `BakPatient` row per backed up patient.

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// One `BakPatient` row.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct VenusxPatientManifest {
    pub backup_id: String,
    pub backup_time: String,
    pub backup_file: String,
    pub patient_id: String,
    pub name: String,
    pub first_name: String,
    pub middle_name: String,
    pub sex: String,
    pub age: String,
    pub room: String,
    pub bed: String,
    pub register_date: String,
    pub doctor_name: String,
    pub birth_date: String,
    pub db_version: String,
    pub completed: String,
    pub note: String,
}

impl VenusxPatientManifest {
    /// VenusX leaves `-2147483648` in numeric placeholders that were never set.
    pub fn has_bed(&self) -> bool {
        !self.bed.is_empty() && self.bed != "-2147483648"
    }

    pub fn is_completed(&self) -> bool {
        self.completed.eq_ignore_ascii_case("true")
    }
}

/// Parses the manifest file at `path`.
pub fn parse_patient_manifest(path: &Path) -> Result<Vec<VenusxPatientManifest>, String> {
    let bytes = fs::read(path).map_err(|error| {
        format!(
            "Failed to read VenusX manifest {}: {}",
            path.display(),
            error
        )
    })?;
    let text = decode_manifest_text(&bytes);
    parse_patient_manifest_text(&text)
}

/// The manifest is UTF-8 in practice; fall back to a lossy decode so a BOM or a
/// legacy code page cannot block the inventory.
fn decode_manifest_text(bytes: &[u8]) -> String {
    let body = if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        &bytes[3..]
    } else {
        bytes
    };
    String::from_utf8_lossy(body).to_string()
}

/// Parses manifest text.
pub fn parse_patient_manifest_text(text: &str) -> Result<Vec<VenusxPatientManifest>, String> {
    let document = roxmltree::Document::parse(text)
        .map_err(|error| format!("VenusX manifest is not valid XML: {}", error))?;
    let mut patients = Vec::new();
    for node in document
        .descendants()
        .filter(|node| node.has_tag_name("BakPatient"))
    {
        let field = |name: &str| -> String {
            node.children()
                .find(|child| child.has_tag_name(name))
                .and_then(|child| child.text())
                .map(|value| value.trim().to_string())
                .unwrap_or_default()
        };
        patients.push(VenusxPatientManifest {
            backup_id: field("Bak_ID"),
            backup_time: field("Bak_Time"),
            backup_file: field("Bak_File"),
            patient_id: field("PatientID"),
            name: field("Name"),
            first_name: field("FirstName"),
            middle_name: field("MiddleName"),
            sex: field("Sex"),
            age: field("Age"),
            room: field("Room"),
            bed: field("Bed"),
            register_date: field("RegisterDate"),
            doctor_name: field("DoctorName"),
            birth_date: field("BirthDate"),
            db_version: field("DBVersion"),
            completed: field("Completed"),
            note: field("Note"),
        });
    }
    if patients.is_empty() {
        return Err("VenusX manifest contains no BakPatient rows".to_string());
    }
    Ok(patients)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MANIFEST: &str = r#"<?xml version="1.0" standalone="yes"?>
<NewDataSet>
  <BakPatient>
    <Bak_ID>1</Bak_ID>
    <Bak_Time>2020.01.02.030405.006</Bak_Time>
    <Bak_File>2020.01.02.030405.006.bak</Bak_File>
    <PatientID>FIXTURE-001</PatientID>
    <Name>Fixture^Patient</Name>
    <Sex>Male</Sex>
    <Age>30</Age>
    <Bed>-2147483648</Bed>
    <RegisterDate>2020/1/2 3:04:05</RegisterDate>
    <BirthDate>1990/1/2</BirthDate>
    <DBVersion>10</DBVersion>
    <Completed>False</Completed>
  </BakPatient>
</NewDataSet>"#;

    #[test]
    fn reads_the_patient_row() {
        let patients = parse_patient_manifest_text(MANIFEST).unwrap();
        assert_eq!(patients.len(), 1);
        let patient = &patients[0];
        assert_eq!(patient.patient_id, "FIXTURE-001");
        assert_eq!(patient.name, "Fixture^Patient");
        assert_eq!(patient.backup_file, "2020.01.02.030405.006.bak");
        assert_eq!(patient.db_version, "10");
        assert!(!patient.has_bed());
        assert!(!patient.is_completed());
    }

    #[test]
    fn rejects_a_manifest_without_rows() {
        let error = parse_patient_manifest_text("<NewDataSet></NewDataSet>").unwrap_err();
        assert!(error.contains("no BakPatient rows"));
    }
}
