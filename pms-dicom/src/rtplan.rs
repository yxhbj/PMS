use std::collections::HashSet;
use std::fs;
use std::path::Path;

use dicom_core::header::{HasLength, Length};
use dicom_core::value::DataSetSequence;
use dicom_core::{DataElement, PrimitiveValue, Tag, VR};
use dicom_dictionary_std::tags;
use dicom_object::{FileMetaTableBuilder, InMemDicomObject};
use serde::{Deserialize, Serialize};

use crate::{format_dicom_decimal, generate_dicom_series_uid};

const G_TRANSFER_SYNTAX_UID: &str = "1.2.840.10008.1.2";
const G_IMPLEMENTATION_CLASS_UID: &str = "1.2.826.0.1.3680043.8.498.75006884747854523615841001";
const IMPLEMENTATION_VERSION_NAME: &str = "PMS_01_05";
const SPECIFIC_CHARACTER_SET: &str = "ISO_IR 192";
const INSTANCE_CREATION_TIME: &str = "000000";
const MANUFACTURER: &str = "CHTech";
const MANUFACTURER_MODEL_NAME: &str = "PMS";
const RTPLAN_MODALITY: &str = "RTPLAN";
const RTPLAN_SOP_CLASS_UID: &str = "1.2.840.10008.5.1.4.1.1.481.5";
const RTSTRUCT_SOP_CLASS_UID: &str = "1.2.840.10008.5.1.4.1.1.481.3";
const STATION_NAME: &str = "pms";
const RTPLAN_GEOMETRY: &str = "PATIENT";
const APPROVAL_STATUS: &str = "UNAPPROVED";
const REFERENCED_SOP_CLASS_UID_TAG: Tag = Tag(0x0008, 0x1150);
const REFERENCED_SOP_INSTANCE_UID_TAG: Tag = Tag(0x0008, 0x1155);
const REFERENCED_STRUCTURE_SET_SEQUENCE_TAG: Tag = Tag(0x300C, 0x0060);
const REFERENCED_DOSE_REFERENCE_SEQUENCE_TAG: Tag = Tag(0x300C, 0x0050);
const REFERENCED_DOSE_REFERENCE_NUMBER_TAG: Tag = Tag(0x300C, 0x0051);
const RTPLAN_LABEL_TAG: Tag = Tag(0x300A, 0x0002);
const RTPLAN_NAME_TAG: Tag = Tag(0x300A, 0x0003);
const RTPLAN_DESCRIPTION_TAG: Tag = Tag(0x300A, 0x0004);
const RTPLAN_DATE_TAG: Tag = Tag(0x300A, 0x0006);
const RTPLAN_TIME_TAG: Tag = Tag(0x300A, 0x0007);
const RTPLAN_INTENT_TAG: Tag = Tag(0x300A, 0x000A);
const RTPLAN_GEOMETRY_TAG: Tag = Tag(0x300A, 0x000C);
const DOSE_REFERENCE_SEQUENCE_TAG: Tag = Tag(0x300A, 0x0010);
const DOSE_REFERENCE_NUMBER_TAG: Tag = Tag(0x300A, 0x0012);
const DOSE_REFERENCE_STRUCTURE_TYPE_TAG: Tag = Tag(0x300A, 0x0014);
const DOSE_REFERENCE_DESCRIPTION_TAG: Tag = Tag(0x300A, 0x0016);
const DOSE_REFERENCE_POINT_COORDINATES_TAG: Tag = Tag(0x300A, 0x0018);
const DOSE_REFERENCE_TYPE_TAG: Tag = Tag(0x300A, 0x0020);
const TARGET_PRESCRIPTION_DOSE_TAG: Tag = Tag(0x300A, 0x0026);
const FRACTION_GROUP_SEQUENCE_TAG: Tag = Tag(0x300A, 0x0070);
const FRACTION_GROUP_NUMBER_TAG: Tag = Tag(0x300A, 0x0071);
const NUMBER_OF_FRACTIONS_PLANNED_TAG: Tag = Tag(0x300A, 0x0078);
const NUMBER_OF_BEAMS_TAG: Tag = Tag(0x300A, 0x0080);
const BEAM_DOSE_SPECIFICATION_POINT_TAG: Tag = Tag(0x300A, 0x0082);
const BEAM_DOSE_TAG: Tag = Tag(0x300A, 0x0084);
const BEAM_METERSET_TAG: Tag = Tag(0x300A, 0x0086);
const NUMBER_OF_BRACHY_APPLICATION_SETUPS_TAG: Tag = Tag(0x300A, 0x00A0);
const BEAM_SEQUENCE_TAG: Tag = Tag(0x300A, 0x00B0);
const TREATMENT_MACHINE_NAME_TAG: Tag = Tag(0x300A, 0x00B2);
const PRIMARY_DOSIMETER_UNIT_TAG: Tag = Tag(0x300A, 0x00B3);
const SOURCE_AXIS_DISTANCE_TAG: Tag = Tag(0x300A, 0x00B4);
const BEAM_LIMITING_DEVICE_SEQUENCE_TAG: Tag = Tag(0x300A, 0x00B6);
const RT_BEAM_LIMITING_DEVICE_TYPE_TAG: Tag = Tag(0x300A, 0x00B8);
const NUMBER_OF_LEAF_JAW_PAIRS_TAG: Tag = Tag(0x300A, 0x00BC);
const LEAF_POSITION_BOUNDARIES_TAG: Tag = Tag(0x300A, 0x00BE);
const BEAM_NUMBER_TAG: Tag = Tag(0x300A, 0x00C0);
const BEAM_NAME_TAG: Tag = Tag(0x300A, 0x00C2);
const BEAM_DESCRIPTION_TAG: Tag = Tag(0x300A, 0x00C3);
const BEAM_TYPE_TAG: Tag = Tag(0x300A, 0x00C4);
const RADIATION_TYPE_TAG: Tag = Tag(0x300A, 0x00C6);
const TREATMENT_DELIVERY_TYPE_TAG: Tag = Tag(0x300A, 0x00CE);
const NUMBER_OF_WEDGES_TAG: Tag = Tag(0x300A, 0x00D0);
const WEDGE_SEQUENCE_TAG: Tag = Tag(0x300A, 0x00D1);
const WEDGE_NUMBER_TAG: Tag = Tag(0x300A, 0x00D2);
const WEDGE_TYPE_TAG: Tag = Tag(0x300A, 0x00D3);
const WEDGE_ID_TAG: Tag = Tag(0x300A, 0x00D4);
const WEDGE_ANGLE_TAG: Tag = Tag(0x300A, 0x00D5);
const WEDGE_FACTOR_TAG: Tag = Tag(0x300A, 0x00D6);
const WEDGE_ORIENTATION_TAG: Tag = Tag(0x300A, 0x00D8);
const NUMBER_OF_COMPENSATORS_TAG: Tag = Tag(0x300A, 0x00E0);
const NUMBER_OF_BOLI_TAG: Tag = Tag(0x300A, 0x00ED);
const NUMBER_OF_BLOCKS_TAG: Tag = Tag(0x300A, 0x00F0);
const TOTAL_BLOCK_TRAY_FACTOR_TAG: Tag = Tag(0x300A, 0x00F2);
const BLOCK_SEQUENCE_TAG: Tag = Tag(0x300A, 0x00F4);
const BLOCK_TRAY_ID_TAG: Tag = Tag(0x300A, 0x00F5);
const SOURCE_TO_BLOCK_TRAY_DISTANCE_TAG: Tag = Tag(0x300A, 0x00F6);
const BLOCK_DIVERGENCE_TAG: Tag = Tag(0x300A, 0x00FA);
const BLOCK_MOUNTING_POSITION_TAG: Tag = Tag(0x300A, 0x00FB);
const BLOCK_NUMBER_TAG: Tag = Tag(0x300A, 0x00FC);
const BLOCK_NAME_TAG: Tag = Tag(0x300A, 0x00FE);
const BLOCK_TYPE_TAG: Tag = Tag(0x300A, 0x00F8);
const BLOCK_THICKNESS_TAG: Tag = Tag(0x300A, 0x0100);
const BLOCK_TRANSMISSION_TAG: Tag = Tag(0x300A, 0x0102);
const BLOCK_NUMBER_OF_POINTS_TAG: Tag = Tag(0x300A, 0x0104);
const BLOCK_DATA_TAG: Tag = Tag(0x300A, 0x0106);
const MATERIAL_ID_TAG: Tag = Tag(0x300A, 0x00E1);
const FINAL_CUMULATIVE_METERSET_WEIGHT_TAG: Tag = Tag(0x300A, 0x010E);
const NUMBER_OF_CONTROL_POINTS_TAG: Tag = Tag(0x300A, 0x0110);
const CONTROL_POINT_SEQUENCE_TAG: Tag = Tag(0x300A, 0x0111);
const CONTROL_POINT_INDEX_TAG: Tag = Tag(0x300A, 0x0112);
const NOMINAL_BEAM_ENERGY_TAG: Tag = Tag(0x300A, 0x0114);
const DOSE_RATE_SET_TAG: Tag = Tag(0x300A, 0x0115);
const WEDGE_POSITION_SEQUENCE_TAG: Tag = Tag(0x300A, 0x0116);
const WEDGE_POSITION_TAG: Tag = Tag(0x300A, 0x0118);
const BEAM_LIMITING_DEVICE_POSITION_SEQUENCE_TAG: Tag = Tag(0x300A, 0x011A);
const LEAF_JAW_POSITIONS_TAG: Tag = Tag(0x300A, 0x011C);
const GANTRY_ANGLE_TAG: Tag = Tag(0x300A, 0x011E);
const GANTRY_ROTATION_DIRECTION_TAG: Tag = Tag(0x300A, 0x011F);
const BEAM_LIMITING_DEVICE_ANGLE_TAG: Tag = Tag(0x300A, 0x0120);
const BEAM_LIMITING_DEVICE_ROTATION_DIRECTION_TAG: Tag = Tag(0x300A, 0x0121);
const PATIENT_SUPPORT_ANGLE_TAG: Tag = Tag(0x300A, 0x0122);
const PATIENT_SUPPORT_ROTATION_DIRECTION_TAG: Tag = Tag(0x300A, 0x0123);
const TABLE_TOP_ECCENTRIC_ANGLE_TAG: Tag = Tag(0x300A, 0x0125);
const TABLE_TOP_ECCENTRIC_ROTATION_DIRECTION_TAG: Tag = Tag(0x300A, 0x0126);
const TABLE_TOP_VERTICAL_POSITION_TAG: Tag = Tag(0x300A, 0x0128);
const TABLE_TOP_LONGITUDINAL_POSITION_TAG: Tag = Tag(0x300A, 0x0129);
const TABLE_TOP_LATERAL_POSITION_TAG: Tag = Tag(0x300A, 0x012A);
const ISOCENTER_POSITION_TAG: Tag = Tag(0x300A, 0x012C);
const SOURCE_TO_SURFACE_DISTANCE_TAG: Tag = Tag(0x300A, 0x0130);
const CUMULATIVE_METERSET_WEIGHT_TAG: Tag = Tag(0x300A, 0x0134);
const TABLE_TOP_PITCH_ANGLE_TAG: Tag = Tag(0x300A, 0x0140);
const TABLE_TOP_PITCH_ROTATION_DIRECTION_TAG: Tag = Tag(0x300A, 0x0142);
const TABLE_TOP_ROLL_ANGLE_TAG: Tag = Tag(0x300A, 0x0144);
const TABLE_TOP_ROLL_ROTATION_DIRECTION_TAG: Tag = Tag(0x300A, 0x0146);
const PATIENT_SETUP_SEQUENCE_TAG: Tag = Tag(0x300A, 0x0180);
const PATIENT_SETUP_NUMBER_TAG: Tag = Tag(0x300A, 0x0182);
const PRIMARY_FLUENCE_MODE_SEQUENCE_TAG: Tag = Tag(0x3002, 0x0050);
const FLUENCE_MODE_TAG: Tag = Tag(0x3002, 0x0051);
const REFERENCED_BEAM_SEQUENCE_TAG: Tag = Tag(0x300C, 0x0004);
const REFERENCED_BEAM_NUMBER_TAG: Tag = Tag(0x300C, 0x0006);
const REFERENCED_PATIENT_SETUP_NUMBER_TAG: Tag = Tag(0x300C, 0x006A);
const REFERENCED_ROI_NUMBER_TAG: Tag = Tag(0x3006, 0x0084);

#[derive(Clone, Debug, Deserialize)]
pub struct WriteRtPlanRequest {
    pub output_file: String,
    pub plan_instance_uid: String,
    pub struct_instance_uid: String,
    pub instance_creation_date: String,
    pub study_date: String,
    pub study_time: String,
    #[serde(default)]
    pub rtplan_date: String,
    #[serde(default)]
    pub rtplan_time: String,
    #[serde(default)]
    pub operators_name: String,
    #[serde(default)]
    pub approval_status: String,
    #[serde(default)]
    pub rtplan_intent: String,
    pub software_versions: Vec<String>,
    pub physicians_of_record: String,
    pub patient_name: String,
    pub patient_id: String,
    pub patient_birth_date: String,
    pub patient_sex: String,
    pub study_id: String,
    pub study_instance_uid: String,
    pub frame_of_reference_uid: String,
    pub rtplan_label: String,
    pub rtplan_name: String,
    pub rtplan_description: String,
    pub prepare_request: PrepareRtPlanRequest,
}

