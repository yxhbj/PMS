//! Source-only, explicitly selected TaiChi plan and plan-summed physical dose.

use std::fs;
use std::path::Path;

use pms_dicom::{
    export_preordered_rtdose_f64, prepare_rtplan, write_rtplan_file, BeamInput, ControlPointInput,
    PointEntry, PrepareRtDoseRequest, PrepareRtPlanRequest, Prescription, WriteRtDoseRequest,
    WriteRtPlanRequest,
};
use pms_taichi::packet::TaichiPlanDoseProjection;
use pms_taichi::{
    TaichiArcBeam, TaichiImageGeometryScan, TaichiModelCollectionScan, TaichiModelList,
    TaichiSeriesMetadata, TaichiSeriesPatient,
};
use serde::Serialize;

use crate::taichi_model_export::fresh_uid;

#[derive(Debug, Serialize)]
pub struct TaichiWrittenPlanDose {
    pub source_model_uid: String,
    pub source_plan_offset: usize,
    pub source_beam_collection_offset: usize,
    pub source_delivery_offset: usize,
    pub source_packet_uid: String,
    pub rtplan_file: String,
    pub rtplan_sop_instance_uid: String,
    pub rtdose_file: String,
    pub rtdose_sop_instance_uid: String,
    pub fractions: u32,
    pub prescription_cgy: f64,
    pub beams: usize,
    pub control_points: usize,
    pub dose_projection: pms_taichi::packet::TaichiPlanDoseProjection,
    pub dose_grid_scaling_gy: f64,
    pub metadata_policy: String,
}

pub(crate) struct TaichiPlanWriteContext<'a> {
    pub input: &'a Path,
    pub data: &'a [u8],
    pub stage: &'a Path,
    pub model_uid: &'a str,
    pub model_list: &'a TaichiModelList,
    pub models: &'a TaichiModelCollectionScan,
    pub geometry: &'a TaichiImageGeometryScan,
    pub patient: &'a TaichiSeriesPatient,
    pub series: &'a TaichiSeriesMetadata,
    pub study_uid: &'a str,
    pub struct_uid: &'a str,
    pub study_date: &'a str,
    pub birth_date: &'a str,
    pub sex: &'a str,
    pub creation_date: &'a str,
    pub creation_time: &'a str,
    pub want_dose: bool,
}

