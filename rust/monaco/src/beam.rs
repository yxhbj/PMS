//! Monaco TEL/HYP beam source-model projection.

use crate::parse::format_float;
use crate::tel::{MonacoHypBeamDefinition, MonacoTelBeamGeometry};
use common::rtplan_input::{BeamInput, ControlPointInput, LeafPair};

pub fn build_monaco_beam_input(
    index: usize,
    definition: &MonacoHypBeamDefinition,
    tel_beam: &MonacoTelBeamGeometry,
    machine_name: &str,
    energy_name: &str,
    prescription_name: &str,
    prescription_dose: f64,
    beam_dose_gy: Option<f64>,
) -> Result<BeamInput, String> {
    let is_dynamic = definition.arc.abs() > 0.000001 || definition.dynamic_collimators;
    if is_dynamic
        && tel_beam
            .control_points
            .first()
            .map(|point| point.incremental_meterset.abs() > 0.000001)
            .unwrap_or(true)
    {
        return Err(format!(
            "Monaco dynamic beam {} does not start with zero incremental meterset",
            index + 1
        ));
    }
    let total_meterset = tel_beam
        .control_points
        .iter()
        .map(|point| point.incremental_meterset)
        .sum::<f64>();
    if !total_meterset.is_finite() || total_meterset <= 0.0 {
        return Err(format!(
            "Monaco beam {} has invalid total meterset",
            index + 1
        ));
    }

    let mut cumulative_meterset = 0.0;
    let control_points = tel_beam
        .control_points
        .iter()
        .map(|point| {
            cumulative_meterset += point.incremental_meterset;
            let [x1, x2, y1, y2] = point.jaw_bounds_mm;
            ControlPointInput {
                weight: if is_dynamic {
                    cumulative_meterset
                } else {
                    point.incremental_meterset
                },
                left_jaw_position: -x1 / 10.0,
                right_jaw_position: x2 / 10.0,
                top_jaw_position: y2 / 10.0,
                bottom_jaw_position: -y1 / 10.0,
                mlc_leaf_positions_raw: Some(encode_monaco_tel_leaf_positions(
                    &point.leaf_positions_mm,
                )),
                gantry: point.gantry,
                collimator: point.collimator,
                couch: point.couch,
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
            }
        })
        .collect::<Vec<_>>();
    let set_beam_type = if is_dynamic {
        "DYNAMIC"
    } else if control_points.len() > 1 {
        "STEP_AND_SHOOT"
    } else {
        "STATIC"
    };

    let beam_name = monaco_beam_name(definition, index);
    Ok(BeamInput {
        // Monaco writes the HYP beam description as the DICOM beam name and
        // falls back to the beam number when the description is empty.
        name: beam_name.clone(),
        field_id: Some(beam_name),
        beam_number: Some((index + 1) as i64),
        beam_dose_value: beam_dose_gy.filter(|value| value.is_finite() && *value > 0.0),
        modality: "Photons".to_string(),
        set_beam_type: set_beam_type.to_string(),
        treatment_delivery_type: "TREATMENT".to_string(),
        machine_name_and_version: machine_name.to_string(),
        machine_energy_name: energy_name.to_string(),
        source_axis_distance_mm: Some(tel_beam.source_axis_distance_mm),
        ssd: tel_beam
            .source_surface_distance_mm
            .filter(|value| value.is_finite() && *value > 0.0)
            .unwrap_or_default()
            / 10.0,
        dose_rate: None,
        // Monaco defines the X direction with its MLC; its own DICOM export
        // lists only ASYMY + MLCX, so no X jaw pair is written.
        x_jaws: Some(false),
        primary_dosimeter_unit: None,
        beam_description: None,
        device_types: None,
        private_tags: Vec::new(),
        prescription_point_name: Some("ISO".to_string()),
        prescription_name: prescription_name.to_string(),
        prescription_dose,
        normalized_dose: 0.0,
        monitor_units: Some(total_meterset),
        gantry_is_ccw: (definition.arc < -0.000001).then_some(1),
        gantry_is_cw: (definition.arc > 0.000001).then_some(1),
        control_points,
    })
}

pub fn monaco_beam_name(definition: &MonacoHypBeamDefinition, index: usize) -> String {
    let description = definition.description.trim();
    if description.is_empty() {
        (index + 1).to_string()
    } else {
        description.to_string()
    }
}

pub fn build_monaco_tel_leaf_pairs(boundaries_mm: &[f64]) -> Result<Vec<LeafPair>, String> {
    if boundaries_mm.len() < 2
        || !boundaries_mm
            .iter()
            .any(|boundary| boundary.abs() <= 0.000001)
    {
        return Err("Monaco TEL MLC boundaries do not contain the central boundary".to_string());
    }
    let mut leaf_pairs = Vec::<LeafPair>::with_capacity(boundaries_mm.len() - 1);
    for pair in boundaries_mm.windows(2) {
        if pair[1] <= pair[0] || (pair[0] < 0.0 && pair[1] > 0.0) {
            return Err(format!(
                "unsupported Monaco TEL MLC boundary pair {:?}",
                pair
            ));
        }
        leaf_pairs.push(LeafPair {
            center_position: (pair[0] + pair[1]) / 20.0,
            width: (pair[1] - pair[0]) / 10.0,
        });
    }
    Ok(leaf_pairs)
}

fn encode_monaco_tel_leaf_positions(positions_mm: &[f64]) -> String {
    let mut encoded = Vec::<String>::with_capacity(positions_mm.len());
    for pair in positions_mm.as_chunks::<2>().0 {
        encoded.push(format_float(pair[0] / 10.0));
        encoded.push(format_float(pair[1] / 10.0));
    }
    encoded.join(",")
}