#[derive(Clone, Debug, Deserialize)]
pub struct PrepareRtPlanRequest {
    pub patient_position: String,
    pub iso_center: Vec<f64>,
    #[serde(rename = "machine_name")]
    pub _machine_name: Option<String>,
    #[serde(rename = "machine_version_timestamp")]
    pub _machine_version_timestamp: Option<String>,
    pub machine_type: Option<String>,
    pub leaf_pairs: Vec<LeafPair>,
    pub photon_energies: Vec<PhotonEnergy>,
    pub prescriptions: Vec<Prescription>,
    /// Additional `COORDINATES` dose reference items, such as the isocenter
    /// point Monaco writes next to the prescription `SITE` reference.
    #[serde(default)]
    pub dose_reference_points: Vec<DoseReferencePoint>,
    pub points: Vec<PointEntry>,
    pub beams: Vec<BeamInput>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct DoseReferencePoint {
    /// `DoseReferenceType`, for example `TARGET`.
    pub reference_type: String,
    /// Patient coordinates in mm.
    pub coordinates_mm: Vec<f64>,
}

pub use pms_core::rtplan_input::{
    BeamInput, ControlPointInput, LeafPair, PhotonEnergy, PointEntry, Prescription, PrivateTag,
};

#[derive(Debug, Serialize)]
pub struct PrepareRtPlanResponse {
    pub dicom_meta: PlanDicomMeta,
    pub dataset_meta: PlanDatasetMeta,
    pub beams: Vec<PreparedBeam>,
    pub num_fractions: i64,
    pub beam_count: usize,
    pub control_point_count: usize,
    pub step_shoot_beam_count: usize,
    pub dynamic_beam_count: usize,
    pub dose_ref_hit_count: usize,
    /// One fraction group per distinct fractionation scheme, in first-seen
    /// beam order. Beams whose prescriptions share a `NumberOfFractions` are
    /// grouped together; each group carries its own planned fraction count.
    pub fraction_groups: Vec<PreparedFractionGroup>,
}

#[derive(Debug, Serialize)]
pub struct PreparedFractionGroup {
    pub fraction_group_number: i64,
    pub number_of_fractions_planned: i64,
    pub beam_numbers: Vec<usize>,
}

#[derive(Debug, Serialize)]
pub struct PlanDicomMeta {
    pub transfer_syntax_uid: String,
    pub implementation_class_uid: String,
    pub implementation_version_name: String,
    pub specific_character_set: String,
    pub instance_creation_time: String,
    pub modality: String,
    pub sop_class_uid: String,
    pub referenced_rtstruct_sop_class_uid: String,
    pub manufacturer: String,
    pub manufacturer_model_name: String,
    pub station_name: String,
}

#[derive(Debug, Serialize)]
pub struct PlanDatasetMeta {
    pub rtplan_geometry: String,
    pub approval_status: String,
    pub fraction_group_number: i64,
    pub number_of_brachy_application_setups: String,
    pub patient_position: String,
}

#[derive(Debug, Serialize)]
pub struct PreparedBeam {
    pub referenced_dose_reference_uid: Option<String>,
    pub dicom_beam_number: usize,
    pub is_step_shoot: bool,
    pub beam_name: String,
    /// Beam Description (300A,00C3) as written by the source vendor. Kept
    /// optional: emitting a synthesised description for vendors that do not
    /// provide one would add an element their reference RT Plans never carry.
    pub beam_description: Option<String>,
    pub radiation_type: String,
    pub beam_type: String,
    pub treatment_machine_name: String,
    pub manufacturer: String,
    pub beam_dose_specification_point: Vec<f64>,
    pub beam_dose: Option<f64>,
    pub beam_meterset: Option<f64>,
    pub source_to_surface_distance: f64,
    pub number_of_control_points: usize,
    pub number_of_wedges: i64,
    pub number_of_compensators: String,
    pub number_of_boli: String,
    pub primary_dosimeter_unit: String,
    pub source_axis_distance: Option<String>,
    pub final_cumulative_meterset_weight: String,
    pub treatment_delivery_type: String,
    pub primary_fluence_mode: String,
    pub primary_fluence_mode_id: Option<String>,
    pub wedge: Option<PreparedWedge>,
    pub block_tray_id: Option<String>,
    pub total_block_tray_factor: Option<f64>,
    pub source_to_block_tray_distance_mm: Option<f64>,
    pub blocks: Vec<PreparedBlock>,
    pub devices: Vec<PreparedDevice>,
    pub control_points: Vec<PreparedControlPoint>,
    pub private_tags: Vec<PrivateTag>,
}

#[derive(Debug, Serialize)]
pub struct PreparedWedge {
    pub wedge_type: String,
    pub wedge_angle: i64,
    pub wedge_id: String,
    pub wedge_orientation: String,
    pub wedge_factor: String,
}

#[derive(Debug, Serialize)]
pub struct PreparedDevice {
    pub source_distance_mm: Option<f64>,
    pub device_type: String,
    pub number_of_leaf_jaw_pairs: f64,
    pub leaf_position_boundaries: Option<Vec<String>>,
}

#[derive(Debug, Serialize)]
pub struct PreparedBlock {
    pub block_number: i64,
    pub block_name: Option<String>,
    pub material_id: Option<String>,
    pub thickness_mm: Option<f64>,
    pub transmission: Option<f64>,
    pub divergence: Option<String>,
    pub mounting_position: Option<String>,
    /// Closed 2-D polygon in the beam limiting device plane, millimetres.
    pub points_mm: Vec<[f64; 2]>,
}

#[derive(Debug, Serialize)]
pub struct PreparedControlPoint {
    pub control_point_index: usize,
    pub cumulative_meterset_weight: String,
    pub nominal_beam_energy: Option<String>,
    pub dose_rate_set: Option<f64>,
    pub gantry_rotation_direction: Option<String>,
    pub gantry_angle: Option<f64>,
    pub beam_limiting_device_angle: Option<f64>,
    pub beam_limiting_device_rotation_direction: Option<String>,
    pub source_to_surface_distance: Option<f64>,
    pub patient_support_angle: Option<f64>,
    pub patient_support_rotation_direction: Option<String>,
    pub isocenter_position: Option<Vec<f64>>,
    pub table_top_vertical_position: Option<f64>,
    pub table_top_longitudinal_position: Option<f64>,
    pub table_top_lateral_position: Option<f64>,
    pub table_top_pitch_angle: Option<f64>,
    pub table_top_roll_angle: Option<f64>,
    pub wedge_position: Option<String>,
    pub device_positions: Vec<PreparedDevicePosition>,
    pub private_tags: Vec<PrivateTag>,
}

#[derive(Debug, Serialize)]
pub struct PreparedDevicePosition {
    pub device_type: String,
    pub leaf_jaw_positions: Vec<String>,
}

pub fn prepare_rtplan(request: PrepareRtPlanRequest) -> Result<PrepareRtPlanResponse, String> {
    let dicom_meta = PlanDicomMeta {
        transfer_syntax_uid: G_TRANSFER_SYNTAX_UID.to_string(),
        implementation_class_uid: G_IMPLEMENTATION_CLASS_UID.to_string(),
        implementation_version_name: IMPLEMENTATION_VERSION_NAME.to_string(),
        specific_character_set: SPECIFIC_CHARACTER_SET.to_string(),
        instance_creation_time: INSTANCE_CREATION_TIME.to_string(),
        modality: RTPLAN_MODALITY.to_string(),
        sop_class_uid: RTPLAN_SOP_CLASS_UID.to_string(),
        referenced_rtstruct_sop_class_uid: RTSTRUCT_SOP_CLASS_UID.to_string(),
        manufacturer: MANUFACTURER.to_string(),
        manufacturer_model_name: MANUFACTURER_MODEL_NAME.to_string(),
        station_name: STATION_NAME.to_string(),
    };
    let dataset_meta = PlanDatasetMeta {
        rtplan_geometry: RTPLAN_GEOMETRY.to_string(),
        approval_status: APPROVAL_STATUS.to_string(),
        fraction_group_number: 1,
        number_of_brachy_application_setups: "0".to_string(),
        patient_position: request.patient_position.clone(),
    };
    let mut leaf_boundaries = Vec::new();
    for pair in &request.leaf_pairs {
        leaf_boundaries.push((pair.center_position - pair.width / 2.0) * 10.0);
    }
    if let Some(pair) = request.leaf_pairs.last() {
        leaf_boundaries.push((pair.center_position + pair.width / 2.0) * 10.0);
    }
    let boundaries_payload: Option<Vec<String>> = if !leaf_boundaries.is_empty() {
        Some(
            leaf_boundaries
                .into_iter()
                .map(assigned_float_string)
                .collect(),
        )
    } else {
        None
    };

    let mut prepared_beams = Vec::new();
    let mut total_control_points = 0usize;
    let mut step_shoot_beam_count = 0usize;
    let mut dynamic_beam_count = 0usize;
    let mut dose_ref_hit_count = 0usize;
    let mut num_fractions = 0i64;
    let mut beam_fractions: Vec<(usize, i64)> = Vec::new();

    let mut used_beam_numbers = HashSet::new();
    for (index, beam) in request.beams.iter().enumerate() {
        let prescription = request
            .prescriptions
            .iter()
            .find(|entry| entry.name == beam.prescription_name)
            .ok_or_else(|| format!("Missing prescription {}", beam.prescription_name))?;
        if num_fractions == 0 {
            num_fractions = prescription.number_of_fractions as i64;
        }

        let requested_beam_number = beam
            .beam_number
            .and_then(|value| usize::try_from(value).ok())
            .filter(|value| *value > 0);
        let dicom_beam_number = if let Some(number) = requested_beam_number {
            if used_beam_numbers.insert(number) {
                number
            } else {
                let mut fallback = index + 1;
                while !used_beam_numbers.insert(fallback) {
                    fallback += 1;
                }
                fallback
            }
        } else {
            let mut fallback = index + 1;
            while !used_beam_numbers.insert(fallback) {
                fallback += 1;
            }
            fallback
        };
        beam_fractions.push((dicom_beam_number, prescription.number_of_fractions as i64));

        let prescription_point_name = beam.prescription_point_name.as_deref().unwrap_or("");
        let mut dose_ref_point = Vec::new();
        if let Some(point) = request
            .points
            .iter()
            .find(|entry| entry.name == prescription_point_name)
        {
            dose_ref_point = point.refpoint.clone();
            dose_ref_hit_count += 1;
        }

        let mut x1 = 0.0;
        let mut x2 = 0.0;
        let mut y1 = 0.0;
        let mut y2 = 0.0;
        let mut p_count = 0usize;
        let mut leafpositions = Vec::new();
        let mut has_mlc = false;
        let mut gantryangle = 0.0;
        let mut colangle = 0.0;
        let mut psupportangle = 0.0;
        let mut numwedges = 0i64;
        let mut wedge: Option<PreparedWedge> = None;

        for cp in &beam.control_points {
            if x1 == 0.0 {
                x1 = -cp.left_jaw_position * 10.0;
                if x1 == -0.0 {
                    x1 = 0.0;
                }
            }
            if x2 == 0.0 {
                x2 = cp.right_jaw_position * 10.0;
                if x2 == -0.0 {
                    x2 = 0.0;
                }
            }
            if y2 == 0.0 {
                y2 = cp.top_jaw_position * 10.0;
                if y2 == -0.0 {
                    y2 = 0.0;
                }
            }
            if y1 == 0.0 {
                y1 = -cp.bottom_jaw_position * 10.0;
                if y1 == -0.0 {
                    y1 = 0.0;
                }
            }
            if let Some(raw) = cp
                .mlc_leaf_positions_raw
                .as_ref()
                .filter(|value| !value.trim().is_empty())
            {
                let values = raw
                    .split(',')
                    .filter_map(|value| value.trim().parse::<f64>().ok())
                    .collect::<Vec<_>>();
                p_count = values.len();
                // Natural interleaved leaf pairs [X1_0, X2_0, X1_1, X2_1, ...] in
                // centimeters, signed and ascending; the writer only rescales to
                // millimeters and splits into bank A / bank B.
                let mut positions1 = Vec::new();
                let mut positions2 = Vec::new();
                for (index, value) in values.iter().enumerate() {
                    if index % 2 == 0 {
                        positions1.push(value * 10.0);
                    } else {
                        positions2.push(value * 10.0);
                    }
                }
                leafpositions = positions1;
                leafpositions.extend(positions2);
                has_mlc = !leafpositions.is_empty()
                    && (boundaries_payload.is_some()
                        || beam.device_types.as_ref().is_some_and(|types| {
                            types.iter().any(|t| t.eq_ignore_ascii_case("MLCX"))
                        }));
            }
            gantryangle = cp.gantry;
            colangle = cp.collimator;
            psupportangle = cp.couch;
            if let Some(wedge_name) = cp.wedge_name.as_ref() {
                if wedge_name != "No Wedge" && !wedge_name.is_empty() {
                    let wedge_angle = cp.wedge_angle.unwrap_or(0.0) as i64;
                    let orientation = cp.wedge_orientation.as_deref().unwrap_or("");
                    if wedge_name.to_ascii_lowercase().contains("edw") {
                        numwedges = 1;
                        let (wedge_id, wedge_orientation) = if orientation == "WedgeBottomToTop" {
                            (
                                format!("{}{}IN", wedge_name.to_ascii_uppercase(), wedge_angle),
                                "0".to_string(),
                            )
                        } else {
                            (
                                format!("{}{}OUT", wedge_name.to_ascii_uppercase(), wedge_angle),
                                "180".to_string(),
                            )
                        };
                        wedge = Some(PreparedWedge {
                            wedge_type: "DYNAMIC".to_string(),
                            wedge_angle,
                            wedge_id,
                            wedge_orientation,
                            wedge_factor: String::new(),
                        });
                    } else if wedge_name.contains("UP") {
                        numwedges = 1;
                        let numberinname = match wedge_angle {
                            15 => "30",
                            45 => "20",
                            30 => "30",
                            60 => "15",
                            _ => "",
                        };
                        let (wedge_id, wedge_orientation) = match orientation {
                            "WedgeRightToLeft" => (
                                format!("W{}R{}", wedge_angle, numberinname),
                                "90".to_string(),
                            ),
                            "WedgeLeftToRight" => (
                                format!("W{}L{}", wedge_angle, numberinname),
                                "270".to_string(),
                            ),
                            "WedgeTopToBottom" => (
                                format!("W{}OUT{}", wedge_angle, numberinname),
                                "180".to_string(),
                            ),
                            _ => (
                                format!("W{}IN{}", wedge_angle, numberinname),
                                "0".to_string(),
                            ),
                        };
                        wedge = Some(PreparedWedge {
                            wedge_type: "STANDARD".to_string(),
                            wedge_angle,
                            wedge_id,
                            wedge_orientation,
                            wedge_factor: String::new(),
                        });
                    }
                }
            }
        }

        let dose_per_mu_at_cal = request
            .photon_energies
            .iter()
            .find(|entry| entry.name == beam.machine_energy_name)
            .map(|entry| entry.dose_per_mu_at_calibration)
            .unwrap_or(-1.0);
        let beam_dose = if beam.normalized_dose == 0.0 {
            beam.beam_dose_value.filter(|value| *value > 0.0)
        } else {
            Some(beam.prescription_dose / 100.0)
        };
        let beam_meterset = if beam.monitor_units.is_some() {
            beam.monitor_units
        } else if beam.modality.contains("Electrons") {
            // Electron beams carry the dose-per-MU at the prescription point in
            // normalized_dose (already converted to cGy/MU by the converter), so
            // meterset is prescription dose over that value.
            (beam.normalized_dose > 0.0).then(|| beam.prescription_dose / beam.normalized_dose)
        } else if beam.normalized_dose == 0.0 || dose_per_mu_at_cal <= 0.0 {
            None
        } else {
            Some(beam.prescription_dose / (beam.normalized_dose * dose_per_mu_at_cal))
        };

        let machine_name_part = beam
            .machine_name_and_version
            .split(':')
            .next()
            .unwrap_or("")
            .trim()
            .to_string();
        let beam_name = beam
            .field_id
            .as_ref()
            .filter(|value| !value.is_empty())
            .cloned()
            .unwrap_or_else(|| beam.name.clone());
        let radiation_type = if beam.modality.contains("Photons") {
            "PHOTON"
        } else if beam.modality.contains("Electrons") {
            "ELECTRON"
        } else {
            ""
        }
        .to_string();
        let normalized_beam_type = beam.set_beam_type.to_ascii_uppercase();
        let is_step_shoot = normalized_beam_type == "SMLC"
            || (normalized_beam_type.contains("STEP") && normalized_beam_type.contains("SHOOT"));
        if is_step_shoot {
            step_shoot_beam_count += 1;
        } else {
            dynamic_beam_count += 1;
        }
        let beam_type = if is_step_shoot {
            "STATIC".to_string()
        } else if beam.set_beam_type.to_ascii_uppercase().contains("STATIC") {
            beam.set_beam_type.to_ascii_uppercase()
        } else {
            "DYNAMIC".to_string()
        };
        let is_static = beam_type.contains("STATIC");

        let mut gantryrotdir = "NONE".to_string();
        if beam.gantry_is_ccw.unwrap_or(0) == 1 {
            gantryrotdir = "CC".to_string();
        }
        if beam.gantry_is_cw.unwrap_or(0) == 1 {
            gantryrotdir = "CW".to_string();
        }

        let has_x_jaws = beam.x_jaws.unwrap_or(true);
        let device_types = beam.device_types.as_ref();
        for private_tag in beam.private_tags.iter().chain(
            beam.control_points
                .iter()
                .flat_map(|cp| cp.private_tags.iter()),
        ) {
            if private_tag_vr(&private_tag.vr).is_none() {
                return Err(format!(
                    "unsupported private tag VR '{}' for ({:04X},{:04X}) in beam {}",
                    private_tag.vr, private_tag.group, private_tag.element, beam.name
                ));
            }
        }
        // An explicit device model that omits MLCX means the modulation lives
        // somewhere else (TomoTherapy private leaf-open fractions), so no MLC
        // device or per-control-point MLC positions are written.
        let writes_mlc = has_mlc
            && device_types
                .map(|types| types.iter().any(|value| value.eq_ignore_ascii_case("MLCX")))
                .unwrap_or(true);
        let devices = build_device_sequence(
            has_x_jaws,
            writes_mlc,
            p_count,
            boundaries_payload.as_ref(),
            device_types,
        );
        let metersetweight = if is_step_shoot {
            normalized_step_shoot_meterset_weights(&beam.control_points)
        } else {
            normalized_dynamic_meterset_weights(&beam.control_points)
        };
        let control_points = if is_step_shoot {
            build_step_shoot_control_points(
                &beam.control_points,
                &metersetweight,
                beam.machine_energy_name.as_str(),
                beam.dose_rate.unwrap_or(0.0),
                gantryangle,
                colangle,
                psupportangle,
                beam.ssd * 10.0,
                &gantryrotdir,
                numwedges > 0,
                request.iso_center.clone(),
                x1,
                x2,
                y1,
                y2,
                writes_mlc,
                has_x_jaws,
                leafpositions.clone(),
                device_types,
            )
        } else {
            build_dynamic_control_points(
                &beam.control_points,
                &metersetweight,
                beam.machine_energy_name.as_str(),
                beam.dose_rate.unwrap_or(0.0),
                gantryangle,
                colangle,
                psupportangle,
                beam.ssd * 10.0,
                &gantryrotdir,
                numwedges > 0,
                request.iso_center.clone(),
                x1,
                x2,
                y1,
                y2,
                writes_mlc,
                has_x_jaws,
                leafpositions.clone(),
                device_types,
                is_static,
            )
        };
        total_control_points += control_points.len();

        let source_axis_distance = beam
            .source_axis_distance_mm
            .filter(|value| value.is_finite() && *value > 0.0)
            .map(assigned_float_string);
        prepared_beams.push(PreparedBeam {
            referenced_dose_reference_uid: None,
            dicom_beam_number,
            is_step_shoot,
            beam_name,
            beam_description: beam
                .beam_description
                .as_ref()
                .filter(|value| !value.trim().is_empty())
                .cloned(),
            radiation_type,
            beam_type,
            treatment_machine_name: machine_name_part,
            manufacturer: request
                .machine_type
                .clone()
                .unwrap_or_default()
                .split(' ')
                .next()
                .unwrap_or("")
                .to_string(),
            beam_dose_specification_point: dose_ref_point,
            beam_dose,
            beam_meterset,
            source_to_surface_distance: beam.ssd * 10.0,
            number_of_control_points: control_points.len(),
            number_of_wedges: numwedges,
            number_of_compensators: "0".to_string(),
            number_of_boli: "0".to_string(),
            primary_dosimeter_unit: beam
                .primary_dosimeter_unit
                .as_ref()
                .filter(|value| !value.trim().is_empty())
                .cloned()
                .unwrap_or_else(|| "MU".to_string()),
            source_axis_distance,
            final_cumulative_meterset_weight: "1".to_string(),
            treatment_delivery_type: beam.treatment_delivery_type.clone(),
            primary_fluence_mode: "STANDARD".to_string(),
            primary_fluence_mode_id: None,
            wedge,
            block_tray_id: None,
            total_block_tray_factor: None,
            source_to_block_tray_distance_mm: None,
            blocks: Vec::new(),
            devices,
            control_points,
            private_tags: beam.private_tags.clone(),
        });
    }

    let mut fraction_groups: Vec<PreparedFractionGroup> = Vec::new();
    for (beam_number, fractions) in beam_fractions {
        let group_index = fraction_groups
            .iter()
            .position(|group| group.number_of_fractions_planned == fractions);
        match group_index {
            Some(index) => fraction_groups[index].beam_numbers.push(beam_number),
            None => fraction_groups.push(PreparedFractionGroup {
                fraction_group_number: (fraction_groups.len() + 1) as i64,
                number_of_fractions_planned: fractions,
                beam_numbers: vec![beam_number],
            }),
        }
    }

    Ok(PrepareRtPlanResponse {
        dicom_meta,
        dataset_meta,
        beam_count: prepared_beams.len(),
        control_point_count: total_control_points,
        step_shoot_beam_count,
        dynamic_beam_count,
        dose_ref_hit_count,
        num_fractions,
        fraction_groups,
        beams: prepared_beams,
    })
}

fn finite_weight_or_zero(value: f64) -> f64 {
    if value.is_finite() {
        value
    } else {
        0.0
    }
}

/// Parse the shared writer's natural MLC leaf CSV into DICOM
/// `[bank A ascending, bank B ascending]` millimeters.
///
/// The CSV is interleaved leaf pairs `[X1_0, X2_0, X1_1, X2_1, ...]` in
/// centimeters, signed (X1 = bank A, X2 = bank B), in ascending leaf order.
/// Each source encoder converts its own storage into this natural order before
/// writing; the writer only rescales cm to mm and splits the two banks.
fn parse_raw_mlc_leaf_positions(raw: Option<&String>, fallback: &[f64]) -> Vec<f64> {
    raw.filter(|value| !value.trim().is_empty())
        .map(|value| {
            let values = value
                .split(',')
                .filter_map(|item| item.trim().parse::<f64>().ok())
                .collect::<Vec<_>>();
            let mut first_bank = Vec::new();
            let mut second_bank = Vec::new();
            for (index, item) in values.iter().enumerate() {
                if index % 2 == 0 {
                    first_bank.push(item * 10.0);
                } else {
                    second_bank.push(item * 10.0);
                }
            }
            first_bank.extend(second_bank);
            first_bank
        })
        .filter(|positions| !positions.is_empty())
        .unwrap_or_else(|| fallback.to_vec())
}

fn normalized_dynamic_meterset_weights(control_points_input: &[ControlPointInput]) -> Vec<f64> {
    if has_source_cumulative_meterset_weights(control_points_input) {
        let final_weight = control_points_input
            .last()
            .map(|control_point| control_point.weight)
            .unwrap_or(1.0);
        return control_points_input
            .iter()
            .map(|control_point| control_point.weight / final_weight)
            .collect();
    }
    let has_terminal_zero_weight = control_points_input
        .last()
        .map(|control_point| control_point.weight.abs() < f64::EPSILON)
        .unwrap_or(false);
    if has_terminal_zero_weight {
        let total_weight = control_points_input
            .iter()
            .map(|control_point| finite_weight_or_zero(control_point.weight).max(0.0))
            .sum::<f64>();
        let mut cumulative = 0.0;
        let mut weights = Vec::with_capacity(control_points_input.len());
        weights.push(0.0);
        for control_point in control_points_input
            .iter()
            .take(control_points_input.len() - 1)
        {
            cumulative += finite_weight_or_zero(control_point.weight).max(0.0);
            weights.push(if total_weight > 0.0 {
                cumulative / total_weight
            } else {
                0.0
            });
        }
        return weights;
    }

    let mut weights = Vec::with_capacity(control_points_input.len() + 1);
    weights.push(0.0);
    weights.extend(
        control_points_input
            .iter()
            .map(|control_point| finite_weight_or_zero(control_point.weight)),
    );

    let final_weight = weights.last().copied().unwrap_or(0.0);
    if final_weight > 0.0 {
        weights
            .into_iter()
            .map(|weight| weight / final_weight)
            .collect()
    } else {
        weights
    }
}

fn has_source_cumulative_meterset_weights(control_points_input: &[ControlPointInput]) -> bool {
    if control_points_input.len() < 2 {
        return false;
    }
    let first = control_points_input[0].weight;
    let last = control_points_input[control_points_input.len() - 1].weight;
    first.is_finite()
        && first.abs() <= 1e-9
        && last.is_finite()
        && last > 0.0
        && control_points_input.windows(2).all(|pair| {
            pair[0].weight.is_finite()
                && pair[1].weight.is_finite()
                && pair[1].weight + 1e-12 >= pair[0].weight
        })
}

fn normalized_step_shoot_meterset_weights(control_points_input: &[ControlPointInput]) -> Vec<f64> {
    let raw_weights = control_points_input
        .iter()
        .map(|control_point| finite_weight_or_zero(control_point.weight))
        .collect::<Vec<_>>();
    let total_weight = raw_weights.iter().sum::<f64>();

    let mut weights = Vec::with_capacity(raw_weights.len() + 1);
    weights.push(0.0);
    if total_weight > 0.0 {
        weights.extend(raw_weights.into_iter().map(|weight| weight / total_weight));
    } else {
        weights.extend(raw_weights);
    }
    weights
}

fn build_device_sequence(
    has_x_jaws: bool,
    has_mlc: bool,
    p_count: usize,
    boundaries: Option<&Vec<String>>,
    device_types: Option<&Vec<String>>,
) -> Vec<PreparedDevice> {
    if let Some(device_types) = device_types {
        return device_types
            .iter()
            .filter(|device_type| has_mlc || !device_type.eq_ignore_ascii_case("MLCX"))
            .map(|device_type| PreparedDevice {
                source_distance_mm: None,
                device_type: device_type.to_ascii_uppercase(),
                number_of_leaf_jaw_pairs: if device_type.eq_ignore_ascii_case("MLCX") {
                    (p_count as f64) / 2.0
                } else {
                    1.0
                },
                leaf_position_boundaries: device_type
                    .eq_ignore_ascii_case("MLCX")
                    .then(|| boundaries.cloned())
                    .flatten(),
            })
            .collect();
    }
    let mut devices = Vec::with_capacity(3);
    if has_x_jaws {
        devices.push(PreparedDevice {
            source_distance_mm: None,
            device_type: "ASYMX".to_string(),
            number_of_leaf_jaw_pairs: 1.0,
            leaf_position_boundaries: None,
        });
    }
    devices.push(PreparedDevice {
        source_distance_mm: None,
        device_type: "ASYMY".to_string(),
        number_of_leaf_jaw_pairs: 1.0,
        leaf_position_boundaries: None,
    });
    if has_mlc {
        devices.push(PreparedDevice {
            source_distance_mm: None,
            device_type: "MLCX".to_string(),
            number_of_leaf_jaw_pairs: (p_count as f64) / 2.0,
            leaf_position_boundaries: boundaries.cloned(),
        });
    }
    devices
}

#[allow(clippy::too_many_arguments)]
fn build_step_shoot_control_points(
    control_points_input: &[ControlPointInput],
    metersetweight: &[f64],
    machine_energy_name: &str,
    dose_rate: f64,
    gantryangle: f64,
    colangle: f64,
    psupportangle: f64,
    ssd_mm: f64,
    gantryrotdir: &str,
    has_wedge: bool,
    iso_center: Vec<f64>,
    _x1: f64,
    _x2: f64,
    _y1: f64,
    _y2: f64,
    has_mlc: bool,
    has_x_jaws: bool,
    leafpositions: Vec<f64>,
    device_types: Option<&Vec<String>>,
) -> Vec<PreparedControlPoint> {
    if control_points_input.is_empty() {
        return Vec::new();
    }

    let mut out = Vec::new();
    let mut currentmeterset = 0.0;
    let mut metercount = 1usize;
    for j in 0..(control_points_input.len() * 2) {
        let source_control_point = &control_points_input[j / 2];
        let source_leafpositions = parse_raw_mlc_leaf_positions(
            source_control_point.mlc_leaf_positions_raw.as_ref(),
            &leafpositions,
        );
        if j % 2 == 1 {
            currentmeterset += metersetweight.get(metercount).copied().unwrap_or(0.0);
            metercount += 1;
        }
        let mut cp = PreparedControlPoint {
            control_point_index: j,
            cumulative_meterset_weight: format_weight_value(currentmeterset),
            nominal_beam_energy: None,
            dose_rate_set: None,
            gantry_rotation_direction: None,
            gantry_angle: None,
            beam_limiting_device_angle: None,
            beam_limiting_device_rotation_direction: None,
            source_to_surface_distance: None,
            patient_support_angle: None,
            patient_support_rotation_direction: None,
            isocenter_position: None,
            table_top_vertical_position: None,
            table_top_longitudinal_position: None,
            table_top_lateral_position: None,
            table_top_pitch_angle: None,
            table_top_roll_angle: None,
            wedge_position: None,
            device_positions: Vec::new(),
            private_tags: source_control_point.private_tags.clone(),
        };
        if j == 0 {
            cp.nominal_beam_energy = first_number_text(machine_energy_name);
            cp.dose_rate_set = valid_dose_rate_set(dose_rate);
            cp.gantry_rotation_direction = Some("NONE".to_string());
            cp.gantry_angle = Some(gantryangle);
            cp.beam_limiting_device_angle = Some(colangle);
            cp.beam_limiting_device_rotation_direction = Some("NONE".to_string());
            cp.source_to_surface_distance = (ssd_mm.is_finite() && ssd_mm > 0.0).then_some(ssd_mm);
            cp.patient_support_angle = Some(psupportangle);
            cp.patient_support_rotation_direction = Some("NONE".to_string());
            cp.isocenter_position = Some(iso_center.clone());
            cp.gantry_rotation_direction = Some(gantryrotdir.to_string());
            if has_wedge {
                cp.wedge_position = Some("IN".to_string());
            }
        }
        cp.device_positions
            .extend(control_point_jaw_device_positions(
                source_control_point,
                has_x_jaws,
                device_types,
            ));
        if has_mlc {
            cp.device_positions.push(PreparedDevicePosition {
                device_type: "MLCX".to_string(),
                leaf_jaw_positions: source_leafpositions
                    .iter()
                    .copied()
                    .map(format_position_value)
                    .collect(),
            });
        }
        out.push(cp);
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn build_dynamic_control_points(
    control_points_input: &[ControlPointInput],
    metersetweight: &[f64],
    machine_energy_name: &str,
    dose_rate: f64,
    _gantryangle: f64,
    _colangle: f64,
    _psupportangle: f64,
    ssd_mm: f64,
    gantryrotdir: &str,
    has_wedge: bool,
    iso_center: Vec<f64>,
    _x1: f64,
    _x2: f64,
    _y1: f64,
    _y2: f64,
    has_mlc: bool,
    has_x_jaws: bool,
    leafpositions: Vec<f64>,
    device_types: Option<&Vec<String>>,
    is_static: bool,
) -> Vec<PreparedControlPoint> {
    if control_points_input.is_empty() {
        return Vec::new();
    }

    let mut out = Vec::new();
    // Eclipse writes jaw positions only on the first control point of the
    // beam, even for dynamic beams. Later control points carry MLC positions
    // (and geometry) but omit the fixed jaw geometry; matching this avoids the
    // lingering IMRT/RA mismatch against the official export.
    let preserve_source_count = has_source_cumulative_meterset_weights(control_points_input);
    let has_terminal_zero_weight = control_points_input
        .last()
        .map(|control_point| control_point.weight.abs() < f64::EPSILON)
        .unwrap_or(false);
    let output_count = if preserve_source_count || has_terminal_zero_weight {
        control_points_input.len()
    } else {
        control_points_input.len() + 1
    };
    for j in 0..output_count {
        let source_index = if preserve_source_count || has_terminal_zero_weight {
            j
        } else {
            j.saturating_sub(1)
                .min(control_points_input.len().saturating_sub(1))
        };
        let control_point_input = &control_points_input[source_index];
        let cp_leafpositions = parse_raw_mlc_leaf_positions(
            control_point_input.mlc_leaf_positions_raw.as_ref(),
            &leafpositions,
        );
        let mut cp = PreparedControlPoint {
            control_point_index: j,
            cumulative_meterset_weight: format_weight_value(if j + 1 == output_count {
                1.0
            } else {
                *metersetweight.get(j).unwrap_or(&0.0)
            }),
            nominal_beam_energy: None,
            dose_rate_set: None,
            gantry_rotation_direction: None,
            gantry_angle: None,
            beam_limiting_device_angle: None,
            beam_limiting_device_rotation_direction: None,
            source_to_surface_distance: None,
            patient_support_angle: None,
            patient_support_rotation_direction: None,
            isocenter_position: None,
            table_top_vertical_position: None,
            table_top_longitudinal_position: None,
            table_top_lateral_position: None,
            table_top_pitch_angle: None,
            table_top_roll_angle: None,
            wedge_position: None,
            device_positions: Vec::new(),
            private_tags: control_point_input.private_tags.clone(),
        };
        // Eclipse's synthesized terminal control point of a static beam carries
        // only the cumulative meterset weight (plus a dose reference); it omits
        // the geometry attributes that belong to the first control point.
        if !is_static || j == 0 {
            cp.gantry_angle = Some(control_point_input.gantry);
            cp.beam_limiting_device_angle = Some(control_point_input.collimator);
            cp.patient_support_angle = Some(control_point_input.couch);
            cp.isocenter_position = control_point_input
                .isocenter_position
                .clone()
                .or_else(|| Some(iso_center.clone()));
        }
        if j == 0 {
            cp.nominal_beam_energy = first_number_text(machine_energy_name);
            cp.dose_rate_set = valid_dose_rate_set(dose_rate);
            cp.gantry_rotation_direction = Some("NONE".to_string());
            cp.gantry_angle = Some(control_point_input.gantry);
            cp.beam_limiting_device_angle = Some(control_point_input.collimator);
            cp.beam_limiting_device_rotation_direction = Some("NONE".to_string());
            cp.source_to_surface_distance = (ssd_mm.is_finite() && ssd_mm > 0.0).then_some(ssd_mm);
            cp.patient_support_angle = Some(control_point_input.couch);
            cp.patient_support_rotation_direction = Some("NONE".to_string());
            cp.isocenter_position = control_point_input
                .isocenter_position
                .clone()
                .or_else(|| Some(iso_center.clone()));
            cp.gantry_rotation_direction = Some(gantryrotdir.to_string());
            cp.table_top_vertical_position = control_point_input.table_top_vertical_position;
            cp.table_top_longitudinal_position =
                control_point_input.table_top_longitudinal_position;
            cp.table_top_lateral_position = control_point_input.table_top_lateral_position;
            cp.table_top_pitch_angle = control_point_input.table_top_pitch_angle;
            cp.table_top_roll_angle = control_point_input.table_top_roll_angle;
            if has_wedge {
                cp.wedge_position = Some("IN".to_string());
            }
        }
        // Eclipse writes fixed jaw positions only on the first control point;
        // later dynamic control points keep only MLC/geometry. This matches the
        // official IMRT/RA exports and the static-beam terminal CP behavior.
        if j == 0 {
            cp.device_positions
                .extend(control_point_jaw_device_positions(
                    control_point_input,
                    has_x_jaws,
                    device_types,
                ));
        }
        // Eclipse writes the (constant) MLC positions of a static beam only
        // on the first control point, while dynamic beams carry per-control-
        // point MLC positions. Mirror that behaviour.
        if has_mlc && (j == 0 || !is_static) {
            cp.device_positions.push(PreparedDevicePosition {
                device_type: "MLCX".to_string(),
                leaf_jaw_positions: cp_leafpositions
                    .iter()
                    .copied()
                    .map(format_position_value)
                    .collect(),
            });
        }
        out.push(cp);
    }
    out
}

fn valid_dose_rate_set(value: f64) -> Option<f64> {
    (value.is_finite() && value > 0.0).then_some(value)
}

fn control_point_jaw_device_positions(
    control_point: &ControlPointInput,
    has_x_jaws: bool,
    device_types: Option<&Vec<String>>,
) -> Vec<PreparedDevicePosition> {
    let y1 = -control_point.bottom_jaw_position * 10.0;
    let y2 = control_point.top_jaw_position * 10.0;
    let x1 = -control_point.left_jaw_position * 10.0;
    let x2 = control_point.right_jaw_position * 10.0;
    if let Some(device_types) = device_types {
        return device_types
            .iter()
            .filter_map(|device_type| {
                let normalized = device_type.to_ascii_uppercase();
                let positions = match normalized.as_str() {
                    "X" => symmetric_jaw_positions(x1, x2),
                    "Y" => symmetric_jaw_positions(y1, y2),
                    "ASYMX" => vec![format_position_value(x1), format_position_value(x2)],
                    "ASYMY" => vec![format_position_value(y1), format_position_value(y2)],
                    _ => return None,
                };
                Some(PreparedDevicePosition {
                    device_type: normalized,
                    leaf_jaw_positions: positions,
                })
            })
            .collect();
    }
    let mut positions = Vec::with_capacity(2);
    if has_x_jaws {
        positions.push(PreparedDevicePosition {
            device_type: "ASYMX".to_string(),
            leaf_jaw_positions: vec![format_position_value(x1), format_position_value(x2)],
        });
    }
    positions.push(PreparedDevicePosition {
        device_type: "ASYMY".to_string(),
        leaf_jaw_positions: vec![format_position_value(y1), format_position_value(y2)],
    });
    positions
}

fn symmetric_jaw_positions(first: f64, second: f64) -> Vec<String> {
    let extent = first.abs().max(second.abs());
    vec![
        format_position_value(-extent),
        format_position_value(extent),
    ]
}

fn first_number_text(text: &str) -> Option<String> {
    let mut buffer = String::new();
    let mut seen = false;
    for ch in text.chars() {
        if ch.is_ascii_digit() || matches!(ch, '+' | '-' | '.') {
            buffer.push(ch);
            seen = true;
        } else if seen {
            break;
        }
    }
    if buffer.is_empty() {
        None
    } else {
        Some(buffer)
    }
}

fn format_weight_value(value: f64) -> String {
    format_dicom_decimal(value)
}

fn format_position_value(value: f64) -> String {
    format_dicom_decimal(value)
}

/// Explicit opt-in metadata policy; the default preserves existing TPS writers.
#[derive(Default)]
pub struct RtPlanWritePolicy {
    pub empty_unknown_table_positions: bool,
    pub source_dose_references: Option<Vec<SourceDoseReference>>,
    pub beam_reference_coefficients: std::collections::BTreeMap<usize, Vec<(usize, f64)>>,
    pub varian_reference_uids: bool,
    pub varian_patient_volume_ids: std::collections::BTreeMap<usize, String>,
    pub tolerance_tables: Vec<SourceToleranceTable>,
    pub beam_tolerance_numbers: std::collections::BTreeMap<usize, usize>,
    pub mean_dose_point_depths_mm: std::collections::BTreeMap<usize, [f32; 2]>,
    pub varian_delivery_limit_minutes: std::collections::BTreeMap<usize, f64>,
    pub delivery_duration_seconds: std::collections::BTreeMap<usize, f64>,
    pub object_metadata: Option<crate::dicom_io::RtObjectWriteMetadata>,
    pub dose_point_ssd_mm: std::collections::BTreeMap<usize, f64>,
    pub planned_image_sid_mm: std::collections::BTreeMap<usize, f64>,
    pub source_study: Option<crate::dicom_io::SourceStudyMetadata>,
    pub single_patient_setup: bool,
    pub native_pinnacle_cp_defaults: bool,
    pub omit_dose_references: bool,
    pub source_to_device_mm: [Option<f64>; 3],
    pub institution_name: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct SourceToleranceTable {
    pub number: usize,
    pub label: String,
    pub values: std::collections::BTreeMap<Tag, f64>,
    pub devices: std::collections::BTreeMap<String, f64>,
}

pub struct SourceDoseReference {
    pub number: usize,
    pub uid: Option<String>,
    pub description: String,
    pub coordinates: Option<[f64; 3]>,
    pub target: bool,
    pub prescription_dose: Option<f64>,
    pub maximum_dose: Option<f64>,
}

pub fn write_rtplan_file(
    request: &WriteRtPlanRequest,
    prepared: &PrepareRtPlanResponse,
) -> Result<(), String> {
    write_rtplan_file_with_policy(request, prepared, &RtPlanWritePolicy::default())
}

pub fn write_rtplan_file_with_policy(
    request: &WriteRtPlanRequest,
    prepared: &PrepareRtPlanResponse,
    policy: &RtPlanWritePolicy,
) -> Result<(), String> {
    let mut object = InMemDicomObject::new_empty();
    if !policy.tolerance_tables.is_empty() {
        let mut tables = Vec::new();
        let mut numbers = std::collections::BTreeSet::new();
        for source in &policy.tolerance_tables {
            if source.number == 0 || !numbers.insert(source.number) {
                return Err("Invalid or duplicate tolerance table number".to_string());
            }
            let mut item = InMemDicomObject::new_empty();
            put_string_inmem(
                &mut item,
                Tag(0x300A, 0x0042),
                VR::IS,
                source.number.to_string(),
            );
            put_string_inmem(&mut item, Tag(0x300A, 0x0043), VR::SH, source.label.clone());
            for (tag, value) in &source.values {
                if !value.is_finite() || *value < 0.0 {
                    return Err("Invalid tolerance value".to_string());
                }
                put_string_inmem(&mut item, *tag, VR::DS, decimal_string(*value));
            }
            let mut devices = Vec::new();
            for (kind, value) in &source.devices {
                if !value.is_finite() || *value < 0.0 {
                    return Err("Invalid device tolerance".to_string());
                }
                let mut device = InMemDicomObject::new_empty();
                put_string_inmem(
                    &mut device,
                    RT_BEAM_LIMITING_DEVICE_TYPE_TAG,
                    VR::CS,
                    kind.clone(),
                );
                put_string_inmem(
                    &mut device,
                    Tag(0x300A, 0x004A),
                    VR::DS,
                    decimal_string(*value),
                );
                devices.push(device);
            }
            if !devices.is_empty() {
                put_sequence_inmem(&mut item, Tag(0x300A, 0x0048), devices);
            }
            tables.push(item);
        }
        if policy.beam_tolerance_numbers.iter().any(|(beam, number)| {
            !numbers.contains(number)
                || !prepared
                    .beams
                    .iter()
                    .any(|item| item.dicom_beam_number == *beam)
        }) {
            return Err("Unresolved beam tolerance reference".to_string());
        }
        put_sequence_inmem(&mut object, Tag(0x300A, 0x0040), tables);
    } else if !policy.beam_tolerance_numbers.is_empty() {
        return Err("Beam tolerance references have no definitions".to_string());
    }
    let dicom_meta = &prepared.dicom_meta;
    let dataset_meta = &prepared.dataset_meta;

    put_string_inmem(
        &mut object,
        tags::SPECIFIC_CHARACTER_SET,
        VR::CS,
        dicom_meta.specific_character_set.clone(),
    );
    put_string_inmem(
        &mut object,
        tags::INSTANCE_CREATION_DATE,
        VR::DA,
        request.instance_creation_date.clone(),
    );
    put_string_inmem(
        &mut object,
        tags::INSTANCE_CREATION_TIME,
        VR::TM,
        dicom_meta.instance_creation_time.clone(),
    );
    put_string_inmem(
        &mut object,
        tags::SOP_CLASS_UID,
        VR::UI,
        dicom_meta.sop_class_uid.clone(),
    );
    put_string_inmem(
        &mut object,
        tags::SOP_INSTANCE_UID,
        VR::UI,
        request.plan_instance_uid.clone(),
    );
    put_string_inmem(
        &mut object,
        tags::STUDY_DATE,
        VR::DA,
        request.study_date.clone(),
    );
    put_string_inmem(
        &mut object,
        tags::STUDY_TIME,
        VR::TM,
        request.study_time.clone(),
    );
    put_string_inmem(&mut object, tags::ACCESSION_NUMBER, VR::SH, String::new());
    put_string_inmem(
        &mut object,
        tags::MANUFACTURER,
        VR::LO,
        dicom_meta.manufacturer.clone(),
    );
    put_string_inmem(
        &mut object,
        tags::MANUFACTURER_MODEL_NAME,
        VR::LO,
        dicom_meta.manufacturer_model_name.clone(),
    );
    put_string_inmem(
        &mut object,
        tags::MODALITY,
        VR::CS,
        dicom_meta.modality.clone(),
    );
    put_string_inmem(
        &mut object,
        tags::REFERRING_PHYSICIAN_NAME,
        VR::PN,
        String::new(),
    );
    put_string_inmem(
        &mut object,
        tags::STATION_NAME,
        VR::SH,
        dicom_meta.station_name.clone(),
    );
    put_string_inmem(
        &mut object,
        tags::OPERATORS_NAME,
        VR::PN,
        request.operators_name.clone(),
    );
    if !request.software_versions.is_empty() {
        put_string_inmem(
            &mut object,
            tags::SOFTWARE_VERSIONS,
            VR::LO,
            request.software_versions.join("\\"),
        );
    }
    put_string_inmem(
        &mut object,
        tags::PHYSICIANS_OF_RECORD,
        VR::PN,
        request.physicians_of_record.clone(),
    );

    if !request.struct_instance_uid.trim().is_empty() {
        let mut referenced_structure = InMemDicomObject::new_empty();
        put_string_inmem(
            &mut referenced_structure,
            REFERENCED_SOP_CLASS_UID_TAG,
            VR::UI,
            dicom_meta.referenced_rtstruct_sop_class_uid.clone(),
        );
        put_string_inmem(
            &mut referenced_structure,
            REFERENCED_SOP_INSTANCE_UID_TAG,
            VR::UI,
            request.struct_instance_uid.clone(),
        );
        put_sequence_inmem(
            &mut object,
            REFERENCED_STRUCTURE_SET_SEQUENCE_TAG,
            vec![referenced_structure],
        );
    }

    put_string_inmem(
        &mut object,
        tags::PATIENT_NAME,
        VR::PN,
        request.patient_name.clone(),
    );
    put_string_inmem(
        &mut object,
        tags::PATIENT_ID,
        VR::LO,
        request.patient_id.clone(),
    );
    put_string_inmem(
        &mut object,
        tags::PATIENT_BIRTH_DATE,
        VR::DA,
        request.patient_birth_date.clone(),
    );
    put_string_inmem(
        &mut object,
        tags::PATIENT_SEX,
        VR::CS,
        request.patient_sex.clone(),
    );
    put_string_inmem(
        &mut object,
        tags::STUDY_ID,
        VR::SH,
        request.study_id.clone(),
    );
    put_string_inmem(
        &mut object,
        tags::STUDY_INSTANCE_UID,
        VR::UI,
        request.study_instance_uid.clone(),
    );
    put_string_inmem(
        &mut object,
        tags::SERIES_INSTANCE_UID,
        VR::UI,
        generate_dicom_series_uid(RTPLAN_MODALITY, &request.plan_instance_uid),
    );
    put_string_inmem(&mut object, tags::SERIES_NUMBER, VR::IS, "1".to_string());
    put_string_inmem(
        &mut object,
        tags::FRAME_OF_REFERENCE_UID,
        VR::UI,
        request.frame_of_reference_uid.clone(),
    );
    put_string_inmem(
        &mut object,
        tags::POSITION_REFERENCE_INDICATOR,
        VR::LO,
        String::new(),
    );
    put_string_inmem(
        &mut object,
        RTPLAN_LABEL_TAG,
        VR::SH,
        request.rtplan_label.clone(),
    );
    put_string_inmem(
        &mut object,
        RTPLAN_NAME_TAG,
        VR::LO,
        request.rtplan_name.clone(),
    );
    put_string_inmem(
        &mut object,
        RTPLAN_DESCRIPTION_TAG,
        VR::ST,
        request.rtplan_description.clone(),
    );
    put_string_inmem(
        &mut object,
        RTPLAN_DATE_TAG,
        VR::DA,
        if request.rtplan_date.trim().is_empty() {
            request.study_date.clone()
        } else {
            request.rtplan_date.clone()
        },
    );
    put_string_inmem(
        &mut object,
        RTPLAN_TIME_TAG,
        VR::TM,
        if request.rtplan_time.trim().is_empty() {
            request.study_time.clone()
        } else {
            request.rtplan_time.clone()
        },
    );
    if !request.rtplan_intent.trim().is_empty() {
        put_string_inmem(
            &mut object,
            RTPLAN_INTENT_TAG,
            VR::CS,
            request.rtplan_intent.clone(),
        );
    }
    put_string_inmem(
        &mut object,
        RTPLAN_GEOMETRY_TAG,
        VR::CS,
        dataset_meta.rtplan_geometry.clone(),
    );
    put_string_inmem(
        &mut object,
        tags::APPROVAL_STATUS,
        VR::CS,
        if request.approval_status.trim().is_empty() {
            dataset_meta.approval_status.clone()
        } else {
            request.approval_status.clone()
        },
    );
    let dose_references = if let Some(references) = &policy.source_dose_references {
        build_source_dose_references(references, &policy.varian_patient_volume_ids)?
    } else if policy.omit_dose_references {
        Vec::new()
    } else {
        build_dose_reference_items(
            &request.prepare_request.prescriptions,
            &request.prepare_request.dose_reference_points,
        )
    };
    let has_dose_reference = !dose_references.is_empty();
    if has_dose_reference {
        put_sequence_inmem(&mut object, DOSE_REFERENCE_SEQUENCE_TAG, dose_references);
    }

    let mut referenced_beams = Vec::new();
    let mut beam_items = Vec::new();
    let mut patient_setups = Vec::new();
    for beam in &prepared.beams {
        let beam_number = beam.dicom_beam_number;
        let mut reference = build_referenced_beam_item(beam_number, beam);
        if let Some(uid) = &beam.referenced_dose_reference_uid {
            crate::validate_dicom_uid(uid, "ReferencedDoseReferenceUID")?;
            put_string_inmem(&mut reference, Tag(0x300A, 0x0083), VR::UI, uid.clone());
            if policy.varian_reference_uids {
                put_string_inmem(
                    &mut reference,
                    Tag(0x3249, 0x0010),
                    VR::LO,
                    "Varian Medical Systems VISION 3249".to_string(),
                );
                put_string_inmem(&mut reference, Tag(0x3249, 0x1010), VR::UI, uid.clone());
            }
        }
        if let Some(ssd) = policy.dose_point_ssd_mm.get(&beam_number) {
            put_float_inmem(&mut reference, Tag(0x300A, 0x008A), VR::FL, *ssd as f32);
        }
        if let Some(depths) = policy.mean_dose_point_depths_mm.get(&beam_number) {
            put_float_inmem(&mut reference, Tag(0x300A, 0x0088), VR::FL, depths[0]);
            put_float_inmem(&mut reference, Tag(0x300A, 0x0089), VR::FL, depths[1]);
        }
        if let Some(seconds) = policy.delivery_duration_seconds.get(&beam_number) {
            reference.put(DataElement::new(
                Tag(0x300A, 0x00C5),
                VR::FD,
                PrimitiveValue::F64(vec![*seconds].into()),
            ));
        }
        if let Some(minutes) = policy.varian_delivery_limit_minutes.get(&beam_number) {
            // Opt-in native Varian contract, with verified semantics and units.
            // These are newly calculated values, not copied opaque bytes.
            put_string_inmem(
                &mut reference,
                Tag(0x3249, 0x0010),
                VR::LO,
                "Varian Medical Systems VISION 3249".to_string(),
            );
            put_string_inmem(
                &mut reference,
                Tag(0x3249, 0x1000),
                VR::DS,
                decimal_string(*minutes),
            );
        }
        if let Some(coefficients) = policy
            .beam_reference_coefficients
            .get(&beam_number)
            .filter(|_| policy.source_dose_references.is_none())
        {
            let items = coefficients
                .iter()
                .map(|(number, _)| {
                    let mut item = InMemDicomObject::new_empty();
                    put_string_inmem(&mut item, Tag(0x300C, 0x0051), VR::IS, number.to_string());
                    item
                })
                .collect::<Vec<_>>();
            put_sequence_inmem(&mut reference, Tag(0x300C, 0x0050), items);
        }
        referenced_beams.push((beam_number, reference));
        let setup_number = if policy.single_patient_setup {
            1
        } else {
            beam_number
        };
        beam_items.push(build_beam_item(
            beam_number,
            setup_number,
            beam,
            has_dose_reference,
            policy,
        ));
        if !policy.single_patient_setup || patient_setups.is_empty() {
            patient_setups.push(build_patient_setup_item(setup_number, dataset_meta));
        }
    }

    let fraction_group_items = if prepared.fraction_groups.is_empty() {
        // Legacy fallback for callers that do not populate fraction_groups:
        // preserve the historical single-group shape.
        let mut group = InMemDicomObject::new_empty();
        put_string_inmem(
            &mut group,
            FRACTION_GROUP_NUMBER_TAG,
            VR::IS,
            dataset_meta.fraction_group_number.to_string(),
        );
        put_string_inmem(
            &mut group,
            NUMBER_OF_FRACTIONS_PLANNED_TAG,
            VR::IS,
            prepared.num_fractions.to_string(),
        );
        put_string_inmem(
            &mut group,
            NUMBER_OF_BEAMS_TAG,
            VR::IS,
            prepared.beam_count.to_string(),
        );
        put_string_inmem(
            &mut group,
            NUMBER_OF_BRACHY_APPLICATION_SETUPS_TAG,
            VR::IS,
            dataset_meta.number_of_brachy_application_setups.clone(),
        );
        put_sequence_inmem(
            &mut group,
            REFERENCED_BEAM_SEQUENCE_TAG,
            referenced_beams
                .into_iter()
                .map(|(_, reference)| reference)
                .collect(),
        );
        vec![group]
    } else {
        let mut partitioned: Vec<Vec<InMemDicomObject>> = prepared
            .fraction_groups
            .iter()
            .map(|group| Vec::with_capacity(group.beam_numbers.len()))
            .collect();
        for (beam_number, reference) in referenced_beams {
            if let Some(group_index) = prepared
                .fraction_groups
                .iter()
                .position(|group| group.beam_numbers.contains(&beam_number))
            {
                partitioned[group_index].push(reference);
            }
        }
        prepared
            .fraction_groups
            .iter()
            .zip(partitioned)
            .map(|(group, references)| {
                let mut item = InMemDicomObject::new_empty();
                put_string_inmem(
                    &mut item,
                    FRACTION_GROUP_NUMBER_TAG,
                    VR::IS,
                    group.fraction_group_number.to_string(),
                );
                put_string_inmem(
                    &mut item,
                    NUMBER_OF_FRACTIONS_PLANNED_TAG,
                    VR::IS,
                    group.number_of_fractions_planned.to_string(),
                );
                put_string_inmem(
                    &mut item,
                    NUMBER_OF_BEAMS_TAG,
                    VR::IS,
                    group.beam_numbers.len().to_string(),
                );
                put_string_inmem(
                    &mut item,
                    NUMBER_OF_BRACHY_APPLICATION_SETUPS_TAG,
                    VR::IS,
                    dataset_meta.number_of_brachy_application_setups.clone(),
                );
                put_sequence_inmem(&mut item, REFERENCED_BEAM_SEQUENCE_TAG, references);
                item
            })
            .collect()
    };

    put_sequence_inmem(
        &mut object,
        FRACTION_GROUP_SEQUENCE_TAG,
        fraction_group_items,
    );
    put_sequence_inmem(&mut object, BEAM_SEQUENCE_TAG, beam_items);
    put_sequence_inmem(&mut object, PATIENT_SETUP_SEQUENCE_TAG, patient_setups);

    if let Some(parent) = Path::new(&request.output_file).parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|error| format!("Failed to create {}: {}", parent.display(), error))?;
        }
    }

    if let Some(study) = &policy.source_study {
        study.write_to(&mut object);
    }
    if let Some(metadata) = &policy.object_metadata {
        metadata.write_to(&mut object);
    }
    let file_object = object
        .with_meta(
            FileMetaTableBuilder::new()
                .transfer_syntax(&dicom_meta.transfer_syntax_uid)
                .media_storage_sop_class_uid(&dicom_meta.sop_class_uid)
                .media_storage_sop_instance_uid(&request.plan_instance_uid)
                .implementation_class_uid(&dicom_meta.implementation_class_uid)
                .implementation_version_name(if policy.object_metadata.is_some() {
                    "PMS_RUST_01_00"
                } else {
                    &dicom_meta.implementation_version_name
                }),
        )
        .map_err(|error| format!("Failed to build RTPLAN file meta: {}", error))?;
    file_object
        .write_to_file(&request.output_file)
        .map_err(|error| {
            format!(
                "Failed to write RTPLAN file {}: {}",
                request.output_file, error
            )
        })?;
    Ok(())
}

fn build_referenced_beam_item(beam_number: usize, beam: &PreparedBeam) -> InMemDicomObject {
    let mut object = InMemDicomObject::new_empty();
    put_string_inmem(
        &mut object,
        REFERENCED_BEAM_NUMBER_TAG,
        VR::IS,
        beam_number.to_string(),
    );
    if beam.beam_dose_specification_point.len() >= 3 {
        put_string_inmem(
            &mut object,
            BEAM_DOSE_SPECIFICATION_POINT_TAG,
            VR::DS,
            join_assigned_float_values(&beam.beam_dose_specification_point),
        );
    }
    if let Some(beam_dose) = beam.beam_dose {
        put_string_inmem(
            &mut object,
            BEAM_DOSE_TAG,
            VR::DS,
            assigned_float_string(beam_dose),
        );
    }
    if let Some(beam_meterset) = beam.beam_meterset {
        put_string_inmem(
            &mut object,
            BEAM_METERSET_TAG,
            VR::DS,
            assigned_float_string(beam_meterset),
        );
    }
    object
}

fn build_source_dose_references(
    references: &[SourceDoseReference],
    patient_volume_ids: &std::collections::BTreeMap<usize, String>,
) -> Result<Vec<InMemDicomObject>, String> {
    let mut items = Vec::new();
    let mut numbers = std::collections::BTreeSet::new();
    for source in references {
        if source.number == 0 || !numbers.insert(source.number) {
            return Err("Invalid source dose reference number".to_string());
        }
        let mut item = InMemDicomObject::new_empty();
        put_string_inmem(
            &mut item,
            DOSE_REFERENCE_NUMBER_TAG,
            VR::IS,
            source.number.to_string(),
        );
        if let Some(uid) = &source.uid {
            crate::validate_dicom_uid(uid, "DoseReferenceUID")?;
            put_string_inmem(&mut item, Tag(0x300A, 0x0013), VR::UI, uid.clone());
        }
        put_string_inmem(
            &mut item,
            Tag(0x300A, 0x0016),
            VR::LO,
            source.description.clone(),
        );
        if let Some(volume) = patient_volume_ids
            .get(&source.number)
            .filter(|value| !value.trim().is_empty())
        {
            put_string_inmem(
                &mut item,
                Tag(0x3267, 0x0010),
                VR::LO,
                "Varian Medical Systems VISION 3267".to_string(),
            );
            put_string_inmem(&mut item, Tag(0x3267, 0x1000), VR::LO, volume.clone());
        }
        put_string_inmem(
            &mut item,
            DOSE_REFERENCE_STRUCTURE_TYPE_TAG,
            VR::CS,
            if source.coordinates.is_some() {
                "COORDINATES"
            } else {
                "SITE"
            }
            .to_string(),
        );
        put_string_inmem(
            &mut item,
            DOSE_REFERENCE_TYPE_TAG,
            VR::CS,
            if source.target {
                "TARGET"
            } else {
                "ORGAN_AT_RISK"
            }
            .to_string(),
        );
        if let Some(coordinates) = source.coordinates {
            if coordinates.iter().any(|value| !value.is_finite()) {
                return Err("Non-finite source reference coordinates".to_string());
            }
            put_string_inmem(
                &mut item,
                DOSE_REFERENCE_POINT_COORDINATES_TAG,
                VR::DS,
                join_assigned_float_values(&coordinates),
            );
        }
        for (tag, value) in [
            (
                Tag(0x300A, 0x0026),
                source.prescription_dose.filter(|_| source.target),
            ),
            (
                if source.target {
                    Tag(0x300A, 0x0027)
                } else {
                    Tag(0x300A, 0x002C)
                },
                source.maximum_dose,
            ),
            (
                Tag(0x300A, 0x0023),
                source.maximum_dose.filter(|_| source.target),
            ),
        ] {
            if let Some(value) = value {
                if !value.is_finite() || value < 0.0 {
                    return Err("Invalid source reference dose limit".to_string());
                }
                put_string_inmem(&mut item, tag, VR::DS, assigned_float_string(value));
            }
        }
        items.push(item);
    }
    Ok(items)
}

fn build_dose_reference_items(
    prescriptions: &[Prescription],
    points: &[DoseReferencePoint],
) -> Vec<InMemDicomObject> {
    let mut items = prescriptions
        .iter()
        .enumerate()
        .map(|(index, prescription)| {
            let mut object = InMemDicomObject::new_empty();
            put_string_inmem(
                &mut object,
                DOSE_REFERENCE_NUMBER_TAG,
                VR::IS,
                (index + 1).to_string(),
            );
            put_string_inmem(
                &mut object,
                DOSE_REFERENCE_STRUCTURE_TYPE_TAG,
                VR::CS,
                prescription_structure_type(prescription),
            );
            put_string_inmem(
                &mut object,
                DOSE_REFERENCE_TYPE_TAG,
                VR::CS,
                "TARGET".to_string(),
            );
            put_string_inmem(
                &mut object,
                DOSE_REFERENCE_DESCRIPTION_TAG,
                VR::LO,
                prescription_reference_description(prescription),
            );
            if let Some(roi_number) = prescription
                .referenced_roi_number
                .filter(|roi_number| *roi_number > 0)
            {
                put_string_inmem(
                    &mut object,
                    REFERENCED_ROI_NUMBER_TAG,
                    VR::IS,
                    roi_number.to_string(),
                );
            }
            if let Some(target_dose_gy) = prescription_target_dose_gy(prescription) {
                put_string_inmem(
                    &mut object,
                    TARGET_PRESCRIPTION_DOSE_TAG,
                    VR::DS,
                    assigned_float_string(target_dose_gy),
                );
            }
            object
        })
        .collect::<Vec<_>>();
    let offset = items.len();
    for (index, point) in points.iter().enumerate() {
        if point.coordinates_mm.len() < 3 {
            continue;
        }
        let mut object = InMemDicomObject::new_empty();
        put_string_inmem(
            &mut object,
            DOSE_REFERENCE_NUMBER_TAG,
            VR::IS,
            (offset + index + 1).to_string(),
        );
        put_string_inmem(
            &mut object,
            DOSE_REFERENCE_STRUCTURE_TYPE_TAG,
            VR::CS,
            "COORDINATES".to_string(),
        );
        put_string_inmem(
            &mut object,
            DOSE_REFERENCE_POINT_COORDINATES_TAG,
            VR::DS,
            join_assigned_float_values(&point.coordinates_mm[..3]),
        );
        put_string_inmem(
            &mut object,
            DOSE_REFERENCE_TYPE_TAG,
            VR::CS,
            if point.reference_type.trim().is_empty() {
                "TARGET".to_string()
            } else {
                point.reference_type.trim().to_ascii_uppercase()
            },
        );
        items.push(object);
    }
    items
}

fn prescription_structure_type(prescription: &Prescription) -> String {
    match prescription
        .prescription_type
        .as_deref()
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        value if value.contains("point") => "POINT".to_string(),
        value if value.contains("volume") => "VOLUME".to_string(),
        _ if prescription.dose_volume.unwrap_or(0.0) > 0.0 => "VOLUME".to_string(),
        _ if prescription.dose_absolute_volume.unwrap_or(0.0) > 0.0 => "VOLUME".to_string(),
        _ => "SITE".to_string(),
    }
}