pub(crate) fn write_plan_dose(
    c: TaichiPlanWriteContext<'_>,
) -> Result<Option<TaichiWrittenPlanDose>, String> {
    let matching = c
        .model_list
        .models
        .iter()
        .filter(|m| m.model_uid == c.model_uid)
        .collect::<Vec<_>>();
    if matching.len() != 1 {
        return Err("RTPLAN requires one explicitly selected counted source model".into());
    }
    let envelope = matching[0];
    let plan = pms_taichi::parse_plan_metadata_at(c.data, envelope.plan_offset)?;
    let beams = pms_taichi::parse_beam_collection_at(c.data, envelope.beam_collection_offset)?;
    let delivery = pms_taichi::parse_plan_delivery_at(c.data, envelope.delivery_offset)?;
    let session_cgy = plan.session_dose_cgy(&beams, &delivery)?;
    if plan.beam_collection_offset != envelope.beam_collection_offset
        || beams.end_offset != envelope.delivery_offset
        || delivery.model(c.models)?.uid != c.model_uid
        || delivery.packet_uid != envelope.prefix.packet_uid
    {
        return Err("Selected RTPLAN differs from its counted source ownership".into());
    }
    let mut points = Vec::new();
    let inputs = beams
        .beams
        .iter()
        .enumerate()
        .map(|(index, beam)| {
            let (input, point) = beam_input(beam, session_cgy, &plan.name, index, c.geometry)?;
            points.push(point);
            Ok(input)
        })
        .collect::<Result<Vec<_>, String>>()?;
    let plan_uid = fresh_uid("TAICHI-RP", c.model_uid);
    let dose_uid = fresh_uid("TAICHI-RD", &delivery.packet_uid);
    let plan_file = "RP.dcm";
    let dose_file = "RD.dcm";
    let request = WriteRtPlanRequest {
        output_file: output_path(c.stage, plan_file)?,
        plan_instance_uid: plan_uid.clone(),
        struct_instance_uid: c.struct_uid.into(),
        instance_creation_date: c.creation_date.into(),
        study_date: c.study_date.into(),
        study_time: String::new(),
        rtplan_date: c.creation_date.into(),
        rtplan_time: c.creation_time.into(),
        operators_name: String::new(),
        approval_status: "UNAPPROVED".into(),
        rtplan_intent: String::new(),
        software_versions: vec![env!("CARGO_PKG_VERSION").into()],
        physicians_of_record: String::new(),
        patient_name: c.patient.name.clone(),
        patient_id: c.patient.id.clone(),
        patient_birth_date: c.birth_date.into(),
        patient_sex: c.sex.into(),
        study_id: String::new(),
        study_instance_uid: c.study_uid.into(),
        frame_of_reference_uid: c.series.frame_of_reference_uid.clone(),
        rtplan_label: "TAICHI".into(),
        rtplan_name: plan.name.clone(),
        rtplan_description: "PMS source-only TaiChi conversion; generated UNAPPROVED; unknown machine geometry omitted/empty".into(),
        prepare_request: PrepareRtPlanRequest {
            patient_position: c.series.patient_position.clone(),
            iso_center: vec![],
            _machine_name: None,
            _machine_version_timestamp: None,
            machine_type: None,
            leaf_pairs: vec![],
            photon_energies: vec![],
            prescriptions: vec![Prescription {
                name: plan.name.clone(),
                number_of_fractions: f64::from(delivery.fractions),
                dose_value: Some(f64::from(plan.dose_value)),
                dose_volume: None,
                dose_absolute_volume: None,
                prescription_type: None,
                relative_prescription_level: None,
                referenced_roi_number: None,
            }],
            dose_reference_points: vec![],
            points,
            beams: inputs,
        },
    };
    let mut prepared = prepare_rtplan(request.prepare_request.clone())?;
    for beam in &mut prepared.beams {
        beam.primary_fluence_mode = "NON_STANDARD".into();
        beam.primary_fluence_mode_id = Some("FFF".into());
        let direction = match beams.beams[beam.dicom_beam_number - 1].direction_code {
            0 => "CW",
            1 => "CC",
            _ => return Err("Unsupported source gantry direction".into()),
        };
        let count = beam.control_points.len();
        for (index, cp) in beam.control_points.iter_mut().enumerate() {
            cp.gantry_rotation_direction = Some(
                if index + 1 == count {
                    "NONE"
                } else {
                    direction
                }
                .into(),
            );
        }
    }
    if prepared.beam_count != beams.beams.len()
        || prepared.control_point_count != envelope.control_point_count
        || prepared.num_fractions != i64::from(delivery.fractions)
    {
        return Err("RTPLAN preparation changed source control-point/fraction counts".into());
    }
    write_rtplan_file(&request, &prepared)?;
    if !c.want_dose {
        return Ok(None);
    }
    let grid = pms_taichi::packet::parse_packet_grid_at(c.data, envelope.prefix.grid_offset)?;
    let mut packet = None;
    for entry in fs::read_dir(c.input).map_err(|e| format!("Cannot list TaiChi packets: {e}"))? {
        let path = entry
            .map_err(|e| format!("Cannot inspect TaiChi packet entry: {e}"))?
            .path();
        if !path.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
            let n = n.to_ascii_lowercase();
            n.starts_with("patientpacket-") && n.ends_with(".pkt")
        }) {
            continue;
        }
        let bytes = fs::read(&path).map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
        let block = pms_taichi::container::parse_block_bytes(&bytes)?;
        if block.block_name != delivery.packet_uid {
            continue;
        }
        if packet.is_some() || block.version != "6.30.4981" {
            return Err("Duplicate or unsupported TaiChi dose packet container".into());
        }
        packet = Some(pms_taichi::packet::decode_packet_payload(
            block.payload_bytes(&bytes),
        )?);
    }
    let packet = packet.ok_or_else(|| {
        format!(
            "{}Selected source plan's dose packet is missing",
            crate::conversion_outcome::SOURCE_MISSING
        )
    })?;
    let projection =
        packet.project_plan_dose(&grid, &plan, &beams, &delivery, c.geometry, c.models)?;
    let dose = dose_request(&c, &plan_uid, &dose_uid, &projection)?;
    let values = projection
        .values_gy
        .iter()
        .map(|v| f64::from(*v))
        .collect::<Vec<_>>();
    let result = export_preordered_rtdose_f64(&dose, &values)?;
    if !result.has_output {
        return Err("Selected TaiChi dose did not produce RTDOSE output".into());
    }
    let dose_grid_scaling_gy = result
        .dose_grid_scaling
        .ok_or("Missing written Gy scaling")?;
    fs::remove_file(&dose.prepare_request.pixel_data_output_path)
        .map_err(|e| format!("Cannot remove TaiChi dose staging pixels: {e}"))?;
    Ok(Some(TaichiWrittenPlanDose {
        source_model_uid: c.model_uid.into(),
        source_plan_offset: plan.offset,
        source_beam_collection_offset: beams.offset,
        source_delivery_offset: delivery.offset,
        source_packet_uid: delivery.packet_uid,
        rtplan_file: plan_file.into(),
        rtplan_sop_instance_uid: plan_uid,
        rtdose_file: dose_file.into(),
        rtdose_sop_instance_uid: dose_uid,
        fractions: delivery.fractions,
        prescription_cgy: f64::from(plan.dose_value),
        beams: prepared.beam_count,
        control_points: prepared.control_point_count,
        dose_projection: projection,
        dose_grid_scaling_gy,
        metadata_policy: "PMS generated plan date/time and UNAPPROVED status; no inferred vendor approval, active model, SAD, SSD, device distances or MLC boundaries".into(),
    }))
}

