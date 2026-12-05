use std::path::{Path, PathBuf};

use pms_core::patient::PatientMeta;
use serde::Serialize;
use serde_json::Value as JsonValue;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ExportManifestPlan {
    pub plan_id: String,
    pub primary_image_set_id: String,
    pub trial_names: Vec<String>,
    pub trials: Vec<JsonValue>,
    pub patient_plan: JsonValue,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ExportManifestImage {
    pub image_set_id: String,
    pub patient_image: JsonValue,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ExportManifest {
    pub image_set_ids: Vec<String>,
    pub transform_image_set_ids: Vec<String>,
    pub images: Vec<ExportManifestImage>,
    pub plans: Vec<ExportManifestPlan>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportCaseImage {
    pub image_set_id: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExportImageSliceRef {
    pub sop_class_uid: String,
    pub instance_uid: String,
    pub table_position: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExportImageLookupEntry {
    pub z_mm: f64,
    pub instance_uid: String,
    pub table_position: f64,
    pub image_position_patient: Vec<f64>,
    pub source_index: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExportImageInput {
    pub image_set_id: String,
    pub modality: String,
    pub study_id: String,
    pub study_instance_uid: String,
    pub frame_of_reference_uid: String,
    pub referenced_series_instance_uid: String,
    pub patient_position: String,
    pub internal_frame_signs: Option<[f64; 3]>,
    pub dicom_signs: Option<[f64; 3]>,
    pub slice_refs: Vec<ExportImageSliceRef>,
    pub dicom_slice_lookup: Vec<ExportImageLookupEntry>,
    pub internal_slice_lookup: Vec<ExportImageLookupEntry>,
}

impl ExportImageInput {
    pub fn first_slice_ref(&self) -> Option<&ExportImageSliceRef> {
        self.slice_refs.first()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportCasePlan {
    pub plan_id: String,
    pub primary_image_set_id: String,
    pub trial_names: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExportPlanInput {
    pub plan_id: String,
    pub plan_name: String,
    pub primary_image_set_id: String,
    pub manufacturer_model_name: String,
    pub software_versions: Vec<String>,
    pub patient_position: Option<String>,
    pub patient_setup_position: String,
    pub patient_setup_orientation: String,
    pub patient_setup_table_motion: String,
    pub trial_names: Vec<String>,
    pub machine: ExportMachineInput,
    pub trials: Vec<ExportTrialInput>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExportMachineLeafPair {
    pub center_position: f64,
    pub width: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExportMachinePhotonEnergy {
    pub name: String,
    pub dose_per_mu_at_calibration: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExportMachineInput {
    pub name: String,
    pub version_timestamp: String,
    pub machine_type: String,
    pub source_axis_distance_mm: Option<f64>,
    pub default_dose_rate: Option<f64>,
    pub leaf_pairs: Vec<ExportMachineLeafPair>,
    pub photon_energies: Vec<ExportMachinePhotonEnergy>,
    /// Collimator range-bisect angle, normalized to 0/90/180/270 degrees. It
    /// selects which source jaw field (Left/Right/Top/Bottom) maps to the DICOM
    /// X1/X2/Y1/Y2 beam-limiting-device banks. Derived from
    /// `plan.Pinnacle.Machines` `CollimatorAngle` using Pinnacle's
    /// `ObjMachineAngle` RangeBisectAngle computation (0 = tray opening faces
    /// the gantry at collimator zero, the common default).
    pub collimator_bisect_angle: f64,
    /// Jaw precision in source centimetres; DICOM millimetres use one fewer decimal.
    pub jaw_decimal_places: [Option<i32>; 2],
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExportTrialInput {
    pub name: String,
    pub write_timestamp: String,
    pub prescriptions: Vec<ExportPrescriptionInput>,
    pub beams: Vec<ExportBeamInput>,
    pub dose_grid: ExportDoseGridInput,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExportPrescriptionInput {
    pub name: String,
    pub number_of_fractions: f64,
    pub dose_value: Option<f64>,
    pub dose_volume: Option<f64>,
    pub dose_absolute_volume: Option<f64>,
    pub prescription_type: Option<String>,
    pub relative_prescription_level: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExportBeamInput {
    pub name: String,
    pub field_id: Option<String>,
    pub beam_number: Option<i64>,
    pub beam_dose_value: Option<f64>,
    pub modality: String,
    pub set_beam_type: String,
    pub machine_name_and_version: String,
    pub machine_energy_name: String,
    pub ssd: f64,
    pub dose_rate: Option<f64>,
    pub prescription_point_name: Option<String>,
    pub prescription_name: String,
    pub prescription_dose: f64,
    pub normalized_dose: f64,
    pub monitor_units: Option<f64>,
    pub gantry_is_ccw: Option<i64>,
    pub gantry_is_cw: Option<i64>,
    pub dose_volume: String,
    pub control_points: Vec<ExportControlPointInput>,
    /// Beam limiting device blocks (electron cut-outs and photon blocks),
    /// parsed from `ModifierList.BeamModifier`. Contour is stored in
    /// millimetres in the source beam plane.
    pub blocks: Vec<ExportBeamBlock>,
    pub block_tray_id: Option<String>,
    pub total_block_tray_factor: Option<f64>,
    pub source_to_block_tray_distance_mm: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExportBeamBlock {
    pub number: i64,
    pub name: Option<String>,
    pub material_id: Option<String>,
    pub thickness_mm: Option<f64>,
    pub transmission: Option<f64>,
    pub divergence: Option<String>,
    pub mounting_position: Option<String>,
    pub points_mm: Vec<[f64; 2]>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExportControlPointInput {
    pub weight: f64,
    pub left_jaw_position: f64,
    pub right_jaw_position: f64,
    pub top_jaw_position: f64,
    pub bottom_jaw_position: f64,
    pub mlc_leaf_positions_raw: Option<String>,
    pub gantry: f64,
    pub collimator: f64,
    pub couch: f64,
    pub wedge_name: Option<String>,
    pub wedge_angle: Option<f64>,
    pub wedge_orientation: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExportDoseGridInput {
    pub spacing_mm: [f64; 3],
    pub origin_cm: [f64; 3],
    pub spacing_cm: [f64; 3],
    pub dimensions: [usize; 3],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportCaseContext {
    pub patient_dir: PathBuf,
    pub patient_meta: PatientMeta,
    pub image_set_ids: Vec<String>,
    pub transform_image_set_ids: Vec<String>,
    pub images: Vec<ExportCaseImage>,
    pub plans: Vec<ExportCasePlan>,
}

impl ExportCaseContext {
    pub fn from_manifest(
        patient_dir: &Path,
        patient_meta: PatientMeta,
        manifest: &ExportManifest,
    ) -> Self {
        Self {
            patient_dir: patient_dir.to_path_buf(),
            patient_meta,
            image_set_ids: manifest.image_set_ids.clone(),
            transform_image_set_ids: manifest.transform_image_set_ids.clone(),
            images: manifest
                .images
                .iter()
                .map(|image| ExportCaseImage {
                    image_set_id: image.image_set_id.clone(),
                })
                .collect(),
            plans: manifest
                .plans
                .iter()
                .map(|plan| ExportCasePlan {
                    plan_id: plan.plan_id.clone(),
                    primary_image_set_id: plan.primary_image_set_id.clone(),
                    trial_names: plan.trial_names.clone(),
                })
                .collect(),
        }
    }

    pub fn patient_dir(&self) -> &Path {
        &self.patient_dir
    }

    pub fn patient_meta(&self) -> &PatientMeta {
        &self.patient_meta
    }
}