fn prescription_target_dose_gy(prescription: &Prescription) -> Option<f64> {
    prescription
        .dose_value
        .filter(|value| *value > 0.0)
        .map(|value| value / 100.0)
}

fn prescription_reference_description(prescription: &Prescription) -> String {
    let mut description = if !prescription.name.trim().is_empty() {
        prescription.name.clone()
    } else {
        prescription
            .prescription_type
            .clone()
            .unwrap_or_else(|| "Prescription".to_string())
    };

    let mut suffixes = Vec::new();
    if let Some(volume) = prescription.dose_volume.filter(|value| *value > 0.0) {
        suffixes.push(format!("{}%", decimal_string(volume)));
    }
    if let Some(level) = prescription
        .relative_prescription_level
        .filter(|value| *value > 0.0)
    {
        suffixes.push(format!("level {}", decimal_string(level)));
    }
    if !suffixes.is_empty() && !description.contains('@') {
        description.push_str(" @ ");
        description.push_str(&suffixes.join(", "));
    }

    description
}

fn build_patient_setup_item(
    beam_number: usize,
    dataset_meta: &PlanDatasetMeta,
) -> InMemDicomObject {
    let mut object = InMemDicomObject::new_empty();
    put_string_inmem(
        &mut object,
        tags::PATIENT_POSITION,
        VR::CS,
        dataset_meta.patient_position.clone(),
    );
    put_string_inmem(
        &mut object,
        PATIENT_SETUP_NUMBER_TAG,
        VR::IS,
        beam_number.to_string(),
    );
    object
}