fn beam_input(
    beam: &TaichiArcBeam,
    session_cgy: f64,
    prescription_name: &str,
    index: usize,
    images: &TaichiImageGeometryScan,
) -> Result<(BeamInput, PointEntry), String> {
    if beam.energy_name != "6 MV FFF CC"
        || beam.machine_name.is_empty()
        || beam.machine_name.len() > 16
        || !beam.machine_name.is_ascii()
        || beam.machine_name.chars().any(char::is_control)
        || beam.machine_name.contains([':', '\\'])
        || beam.name.is_empty()
        || beam.name.len() > 64
    {
        return Err("Unverified TaiChi beam energy/name or machine-name encoding".into());
    }
    let image = beam
        .image_results
        .first()
        .ok_or("Missing beam source image reference")?;
    let iso = images.project_source_point(&image.image_uid, beam.source_isocenter)?;
    let auxiliary = beam
        .auxiliary_result_points
        .first()
        .ok_or("Missing source beam dose point")?;
    let dose_point = images.project_source_point(&image.image_uid, auxiliary.source_point)?;
    let point_name = format!("beam-{}-dose", index + 1);
    let meterset = beam.project_meterset(session_cgy)?;
    let control_points = beam
        .control_points
        .iter()
        .zip(&meterset.cumulative_weights_1e4)
        .map(|(cp, weight)| {
            let geometry = cp.project_hfs_geometry()?;
            control_point_input(&geometry, f64::from(*weight) / 10000.0, iso)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let (cw, ccw) = match beam.direction_code {
        0 => (1, 0),
        1 => (0, 1),
        _ => return Err("Unsupported TaiChi source gantry direction".into()),
    };
    Ok((
        BeamInput {
            name: beam.name.clone(),
            field_id: None,
            beam_number: Some((index + 1) as i64),
            beam_dose_value: Some(auxiliary.project_dose_1e4_gy(session_cgy)? as f64 / 10000.0),
            modality: "Photons".into(),
            set_beam_type: "DYNAMIC".into(),
            treatment_delivery_type: "TREATMENT".into(),
            machine_name_and_version: beam.machine_name.clone(),
            machine_energy_name: beam.energy_name.clone(),
            source_axis_distance_mm: None,
            ssd: 0.0,
            dose_rate: None,
            x_jaws: Some(false),
            primary_dosimeter_unit: Some("MU".into()),
            beam_description: Some(beam.name.clone()),
            device_types: Some(vec!["ASYMY".into(), "MLCX".into()]),
            private_tags: vec![],
            prescription_point_name: Some(point_name.clone()),
            prescription_name: prescription_name.into(),
            prescription_dose: 0.0,
            normalized_dose: 0.0,
            monitor_units: Some(meterset.beam_meterset_deci_mu as f64 / 10.0),
            gantry_is_ccw: Some(ccw),
            gantry_is_cw: Some(cw),
            control_points,
        },
        PointEntry {
            name: point_name,
            refpoint: dose_point.to_vec(),
        },
    ))
}

fn control_point_input(
    geometry: &pms_taichi::TaichiArcGeometry,
    weight: f64,
    iso: [f64; 3],
) -> Result<ControlPointInput, String> {
    if geometry.mlcx_mm.len() != 120
        || !weight.is_finite()
        || !(0.0..=1.0).contains(&weight)
        || ![
            geometry.gantry_degrees,
            geometry.collimator_degrees,
            geometry.couch_degrees,
        ]
        .iter()
        .all(|v| v.is_finite())
        || !iso
            .iter()
            .chain(geometry.mlcx_mm.iter())
            .chain(geometry.y_jaws_mm.iter())
            .all(|v| v.is_finite())
    {
        return Err("Invalid TaiChi projected control point".into());
    }
    let raw = (0..60)
        .flat_map(|i| [geometry.mlcx_mm[i] / 10.0, geometry.mlcx_mm[i + 60] / 10.0])
        .map(|v| v.to_string())
        .collect::<Vec<_>>()
        .join(",");
    Ok(ControlPointInput {
        weight,
        left_jaw_position: 0.0,
        right_jaw_position: 0.0,
        top_jaw_position: geometry.y_jaws_mm[1] / 10.0,
        bottom_jaw_position: -geometry.y_jaws_mm[0] / 10.0,
        mlc_leaf_positions_raw: Some(raw),
        gantry: geometry.gantry_degrees,
        collimator: geometry.collimator_degrees,
        couch: geometry.couch_degrees,
        wedge_name: None,
        wedge_angle: None,
        wedge_orientation: None,
        isocenter_position: Some(iso.to_vec()),
        table_top_vertical_position: None,
        table_top_longitudinal_position: None,
        table_top_lateral_position: None,
        table_top_pitch_angle: None,
        table_top_roll_angle: None,
        private_tags: vec![],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn geometry() -> pms_taichi::TaichiArcGeometry {
        pms_taichi::TaichiArcGeometry {
            gantry_degrees: 180.0,
            collimator_degrees: 0.0,
            couch_degrees: 0.0,
            y_jaws_mm: [-140.0, 90.0],
            mlcx_mm: (0..120).map(|i| f64::from(i) - 60.0).collect(),
        }
    }

    #[test]
    fn converts_banked_mm_to_shared_interleaved_cm_without_extra_control_points() {
        let cp = control_point_input(&geometry(), 0.1234, [1.0, 2.0, 3.0]).unwrap();
        let values = cp
            .mlc_leaf_positions_raw
            .unwrap()
            .split(',')
            .map(|s| s.parse::<f64>().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(values.len(), 120);
        assert_eq!(&values[..4], &[-6.0, 0.0, -5.9, 0.1]);
        assert_eq!(&values[118..], &[-0.1, 5.9]);
        assert_eq!(cp.weight, 0.1234);
        assert_eq!(cp.top_jaw_position, 9.0);
        assert_eq!(cp.bottom_jaw_position, 14.0);
        assert_eq!(cp.isocenter_position, Some(vec![1.0, 2.0, 3.0]));
    }

    #[test]
    fn rejects_unverified_bank_dimensions_weights_and_nonfinite_geometry() {
        for weight in [-0.001, 1.001, f64::NAN] {
            assert!(control_point_input(&geometry(), weight, [0.0; 3]).is_err());
        }
        let mut g = geometry();
        g.mlcx_mm.pop();
        assert!(control_point_input(&g, 0.0, [0.0; 3]).is_err());
        let mut g = geometry();
        g.mlcx_mm[119] = f64::INFINITY;
        assert!(control_point_input(&g, 0.0, [0.0; 3]).is_err());
        let mut g = geometry();
        g.gantry_degrees = f64::NAN;
        assert!(control_point_input(&g, 0.0, [0.0; 3]).is_err());
        assert!(control_point_input(&geometry(), 0.0, [0.0, f64::NAN, 0.0]).is_err());
    }
}

fn output_path(stage: &Path, file: &str) -> Result<String, String> {
    stage
        .join(file)
        .to_str()
        .map(str::to_owned)
        .ok_or("Non-UTF8 TaiChi output path".into())
}

fn dose_request(
    c: &TaichiPlanWriteContext<'_>,
    plan_uid: &str,
    dose_uid: &str,
    p: &TaichiPlanDoseProjection,
) -> Result<WriteRtDoseRequest, String> {
    Ok(WriteRtDoseRequest {
        output_file: output_path(c.stage, "RD.dcm")?,
        dose_instance_uid: dose_uid.into(),
        instance_creation_date: c.creation_date.into(),
        study_date: c.study_date.into(),
        study_time: String::new(),
        manufacturer_model_name: "PMS".into(),
        software_versions: vec![env!("CARGO_PKG_VERSION").into()],
        physicians_of_record: String::new(),
        patient_name: c.patient.name.clone(),
        patient_birth_date: c.birth_date.into(),
        patient_id: c.patient.id.clone(),
        patient_sex: c.sex.into(),
        slice_thickness: p.spacing_xyz_mm[2],
        study_instance_uid: c.study_uid.into(),
        frame_of_reference_uid: c.series.frame_of_reference_uid.clone(),
        study_id: String::new(),
        image_position_patient: p.origin_mm.to_vec(),
        image_orientation_patient: p.orientation.to_vec(),
        prepare_request: PrepareRtDoseRequest {
            patient_position: c.series.patient_position.clone(),
            internal_anchor_mode: false,
            image_orientation_patient_override: Some(p.orientation.to_vec()),
            referenced_rtplan_sop_instance_uid: plan_uid.into(),
            referenced_struct_sop_instance_uid: Some(c.struct_uid.into()),
            dose_summation_type: "PLAN".into(),
            tissue_heterogeneity_correction: String::new(),
            fraction_group_number: None,
            dimensions: p.dimensions_xyz,
            spacing_mm: p.spacing_xyz_mm,
            image_position_patient: p.origin_mm,
            dose_grid_origin_cm: [0.0; 3],
            dose_grid_spacing_cm: [0.0; 3],
            pixel_data_output_path: output_path(c.stage, "dose-pixels.tmp")?,
            trial_prescription_dose: None,
            trial_prescription_percent: None,
            beams: vec![],
        },
    })
}
