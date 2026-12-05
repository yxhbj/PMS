//! TOMO archive inventory and readiness summaries.
//!
//! Pure, serializable summary types shared by the TOMO probe/inventory
//! boundary. They carry no parsing or CLI dependency; the CLI builds them from
//! parsed TOMO XML, binary payloads, and DICOM files.

use serde::Serialize;

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct TomoPatientSummary {
    pub patient_name: String,
    pub patient_id: String,
    pub birth_date: String,
    pub gender: String,
    pub last_archive_date: String,
    pub last_archive_time: String,
    pub last_archive_user: String,
    pub last_archive_hostname: String,
    pub disease_names: Vec<String>,
    pub structure_set_labels: Vec<String>,
    pub plan_labels: Vec<String>,
    pub image_types: Vec<String>,
    pub roi_name_sample: Vec<String>,
    pub full_image_data_count: usize,
    pub full_delivery_plan_data_count: usize,
    pub full_plan_data_count: usize,
    pub full_structure_set_data_count: usize,
    pub binary_image_file_ref_count: usize,
    pub binary_dose_file_ref_count: usize,
    pub structure_sets: Vec<TomoStructureSetSummary>,
    pub images: Vec<TomoImageSummary>,
    pub plans: Vec<TomoPlanSummary>,
    pub dose_volumes: Vec<TomoImageSummary>,
    pub delivery_plans: Vec<TomoDeliveryPlanSummary>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct TomoStructureSetSummary {
    pub database_uid: String,
    pub label: String,
    pub associated_image_uid: String,
    pub dicom_ref_struct_set_uid: String,
    pub roi_count: usize,
    pub rois: Vec<TomoRoiSummary>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct TomoRoiSummary {
    pub database_uid: String,
    pub structure_number: usize,
    pub interpreted_type: String,
    pub name: String,
    pub color_rgb: Option<[i32; 3]>,
    pub physical_volume_cc: Option<f64>,
    pub curve_file_name: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct TomoImageSummary {
    pub database_uid: String,
    pub image_type: String,
    pub patient_position: String,
    pub frame_of_reference_uid: String,
    pub dicom_series_uid: String,
    pub associated_machine_uid: String,
    pub binary_file_name: String,
    pub dimensions: [usize; 3],
    pub start_cm: [f64; 3],
    pub element_size_cm: [f64; 3],
    pub start_mm: [f64; 3],
    pub element_size_mm: [f64; 3],
    pub compression_type: String,
    pub data_type: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct TomoPlanSummary {
    pub database_uid: String,
    pub planning_image_uid: String,
    pub approved_trial_delivery_plan_uids: Vec<String>,
    pub scheduled_delivery_plan_uids: Vec<String>,
    pub scheduled_procedure_count: usize,
    pub realized_delivery_plan_uids: Vec<String>,
    pub plan_label: String,
    pub creation_date: String,
    pub creation_time: String,
    pub reference_structure_set_uid: String,
    pub approved_plan_trial_uid: String,
    pub plan_delivery_type: String,
    pub plan_mode: String,
    pub plan_state: String,
    pub patient_position: String,
    pub final_dose_calculation_grid: String,
    pub beamlet_ivdt_uid: String,
    pub full_dose_ivdt_uid: String,
    pub full_dose_volume_uid: String,
    pub final_dose_volume_uid: String,
    pub fluence_delivery_plan_uid: String,
    pub independent_delivery_plan_uid: String,
    pub jaw_front_field_cm: Option<f64>,
    pub jaw_back_field_cm: Option<f64>,
    pub prescription_count: usize,
    pub prescriptions: Vec<TomoPrescriptionSummary>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct TomoPrescriptionSummary {
    pub prescription_type: String,
    pub prescribed_dose_gy: Option<f64>,
    pub dose_volume_percentage: Option<f64>,
    pub fraction_dose_gy: Option<f64>,
    pub planned_fraction_count: usize,
    pub dose_reference_uid: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct TomoDeliveryPlanSummary {
    pub database_uid: String,
    pub parent_uid: String,
    pub purpose: String,
    pub scale: Option<f64>,
    pub total_tau: Option<f64>,
    pub state_count: usize,
    pub number_of_projections: Option<usize>,
    pub number_of_leaves: Option<usize>,
    pub lower_leaf_index: Option<i64>,
    pub leaf_events_per_projection: Option<usize>,
    pub binary_file_names: Vec<String>,
    pub gantry_start_angle_deg: Option<f64>,
    pub gantry_velocity_deg_per_projection: Option<f64>,
    pub isocenter_start_cm: Option<[f64; 3]>,
    pub isocenter_velocity_cm_per_projection: Option<[f64; 3]>,
    pub jaw_front_cm: Option<f64>,
    pub jaw_back_cm: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct TomoMachineSummary {
    pub machine_uid: String,
    pub machine_name: String,
    pub machine_model_type: String,
    pub machine_type_description: String,
    pub is_currently_commissioned: bool,
    pub is_complete: bool,
    pub number_of_leaves: Option<usize>,
    pub nominal_leaf_width_at_iso_cm: Option<f64>,
    pub source_axis_distance_cm: Option<f64>,
    pub collimator_axis_distance_cm: Option<f64>,
    pub source_collimator_distance_cm: Option<f64>,
    pub accelerator_model_type: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct TomoRoiCurveFileSummary {
    pub file_name: String,
    pub roi_uid: String,
    pub curve_count_declared: usize,
    pub curve_count_parsed: usize,
    pub total_points: usize,
    pub coordinate_unit: String,
    pub dicom_coordinate_scale_to_mm: f64,
    pub min_z_cm: Option<f64>,
    pub max_z_cm: Option<f64>,
    pub min_z_mm: Option<f64>,
    pub max_z_mm: Option<f64>,
    pub orientations: Vec<String>,
    pub point_parse_error_count: usize,
    pub contours: Vec<TomoRoiContourSummary>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct TomoRoiContourSummary {
    pub curve_index: usize,
    pub orientation: String,
    pub slice_value_cm: Option<f64>,
    pub slice_value_mm: Option<f64>,
    pub slice_plane_index: Option<i64>,
    pub declared_point_count: usize,
    pub parsed_point_count: usize,
    pub first_point_cm: Option<[f64; 3]>,
    pub first_point_mm: Option<[f64; 3]>,
    pub points_mm: Vec<[f64; 3]>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct TomoDosePayloadSummary {
    pub image_uid: String,
    pub binary_file_name: String,
    pub data_type: String,
    pub byte_order: String,
    pub dimensions: [usize; 3],
    pub expected_bytes: Option<usize>,
    pub actual_bytes: Option<u64>,
    pub size_matches: bool,
    pub content_inspected: bool,
    pub decoded_value_count: usize,
    pub finite_value_count: usize,
    pub nonzero_value_count: usize,
    pub min_value: Option<f64>,
    pub max_value: Option<f64>,
    pub skipped_reason: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct TomoDeliveryPayloadSummary {
    pub delivery_plan_uid: String,
    pub purpose: String,
    pub binary_file_name: String,
    pub byte_order: String,
    pub number_of_projections: Option<usize>,
    pub number_of_leaves: Option<usize>,
    pub leaf_events_per_projection: Option<usize>,
    pub expected_bytes: Option<usize>,
    pub actual_bytes: Option<u64>,
    pub size_matches: bool,
    pub content_inspected: bool,
    pub decoded_value_count: usize,
    pub finite_value_count: usize,
    pub nonzero_value_count: usize,
    pub min_value: Option<f64>,
    pub max_value: Option<f64>,
    pub skipped_reason: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct TomoDicomRtSummary {
    pub source_coordinate_unit: String,
    pub dicom_coordinate_scale_to_mm: f64,
    pub rtstruct: TomoRtStructReadiness,
    pub rtplan: TomoRtPlanReadiness,
    pub rtdose: TomoRtDoseReadiness,
    pub blockers: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct TomoRtStructReadiness {
    pub structure_set_count: usize,
    pub roi_count: usize,
    pub roi_curve_file_count: usize,
    pub contour_count: usize,
    pub point_count: usize,
    pub transverse_contour_count: usize,
    pub non_transverse_contour_count: usize,
    pub missing_roi_curve_files: Vec<String>,
    pub curve_files_without_patient_roi: Vec<String>,
    pub can_build_geometry: bool,
    pub blockers: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct TomoRtPlanReadiness {
    pub plan_count: usize,
    pub prescription_count: usize,
    pub delivery_plan_count: usize,
    pub delivery_state_count: usize,
    pub delivery_binary_file_count: usize,
    pub decoded_delivery_payload_count: usize,
    pub delivery_value_count: usize,
    pub delivery_payload_size_mismatch_count: usize,
    pub skipped_delivery_payload_count: usize,
    pub machine_name: String,
    pub machine_model_type: String,
    pub machine_leaf_count: Option<usize>,
    pub approved_plan_trial_uids: Vec<String>,
    pub can_describe_metadata: bool,
    pub blockers: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct TomoRtDoseReadiness {
    pub dose_volume_count: usize,
    pub float_dose_volume_count: usize,
    pub dose_binary_file_count: usize,
    pub decoded_payload_count: usize,
    pub decoded_value_count: usize,
    pub nonzero_value_count: usize,
    pub payload_size_mismatch_count: usize,
    pub skipped_payload_count: usize,
    pub missing_dose_payload_files: Vec<String>,
    pub full_dose_volume_uids: Vec<String>,
    pub final_dose_volume_uids: Vec<String>,
    pub can_locate_payloads: bool,
    pub blockers: Vec<String>,
}