fn build_beam_item(
    beam_number: usize,
    setup_number: usize,
    beam: &PreparedBeam,
    has_dose_reference: bool,
    policy: &RtPlanWritePolicy,
) -> InMemDicomObject {
    let mut object = InMemDicomObject::new_empty();
    if let Some(number) = policy.beam_tolerance_numbers.get(&beam_number) {
        put_string_inmem(&mut object, Tag(0x300C, 0x00A0), VR::IS, number.to_string());
    }
    if let Some(id) = &beam.block_tray_id {
        put_string_inmem(&mut object, BLOCK_TRAY_ID_TAG, VR::SH, id.clone());
    }
    if let Some(factor) = beam
        .total_block_tray_factor
        .filter(|value| value.is_finite())
    {
        put_string_inmem(
            &mut object,
            TOTAL_BLOCK_TRAY_FACTOR_TAG,
            VR::DS,
            decimal_string(factor),
        );
    }
    if let Some(distance) = beam
        .source_to_block_tray_distance_mm
        .filter(|value| value.is_finite() && *value > 0.0)
    {
        put_string_inmem(
            &mut object,
            SOURCE_TO_BLOCK_TRAY_DISTANCE_TAG,
            VR::DS,
            decimal_string(distance),
        );
    }
    put_string_inmem(
        &mut object,
        tags::MANUFACTURER,
        VR::LO,
        beam.manufacturer.clone(),
    );
    put_string_inmem(
        &mut object,
        BEAM_NUMBER_TAG,
        VR::IS,
        beam_number.to_string(),
    );
    put_string_inmem(
        &mut object,
        TREATMENT_DELIVERY_TYPE_TAG,
        VR::CS,
        beam.treatment_delivery_type.clone(),
    );
    put_string_inmem(
        &mut object,
        REFERENCED_PATIENT_SETUP_NUMBER_TAG,
        VR::IS,
        setup_number.to_string(),
    );
    if let Some(institution) = &policy.institution_name {
        put_string_inmem(
            &mut object,
            tags::INSTITUTION_NAME,
            VR::LO,
            institution.clone(),
        );
    }
    if let Some(sid) = policy.planned_image_sid_mm.get(&beam_number) {
        let mut image = InMemDicomObject::new_empty();
        put_string_inmem(
            &mut image,
            Tag(0x3002, 0x000C),
            VR::CS,
            "NORMAL".to_string(),
        );
        put_string_inmem(&mut image, Tag(0x3002, 0x0012), VR::DS, "0\\0".to_string());
        put_string_inmem(
            &mut image,
            Tag(0x3002, 0x0026),
            VR::DS,
            decimal_string(*sid),
        );
        put_sequence_inmem(&mut object, Tag(0x300A, 0x00CA), vec![image]);
    }
    if let Some(source_axis_distance) = beam.source_axis_distance.as_ref() {
        put_string_inmem(
            &mut object,
            SOURCE_AXIS_DISTANCE_TAG,
            VR::DS,
            source_axis_distance.clone(),
        );
    }
    put_string_inmem(
        &mut object,
        FINAL_CUMULATIVE_METERSET_WEIGHT_TAG,
        VR::DS,
        beam.final_cumulative_meterset_weight.clone(),
    );
    put_string_inmem(
        &mut object,
        PRIMARY_DOSIMETER_UNIT_TAG,
        VR::CS,
        beam.primary_dosimeter_unit.clone(),
    );

    if !beam.primary_fluence_mode.is_empty() {
        let mut fluence_mode = InMemDicomObject::new_empty();
        put_string_inmem(
            &mut fluence_mode,
            FLUENCE_MODE_TAG,
            VR::CS,
            beam.primary_fluence_mode.clone(),
        );
        if let Some(id) = &beam.primary_fluence_mode_id {
            put_string_inmem(&mut fluence_mode, tags::FLUENCE_MODE_ID, VR::SH, id.clone());
        }
        put_sequence_inmem(
            &mut object,
            PRIMARY_FLUENCE_MODE_SEQUENCE_TAG,
            vec![fluence_mode],
        );
    }

    put_string_inmem(&mut object, BEAM_NAME_TAG, VR::LO, beam.beam_name.clone());
    if let Some(description) = beam.beam_description.as_ref() {
        put_string_inmem(
            &mut object,
            BEAM_DESCRIPTION_TAG,
            VR::LO,
            description.clone(),
        );
    }
    put_string_inmem(
        &mut object,
        RADIATION_TYPE_TAG,
        VR::CS,
        beam.radiation_type.clone(),
    );
    put_string_inmem(&mut object, BEAM_TYPE_TAG, VR::CS, beam.beam_type.clone());
    put_string_inmem(
        &mut object,
        TREATMENT_MACHINE_NAME_TAG,
        VR::SH,
        beam.treatment_machine_name.clone(),
    );
    put_string_inmem(
        &mut object,
        NUMBER_OF_CONTROL_POINTS_TAG,
        VR::IS,
        beam.number_of_control_points.to_string(),
    );
    put_string_inmem(
        &mut object,
        NUMBER_OF_WEDGES_TAG,
        VR::IS,
        beam.number_of_wedges.to_string(),
    );
    put_string_inmem(
        &mut object,
        NUMBER_OF_COMPENSATORS_TAG,
        VR::IS,
        beam.number_of_compensators.clone(),
    );
    put_string_inmem(
        &mut object,
        NUMBER_OF_BOLI_TAG,
        VR::IS,
        beam.number_of_boli.clone(),
    );
    put_string_inmem(
        &mut object,
        NUMBER_OF_BLOCKS_TAG,
        VR::IS,
        beam.blocks.len().to_string(),
    );
    if !beam.blocks.is_empty() {
        let block_items = beam
            .blocks
            .iter()
            .map(|block| {
                let mut item = InMemDicomObject::new_empty();
                put_string_inmem(
                    &mut item,
                    BLOCK_NUMBER_TAG,
                    VR::IS,
                    block.block_number.to_string(),
                );
                // Pinnacle BeamModifier always defines the exposed aperture
                // (InsideMode=Expose / OutsideMode=Block), so blocks are
                // exported as APERTURE. BlockType is Type 1.
                put_string_inmem(&mut item, BLOCK_TYPE_TAG, VR::CS, "APERTURE".to_string());
                if let Some(name) = block.block_name.as_ref().filter(|value| !value.is_empty()) {
                    put_string_inmem(&mut item, BLOCK_NAME_TAG, VR::LO, name.clone());
                }
                if let Some(material) = block.material_id.as_ref().filter(|value| !value.is_empty())
                {
                    put_string_inmem(&mut item, MATERIAL_ID_TAG, VR::SH, material.clone());
                }
                if let Some(thickness) = block.thickness_mm.filter(|value| value.is_finite()) {
                    put_string_inmem(
                        &mut item,
                        BLOCK_THICKNESS_TAG,
                        VR::DS,
                        decimal_string(thickness),
                    );
                }
                if let Some(transmission) = block.transmission.filter(|value| value.is_finite()) {
                    put_string_inmem(
                        &mut item,
                        BLOCK_TRANSMISSION_TAG,
                        VR::DS,
                        decimal_string(transmission),
                    );
                }
                if let Some(divergence) =
                    block.divergence.as_ref().filter(|value| !value.is_empty())
                {
                    put_string_inmem(&mut item, BLOCK_DIVERGENCE_TAG, VR::CS, divergence.clone());
                }
                if let Some(position) = block
                    .mounting_position
                    .as_ref()
                    .filter(|value| !value.is_empty())
                {
                    put_string_inmem(
                        &mut item,
                        BLOCK_MOUNTING_POSITION_TAG,
                        VR::CS,
                        position.clone(),
                    );
                }
                put_string_inmem(
                    &mut item,
                    BLOCK_NUMBER_OF_POINTS_TAG,
                    VR::IS,
                    block.points_mm.len().to_string(),
                );
                let block_data = block
                    .points_mm
                    .iter()
                    .flat_map(|point| {
                        [
                            assigned_float_string(point[0]),
                            assigned_float_string(point[1]),
                        ]
                    })
                    .collect::<Vec<_>>()
                    .join("\\");
                put_string_inmem(&mut item, BLOCK_DATA_TAG, VR::DS, block_data);
                item
            })
            .collect::<Vec<_>>();
        put_sequence_inmem(&mut object, BLOCK_SEQUENCE_TAG, block_items);
    }

    if let Some(wedge) = beam.wedge.as_ref() {
        let mut wedge_item = InMemDicomObject::new_empty();
        put_string_inmem(&mut wedge_item, WEDGE_NUMBER_TAG, VR::IS, "1".to_string());
        put_string_inmem(
            &mut wedge_item,
            WEDGE_TYPE_TAG,
            VR::CS,
            wedge.wedge_type.clone(),
        );
        put_string_inmem(
            &mut wedge_item,
            WEDGE_ANGLE_TAG,
            VR::IS,
            wedge.wedge_angle.to_string(),
        );
        put_string_inmem(
            &mut wedge_item,
            WEDGE_ID_TAG,
            VR::SH,
            wedge.wedge_id.clone(),
        );
        put_string_inmem(
            &mut wedge_item,
            WEDGE_ORIENTATION_TAG,
            VR::DS,
            wedge.wedge_orientation.clone(),
        );
        put_string_inmem(
            &mut wedge_item,
            WEDGE_FACTOR_TAG,
            VR::DS,
            wedge.wedge_factor.clone(),
        );
        put_sequence_inmem(&mut object, WEDGE_SEQUENCE_TAG, vec![wedge_item]);
    }

    let device_items = beam
        .devices
        .iter()
        .map(|device| {
            let mut item = build_device_item(device);
            let axis = match device.device_type.as_str() {
                "X" | "ASYMX" => Some(0),
                "Y" | "ASYMY" => Some(1),
                "MLCX" | "MLCY" => Some(2),
                _ => None,
            };
            if let Some(value) = device
                .source_distance_mm
                .or_else(|| axis.and_then(|i| policy.source_to_device_mm[i]))
            {
                put_string_inmem(
                    &mut item,
                    Tag(0x300A, 0x00BA),
                    VR::DS,
                    format_dicom_decimal(value),
                );
            }
            item
        })
        .collect::<Vec<_>>();
    put_sequence_inmem(&mut object, BEAM_LIMITING_DEVICE_SEQUENCE_TAG, device_items);

    let control_points = beam
        .control_points
        .iter()
        .map(|control_point| {
            let mut item = build_control_point_item(
                control_point,
                beam.is_step_shoot,
                has_dose_reference
                    && beam.treatment_delivery_type == "TREATMENT"
                    && policy.source_dose_references.is_none(),
                policy.native_pinnacle_cp_defaults,
            );
            if policy.empty_unknown_table_positions && control_point.control_point_index == 0 {
                for (tag, value) in [
                    (
                        Tag(0x300A, 0x0128),
                        control_point.table_top_vertical_position,
                    ),
                    (
                        Tag(0x300A, 0x0129),
                        control_point.table_top_longitudinal_position,
                    ),
                    (
                        Tag(0x300A, 0x012A),
                        control_point.table_top_lateral_position,
                    ),
                ] {
                    if value.is_none() {
                        put_string_inmem(&mut item, tag, VR::DS, String::new());
                    }
                }
            }
            if let Some(coefficients) = policy
                .beam_reference_coefficients
                .get(&beam_number)
                .filter(|items| !items.is_empty())
            {
                let weight = control_point
                    .cumulative_meterset_weight
                    .parse::<f64>()
                    .unwrap_or(0.0);
                let references = coefficients
                    .iter()
                    .map(|(number, coefficient)| {
                        let mut reference = InMemDicomObject::new_empty();
                        put_string_inmem(
                            &mut reference,
                            Tag(0x300C, 0x0051),
                            VR::IS,
                            number.to_string(),
                        );
                        put_string_inmem(
                            &mut reference,
                            Tag(0x300A, 0x010C),
                            VR::DS,
                            format_dicom_decimal(weight * coefficient),
                        );
                        reference
                    })
                    .collect();
                put_sequence_inmem(&mut item, Tag(0x300C, 0x0050), references);
            }
            item
        })
        .collect::<Vec<_>>();
    put_sequence_inmem(&mut object, CONTROL_POINT_SEQUENCE_TAG, control_points);
    put_private_tags_inmem(&mut object, &beam.private_tags);
    object
}

