//! Neutral patient identity and metadata source-model types.
//!
//! Shared by every TPS reader (Pinnacle, RayStation, Monaco, TOMO, Eclipse)
//! so that patient selection and DICOM header derivation stay independent of
//! the CLI and the DICOM writer.

use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PatientIdentity {
    pub source_folder_name: String,
    pub record_number: String,
    pub source_patient_id: String,
}

impl PatientIdentity {
    pub fn new(
        source_folder_name: String,
        record_number: String,
        source_patient_id: String,
    ) -> Self {
        Self {
            source_folder_name,
            record_number,
            source_patient_id,
        }
    }

    pub fn canonical_patient_id(&self) -> String {
        if self.source_patient_id.is_empty() {
            self.record_number.clone()
        } else {
            self.source_patient_id.clone()
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PatientMeta {
    pub mrn: String,
    pub patientid: String,
    pub foldername: String,
    pub medical_record_number: String,
    pub patient_id: String,
    pub full_name: Option<String>,
    pub last_name: Option<String>,
    pub first_name: Option<String>,
    pub middle_name: Option<String>,
    pub gender: Option<String>,
    pub date_of_birth: Option<String>,
    pub referring_physician: Option<String>,
    pub radiation_oncologist: Option<String>,
    pub comment: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PatientEntry {
    pub path: PathBuf,
    pub archive_path: String,
    pub foldername: String,
    pub mrn: String,
    pub patientid: String,
}

impl PatientEntry {
    pub fn new(path: PathBuf, archive_path: String, identity: PatientIdentity) -> Self {
        Self {
            path,
            archive_path,
            foldername: identity.source_folder_name,
            mrn: identity.record_number,
            patientid: identity.source_patient_id,
        }
    }

    pub fn from_archive_parts(
        extract_root: &Path,
        archive_path: &str,
        foldername: String,
        mrn: String,
        patientid: String,
    ) -> Self {
        let mut path = extract_root.to_path_buf();
        for part in archive_path.split('/') {
            if !part.is_empty() {
                path.push(part);
            }
        }

        Self::new(
            path,
            archive_path.to_string(),
            PatientIdentity::new(foldername, mrn, patientid),
        )
    }

    pub fn identity(&self) -> PatientIdentity {
        PatientIdentity::new(
            self.foldername.clone(),
            self.mrn.clone(),
            self.patientid.clone(),
        )
    }

    pub fn record_number(&self) -> &str {
        &self.mrn
    }

    pub fn source_patient_id(&self) -> &str {
        &self.patientid
    }

    pub fn canonical_patient_id(&self) -> String {
        self.identity().canonical_patient_id()
    }

    pub fn source_folder_name(&self) -> &str {
        &self.foldername
    }

    pub fn to_patient_meta(&self) -> PatientMeta {
        let identity = self.identity();
        let patient_label = self.patient_name_label();
        let name_parts = patient_label
            .split('_')
            .filter(|part| !part.is_empty())
            .map(ToOwned::to_owned)
            .collect::<Vec<_>>();
        let full_name = if name_parts.is_empty() {
            None
        } else {
            Some(format!("{}^", name_parts.join("^")))
        };
        let last_name = name_parts.first().cloned();
        let first_name = if name_parts.len() > 1 {
            Some(name_parts[1..].join("_"))
        } else {
            None
        };

        PatientMeta {
            mrn: identity.record_number.clone(),
            patientid: identity.source_patient_id.clone(),
            foldername: identity.source_folder_name.clone(),
            medical_record_number: identity.record_number.clone(),
            patient_id: identity.canonical_patient_id(),
            full_name,
            last_name,
            first_name,
            middle_name: None,
            gender: None,
            date_of_birth: None,
            referring_physician: None,
            radiation_oncologist: None,
            comment: None,
        }
    }

    fn patient_name_label(&self) -> String {
        let identity = self.identity();
        if identity.source_folder_name.is_empty() {
            return String::new();
        }

        let suffix = format!("-{}-{}", identity.record_number, identity.source_patient_id);
        if let Some(prefix) = identity.source_folder_name.strip_suffix(&suffix) {
            return prefix.to_string();
        }

        identity.source_folder_name
    }
}

impl PatientMeta {
    pub fn from_identity(identity: PatientIdentity) -> Self {
        Self {
            mrn: identity.record_number.clone(),
            patientid: identity.source_patient_id.clone(),
            foldername: identity.source_folder_name.clone(),
            medical_record_number: identity.record_number.clone(),
            patient_id: identity.canonical_patient_id(),
            full_name: None,
            last_name: None,
            first_name: None,
            middle_name: None,
            gender: None,
            date_of_birth: None,
            referring_physician: None,
            radiation_oncologist: None,
            comment: None,
        }
    }

    pub fn identity(&self) -> PatientIdentity {
        PatientIdentity::new(
            self.foldername.clone(),
            self.record_number().to_string(),
            self.patientid.clone(),
        )
    }

    pub fn record_number(&self) -> &str {
        if self.medical_record_number.is_empty() {
            &self.mrn
        } else {
            &self.medical_record_number
        }
    }

    pub fn source_patient_id(&self) -> &str {
        &self.patientid
    }

    pub fn canonical_patient_id(&self) -> &str {
        if self.patient_id.is_empty() {
            self.source_patient_id()
        } else {
            &self.patient_id
        }
    }

    pub fn dicom_person_name(&self) -> String {
        let last_name = self.last_name.as_deref().unwrap_or("");
        let first_name = self.first_name.as_deref().unwrap_or("");
        let middle_name = self.middle_name.as_deref().unwrap_or("");

        if !last_name.is_empty() || !first_name.is_empty() || !middle_name.is_empty() {
            return format!("{}^{}^{}^", last_name, first_name, middle_name);
        }

        self.full_name.clone().unwrap_or_default()
    }

    pub fn normalized_birth_date(&self) -> String {
        self.date_of_birth
            .clone()
            .unwrap_or_default()
            .replace(['-', '/'], "")
    }

    pub fn dicom_sex(&self) -> String {
        self.gender
            .clone()
            .unwrap_or_default()
            .chars()
            .take(1)
            .collect()
    }

    pub fn referring_physician_name(&self) -> String {
        self.referring_physician.clone().unwrap_or_default()
    }

    pub fn physicians_of_record(&self) -> String {
        self.radiation_oncologist.clone().unwrap_or_default()
    }

    pub fn study_description(&self) -> String {
        self.comment.clone().unwrap_or_default()
    }

    pub fn to_json(&self) -> Result<String, String> {
        serde_json::to_string(&serde_json::json!({
            "mrn": self.mrn,
            "patientid": self.patientid,
            "foldername": self.foldername,
            "medical_record_number": self.medical_record_number,
            "patient_id": self.patient_id,
            "full_name": self.full_name,
            "last_name": self.last_name,
            "first_name": self.first_name,
            "middle_name": self.middle_name,
            "gender": self.gender,
            "date_of_birth": self.date_of_birth,
            "referring_physician": self.referring_physician,
            "radiation_oncologist": self.radiation_oncologist,
            "comment": self.comment,
        }))
        .map_err(|error| format!("Failed to encode patient metadata: {}", error))
    }
}
