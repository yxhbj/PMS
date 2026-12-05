use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct EclipseCourseRecord {
    pub course_ser: i64,
    pub patient_ser: i64,
    pub course_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct EclipsePlanSetupRecord {
    pub plan_setup_ser: i64,
    pub prescription_ser: Option<i64>,
    pub course_ser: i64,
    pub plan_setup_id: Option<String>,
    pub plan_setup_name: Option<String>,
    pub creation_date: Option<String>,
    pub status: Option<String>,
    pub plan_norm_factor: Option<f64>,
    pub treatment_orientation: Option<String>,
    pub prescribed_percentage: Option<f64>,
    pub structure_set_ser: Option<i64>,
    pub equipment_ser: Option<i64>,
    pub intent: Option<String>,
    pub image_ser: Option<i64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct EclipseRtPlanRecord {
    #[serde(rename = "RTPlanSer")]
    pub rt_plan_ser: i64,
    #[serde(rename = "PlanSOPClassSer")]
    pub plan_sop_class_ser: Option<i64>,
    #[serde(rename = "PlanUID")]
    pub plan_uid: Option<String>,
    pub plan_setup_ser: i64,
    #[serde(rename = "RTPlanId")]
    pub rt_plan_id: Option<String>,
    #[serde(rename = "RTPlanName")]
    pub rt_plan_name: Option<String>,
    pub creation_date: Option<String>,
    pub no_fractions: Option<i32>,
    pub dicom_seq_number: Option<i32>,
    pub comment: Option<String>,
    pub prescribed_dose: Option<f64>,
    pub series_ser: Option<i64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct EclipseRadiationRecord {
    pub radiation_ser: i64,
    pub resource_ser: Option<i64>,
    pub plan_setup_ser: i64,
    pub radiation_id: Option<String>,
    pub radiation_name: Option<String>,
    pub radiation_type: Option<String>,
    pub comment: Option<String>,
    pub radiation_number: Option<i32>,
    pub technique_label: Option<String>,
    pub radiation_order: Option<i32>,
    #[serde(rename = "RefImageUID")]
    pub ref_image_uid: Option<String>,
    pub creation_date: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct EclipseExternalFieldCommonRecord {
    pub radiation_ser: i64,
    pub meterset: Option<f64>,
    pub meterset_per_gy: Option<f64>,
    pub setup_field_flag: Option<i32>,
    #[serde(rename = "SSD")]
    pub ssd: Option<f64>,
    pub source_field_entry_distance: Option<f64>,
    pub couch_lat: Option<f64>,
    pub couch_lng: Option<f64>,
    pub couch_vrt: Option<f64>,
    pub patient_support_angle: Option<f64>,
    pub table_top_pitch_angle: Option<f64>,
    pub table_top_roll_angle: Option<f64>,
    pub iso_center_position_x: Option<f64>,
    pub iso_center_position_y: Option<f64>,
    pub iso_center_position_z: Option<f64>,
    pub energy_mode_ser: Option<i64>,
    pub tolerance_ser: Option<i64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct EclipseExternalFieldRecord {
    pub radiation_ser: i64,
    pub gantry_rtn: Option<f64>,
    pub coll_rtn: Option<f64>,
    pub coll_mode: Option<String>,
    pub coll_x1: Option<f64>,
    pub coll_y1: Option<f64>,
    pub coll_x2: Option<f64>,
    pub coll_y2: Option<f64>,
    pub gantry_rtn_direction: Option<String>,
    pub stop_angle: Option<f64>,
    pub dose_rate: Option<f64>,
    pub weight_factor: Option<f64>,
    pub fld_norm_factor: Option<f64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct EclipseFieldMuRecord {
    pub radiation_ser: i64,
    pub plan_setup_ser: i64,
    #[serde(rename = "RTPlanSer")]
    pub rt_plan_ser: i64,
    #[serde(rename = "MU")]
    pub monitor_units: Option<f64>,
    #[serde(rename = "MURounded")]
    pub rounded_monitor_units: Option<f64>,
    pub resource_ser: Option<i64>,
    pub technique_label: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct EclipseControlPointRecord {
    pub control_point_ser: i64,
    pub radiation_ser: i64,
    pub control_point_index: i32,
    pub control_point_type: Option<String>,
    pub meterset_weight: Option<f64>,
    pub nominal_energy: Option<f64>,
    pub coll_x1: Option<f64>,
    pub coll_x2: Option<f64>,
    pub coll_y1: Option<f64>,
    pub coll_y2: Option<f64>,
    pub gantry_rtn: Option<f64>,
    pub coll_rtn: Option<f64>,
    pub off_plane_angle: Option<f64>,
    pub patient_support_angle: Option<f64>,
    pub iso_center_position_x: Option<f64>,
    pub iso_center_position_y: Option<f64>,
    pub iso_center_position_z: Option<f64>,
    #[serde(default)]
    pub leaf_positions_a: Vec<Option<f64>>,
    #[serde(default)]
    pub leaf_positions_b: Vec<Option<f64>>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct EclipseDoseMatrixRecord {
    pub dose_matrix_ser: i64,
    pub series_ser: Option<i64>,
    pub dose_matrix_id: Option<String>,
    pub dose_matrix_name: Option<String>,
    pub patient_ser: i64,
    pub size_x: Option<i32>,
    pub size_y: Option<i32>,
    pub size_z: Option<i32>,
    pub res_x: Option<f64>,
    pub res_y: Option<f64>,
    pub res_z: Option<f64>,
    pub transformation: Option<String>,
    pub dose_matrix_file: Option<String>,
    pub dose_distribution_type: Option<String>,
    pub unit: Option<String>,
    pub scaler: Option<f64>,
    pub location: Option<String>,
    pub creation_date: Option<String>,
    pub offset: Option<f64>,
    pub bits_allocated: Option<i32>,
    #[serde(rename = "DoseUID")]
    pub dose_uid: Option<String>,
    pub dose_comment: Option<String>,
    pub equipment_ser: Option<i64>,
    pub radiation_ser: Option<i64>,
    pub plan_setup_ser: Option<i64>,
    pub field_variation_ser: Option<i64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct EclipseMachineRecord {
    pub resource_ser: i64,
    pub machine_id: Option<String>,
    pub machine_name: Option<String>,
    pub machine_type: Option<String>,
    pub machine_model: Option<String>,
    pub manufacturer_name: Option<String>,
    pub software_version: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct EclipseEnergyModeRecord {
    pub energy_mode_ser: i64,
    pub resource_ser: Option<i64>,
    pub radiation_type: Option<String>,
    pub energy: Option<f64>,
    pub min_dose_rate: Option<f64>,
    pub max_dose_rate: Option<f64>,
    pub display_code: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct EclipseAddOnRecord {
    pub add_on_ser: i64,
    pub resource_ser: Option<i64>,
    pub add_on_id: Option<String>,
    pub add_on_name: Option<String>,
    pub add_on_type: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct EclipseMlcRecord {
    #[serde(rename = "AddOnSer")]
    pub add_on_ser: i64,
    #[serde(rename = "MLCModel")]
    pub mlc_model: Option<String>,
    pub rotation: Option<f64>,
    pub source_distance: Option<f64>,
    pub dose_dynamic_leaf_tolerance: Option<f64>,
    pub arc_dynamic_leaf_tolerance: Option<f64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct EclipseWedgeRecord {
    pub add_on_ser: i64,
    pub wedge_type: String,
    pub wedge_angle: f64,
    pub thin_edge_to_x1_flag: i32,
    pub thin_edge_to_x2_flag: i32,
    pub thin_edge_to_y1_flag: i32,
    pub thin_edge_to_y2_flag: i32,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct EclipseMlcBankRecord {
    #[serde(rename = "MLCBankSer")]
    pub mlc_bank_ser: i64,
    #[serde(rename = "MLCBankId")]
    pub mlc_bank_id: Option<String>,
    pub add_on_ser: i64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct EclipseMlcLeafRecord {
    #[serde(rename = "MLCLeafSer")]
    pub mlc_leaf_ser: i64,
    #[serde(rename = "MLCBankSer")]
    pub mlc_bank_ser: i64,
    pub leaf_number: i32,
    pub offset_y: Option<f64>,
    pub width: Option<f64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct EclipseFieldAddOnRecord {
    pub add_on_ser: i64,
    pub radiation_ser: i64,
    pub dicom_seq_number: Option<i32>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct EclipseToleranceRecord {
    pub tolerance_ser: i64,
    pub tolerance_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct EclipseToleranceLimitRecord {
    pub tolerance_ser: i64,
    pub parameter_type: String,
    pub tolerance_value: f64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct EclipseRadiationRefPointRecord {
    pub radiation_ser: i64,
    #[serde(rename = "RTPlanSer")]
    pub rt_plan_ser: i64,
    pub ref_point_ser: i64,
    pub field_dose: Option<f64>,
    pub dose_specification_flag: Option<i32>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct EclipseRefPointRecord {
    pub ref_point_ser: i64,
    #[serde(rename = "RefPointUID")]
    pub ref_point_uid: Option<String>,
    pub ref_point_id: Option<String>,
    pub patient_volume_id: Option<String>,
    pub ref_point_type: Option<String>,
    pub total_dose_limit: Option<f64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct EclipseRefPointLocationRecord {
    pub image_ser: i64,
    pub ref_point_ser: i64,
    pub location: String,
}