fn private_tag_vr(text: &str) -> Option<VR> {
    match text.trim().to_ascii_uppercase().as_str() {
        "AE" => Some(VR::AE),
        "AS" => Some(VR::AS),
        "CS" => Some(VR::CS),
        "DA" => Some(VR::DA),
        "DS" => Some(VR::DS),
        "DT" => Some(VR::DT),
        "IS" => Some(VR::IS),
        "LO" => Some(VR::LO),
        "LT" => Some(VR::LT),
        "OB" => Some(VR::OB),
        "SH" => Some(VR::SH),
        "ST" => Some(VR::ST),
        "TM" => Some(VR::TM),
        "UC" => Some(VR::UC),
        "UI" => Some(VR::UI),
        "UN" => Some(VR::UN),
        "UT" => Some(VR::UT),
        _ => None,
    }
}

fn put_private_tags_inmem(object: &mut InMemDicomObject, private_tags: &[PrivateTag]) {
    for private_tag in private_tags {
        let tag = Tag(private_tag.group, private_tag.element);
        let vr = private_tag_vr(&private_tag.vr).unwrap_or(VR::UN);
        if matches!(vr, VR::UN | VR::OB) {
            let mut bytes = private_tag.value.clone().into_bytes();
            if bytes.len() % 2 == 1 {
                bytes.push(0);
            }
            object.put(DataElement::new(tag, vr, PrimitiveValue::U8(bytes.into())));
            continue;
        }
        let mut text = private_tag.value.clone();
        if text.len() % 2 == 1 {
            text.push(' ');
        }
        put_string_inmem(object, tag, vr, text);
    }
}

