use std::path::Path;

use pms_dicom::dicom_io::{RtObjectWriteMetadata, SourceStudyMetadata};
use pms_dicom::rtplan::{
    write_rtplan_file_with_policy, PreparedBeam, PreparedControlPoint, PreparedDevice,
    PreparedDevicePosition, RtPlanWritePolicy, SourceDoseReference,
};
use pms_dicom::{
    format_dicom_decimal, prepare_rtplan, validate_dicom_uid, PrepareRtPlanRequest,
    WriteRtPlanRequest,
};
use pms_venusx::plan::{RtBeam, RtPlanModel};
use pms_venusx::source::{Plan, Structure, Study};

use crate::venusx_archive::{source_date_time, PatientMetadata};

pub(crate) fn write_plan(
    model: &RtPlanModel,
    plan: &Plan,
    study: &Study,
    structure: &Structure,
    patient: &PatientMetadata,
    file: &Path,
) -> Result<(), String> {
    validate_dicom_uid(&plan.instance_uid, "VenusX source plan UID")?;
    validate_dicom_uid(&structure.instance_uid, "VenusX source structure UID")?;
    let (plan_date, plan_time) = source_date_time(plan.created_at.as_deref())?;
    let (study_date, study_time) = source_date_time(study.created_at.as_deref())?;
    let now = time::OffsetDateTime::now_utc();
    let creation_date = format!(
        "{:04}{:02}{:02}",
        now.year(),
        u8::from(now.month()),
        now.day()
    );
    let creation_time = format!("{:02}{:02}{:02}", now.hour(), now.minute(), now.second());
    let prepare_request = PrepareRtPlanRequest {
        patient_position: "HFS".into(),
        iso_center: Vec::new(),
        _machine_name: None,
        _machine_version_timestamp: None,
        machine_type: None,
        leaf_pairs: Vec::new(),
        photon_energies: Vec::new(),
        prescriptions: Vec::new(),
        dose_reference_points: Vec::new(),
        points: Vec::new(),
        beams: Vec::new(),
    };
    let mut prepared = prepare_rtplan(prepare_request.clone())?;
    prepared.dicom_meta.instance_creation_time = creation_time;
    prepared.beams = model
        .beams
        .iter()
        .enumerate()
        .map(|(index, beam)| prepare_beam(index + 1, beam))
        .collect();
    prepared.beam_count = prepared.beams.len();
    prepared.control_point_count = prepared
        .beams
        .iter()
        .map(|beam| beam.control_points.len())
        .sum();
    prepared.dynamic_beam_count = prepared.beam_count;
    prepared.num_fractions = model.fractions;
    let request = WriteRtPlanRequest {
        output_file: file.to_string_lossy().into(), plan_instance_uid: plan.instance_uid.clone(),
        struct_instance_uid: structure.instance_uid.clone(), instance_creation_date: creation_date,
        study_date: String::new(), study_time: String::new(),
        rtplan_date: plan_date, rtplan_time: plan_time,
        operators_name: String::new(), approval_status: "UNAPPROVED".into(), rtplan_intent: String::new(),
        software_versions: vec![env!("CARGO_PKG_VERSION").into()], physicians_of_record: String::new(),
        patient_name: patient.name.clone(), patient_id: patient.id.clone(),
        patient_birth_date: patient.birth_date.clone(), patient_sex: patient.sex.clone(),
        study_id: String::new(), study_instance_uid: study.study_uid.clone(),
        frame_of_reference_uid: study.frame_uid.clone(), rtplan_label: format!("VX_{}", plan.id),
        rtplan_name: plan.name.clone(),
        rtplan_description: "Source-only VenusX DB10 conversion; machine metadata unknown/omitted; generated UNAPPROVED".into(),
        prepare_request,
    };
    let policy = RtPlanWritePolicy {
        empty_unknown_table_positions: true,
        source_dose_references: Some(vec![SourceDoseReference {
            number: 1,
            uid: None,
            description: model.prescription_name.clone(),
            coordinates: None,
            target: true,
            prescription_dose: model.prescription_dose_gy,
            maximum_dose: None,
        }]),
        source_study: Some(SourceStudyMetadata {
            study_date,
            study_time,
            ..Default::default()
        }),
        object_metadata: Some(RtObjectWriteMetadata {
            referenced_study_uid: Some(study.study_uid.clone()),
            instance_number: Some(1),
            ..Default::default()
        }),
        single_patient_setup: true,
        ..Default::default()
    };
    write_rtplan_file_with_policy(&request, &prepared, &policy)
}

