//! RayStation archive header summaries.
//!
//! Pure summary types parsed from a RayStation backup header. They carry no
//! parsing or CLI dependency; the CLI parses the XML header into them.

use std::path::PathBuf;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RayStationArchiveSummary {
    pub archive_path: PathBuf,
    pub application_version: String,
    pub archive_type: String,
    pub patient: RayStationPatientHeader,
    pub plans: Vec<RayStationPlanHeader>,
    pub machine_summaries: Vec<RayStationMachineHeader>,
    pub imaging_systems: Vec<RayStationImagingSystemHeader>,
    pub template_summaries: Vec<RayStationTemplateHeader>,
    pub payloads: Vec<RayStationPayloadRef>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RayStationPatientHeader {
    pub display_name: String,
    pub patient_id: String,
    pub gender: String,
    pub date_of_birth: String,
    pub body_site: String,
    pub physician: String,
    pub family_name: String,
    pub given_name: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RayStationPlanHeader {
    pub display_name: String,
    pub approval_status: String,
    pub last_modified: String,
    pub is_approved: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RayStationMachineHeader {
    pub display_name: String,
    pub machine_name: String,
    pub machine_type: String,
    pub version_timestamp: String,
    pub beam_qualities: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RayStationImagingSystemHeader {
    pub display_name: String,
    pub imaging_system_name: String,
    pub modality: String,
}

/// A template aggregate declared by a RayStation template header block.
/// Template archives are resource libraries (organ models, response
/// parameters, materials), not patient cases, and carry no patient identity.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RayStationTemplateHeader {
    /// Which template header block declared this aggregate, e.g. `MbsModel`,
    /// `ResponseParameter`, `TemplateMaterial`, `Material`.
    pub family: String,
    pub display_name: String,
    pub is_template: bool,
    pub gender: String,
    pub model_version: String,
    pub type_id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RayStationPayloadRef {
    pub name: String,
    pub domain_model_id: String,
    pub internal_path: String,
    pub dialect: String,
}

impl RayStationArchiveSummary {
    pub fn patient_folder_name(&self) -> String {
        let raw = if self.patient.display_name.trim().is_empty() {
            self.patient.patient_id.trim()
        } else {
            self.patient.display_name.trim()
        };
        sanitize_name(raw)
    }

    pub fn plan_names(&self) -> Vec<String> {
        self.plans
            .iter()
            .map(|plan| plan.display_name.trim())
            .filter(|name| !name.is_empty())
            .map(ToOwned::to_owned)
            .collect()
    }
}

fn sanitize_name(value: &str) -> String {
    let sanitized = value
        .chars()
        .map(|ch| match ch {
            '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            _ if ch.is_whitespace() => '_',
            _ => ch,
        })
        .collect::<String>();
    let trimmed = sanitized.trim_matches('_');
    if trimmed.is_empty() {
        "raystation_patient".to_string()
    } else {
        trimmed.to_string()
    }
}