fn build_device_item(device: &PreparedDevice) -> InMemDicomObject {
    let mut object = InMemDicomObject::new_empty();
    put_string_inmem(
        &mut object,
        RT_BEAM_LIMITING_DEVICE_TYPE_TAG,
        VR::CS,
        device.device_type.clone(),
    );
    put_string_inmem(
        &mut object,
        NUMBER_OF_LEAF_JAW_PAIRS_TAG,
        VR::IS,
        integer_string(device.number_of_leaf_jaw_pairs),
    );
    if let Some(boundaries) = device.leaf_position_boundaries.as_ref() {
        put_string_inmem(
            &mut object,
            LEAF_POSITION_BOUNDARIES_TAG,
            VR::DS,
            boundaries.join("\\"),
        );
    } else if matches!(device.device_type.as_str(), "MLCX" | "MLCY") {
        put_string_inmem(
            &mut object,
            LEAF_POSITION_BOUNDARIES_TAG,
            VR::DS,
            String::new(),
        );
    }
    object
}

fn build_control_point_item(
    control_point: &PreparedControlPoint,
    is_step_shoot: bool,
    has_dose_reference: bool,
    native_pinnacle_setup: bool,
) -> InMemDicomObject {
    let mut object = InMemDicomObject::new_empty();
    let cumulative_meterset_weight = if is_step_shoot || control_point.control_point_index > 0 {
        float_like_string(&control_point.cumulative_meterset_weight)
    } else {
        control_point.cumulative_meterset_weight.clone()
    };
    put_string_inmem(
        &mut object,
        CONTROL_POINT_INDEX_TAG,
        VR::IS,
        control_point.control_point_index.to_string(),
    );
    put_string_inmem(
        &mut object,
        CUMULATIVE_METERSET_WEIGHT_TAG,
        VR::DS,
        cumulative_meterset_weight,
    );

    if let Some(value) = control_point.nominal_beam_energy.as_ref() {
        put_string_inmem(&mut object, NOMINAL_BEAM_ENERGY_TAG, VR::DS, value.clone());
    }
    if let Some(value) = control_point.dose_rate_set {
        put_string_inmem(
            &mut object,
            DOSE_RATE_SET_TAG,
            VR::DS,
            assigned_float_string(value),
        );
    }
    if let Some(value) = control_point.gantry_rotation_direction.as_ref() {
        put_string_inmem(
            &mut object,
            GANTRY_ROTATION_DIRECTION_TAG,
            VR::CS,
            value.clone(),
        );
    }
    if let Some(value) = control_point.gantry_angle {
        put_string_inmem(
            &mut object,
            GANTRY_ANGLE_TAG,
            VR::DS,
            assigned_float_string(value),
        );
    }
    if let Some(value) = control_point.beam_limiting_device_angle {
        put_string_inmem(
            &mut object,
            BEAM_LIMITING_DEVICE_ANGLE_TAG,
            VR::DS,
            assigned_float_string(value),
        );
    }
    if let Some(value) = control_point
        .beam_limiting_device_rotation_direction
        .as_ref()
    {
        put_string_inmem(
            &mut object,
            BEAM_LIMITING_DEVICE_ROTATION_DIRECTION_TAG,
            VR::CS,
            value.clone(),
        );
    }
    if let Some(value) = control_point.source_to_surface_distance {
        put_string_inmem(
            &mut object,
            SOURCE_TO_SURFACE_DISTANCE_TAG,
            VR::DS,
            if native_pinnacle_setup {
                format!("{:.5e}", value as f32)
            } else {
                assigned_float_string(value)
            },
        );
    }
    if let Some(value) = control_point.patient_support_angle {
        put_string_inmem(
            &mut object,
            PATIENT_SUPPORT_ANGLE_TAG,
            VR::DS,
            assigned_float_string(value),
        );
    }
    if let Some(value) = control_point.patient_support_rotation_direction.as_ref() {
        put_string_inmem(
            &mut object,
            PATIENT_SUPPORT_ROTATION_DIRECTION_TAG,
            VR::CS,
            value.clone(),
        );
    }
    if control_point.table_top_vertical_position.is_some()
        || control_point.table_top_longitudinal_position.is_some()
        || control_point.table_top_lateral_position.is_some()
        || control_point.table_top_pitch_angle.is_some()
        || control_point.table_top_roll_angle.is_some()
    {
        put_string_inmem(
            &mut object,
            TABLE_TOP_ECCENTRIC_ANGLE_TAG,
            VR::DS,
            "0".to_string(),
        );
        put_string_inmem(
            &mut object,
            TABLE_TOP_ECCENTRIC_ROTATION_DIRECTION_TAG,
            VR::CS,
            "NONE".to_string(),
        );
    }
    if let Some(value) = control_point.table_top_vertical_position {
        put_string_inmem(
            &mut object,
            TABLE_TOP_VERTICAL_POSITION_TAG,
            VR::DS,
            assigned_float_string(value),
        );
    }
    if let Some(value) = control_point.table_top_longitudinal_position {
        put_string_inmem(
            &mut object,
            TABLE_TOP_LONGITUDINAL_POSITION_TAG,
            VR::DS,
            assigned_float_string(value),
        );
    }
    if let Some(value) = control_point.table_top_lateral_position {
        put_string_inmem(
            &mut object,
            TABLE_TOP_LATERAL_POSITION_TAG,
            VR::DS,
            assigned_float_string(value),
        );
    }
    if let Some(value) = control_point.isocenter_position.as_ref() {
        put_string_inmem(
            &mut object,
            ISOCENTER_POSITION_TAG,
            VR::DS,
            join_assigned_float_values(value),
        );
    }
    if let Some(value) = control_point.table_top_pitch_angle {
        put_float_inmem(&mut object, TABLE_TOP_PITCH_ANGLE_TAG, VR::FL, value as f32);
        put_string_inmem(
            &mut object,
            TABLE_TOP_PITCH_ROTATION_DIRECTION_TAG,
            VR::CS,
            "NONE".to_string(),
        );
    }
    if let Some(value) = control_point.table_top_roll_angle {
        put_float_inmem(&mut object, TABLE_TOP_ROLL_ANGLE_TAG, VR::FL, value as f32);
        put_string_inmem(
            &mut object,
            TABLE_TOP_ROLL_ROTATION_DIRECTION_TAG,
            VR::CS,
            "NONE".to_string(),
        );
    }
    if let Some(value) = control_point.wedge_position.as_ref() {
        let mut wedge_position = InMemDicomObject::new_empty();
        put_string_inmem(
            &mut wedge_position,
            WEDGE_POSITION_TAG,
            VR::CS,
            value.clone(),
        );
        put_string_inmem(
            &mut wedge_position,
            WEDGE_NUMBER_TAG,
            VR::IS,
            "1".to_string(),
        );
        put_sequence_inmem(
            &mut object,
            WEDGE_POSITION_SEQUENCE_TAG,
            vec![wedge_position],
        );
    }

    if !control_point.device_positions.is_empty() {
        let device_positions = control_point
            .device_positions
            .iter()
            .map(build_device_position_item)
            .collect::<Vec<_>>();
        put_sequence_inmem(
            &mut object,
            BEAM_LIMITING_DEVICE_POSITION_SEQUENCE_TAG,
            device_positions,
        );
    }
    if native_pinnacle_setup && control_point.control_point_index == 0 {
        // RTBeamsModule writes its unsupported eccentric axis explicitly and
        // keeps unknown Type 2 table translations empty rather than invented.
        put_string_inmem(&mut object, Tag(0x300A, 0x0125), VR::DS, "0.0".into());
        put_string_inmem(&mut object, Tag(0x300A, 0x0126), VR::CS, "NONE".into());
        for (tag, value) in [
            (
                Tag(0x300A, 0x0128),
                control_point.table_top_vertical_position,
            ),
            (
                Tag(0x300A, 0x0129),
                control_point.table_top_longitudinal_position,
            ),
            (
                Tag(0x300A, 0x012A),
                control_point.table_top_lateral_position,
            ),
        ] {
            if value.is_none() {
                put_string_inmem(&mut object, tag, VR::DS, String::new());
            }
        }
    }
    if has_dose_reference {
        let mut referenced_dose_reference = InMemDicomObject::new_empty();
        put_string_inmem(
            &mut referenced_dose_reference,
            REFERENCED_DOSE_REFERENCE_NUMBER_TAG,
            VR::IS,
            "1".to_string(),
        );
        put_sequence_inmem(
            &mut object,
            REFERENCED_DOSE_REFERENCE_SEQUENCE_TAG,
            vec![referenced_dose_reference],
        );
    }
    put_private_tags_inmem(&mut object, &control_point.private_tags);
    object
}

fn build_device_position_item(position: &PreparedDevicePosition) -> InMemDicomObject {
    let mut object = InMemDicomObject::new_empty();
    put_string_inmem(
        &mut object,
        RT_BEAM_LIMITING_DEVICE_TYPE_TAG,
        VR::CS,
        position.device_type.clone(),
    );
    put_string_inmem(
        &mut object,
        LEAF_JAW_POSITIONS_TAG,
        VR::DS,
        position.leaf_jaw_positions.join("\\"),
    );
    object
}

fn put_string_inmem(object: &mut InMemDicomObject, tag: Tag, vr: VR, value: String) {
    object.put(DataElement::new(tag, vr, PrimitiveValue::from(value)));
}

fn put_float_inmem(object: &mut InMemDicomObject, tag: Tag, vr: VR, value: f32) {
    object.put(DataElement::new(tag, vr, PrimitiveValue::from(value)));
}

fn put_sequence_inmem(object: &mut InMemDicomObject, tag: Tag, items: Vec<InMemDicomObject>) {
    let length = sequence_value_length(&items);
    object.put(DataElement::new(
        tag,
        VR::SQ,
        DataSetSequence::new(items, Length(length)),
    ));
}

fn sequence_value_length(items: &[InMemDicomObject]) -> u32 {
    items.iter().map(item_total_length).sum()
}

fn item_total_length(item: &InMemDicomObject) -> u32 {
    8 + dataset_total_length(item)
}