fn prepare_beam(number: usize, beam: &RtBeam) -> PreparedBeam {
    let control_points = beam
        .control_points
        .iter()
        .enumerate()
        .map(|(index, point)| PreparedControlPoint {
            control_point_index: index,
            cumulative_meterset_weight: format_dicom_decimal(point.cumulative_weight),
            nominal_beam_energy: None,
            dose_rate_set: if index == 0 { beam.dose_rate } else { None },
            gantry_rotation_direction: Some(beam.gantry_direction.clone()),
            gantry_angle: Some(point.gantry),
            beam_limiting_device_angle: Some(beam.collimator),
            beam_limiting_device_rotation_direction: Some("NONE".into()),
            source_to_surface_distance: if index == 0 { beam.source_ssd_mm } else { None },
            patient_support_angle: Some(beam.couch),
            patient_support_rotation_direction: Some("NONE".into()),
            isocenter_position: if index == 0 {
                Some(beam.isocenter_patient_mm.to_vec())
            } else {
                None
            },
            table_top_vertical_position: None,
            table_top_longitudinal_position: None,
            table_top_lateral_position: None,
            table_top_pitch_angle: None,
            table_top_roll_angle: None,
            wedge_position: None,
            device_positions: vec![
                PreparedDevicePosition {
                    device_type: "MLCY".into(),
                    leaf_jaw_positions: point
                        .mlcy_mm
                        .iter()
                        .copied()
                        .map(format_dicom_decimal)
                        .collect(),
                },
                PreparedDevicePosition {
                    device_type: "MLCX".into(),
                    leaf_jaw_positions: point
                        .mlcx_mm
                        .iter()
                        .copied()
                        .map(format_dicom_decimal)
                        .collect(),
                },
            ],
            private_tags: Vec::new(),
        })
        .collect();
    PreparedBeam {
        referenced_dose_reference_uid: None,
        dicom_beam_number: number,
        is_step_shoot: false,
        beam_name: beam.name.clone(),
        beam_description: None,
        radiation_type: "PHOTON".into(),
        beam_type: "DYNAMIC".into(),
        treatment_machine_name: String::new(),
        manufacturer: String::new(),
        beam_dose_specification_point: Vec::new(),
        beam_dose: None,
        beam_meterset: Some(beam.source_meterset),
        // The shared writer reads SSD from the optional control-point value, not this legacy slot.
        source_to_surface_distance: beam.source_ssd_mm.unwrap_or(0.0),
        number_of_control_points: beam.control_points.len(),
        number_of_wedges: 0,
        number_of_compensators: "0".into(),
        number_of_boli: "0".into(),
        primary_dosimeter_unit: beam.primary_dosimeter_unit.clone(),
        source_axis_distance: None,
        final_cumulative_meterset_weight: format_dicom_decimal(beam.final_cumulative_weight),
        treatment_delivery_type: "TREATMENT".into(),
        primary_fluence_mode: String::new(),
        primary_fluence_mode_id: None,
        wedge: None,
        block_tray_id: None,
        total_block_tray_factor: None,
        source_to_block_tray_distance_mm: None,
        blocks: Vec::new(),
        devices: ["MLCY", "MLCX"]
            .into_iter()
            .map(|axis| PreparedDevice {
                source_distance_mm: None,
                device_type: axis.into(),
                number_of_leaf_jaw_pairs: 51.0,
                leaf_position_boundaries: None,
            })
            .collect(),
        control_points,
        private_tags: Vec::new(),
    }
}
