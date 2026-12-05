//! Monaco archive inventory and readiness summaries.
//!
//! Pure, serializable summary types shared by the Monaco probe/inventory
//! boundary. They carry no parsing or CLI dependency; the CLI builds them from
//! parsed archive and DICOM payloads.

use std::collections::BTreeMap;

use serde::Serialize;

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct MonacoArchiveProbe {
    pub is_candidate: bool,
    pub reasons: Vec<String>,
    pub inventory: Option<MonacoArchiveInventory>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct MonacoArchiveInventory {
    pub case_count: usize,
    pub total_files: usize,
    pub total_bytes: u64,
    pub patient_files: usize,
    pub patient_bytes: u64,
    pub shared_resource_files: usize,
    pub shared_resource_bytes: u64,
    pub shared_resource_roots: Vec<String>,
    pub extension_counts: BTreeMap<String, usize>,
    pub patient_extension_counts: BTreeMap<String, usize>,
    pub shared_resource_extension_counts: BTreeMap<String, usize>,
    pub cases: Vec<MonacoCaseInventory>,
    pub parse_warnings: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct MonacoCaseInventory {
    pub folder_name: String,
    pub patient: Option<MonacoPatientSummary>,
    pub mapping: Option<MonacoDicomMappingSummary>,
    pub ct_sets: Vec<MonacoCtSetSummary>,
    pub plans: Vec<MonacoPlanSummary>,
    pub dicom_rt: MonacoDicomRtSummary,
    pub file_count: usize,
    pub total_bytes: u64,
    pub extension_counts: BTreeMap<String, usize>,
    pub parse_warnings: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct MonacoPatientSummary {
    pub patient_name: String,
    pub patient_id: String,
    pub birth_date: String,
    pub sex: String,
    pub archive_date_time: String,
    pub source_patient_key: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct MonacoDicomMappingSummary {
    pub plan_count: usize,
    pub plans: Vec<MonacoMappedPlanSummary>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct MonacoMappedPlanSummary {
    pub id: String,
    pub dicom_uid: String,
    pub cfs: Option<bool>,
    pub to_adapted_plan_integrator: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct MonacoCtSetSummary {
    pub folder_name: String,
    pub description: String,
    pub patient_position: String,
    pub image_center_patient_mm: Option<[f64; 2]>,
    pub wc_has_explicit_dicom_geometry: bool,
    pub ct_file_count: usize,
    pub wc_file_count: usize,
    pub dcm_file_count: usize,
    pub slice_count_declared: Option<usize>,
    pub image_uid_sample: Vec<String>,
    pub frame_or_study_uid_sample: Vec<String>,
    pub structure_count_declared: Option<usize>,
    pub structure_count_parsed: usize,
    pub structures: Vec<MonacoStructureSummary>,
    pub wc_slice_count: usize,
    pub contour_count: usize,
    pub contour_point_count: usize,
    pub contour_structure_numbers: Vec<i64>,
    pub contour_z_min_mm: Option<f64>,
    pub contour_z_max_mm: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct MonacoStructureSummary {
    pub number: i64,
    pub name: String,
    pub interpreted_type: String,
    pub color_rgb: Option<[i32; 3]>,
    pub volume_hint: Option<f64>,
    pub contour_count: usize,
    pub point_count: usize,
    pub slice_count: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct MonacoPlanSummary {
    pub folder_name: String,
    pub plan_label: String,
    pub patient_id: String,
    pub ct_set_label: String,
    pub anatomy: String,
    pub plan_saved_date: String,
    pub plan_saved_time: String,
    pub mapped_dicom_uid: String,
    pub hyp_file: Option<String>,
    pub hyp_bytes: Option<u64>,
    pub hyp_voi_count: usize,
    pub hyp_cost_function_count: usize,
    pub hyp_structure_names: Vec<String>,
    pub hyp_fraction_count: Option<usize>,
    pub hyp_prescription_dose_gy: Option<f64>,
    pub dose_file_count: usize,
    pub dose_bytes: u64,
    pub tel_file_count: usize,
    pub tel_bytes: u64,
    pub xlog_file_count: usize,
    pub xlog_bytes: u64,
    pub xml_file_count: usize,
    pub dose_norm_ref_value: Option<f64>,
    pub dose_norm_ref_percent: Option<f64>,
    pub dvh_x_absolute: Option<f64>,
    pub dvh_y_absolute: Option<f64>,
    pub segment_count_hint: Option<usize>,
    pub total_mu_hint: Option<f64>,
    pub dose_calculation_completed: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct MonacoDicomRtSummary {
    pub rtstruct: MonacoRtStructReadiness,
    pub rtplan: MonacoRtPlanReadiness,
    pub rtdose: MonacoRtDoseReadiness,
    pub blockers: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct MonacoRtStructReadiness {
    pub can_build_geometry: bool,
    pub ct_set_count: usize,
    pub dcm_slice_count: usize,
    pub wc_slice_count: usize,
    pub structure_count: usize,
    pub contour_count: usize,
    pub point_count: usize,
    pub blockers: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct MonacoRtPlanReadiness {
    pub can_describe_metadata: bool,
    pub plan_count: usize,
    pub mapped_dicom_plan_count: usize,
    pub hyp_file_count: usize,
    pub cost_function_count: usize,
    pub tel_file_count: usize,
    pub segment_count_hint: Option<usize>,
    pub total_mu_hint: Option<f64>,
    pub blockers: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct MonacoRtDoseReadiness {
    pub can_locate_payloads: bool,
    pub dose_file_count: usize,
    pub dose_bytes: u64,
    pub tel_dose_file_count: usize,
    pub tel_dose_bytes: u64,
    pub physics_data_present: bool,
    pub blockers: Vec<String>,
}