fn dataset_total_length(item: &InMemDicomObject) -> u32 {
    item.iter().map(element_total_length).sum()
}

fn element_total_length(element: &DataElement<InMemDicomObject>) -> u32 {
    8 + element.length().0
}

fn round5(value: f64) -> f64 {
    (value * 100_000.0).round() / 100_000.0
}

fn decimal_string(value: f64) -> String {
    let rounded = round5(value);
    let mut text = format!("{rounded:.5}");
    while text.contains('.') && text.ends_with('0') {
        text.pop();
    }
    if text.ends_with('.') {
        text.push('0');
    }
    if text.is_empty() {
        "0.0".to_string()
    } else {
        text
    }
}

fn assigned_float_string(value: f64) -> String {
    format_position_value(value)
}

fn join_assigned_float_values(values: &[f64]) -> String {
    values
        .iter()
        .map(|value| assigned_float_string(*value))
        .collect::<Vec<_>>()
        .join("\\")
}

fn float_like_string(value: &str) -> String {
    match value.parse::<f64>() {
        Ok(parsed) => assigned_float_string(parsed),
        Err(_) => value.to_string(),
    }
}

fn integer_string(value: f64) -> String {
    if value.fract() == 0.0 {
        (value as i64).to_string()
    } else {
        decimal_string(value)
    }
}

