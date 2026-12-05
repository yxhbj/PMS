use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct EclipsePatientRecord {
    pub patient_ser: i64,
    pub patient_id: String,
    pub patient_id2: Option<String>,
    #[serde(rename = "PatientUID")]
    pub patient_uid: Option<String>,
    pub first_name: Option<String>,
    pub middle_name: Option<String>,
    pub last_name: Option<String>,
    pub date_of_birth: Option<String>,
    pub sex: Option<String>,
    pub patient_id_issuer: Option<String>,
    #[serde(rename = "FileDataSiteID")]
    pub file_data_site_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct EclipseStudyRecord {
    pub study_ser: i64,
    pub patient_ser: i64,
    pub study_id: Option<String>,
    pub study_name: Option<String>,
    pub creation_date: Option<String>,
    pub referring_physician_name: Option<String>,
    #[serde(rename = "StudyUID")]
    pub study_uid: Option<String>,
    pub accession_number: Option<String>,
    pub related_course_ser: Option<i64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct EclipseSeriesRecord {
    pub series_ser: i64,
    pub study_ser: i64,
    pub series_id: Option<String>,
    pub series_name: Option<String>,
    pub series_number: Option<i32>,
    #[serde(rename = "SeriesUID")]
    pub series_uid: Option<String>,
    pub series_type: Option<String>,
    pub creation_date: Option<String>,
    pub body_part_examined: Option<String>,
    pub patient_orientation: Option<String>,
    pub series_modality: Option<String>,
    pub acquisition_type: Option<String>,
    pub position_reference_indicator: Option<String>,
    #[serde(rename = "FrameOfReferenceUID")]
    pub frame_of_reference_uid: Option<String>,
    pub resource_ser: Option<i64>,
    pub related_course_ser: Option<i64>,
    pub related_plan_setup_ser: Option<i64>,
    pub related_radiation_ser: Option<i64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct EclipseCtScannerRecord {
    pub resource_ser: i64,
    pub calibration_file: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct EclipseImageRecord {
    pub image_ser: i64,
    pub series_ser: i64,
    pub patient_ser: i64,
    pub image_id: Option<String>,
    pub image_name: Option<String>,
    pub creation_date: Option<String>,
    pub image_type: Option<String>,
    pub status: Option<String>,
    pub volumetric_pixel_offset: Option<i32>,
    pub image_size_x: Option<i32>,
    pub image_size_y: Option<i32>,
    pub image_size_z: Option<i32>,
    pub image_res_x: Option<f64>,
    pub image_res_y: Option<f64>,
    pub image_res_z: Option<f64>,
    pub inverse_slice_order: Option<i32>,
    pub patient_orientation: Option<String>,
    pub usage_type: Option<String>,
    pub volumetric_pixel_slope: Option<f64>,
    pub pixel_unit: Option<String>,
    pub transformation: Option<String>,
    pub volume_transformation: Option<String>,
    pub user_origin: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct EclipseImageSliceRecord {
    pub image_ser: i64,
    pub slice_ser: i64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct EclipseSliceRecord {
    pub slice_ser: i64,
    pub series_ser: i64,
    #[serde(rename = "SliceUID")]
    pub slice_uid: Option<String>,
    pub creation_date: Option<String>,
    pub slice_number: Option<i32>,
    pub position: Option<f64>,
    pub file_name: Option<String>,
    pub slice_type: Option<String>,
    pub slice_modality: Option<String>,
    pub resource_ser: Option<i64>,
    pub slice_format: Option<String>,
    pub header_size: Option<i32>,
    pub size_x: Option<i32>,
    pub size_y: Option<i32>,
    pub acq_window: Option<i32>,
    pub acq_level: Option<i32>,
    pub resolution_x: Option<f64>,
    pub resolution_y: Option<f64>,
    pub calibrated_flag: Option<i32>,
    pub pixel_offset: Option<i32>,
    pub pixel_slope: Option<f64>,
    pub transformation: Option<String>,
    pub photometric_interpretation: Option<String>,
    pub bits_allocated: Option<i32>,
    pub bits_stored: Option<i32>,
    pub high_bit: Option<i32>,
    pub pixel_representation: Option<i32>,
    pub thickness: Option<f64>,
    pub equipment_ser: Option<i64>,
    pub number_of_frames: Option<i32>,
    pub acquisition_date_time: Option<String>,
    pub character_set: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct EclipseSliceCtRecord {
    pub slice_ser: i64,
    pub rescale_intercept: Option<f64>,
    pub rescale_slope: Option<f64>,
    #[serde(rename = "KVP")]
    pub kvp: Option<f64>,
    pub acquisition_number: Option<i32>,
    pub scan_options: Option<String>,
    pub data_collection_diameter: Option<f64>,
    pub reconstruction_diameter: Option<f64>,
    pub source_detector_dist: Option<f64>,
    pub source_patient_dist: Option<f64>,
    pub gantry_tilt: Option<f64>,
    pub rotation_direction: Option<String>,
    pub exposure_time: Option<i32>,
    pub x_ray_tube_current: Option<i32>,
    pub exposure: Option<i32>,
    pub filter_type: Option<String>,
    pub generator_power: Option<i32>,
    pub focal_spot: Option<f64>,
    pub convolution_kernel: Option<String>,
}