pub fn export_rtplan(request: &WriteRtPlanRequest) -> Result<PrepareRtPlanResponse, String> {
    let prepared = prepare_rtplan(request.prepare_request.clone())?;
    write_rtplan_file(request, &prepared)?;
    Ok(prepared)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_beam(name: &str, set_beam_type: &str, weights: &[f64]) -> BeamInput {
        BeamInput {
            name: name.to_string(),
            field_id: None,
            beam_number: Some(1),
            beam_dose_value: None,
            modality: "Photons".to_string(),
            set_beam_type: set_beam_type.to_string(),
            treatment_delivery_type: "TREATMENT".to_string(),
            machine_name_and_version: String::new(),
            machine_energy_name: String::new(),
            source_axis_distance_mm: None,
            ssd: 0.0,
            dose_rate: None,
            x_jaws: None,
            primary_dosimeter_unit: None,
            beam_description: None,
            device_types: None,
            private_tags: Vec::new(),
            prescription_point_name: None,
            prescription_name: "Rx".to_string(),
            prescription_dose: 0.0,
            normalized_dose: 0.0,
            monitor_units: Some(10.0),
            gantry_is_ccw: None,
            gantry_is_cw: None,
            control_points: weights
                .iter()
                .map(|weight| ControlPointInput {
                    weight: *weight,
                    left_jaw_position: 0.0,
                    right_jaw_position: 0.0,
                    top_jaw_position: 0.0,
                    bottom_jaw_position: 0.0,
                    mlc_leaf_positions_raw: None,
                    gantry: 0.0,
                    collimator: 0.0,
                    couch: 0.0,
                    wedge_name: None,
                    wedge_angle: None,
                    wedge_orientation: None,
                    isocenter_position: None,
                    table_top_vertical_position: None,
                    table_top_longitudinal_position: None,
                    table_top_lateral_position: None,
                    table_top_pitch_angle: None,
                    table_top_roll_angle: None,
                    private_tags: Vec::new(),
                })
                .collect(),
        }
    }

    fn prepare_request(beam: BeamInput) -> PrepareRtPlanRequest {
        PrepareRtPlanRequest {
            patient_position: "HFS".to_string(),
            iso_center: vec![0.0, 0.0, 0.0],
            _machine_name: None,
            _machine_version_timestamp: None,
            machine_type: None,
            leaf_pairs: Vec::new(),
            photon_energies: Vec::new(),
            prescriptions: vec![Prescription {
                name: "Rx".to_string(),
                number_of_fractions: 1.0,
                dose_value: None,
                dose_volume: None,
                dose_absolute_volume: None,
                prescription_type: None,
                relative_prescription_level: None,
                referenced_roi_number: None,
            }],
            points: Vec::new(),
            dose_reference_points: Vec::new(),
            beams: vec![beam],
        }
    }

    fn write_request(
        output_file: String,
        prepare_request: PrepareRtPlanRequest,
    ) -> WriteRtPlanRequest {
        WriteRtPlanRequest {
            output_file,
            plan_instance_uid: "1.2.826.0.1.3680043.8.498.9101".to_string(),
            struct_instance_uid: "1.2.826.0.1.3680043.8.498.9102".to_string(),
            instance_creation_date: "20260813".to_string(),
            study_date: "20260813".to_string(),
            study_time: "120000".to_string(),
            rtplan_date: String::new(),
            rtplan_time: String::new(),
            operators_name: String::new(),
            approval_status: "APPROVED".to_string(),
            rtplan_intent: "CURATIVE".to_string(),
            software_versions: vec!["test".to_string()],
            physicians_of_record: String::new(),
            patient_name: "Test^Patient".to_string(),
            patient_id: "TEST".to_string(),
            patient_birth_date: String::new(),
            patient_sex: "O".to_string(),
            study_id: "1".to_string(),
            study_instance_uid: "1.2.826.0.1.3680043.8.498.9103".to_string(),
            frame_of_reference_uid: "1.2.826.0.1.3680043.8.498.9104".to_string(),
            rtplan_label: "TEST".to_string(),
            rtplan_name: "Test Plan".to_string(),
            rtplan_description: String::new(),
            prepare_request,
        }
    }

    #[test]
    fn prepare_preserves_source_cumulative_control_point_count() {
        let response = prepare_rtplan(prepare_request(test_beam(
            "Eclipse",
            "DYNAMIC",
            &[0.0, 0.25, 1.0],
        )))
        .unwrap();

        assert_eq!(response.beams[0].control_points.len(), 3);
        assert_eq!(
            response.beams[0]
                .control_points
                .iter()
                .map(|control_point| control_point.cumulative_meterset_weight.as_str())
                .collect::<Vec<_>>(),
            vec!["0", "0.25", "1"]
        );
    }

    #[test]
    fn prepare_omits_x_jaws_when_the_source_has_none() {
        let mut beam = test_beam("Monaco", "DYNAMIC", &[0.0, 1.0]);
        beam.x_jaws = Some(false);
        for control_point in &mut beam.control_points {
            control_point.left_jaw_position = 1.25;
            control_point.right_jaw_position = 2.25;
            control_point.top_jaw_position = 3.25;
            control_point.bottom_jaw_position = 4.25;
            control_point.mlc_leaf_positions_raw = Some("0,0,0,0".to_string());
        }
        let mut request = prepare_request(beam);
        request.leaf_pairs = vec![
            LeafPair {
                center_position: -0.125,
                width: 0.25,
            },
            LeafPair {
                center_position: 0.125,
                width: 0.25,
            },
        ];

        let response = prepare_rtplan(request).unwrap();
        let device_types = response.beams[0]
            .devices
            .iter()
            .map(|device| device.device_type.as_str())
            .collect::<Vec<_>>();
        assert_eq!(device_types, vec!["ASYMY", "MLCX"]);
        let control_point_types = response.beams[0].control_points[0]
            .device_positions
            .iter()
            .map(|position| position.device_type.as_str())
            .collect::<Vec<_>>();
        assert_eq!(control_point_types, vec!["ASYMY", "MLCX"]);
    }

    #[test]
    fn prepare_keeps_x_jaws_by_default() {
        let mut beam = test_beam("Eclipse", "DYNAMIC", &[0.0, 1.0]);
        for control_point in &mut beam.control_points {
            control_point.left_jaw_position = 1.25;
            control_point.right_jaw_position = 2.25;
        }
        let response = prepare_rtplan(prepare_request(beam)).unwrap();
        let device_types = response.beams[0]
            .devices
            .iter()
            .map(|device| device.device_type.as_str())
            .collect::<Vec<_>>();
        assert_eq!(device_types, vec!["ASYMX", "ASYMY"]);
    }

    #[test]
    fn explicit_mlc_writes_unknown_type2c_boundaries_and_optional_fff_without_fake_geometry() {
        let mut beam = test_beam("TaiChi", "DYNAMIC", &[0.0, 1.0]);
        beam.machine_name_and_version = "TaiChiPro00".into();
        beam.machine_energy_name = "6 MV FFF CC".into();
        beam.x_jaws = Some(false);
        beam.device_types = Some(vec!["ASYMY".into(), "MLCX".into()]);
        for cp in &mut beam.control_points {
            cp.mlc_leaf_positions_raw = Some("-1,2,-3,4".into());
        }
        let output =
            std::env::temp_dir().join(format!("pms-unknown-mlc-{}.dcm", std::process::id()));
        let request = write_request(output.display().to_string(), prepare_request(beam));
        let mut prepared = prepare_rtplan(request.prepare_request.clone()).unwrap();
        assert_eq!(prepared.control_point_count, 2);
        let b = &mut prepared.beams[0];
        assert_eq!(b.devices[1].number_of_leaf_jaw_pairs, 2.0);
        assert!(b.devices[1].leaf_position_boundaries.is_none());
        assert_eq!(
            b.control_points[0].device_positions[1].leaf_jaw_positions,
            ["-10", "-30", "20", "40"]
        );
        b.primary_fluence_mode = "NON_STANDARD".into();
        b.primary_fluence_mode_id = Some("FFF".into());
        write_rtplan_file(&request, &prepared).unwrap();
        let object = dicom_object::open_file(&output).unwrap();
        let b = &object
            .element(tags::BEAM_SEQUENCE)
            .unwrap()
            .items()
            .unwrap()[0];
        assert_eq!(
            b.element(tags::TREATMENT_MACHINE_NAME)
                .unwrap()
                .to_str()
                .unwrap(),
            "TaiChiPro00"
        );
        assert!(b.element(SOURCE_AXIS_DISTANCE_TAG).is_err());
        let devices = b
            .element(tags::BEAM_LIMITING_DEVICE_SEQUENCE)
            .unwrap()
            .items()
            .unwrap();
        assert!(devices[1]
            .element(tags::LEAF_POSITION_BOUNDARIES)
            .unwrap()
            .is_empty());
        for device in devices {
            assert!(device
                .element(tags::SOURCE_TO_BEAM_LIMITING_DEVICE_DISTANCE)
                .is_err());
        }
        let fluence = &b
            .element(tags::PRIMARY_FLUENCE_MODE_SEQUENCE)
            .unwrap()
            .items()
            .unwrap()[0];
        assert_eq!(
            fluence
                .element(tags::FLUENCE_MODE_ID)
                .unwrap()
                .to_str()
                .unwrap(),
            "FFF"
        );
        let cp = &b
            .element(tags::CONTROL_POINT_SEQUENCE)
            .unwrap()
            .items()
            .unwrap()[0];
        assert!(cp.element(tags::SOURCE_TO_SURFACE_DISTANCE).is_err());
        assert!(cp.element(tags::DOSE_RATE_SET).is_err());
        fs::remove_file(output).unwrap();
    }

    #[test]
    fn legacy_unconfigured_mlc_does_not_invent_an_explicit_device() {
        let mut beam = test_beam("Legacy", "DYNAMIC", &[0.0, 1.0]);
        for cp in &mut beam.control_points {
            cp.mlc_leaf_positions_raw = Some("-1,2,-3,4".into());
        }
        let prepared = prepare_rtplan(prepare_request(beam)).unwrap();
        assert_eq!(
            prepared.beams[0]
                .devices
                .iter()
                .map(|d| d.device_type.as_str())
                .collect::<Vec<_>>(),
            ["ASYMX", "ASYMY"]
        );
    }

    #[test]
    fn prepare_preserves_mlc_boundaries_and_jaws() {
        let mut beam = test_beam("MLC", "DYNAMIC", &[0.0, 1.0]);
        for control_point in &mut beam.control_points {
            control_point.left_jaw_position = 1.25;
            control_point.right_jaw_position = 2.25;
            control_point.top_jaw_position = 3.25;
            control_point.bottom_jaw_position = 4.25;
            control_point.mlc_leaf_positions_raw = Some("0,0,0,0".to_string());
        }
        let mut request = prepare_request(beam);
        request.leaf_pairs = vec![
            LeafPair {
                center_position: -0.125,
                width: 0.25,
            },
            LeafPair {
                center_position: 0.125,
                width: 0.25,
            },
        ];

        let response = prepare_rtplan(request).unwrap();
        let mlc = response.beams[0]
            .devices
            .iter()
            .find(|device| device.device_type == "MLCX")
            .unwrap();
        assert_eq!(
            mlc.leaf_position_boundaries.as_deref(),
            Some(["-2.5".to_string(), "0".to_string(), "2.5".to_string()].as_slice())
        );
        assert_eq!(
            response.beams[0].control_points[0].device_positions[0].leaf_jaw_positions,
            ["-12.5".to_string(), "22.5".to_string()]
        );
        assert_eq!(
            response.beams[0].control_points[0].device_positions[1].leaf_jaw_positions,
            ["-42.5".to_string(), "32.5".to_string()]
        );
    }

    #[test]
    fn odd_leaf_geometry_preserves_center_leaf_edges() {
        let mut beam = test_beam("Siemens", "STATIC", &[1.0]);
        for cp in &mut beam.control_points {
            cp.mlc_leaf_positions_raw = Some("-1,1,-1,1,-1,1".into());
        }
        let mut request = prepare_request(beam);
        request.leaf_pairs = [-1.0, 0.0, 1.0]
            .into_iter()
            .map(|center_position| LeafPair {
                center_position,
                width: 1.0,
            })
            .collect();
        let result = prepare_rtplan(request).unwrap();
        let mlc = result.beams[0]
            .devices
            .iter()
            .find(|d| d.device_type == "MLCX")
            .unwrap();
        assert_eq!(
            mlc.leaf_position_boundaries.as_deref(),
            Some(
                [
                    "-15".to_string(),
                    "-5".to_string(),
                    "5".to_string(),
                    "15".to_string()
                ]
                .as_slice()
            )
        );
    }

    #[test]
    fn explicit_meterset_takes_precedence_over_dose_estimate() {
        let mut beam = test_beam("Pinnacle", "STATIC", &[1.0]);
        beam.monitor_units = Some(97.0);
        beam.prescription_dose = 8.24011;
        beam.normalized_dose = 0.122529;
        let mut request = prepare_request(beam);
        request.photon_energies = vec![PhotonEnergy {
            name: request.beams[0].machine_energy_name.clone(),
            dose_per_mu_at_calibration: 0.68,
        }];
        assert_eq!(
            prepare_rtplan(request).unwrap().beams[0].beam_meterset,
            Some(97.0)
        );
    }

    #[test]
    fn source_reference_policy_omits_unlinked_control_point_sequences() {
        let beam = test_beam("Synthetic", "STATIC", &[1.0]);
        let path = std::env::temp_dir().join(format!(
            "pms-source-empty-references-{}.dcm",
            std::process::id()
        ));
        let request = write_request(path.display().to_string(), prepare_request(beam));
        let prepared = prepare_rtplan(request.prepare_request.clone()).unwrap();
        let policy = RtPlanWritePolicy {
            source_dose_references: Some(vec![SourceDoseReference {
                number: 1,
                uid: Some("1.2.3.40".to_string()),
                description: "Synthetic".to_string(),
                coordinates: None,
                target: true,
                prescription_dose: Some(60.0),
                maximum_dose: None,
            }]),
            beam_reference_coefficients: [(1, Vec::new())].into_iter().collect(),
            ..Default::default()
        };
        write_rtplan_file_with_policy(&request, &prepared, &policy).unwrap();
        let object = dicom_object::open_file(&path).unwrap();
        let beam = &object.element(BEAM_SEQUENCE_TAG).unwrap().items().unwrap()[0];
        for point in beam
            .element(CONTROL_POINT_SEQUENCE_TAG)
            .unwrap()
            .items()
            .unwrap()
        {
            assert!(point.element(Tag(0x300C, 0x0050)).is_err());
        }
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn pinnacle_policy_shares_setup_preserves_distances_and_omits_synthetic_dose_refs() {
        let beam = test_beam("Pinnacle", "STATIC", &[1.0]);
        let mut input = prepare_request(beam);
        input.beams.push(input.beams[0].clone());
        input.prescriptions[0].dose_value = Some(200.0);
        let path =
            std::env::temp_dir().join(format!("pms-pinnacle-policy-{}.dcm", std::process::id()));
        let request = write_request(path.display().to_string(), input);
        let prepared = prepare_rtplan(request.prepare_request.clone()).unwrap();
        write_rtplan_file_with_policy(
            &request,
            &prepared,
            &RtPlanWritePolicy {
                empty_unknown_table_positions: false,
                source_dose_references: None,
                beam_reference_coefficients: Default::default(),
                varian_reference_uids: false,
                varian_patient_volume_ids: Default::default(),
                tolerance_tables: Vec::new(),
                beam_tolerance_numbers: Default::default(),
                mean_dose_point_depths_mm: [(1, [136.9, 132.2])].into_iter().collect(),
                varian_delivery_limit_minutes: [(1, 4.23)].into_iter().collect(),
                delivery_duration_seconds: [(1, 254.0)].into_iter().collect(),
                object_metadata: Some(crate::dicom_io::RtObjectWriteMetadata {
                    study_description: "头颈 é".to_string(),
                    physicians_of_record: "张^医师".to_string(),
                    referenced_study_uid: Some("1.2.3.456".to_string()),
                    ..Default::default()
                }),
                dose_point_ssd_mm: [(1, 929.85)].into_iter().collect(),
                planned_image_sid_mm: [(1, 1000.0)].into_iter().collect(),
                source_study: Some(crate::dicom_io::SourceStudyMetadata {
                    accession_number: "CT-accession".to_string(),
                    study_id: "CT-study".to_string(),
                    ..Default::default()
                }),
                single_patient_setup: true,
                native_pinnacle_cp_defaults: true,
                omit_dose_references: true,
                source_to_device_mm: [Some(426.0), Some(509.0), Some(330.0)],
                institution_name: Some("Source institution".to_string()),
            },
        )
        .unwrap();
        let object = dicom_object::open_file(&path).unwrap();
        assert_eq!(
            object.element(tags::STUDY_DATE).unwrap().to_str().unwrap(),
            ""
        );
        assert_eq!(
            object.element(tags::STUDY_TIME).unwrap().to_str().unwrap(),
            ""
        );
        assert_eq!(
            object
                .element(tags::ACCESSION_NUMBER)
                .unwrap()
                .to_str()
                .unwrap(),
            "CT-accession"
        );
        assert_eq!(
            object
                .element(tags::STUDY_DESCRIPTION)
                .unwrap()
                .to_str()
                .unwrap(),
            "头颈 é"
        );
        assert_eq!(
            object
                .element(tags::PHYSICIANS_OF_RECORD)
                .unwrap()
                .to_str()
                .unwrap(),
            "张^医师"
        );
        let study = &object
            .element(tags::REFERENCED_STUDY_SEQUENCE)
            .unwrap()
            .items()
            .unwrap()[0];
        assert_eq!(
            study
                .element(tags::REFERENCED_SOP_CLASS_UID)
                .unwrap()
                .to_str()
                .unwrap(),
            "1.2.840.10008.3.1.2.3.2"
        );
        assert_eq!(
            study
                .element(tags::REFERENCED_SOP_INSTANCE_UID)
                .unwrap()
                .to_str()
                .unwrap(),
            "1.2.3.456"
        );
        let group = &object
            .element(FRACTION_GROUP_SEQUENCE_TAG)
            .unwrap()
            .items()
            .unwrap()[0];
        let beam_ref = &group
            .element(REFERENCED_BEAM_SEQUENCE_TAG)
            .unwrap()
            .items()
            .unwrap()[0];
        assert_eq!(beam_ref.element(Tag(0x300A, 0x008A)).unwrap().vr(), VR::FL);
        assert_eq!(beam_ref.element(Tag(0x300A, 0x0088)).unwrap().vr(), VR::FL);
        assert_eq!(beam_ref.element(Tag(0x300A, 0x0089)).unwrap().vr(), VR::FL);
        assert_eq!(
            beam_ref
                .element(Tag(0x300A, 0x0088))
                .unwrap()
                .to_float32()
                .unwrap(),
            136.9_f32
        );
        assert_eq!(
            beam_ref
                .element(Tag(0x300A, 0x0089))
                .unwrap()
                .to_float32()
                .unwrap(),
            132.2_f32
        );
        assert_eq!(beam_ref.element(Tag(0x300A, 0x00C5)).unwrap().vr(), VR::FD);
        assert_eq!(
            beam_ref
                .element(Tag(0x300A, 0x00C5))
                .unwrap()
                .to_float64()
                .unwrap(),
            254.0
        );
        assert_eq!(
            beam_ref
                .element(Tag(0x3249, 0x0010))
                .unwrap()
                .to_str()
                .unwrap(),
            "Varian Medical Systems VISION 3249"
        );
        assert!(beam_ref.element(Tag(0x3249, 0x1010)).is_err());
        // Implicit VR readers without the Varian private dictionary expose
        // this DS as UN bytes. Verify the actual encoded decimal payload.
        let private_value = beam_ref
            .element(Tag(0x3249, 0x1000))
            .unwrap()
            .to_bytes()
            .unwrap();
        assert_eq!(
            std::str::from_utf8(&private_value)
                .unwrap()
                .trim_end_matches([' ', '\0'])
                .parse::<f64>()
                .unwrap(),
            4.23
        );
        let first_beam = &object.element(BEAM_SEQUENCE_TAG).unwrap().items().unwrap()[0];
        let verification = &first_beam
            .element(Tag(0x300A, 0x00CA))
            .unwrap()
            .items()
            .unwrap()[0];
        assert_eq!(
            verification
                .element(Tag(0x3002, 0x0026))
                .unwrap()
                .to_str()
                .unwrap()
                .parse::<f64>()
                .unwrap(),
            1000.0
        );
        assert!(object.element(DOSE_REFERENCE_SEQUENCE_TAG).is_err());
        assert_eq!(
            object
                .element(PATIENT_SETUP_SEQUENCE_TAG)
                .unwrap()
                .items()
                .unwrap()
                .len(),
            1
        );
        for beam in object.element(BEAM_SEQUENCE_TAG).unwrap().items().unwrap() {
            assert_eq!(
                beam.element(REFERENCED_PATIENT_SETUP_NUMBER_TAG)
                    .unwrap()
                    .to_str()
                    .unwrap(),
                "1"
            );
            assert_eq!(
                beam.element(tags::INSTITUTION_NAME)
                    .unwrap()
                    .to_str()
                    .unwrap(),
                "Source institution"
            );
            for device in beam
                .element(BEAM_LIMITING_DEVICE_SEQUENCE_TAG)
                .unwrap()
                .items()
                .unwrap()
            {
                assert!(device.element(Tag(0x300A, 0x00BA)).is_ok());
            }
            for cp in beam
                .element(CONTROL_POINT_SEQUENCE_TAG)
                .unwrap()
                .items()
                .unwrap()
            {
                assert!(cp.element(REFERENCED_DOSE_REFERENCE_SEQUENCE_TAG).is_err());
            }
        }
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn writer_standalone_plan_has_no_dangling_structure_or_electron_fluence() {
        let path =
            std::env::temp_dir().join(format!("pms-standalone-plan-{}.dcm", std::process::id()));
        let mut request = write_request(
            path.display().to_string(),
            prepare_request(test_beam("Pinnacle", "STATIC", &[1.0])),
        );
        request.struct_instance_uid.clear();
        request.patient_name = "测试^Müller".into();
        let mut prepared = prepare_rtplan(request.prepare_request.clone()).unwrap();
        prepared.dataset_meta.rtplan_geometry = "TREATMENT_DEVICE".into();
        prepared.beams[0].primary_fluence_mode.clear();
        write_rtplan_file(&request, &prepared).unwrap();
        let object = dicom_object::open_file(&path).unwrap();
        assert_eq!(
            object
                .element(tags::PATIENT_NAME)
                .unwrap()
                .to_str()
                .unwrap(),
            "测试^Müller"
        );
        assert_eq!(
            object
                .element(tags::SPECIFIC_CHARACTER_SET)
                .unwrap()
                .to_str()
                .unwrap(),
            "ISO_IR 192"
        );
        assert_eq!(
            object
                .element(RTPLAN_GEOMETRY_TAG)
                .unwrap()
                .to_str()
                .unwrap(),
            "TREATMENT_DEVICE"
        );
        assert!(object
            .element(REFERENCED_STRUCTURE_SET_SEQUENCE_TAG)
            .is_err());
        let beam = &object.element(BEAM_SEQUENCE_TAG).unwrap().items().unwrap()[0];
        assert!(beam.element(PRIMARY_FLUENCE_MODE_SEQUENCE_TAG).is_err());
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn writer_computes_electron_meterset_from_normalized_dose() {
        let mut beam = test_beam("B1", "STATIC", &[1.0]);
        beam.modality = "Electrons".to_string();
        beam.machine_energy_name = "12 MeV".to_string();
        beam.monitor_units = None;
        // Converter-normalized electron values: cGy and cGy/MU.
        beam.prescription_dose = 200.242;
        beam.normalized_dose = 0.953848;
        let response = prepare_rtplan(prepare_request(beam)).unwrap();
        let prepared = &response.beams[0];
        assert_eq!(prepared.radiation_type, "ELECTRON");
        assert_eq!(prepared.beam_meterset.unwrap(), 200.242 / 0.953848);
        assert_eq!(prepared.beam_dose.unwrap(), 200.242 / 100.0);
        assert_eq!(
            prepared.control_points[0].nominal_beam_energy.as_deref(),
            Some("12")
        );
    }

    #[test]
    fn writer_emits_block_sequence_for_electron_cutout() {
        let mut beam = test_beam("B1", "STATIC", &[1.0]);
        beam.modality = "Electrons".to_string();
        beam.machine_energy_name = "12 MeV".to_string();
        beam.monitor_units = None;
        beam.prescription_dose = 200.242;
        beam.normalized_dose = 0.953848;

        let path = std::env::temp_dir().join(format!("pms-block-plan-{}.dcm", std::process::id()));
        let _ = fs::remove_file(&path);
        let request = write_request(path.display().to_string(), prepare_request(beam));
        let mut prepared = prepare_rtplan(request.prepare_request.clone()).unwrap();
        prepared.beams[0].block_tray_id = Some("Tray-1".to_string());
        prepared.beams[0].total_block_tray_factor = Some(0.95);
        prepared.beams[0].blocks = vec![PreparedBlock {
            block_number: 1,
            block_name: Some("BeamModifier_2".to_string()),
            material_id: None,
            thickness_mm: None,
            transmission: None,
            divergence: None,
            mounting_position: None,
            points_mm: vec![
                [-30.5, 26.3],
                [30.5, 26.3],
                [30.5, -39.4],
                [-30.5, -39.4],
                [-30.5, 26.3],
            ],
        }];
        write_rtplan_file(&request, &prepared).unwrap();

        let object = dicom_object::open_file(&path).unwrap();
        let beam_item = &object.element(BEAM_SEQUENCE_TAG).unwrap().items().unwrap()[0];
        assert_eq!(
            beam_item
                .element(NUMBER_OF_BLOCKS_TAG)
                .unwrap()
                .to_str()
                .unwrap(),
            "1"
        );
        let blocks = beam_item
            .element(BLOCK_SEQUENCE_TAG)
            .unwrap()
            .items()
            .unwrap();
        assert_eq!(blocks.len(), 1);
        assert_eq!(
            blocks[0]
                .element(BLOCK_NUMBER_TAG)
                .unwrap()
                .to_str()
                .unwrap(),
            "1"
        );
        assert_eq!(
            blocks[0].element(BLOCK_TYPE_TAG).unwrap().to_str().unwrap(),
            "APERTURE"
        );
        assert_eq!(
            blocks[0].element(BLOCK_NAME_TAG).unwrap().to_str().unwrap(),
            "BeamModifier_2"
        );
        assert_eq!(
            blocks[0]
                .element(BLOCK_NUMBER_OF_POINTS_TAG)
                .unwrap()
                .to_str()
                .unwrap(),
            "5"
        );
        assert_eq!(
            blocks[0].element(BLOCK_DATA_TAG).unwrap().to_str().unwrap(),
            "-30.5\\26.3\\30.5\\26.3\\30.5\\-39.4\\-30.5\\-39.4\\-30.5\\26.3"
        );
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn writer_partitions_beams_into_fraction_groups_by_fractions() {
        let mut beam_a = test_beam("A1", "STATIC", &[1.0]);
        beam_a.prescription_name = "A".to_string();
        let mut beam_b = test_beam("B1", "STATIC", &[1.0]);
        beam_b.prescription_name = "B".to_string();

        let mut request = prepare_request(beam_a);
        request.beams.push(beam_b);
        request.prescriptions = vec![
            Prescription {
                name: "A".to_string(),
                number_of_fractions: 25.0,
                dose_value: None,
                dose_volume: None,
                dose_absolute_volume: None,
                prescription_type: None,
                relative_prescription_level: None,
                referenced_roi_number: None,
            },
            Prescription {
                name: "B".to_string(),
                number_of_fractions: 5.0,
                dose_value: None,
                dose_volume: None,
                dose_absolute_volume: None,
                prescription_type: None,
                relative_prescription_level: None,
                referenced_roi_number: None,
            },
        ];

        let response = prepare_rtplan(request).unwrap();
        assert_eq!(response.num_fractions, 25);
        assert_eq!(response.beam_count, 2);
        assert_eq!(response.fraction_groups.len(), 2);
        assert_eq!(response.fraction_groups[0].fraction_group_number, 1);
        assert_eq!(response.fraction_groups[0].number_of_fractions_planned, 25);
        assert_eq!(response.fraction_groups[0].beam_numbers, vec![1]);
        assert_eq!(response.fraction_groups[1].fraction_group_number, 2);
        assert_eq!(response.fraction_groups[1].number_of_fractions_planned, 5);
        assert_eq!(response.fraction_groups[1].beam_numbers, vec![2]);
    }

    #[test]
    fn writer_preserves_metadata_dose_reference_and_bounded_meterset() {
        let monitor_units = 38.179_062_310_521_27;
        let mut beam = test_beam("Eclipse", "STATIC", &[1.0]);
        beam.monitor_units = Some(monitor_units);
        let mut prepare_request = prepare_request(beam);
        prepare_request.prescriptions[0] = Prescription {
            name: "PTV Rx".to_string(),
            number_of_fractions: 30.0,
            dose_value: Some(7040.0),
            dose_volume: Some(95.0),
            dose_absolute_volume: Some(0.0),
            prescription_type: Some("DoseAtVolume".to_string()),
            relative_prescription_level: Some(1.0),
            referenced_roi_number: Some(36),
        };
        prepare_request.beams[0].prescription_name = "PTV Rx".to_string();
        let output_file = std::env::temp_dir().join(format!(
            "pms-dicom-export-rtplan-{}.dcm",
            std::process::id()
        ));
        let _ = fs::remove_file(&output_file);
        let request = write_request(output_file.display().to_string(), prepare_request);

        export_rtplan(&request).unwrap();
        let object = dicom_object::open_file(&output_file).unwrap();
        assert_eq!(
            object.element(RTPLAN_INTENT_TAG).unwrap().to_str().unwrap(),
            "CURATIVE"
        );
        assert_eq!(
            object
                .element(tags::APPROVAL_STATUS)
                .unwrap()
                .to_str()
                .unwrap(),
            "APPROVED"
        );
        let dose_references = object
            .element(DOSE_REFERENCE_SEQUENCE_TAG)
            .unwrap()
            .items()
            .unwrap();
        assert_eq!(
            dose_references[0]
                .element(DOSE_REFERENCE_DESCRIPTION_TAG)
                .unwrap()
                .to_str()
                .unwrap(),
            "PTV Rx @ 95.0%, level 1.0"
        );
        let fraction_groups = object
            .element(FRACTION_GROUP_SEQUENCE_TAG)
            .unwrap()
            .items()
            .unwrap();
        let referenced_beams = fraction_groups[0]
            .element(REFERENCED_BEAM_SEQUENCE_TAG)
            .unwrap()
            .items()
            .unwrap();
        let encoded = referenced_beams[0]
            .element(BEAM_METERSET_TAG)
            .unwrap()
            .to_str()
            .unwrap();
        assert!(encoded.len() <= 16, "BeamMeterset DS is {:?}", encoded);
        assert!((encoded.parse::<f64>().unwrap() - monitor_units).abs() < 1e-12);
        assert_eq!(
            object
                .element(tags::SERIES_INSTANCE_UID)
                .unwrap()
                .to_str()
                .unwrap(),
            generate_dicom_series_uid(RTPLAN_MODALITY, &request.plan_instance_uid)
        );
        let _ = fs::remove_file(output_file);
    }

    #[test]
    fn writer_appends_coordinate_dose_reference_items() {
        let beam = test_beam("Monaco", "DYNAMIC", &[0.0, 1.0]);
        let mut prepare_request = prepare_request(beam);
        prepare_request.dose_reference_points = vec![DoseReferencePoint {
            reference_type: "TARGET".to_string(),
            coordinates_mm: vec![-49.4, 58.2, 4.4],
        }];
        let output_file = std::env::temp_dir().join(format!(
            "pms-dicom-export-rtplan-coordinate-{}.dcm",
            std::process::id()
        ));
        let _ = fs::remove_file(&output_file);
        let request = write_request(output_file.display().to_string(), prepare_request);

        export_rtplan(&request).unwrap();
        let object = dicom_object::open_file(&output_file).unwrap();
        let dose_references = object
            .element(DOSE_REFERENCE_SEQUENCE_TAG)
            .unwrap()
            .items()
            .unwrap();
        assert_eq!(dose_references.len(), 2);
        assert_eq!(
            dose_references[1]
                .element(DOSE_REFERENCE_NUMBER_TAG)
                .unwrap()
                .to_str()
                .unwrap(),
            "2"
        );
        assert_eq!(
            dose_references[1]
                .element(DOSE_REFERENCE_STRUCTURE_TYPE_TAG)
                .unwrap()
                .to_str()
                .unwrap(),
            "COORDINATES"
        );
        assert_eq!(
            dose_references[1]
                .element(DOSE_REFERENCE_TYPE_TAG)
                .unwrap()
                .to_str()
                .unwrap(),
            "TARGET"
        );
        let coordinates = dose_references[1]
            .element(DOSE_REFERENCE_POINT_COORDINATES_TAG)
            .unwrap()
            .to_multi_float64()
            .unwrap();
        assert_eq!(coordinates, vec![-49.4, 58.2, 4.4]);
        let _ = fs::remove_file(output_file);
    }
}
