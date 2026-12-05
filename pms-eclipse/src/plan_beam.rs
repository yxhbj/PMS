//! Eclipse plan/beam source-model projection.
//!
//! Projects typed Eclipse snapshot records into the neutral RTPLAN source
//! model (`BeamInput`/`ControlPointInput`/`LeafPair`). It depends only on the
//! reader record types and `pms-core`; the CLI supplies a thin adapter that
//! passes the snapshot records through.

use crate::plan_records::{
    EclipseControlPointRecord, EclipseExternalFieldCommonRecord, EclipseExternalFieldRecord,
    EclipseMlcLeafRecord, EclipseRadiationRecord, EclipseRtPlanRecord,
};
use crate::snapshot_records::EclipseSnapshotRecords;
use pms_core::rtplan_input::{BeamInput, ControlPointInput, LeafPair};

const POSITION_TOLERANCE_MM: f64 = 1e-5;

pub struct ProjectedBeam {
    pub beam: BeamInput,
    pub iso_center_mm: [f64; 3],
    pub leaf_pairs: Vec<LeafPair>,
    pub energy_name: String,
    pub machine_type: String,
    pub primary_fluence_mode: String,
    pub primary_fluence_mode_id: Option<String>,
    pub wedge: Option<ProjectedWedge>,
    pub block_tray_id: Option<String>,
    pub has_source_isocenter: bool,
    pub mlc_source_distance_mm: Option<f64>,
}

pub struct ProjectedWedge {
    pub id: String,
    pub kind: String,
    pub angle: i64,
    pub orientation: i32,
}

pub fn project_beam(
    records: &EclipseSnapshotRecords,
    rt_plan: &EclipseRtPlanRecord,
    radiation: &EclipseRadiationRecord,
    prescription_total_cgy: f64,
) -> Result<ProjectedBeam, String> {
    let common = unique_record(
        records
            .external_field_common
            .iter()
            .filter(|record| record.radiation_ser == radiation.radiation_ser),
        &format!(
            "RadiationSer {} ExternalFieldCommon",
            radiation.radiation_ser
        ),
    )?;
    let treatment_delivery_type =
        resolve_delivery_type(radiation.radiation_ser, common.setup_field_flag)?;
    let field = unique_record(
        records
            .external_fields
            .iter()
            .filter(|record| record.radiation_ser == radiation.radiation_ser),
        &format!("RadiationSer {} ExternalField", radiation.radiation_ser),
    )?;
    // Monitor units are optional. Eclipse leaves vv_syFieldMU.MU empty for
    // static fields and some arcs, and its official DICOM export omits
    // BeamMeterset in that case, so missing MU must not block RTPLAN export.
    let monitor_units = records
        .field_mus
        .iter()
        .find(|record| {
            record.radiation_ser == radiation.radiation_ser
                && record.rt_plan_ser == rt_plan.rt_plan_ser
                && record.plan_setup_ser == rt_plan.plan_setup_ser
        })
        .and_then(|record| record.monitor_units)
        .filter(|value| value.is_finite() && *value > 0.0);
    let resource_ser = radiation
        .resource_ser
        .ok_or_else(|| "Radiation ResourceSer is missing".to_string())?;
    let machine = records
        .machines
        .iter()
        .find(|record| record.resource_ser == resource_ser)
        .ok_or_else(|| format!("Machine ResourceSer {} is missing", resource_ser))?;
    let energy_mode_ser = common
        .energy_mode_ser
        .ok_or_else(|| "ExternalFieldCommon EnergyModeSer is missing".to_string())?;
    let energy_mode = records
        .energy_modes
        .iter()
        .find(|record| record.energy_mode_ser == energy_mode_ser)
        .ok_or_else(|| format!("EnergyModeSer {} is missing", energy_mode_ser))?;
    if energy_mode
        .resource_ser
        .is_some_and(|value| value != resource_ser)
    {
        return Err(format!(
            "EnergyModeSer {} belongs to a different machine",
            energy_mode_ser
        ));
    }
    let source_energy = positive_f64(energy_mode.energy, "EnergyMode.Energy")?;
    let energy_name = energy_mev_text(source_energy);
    let modality = radiation_modality(
        energy_mode.radiation_type.as_deref(),
        radiation.radiation_type.as_deref(),
    )?;
    let has_source_isocenter = common.iso_center_position_x.is_some()
        || common.iso_center_position_y.is_some()
        || common.iso_center_position_z.is_some();
    let device_plan = records
        .plan_setups
        .iter()
        .find(|plan| plan.plan_setup_ser == rt_plan.plan_setup_ser)
        .is_some_and(|plan| plan.structure_set_ser.is_none());
    let iso_center_mm = if !has_source_isocenter && device_plan {
        [0.0; 3]
    } else {
        [
            required_f64(common.iso_center_position_x, "IsoCenterPositionX")?,
            required_f64(common.iso_center_position_y, "IsoCenterPositionY")?,
            required_f64(common.iso_center_position_z, "IsoCenterPositionZ")?,
        ]
    };

    let mut control_points = records
        .control_points
        .iter()
        .filter(|control_point| control_point.radiation_ser == radiation.radiation_ser)
        .collect::<Vec<_>>();
    control_points.sort_by_key(|control_point| {
        (
            control_point.control_point_index,
            control_point.control_point_ser,
        )
    });
    let technique_is_static = radiation
        .technique_label
        .as_deref()
        .is_some_and(|value| value.to_ascii_uppercase().contains("STATIC"));
    validate_sparse_field(
        field,
        radiation,
        &treatment_delivery_type,
        control_points.len(),
    )?;
    let zero_control_point_field = control_points.is_empty();
    let synthesize_arc = zero_control_point_field
        && treatment_delivery_type == "TREATMENT"
        && gantry_direction(field.gantry_rtn_direction.as_deref())? != (None, None);
    let is_static_field = !synthesize_arc && (technique_is_static || zero_control_point_field);
    // Eclipse stores no (or a single) ControlPoint row for static fields, yet
    // its DICOM export emits a two-control-point STATIC beam. Synthesize or
    // expand to the pair so a sparse ControlPoint table does not block static
    // RTPLAN export.
    let mut synthesized_static_points: Vec<EclipseControlPointRecord> = Vec::new();
    if (is_static_field || synthesize_arc) && control_points.len() <= 1 {
        let source = control_points.first().copied();
        for (index, weight) in [(0, 0.0f64), (1, 1.0f64)] {
            synthesized_static_points.push(EclipseControlPointRecord {
                control_point_ser: radiation.radiation_ser * 1000 + i64::from(index),
                radiation_ser: radiation.radiation_ser,
                control_point_index: index,
                control_point_type: Some("ControlPoint".to_string()),
                meterset_weight: Some(weight),
                nominal_energy: source.and_then(|value| value.nominal_energy),
                coll_x1: source.and_then(|value| value.coll_x1).or(field.coll_x1),
                coll_x2: source.and_then(|value| value.coll_x2).or(field.coll_x2),
                coll_y1: source.and_then(|value| value.coll_y1).or(field.coll_y1),
                coll_y2: source.and_then(|value| value.coll_y2).or(field.coll_y2),
                gantry_rtn: if synthesize_arc && index == 1 {
                    field.stop_angle
                } else {
                    source
                        .and_then(|value| value.gantry_rtn)
                        .or(field.gantry_rtn)
                },
                coll_rtn: source.and_then(|value| value.coll_rtn).or(field.coll_rtn),
                off_plane_angle: Some(0.0),
                patient_support_angle: source
                    .and_then(|value| value.patient_support_angle)
                    .or(common.patient_support_angle),
                iso_center_position_x: source.and_then(|value| value.iso_center_position_x),
                iso_center_position_y: source.and_then(|value| value.iso_center_position_y),
                iso_center_position_z: source.and_then(|value| value.iso_center_position_z),
                leaf_positions_a: source
                    .map(|value| value.leaf_positions_a.clone())
                    .unwrap_or_default(),
                leaf_positions_b: source
                    .map(|value| value.leaf_positions_b.clone())
                    .unwrap_or_default(),
            });
        }
        control_points.clear();
        control_points.extend(synthesized_static_points.iter());
    }
    validate_control_points(&control_points, radiation.radiation_ser)?;
    validate_control_point_nominal_energy(&control_points, source_energy, radiation.radiation_ser)?;
    let set_beam_type = if is_static_field {
        "STATIC".to_string()
    } else {
        classify_beam_type(&control_points, radiation.radiation_ser)?
    };
    let mlc_projection = project_mlc(records, radiation.radiation_ser, &control_points)?;
    let projected_control_points = control_points
        .iter()
        .enumerate()
        .map(|(index, control_point)| {
            project_control_point(
                common,
                field,
                control_point,
                mlc_projection.raw_positions.get(index).cloned().flatten(),
                iso_center_mm,
            )
        })
        .collect::<Result<Vec<_>, _>>()?;
    let beam_number = radiation
        .radiation_number
        .filter(|value| *value > 0)
        .ok_or_else(|| "RadiationNumber is missing or non-positive".to_string())?;
    let machine_name = required_text(
        machine
            .machine_id
            .as_deref()
            .or(machine.machine_name.as_deref()),
        "MachineId/MachineName",
    )?;
    let machine_type = [
        machine.manufacturer_name.as_deref().unwrap_or_default(),
        machine.machine_model.as_deref().unwrap_or_default(),
        machine.machine_type.as_deref().unwrap_or_default(),
    ]
    .join(" ")
    .trim()
    .to_string();
    let (gantry_is_cw, gantry_is_ccw) = gantry_direction(field.gantry_rtn_direction.as_deref())?;
    let (primary_fluence_mode, primary_fluence_mode_id) =
        source_fluence_mode(records, radiation.radiation_ser, resource_ser)?;
    let (wedge, block_tray_id) =
        source_accessories(records, radiation.radiation_ser, resource_ser)?;
    let mlc_source_distance_mm = records
        .field_add_ons
        .iter()
        .filter(|link| link.radiation_ser == radiation.radiation_ser)
        .find_map(|link| {
            records
                .mlcs
                .iter()
                .find(|mlc| mlc.add_on_ser == link.add_on_ser)
                .and_then(|mlc| mlc.source_distance)
        });
    if mlc_source_distance_mm.is_some_and(|value| !value.is_finite() || value <= 0.0) {
        return Err("Invalid source MLC distance".to_string());
    }
    Ok(ProjectedBeam {
        beam: BeamInput {
            name: radiation
                .radiation_name
                .clone()
                .or_else(|| radiation.radiation_id.clone())
                .unwrap_or_else(|| format!("Field {}", beam_number)),
            field_id: radiation.radiation_id.clone(),
            beam_number: Some(i64::from(beam_number)),
            beam_dose_value: source_beam_dose(
                records,
                rt_plan.rt_plan_ser,
                radiation.radiation_ser,
            )?,
            modality,
            set_beam_type,
            treatment_delivery_type,
            machine_name_and_version: machine_name.to_string(),
            machine_energy_name: energy_name.clone(),
            source_axis_distance_mm: Some(1000.0),
            ssd: common
                .ssd
                .filter(|value| value.is_finite() && *value > 0.0)
                .unwrap_or(0.0),
            dose_rate: field
                .dose_rate
                .or(energy_mode.max_dose_rate)
                .or(energy_mode.min_dose_rate),
            x_jaws: None,
            primary_dosimeter_unit: None,
            beam_description: radiation.comment.clone(),
            device_types: symmetric_jaw_device_types(
                field.coll_mode.as_deref(),
                !mlc_projection.leaf_pairs.is_empty(),
            ),
            private_tags: Vec::new(),
            prescription_point_name: None,
            prescription_name: String::new(),
            prescription_dose: prescription_total_cgy,
            normalized_dose: 0.0,
            monitor_units,
            gantry_is_ccw,
            gantry_is_cw,
            control_points: projected_control_points,
        },
        iso_center_mm,
        leaf_pairs: mlc_projection.leaf_pairs,
        energy_name,
        machine_type,
        primary_fluence_mode,
        primary_fluence_mode_id,
        wedge,
        block_tray_id,
        has_source_isocenter,
        mlc_source_distance_mm,
    })
}

fn source_accessories(
    records: &EclipseSnapshotRecords,
    radiation_ser: i64,
    resource_ser: i64,
) -> Result<(Option<ProjectedWedge>, Option<String>), String> {
    let mut wedge = None;
    let mut tray = None;
    let mut seen = std::collections::HashSet::new();
    for link in records
        .field_add_ons
        .iter()
        .filter(|link| link.radiation_ser == radiation_ser)
    {
        if !seen.insert(link.add_on_ser) {
            continue;
        }
        let addon = records
            .add_ons
            .iter()
            .find(|addon| addon.add_on_ser == link.add_on_ser)
            .ok_or("Missing source accessory")?;
        let kind = addon.add_on_type.as_deref().unwrap_or_default();
        if kind != "Wedge" && kind != "Tray" {
            continue;
        }
        if addon
            .resource_ser
            .is_some_and(|owner| owner != resource_ser)
        {
            return Err("Accessory belongs to a different machine".to_string());
        }
        let id = required_text(addon.add_on_id.as_deref(), "Accessory ID")?.to_string();
        if kind == "Tray" {
            if tray.replace(id).is_some() {
                return Err("Multiple source trays".to_string());
            }
            continue;
        }
        let mut definitions = records
            .wedges
            .iter()
            .filter(|item| item.add_on_ser == addon.add_on_ser);
        let definition = definitions
            .next()
            .ok_or("Missing source Wedge definition; regenerate snapshot")?;
        if definitions.next().is_some() || wedge.is_some() {
            return Err("Multiple source wedge definitions".to_string());
        }
        if !definition.wedge_angle.is_finite()
            || !(0.0..=90.0).contains(&definition.wedge_angle)
            || definition.wedge_angle.fract() != 0.0
        {
            return Err("Invalid source wedge angle".to_string());
        }
        let orientation = match [
            definition.thin_edge_to_x1_flag,
            definition.thin_edge_to_x2_flag,
            definition.thin_edge_to_y1_flag,
            definition.thin_edge_to_y2_flag,
        ] {
            [1, 0, 0, 0] => 90,
            [0, 1, 0, 0] => 270,
            [0, 0, 1, 0] => 0,
            [0, 0, 0, 1] => 180,
            _ => return Err("Source wedge must have exactly one thin-edge direction".to_string()),
        };
        let kind = match definition.wedge_type.as_str() {
            "StandardWedge" => "STANDARD",
            "DynamicWedge" => "DYNAMIC",
            _ => return Err("Unsupported source WedgeType".to_string()),
        };
        wedge = Some(ProjectedWedge {
            id,
            kind: kind.to_string(),
            angle: definition.wedge_angle as i64,
            orientation,
        });
    }
    Ok((wedge, tray))
}

fn source_beam_dose(
    records: &EclipseSnapshotRecords,
    rt_plan_ser: i64,
    radiation_ser: i64,
) -> Result<Option<f64>, String> {
    let mut points = records.radiation_ref_points.iter().filter(|point| {
        point.rt_plan_ser == rt_plan_ser
            && point.radiation_ser == radiation_ser
            && point.dose_specification_flag == Some(1)
    });
    let Some(point) = points.next() else {
        return Ok(None);
    };
    if points.next().is_some() {
        return Err("Multiple dose specification points for source beam".to_string());
    }
    match point.field_dose {
        Some(value) if !value.is_finite() || value < 0.0 => {
            Err("Source beam FieldDose is non-finite or negative".to_string())
        }
        value => Ok(value),
    }
}

fn source_fluence_mode(
    records: &EclipseSnapshotRecords,
    radiation_ser: i64,
    resource_ser: i64,
) -> Result<(String, Option<String>), String> {
    let mut mode = None;
    for link in records
        .field_add_ons
        .iter()
        .filter(|link| link.radiation_ser == radiation_ser)
    {
        let addon = records
            .add_ons
            .iter()
            .find(|addon| addon.add_on_ser == link.add_on_ser)
            .ok_or_else(|| format!("FieldAddOn AddOnSer {} is missing", link.add_on_ser))?;
        if !addon
            .add_on_type
            .as_deref()
            .is_some_and(|kind| kind.eq_ignore_ascii_case("PrimaryFluenceMode"))
        {
            continue;
        }
        if addon
            .resource_ser
            .is_some_and(|owner| owner != resource_ser)
        {
            return Err("PrimaryFluenceMode belongs to a different machine".to_string());
        }
        let resolved = match addon.add_on_id.as_deref().map(str::trim) {
            Some(value) if value.eq_ignore_ascii_case("FFF") => {
                ("NON_STANDARD".to_string(), Some("FFF".to_string()))
            }
            Some(value) if value.eq_ignore_ascii_case("STANDARD") => ("STANDARD".to_string(), None),
            _ => {
                return Err(
                    "Unsupported or missing source PrimaryFluenceMode identifier".to_string(),
                )
            }
        };
        if mode.as_ref().is_some_and(|existing| existing != &resolved) {
            return Err("Conflicting source PrimaryFluenceMode attachments".to_string());
        }
        mode = Some(resolved);
    }
    Ok(mode.unwrap_or_else(|| ("STANDARD".to_string(), None)))
}

pub fn leaf_pairs_match(left: &[LeafPair], right: &[LeafPair]) -> bool {
    left.len() == right.len()
        && left.iter().zip(right).all(|(left, right)| {
            (left.center_position - right.center_position).abs() <= POSITION_TOLERANCE_MM
                && (left.width - right.width).abs() <= POSITION_TOLERANCE_MM
        })
}

fn validate_sparse_field(
    field: &EclipseExternalFieldRecord,
    radiation: &EclipseRadiationRecord,
    delivery_type: &str,
    control_point_count: usize,
) -> Result<(), String> {
    if control_point_count > 1 || delivery_type == "SETUP" {
        return Ok(());
    }
    let direction = gantry_direction(field.gantry_rtn_direction.as_deref())?;
    let technique = radiation
        .technique_label
        .as_deref()
        .unwrap_or_default()
        .to_ascii_uppercase();
    let rotating = direction.0.is_some() || direction.1.is_some();
    let dynamic = ["ARC", "DYNAMIC", "VMAT", "IMRT"]
        .iter()
        .any(|value| technique.contains(value));
    let changing_angle = match (field.gantry_rtn, field.stop_angle) {
        (Some(start), Some(stop)) => {
            if !start.is_finite() || !stop.is_finite() {
                return Err("ExternalField gantry endpoints are non-finite".to_string());
            }
            let difference = (stop - start).rem_euclid(360.0);
            difference.min(360.0 - difference) > 1e-5
        }
        _ => false,
    };
    let modulation_requires_points = ["DYNAMIC", "VMAT", "IMRT"]
        .iter()
        .any(|value| technique.contains(value));
    if control_point_count == 0 && rotating && changing_angle && !modulation_requires_points {
        return Ok(());
    }
    if rotating || dynamic || changing_angle {
        return Err(format!(
            "RadiationSer {} has insufficient source control points for rotating or modulated treatment; static synthesis is unsafe",
            radiation.radiation_ser
        ));
    }
    Ok(())
}

fn resolve_delivery_type(
    radiation_ser: i64,
    setup_field_flag: Option<i32>,
) -> Result<String, String> {
    match setup_field_flag {
        Some(0) => Ok("TREATMENT".to_string()),
        Some(1) => Ok("SETUP".to_string()),
        Some(value) => Err(format!(
            "RadiationSer {} SetupFieldFlag {} is unsupported",
            radiation_ser, value
        )),
        None => Err(format!(
            "RadiationSer {} SetupFieldFlag is missing",
            radiation_ser
        )),
    }
}

fn symmetric_jaw_device_types(coll_mode: Option<&str>, has_mlc: bool) -> Option<Vec<String>> {
    if !coll_mode.is_some_and(|value| value.eq_ignore_ascii_case("Symmetry")) {
        return None;
    }
    let mut types = vec!["X".to_string(), "Y".to_string()];
    if has_mlc {
        types.push("MLCX".to_string());
    }
    Some(types)
}

fn validate_control_points(
    control_points: &[&EclipseControlPointRecord],
    radiation_ser: i64,
) -> Result<(), String> {
    if control_points.is_empty() {
        return Err(format!(
            "RadiationSer {} has no ControlPoint rows",
            radiation_ser
        ));
    }
    for (expected_index, control_point) in control_points.iter().enumerate() {
        let control_point_type = required_text(
            control_point.control_point_type.as_deref(),
            "ControlPoint.ControlPointType",
        )?;
        if !control_point_type.eq_ignore_ascii_case("ControlPoint") {
            return Err(format!(
                "RadiationSer {} has unsupported ControlPointType {:?} at index {}",
                radiation_ser, control_point.control_point_type, expected_index
            ));
        }
        if control_point.control_point_index != expected_index as i32 {
            return Err(format!(
                "RadiationSer {} ControlPointIndex sequence is not contiguous at {}",
                radiation_ser, expected_index
            ));
        }
        required_f64(control_point.meterset_weight, "ControlPoint.MetersetWeight")?;
    }
    if control_points.len() > 1 {
        let first = control_points[0].meterset_weight.unwrap_or_default();
        let last = control_points
            .last()
            .and_then(|control_point| control_point.meterset_weight)
            .unwrap_or_default();
        if first.abs() > 1e-9 || (last - 1.0).abs() > 1e-9 {
            return Err(format!(
                "RadiationSer {} cumulative meterset weights do not start at zero and end at one",
                radiation_ser
            ));
        }
        if control_points.windows(2).any(|pair| {
            pair[1].meterset_weight.unwrap_or_default() + 1e-12
                < pair[0].meterset_weight.unwrap_or_default()
        }) {
            return Err(format!(
                "RadiationSer {} cumulative meterset weights decrease",
                radiation_ser
            ));
        }
    }
    Ok(())
}

fn validate_control_point_nominal_energy(
    control_points: &[&EclipseControlPointRecord],
    source_energy: f64,
    radiation_ser: i64,
) -> Result<(), String> {
    let expected_mev = energy_mev(positive_f64(Some(source_energy), "EnergyMode.Energy")?);
    for control_point in control_points {
        let Some(nominal_energy) = control_point.nominal_energy else {
            continue;
        };
        let actual_mev = energy_mev(positive_f64(
            Some(nominal_energy),
            "ControlPoint.NominalEnergy",
        )?);
        if (actual_mev - expected_mev).abs() > 1e-6 {
            return Err(format!(
                "RadiationSer {} ControlPointIndex {} NominalEnergy {} MeV does not match EnergyMode {} MeV",
                radiation_ser,
                control_point.control_point_index,
                format_decimal(actual_mev),
                format_decimal(expected_mev)
            ));
        }
    }
    Ok(())
}

fn classify_beam_type(
    control_points: &[&EclipseControlPointRecord],
    radiation_ser: i64,
) -> Result<String, String> {
    if control_points.len() == 1 {
        return Err(format!(
            "RadiationSer {} has one source control point; static endpoint expansion is not yet validated",
            radiation_ser
        ));
    }
    Ok("DYNAMIC".to_string())
}

fn resolved_jaws(
    control_point: &EclipseControlPointRecord,
    field: &EclipseExternalFieldRecord,
) -> Result<[f64; 4], String> {
    let x1 = required_f64(control_point.coll_x1.or(field.coll_x1), "CollX1")?;
    let x2 = required_f64(control_point.coll_x2.or(field.coll_x2), "CollX2")?;
    let y1 = required_f64(control_point.coll_y1.or(field.coll_y1), "CollY1")?;
    let y2 = required_f64(control_point.coll_y2.or(field.coll_y2), "CollY2")?;
    if x1 > x2 || y1 > y2 {
        return Err("control-point jaw boundaries are reversed".to_string());
    }
    Ok([x1, x2, y1, y2])
}

struct MlcProjection {
    leaf_pairs: Vec<LeafPair>,
    raw_positions: Vec<Option<String>>,
}

fn project_mlc(
    records: &EclipseSnapshotRecords,
    radiation_ser: i64,
    control_points: &[&EclipseControlPointRecord],
) -> Result<MlcProjection, String> {
    let mut add_on_ids = records
        .field_add_ons
        .iter()
        .filter(|record| record.radiation_ser == radiation_ser)
        .map(|record| record.add_on_ser)
        .collect::<Vec<_>>();
    add_on_ids.sort_unstable();
    add_on_ids.dedup();
    let mut mlc_add_on_ids = Vec::new();
    for add_on_ser in add_on_ids {
        let add_on = records
            .add_ons
            .iter()
            .find(|record| record.add_on_ser == add_on_ser)
            .ok_or_else(|| format!("FieldAddOn AddOnSer {} is missing", add_on_ser))?;
        if add_on
            .add_on_type
            .as_deref()
            .is_some_and(|value| value.eq_ignore_ascii_case("MLC"))
        {
            mlc_add_on_ids.push(add_on_ser);
        } else if !add_on.add_on_type.as_deref().is_some_and(|value| {
            ["PrimaryFluenceMode", "Wedge", "Tray"]
                .iter()
                .any(|kind| value.eq_ignore_ascii_case(kind))
        }) {
            return Err(format!(
                "RadiationSer {} has unsupported delivery accessory {:?}; refusing to omit it",
                radiation_ser, add_on.add_on_type
            ));
        }
    }
    if mlc_add_on_ids.is_empty() {
        return Ok(MlcProjection {
            leaf_pairs: Vec::new(),
            raw_positions: vec![None; control_points.len()],
        });
    }
    if mlc_add_on_ids.len() != 1 {
        return Err(format!(
            "RadiationSer {} has {} MLC add-ons; expected one",
            radiation_ser,
            mlc_add_on_ids.len()
        ));
    }
    let add_on_ser = mlc_add_on_ids[0];
    let mlc = records
        .mlcs
        .iter()
        .find(|record| record.add_on_ser == add_on_ser)
        .ok_or_else(|| format!("MLC AddOnSer {} is missing", add_on_ser))?;
    validate_mlc_rotation(add_on_ser, mlc.rotation)?;
    let banks = records
        .mlc_banks
        .iter()
        .filter(|record| record.add_on_ser == add_on_ser)
        .collect::<Vec<_>>();
    let bank_a = unique_record(
        banks.iter().copied().filter(|bank| {
            bank.mlc_bank_id
                .as_deref()
                .is_some_and(|value| value.eq_ignore_ascii_case("A"))
        }),
        &format!("MLC AddOnSer {} bank A", add_on_ser),
    )?;
    let bank_b = unique_record(
        banks.iter().copied().filter(|bank| {
            bank.mlc_bank_id
                .as_deref()
                .is_some_and(|value| value.eq_ignore_ascii_case("B"))
        }),
        &format!("MLC AddOnSer {} bank B", add_on_ser),
    )?;
    let mut leaves_a = records
        .mlc_leaves
        .iter()
        .filter(|leaf| leaf.mlc_bank_ser == bank_a.mlc_bank_ser)
        .collect::<Vec<_>>();
    let mut leaves_b = records
        .mlc_leaves
        .iter()
        .filter(|leaf| leaf.mlc_bank_ser == bank_b.mlc_bank_ser)
        .collect::<Vec<_>>();
    leaves_a.sort_by_key(|leaf| leaf.leaf_number);
    leaves_b.sort_by_key(|leaf| leaf.leaf_number);
    if leaves_a.is_empty() || leaves_a.len() != leaves_b.len() {
        return Err(format!(
            "MLC AddOnSer {} bank leaf counts do not match",
            add_on_ser
        ));
    }
    for (index, (leaf_a, leaf_b)) in leaves_a.iter().zip(&leaves_b).enumerate() {
        if leaf_a.leaf_number != (index + 1) as i32
            || leaf_b.leaf_number != leaf_a.leaf_number
            || !optional_f64_match(leaf_a.offset_y, leaf_b.offset_y)
            || !optional_f64_match(leaf_a.width, leaf_b.width)
        {
            return Err(format!(
                "MLC AddOnSer {} bank geometry differs at leaf {}",
                add_on_ser,
                index + 1
            ));
        }
    }
    validate_mlcx_leaf_layout(add_on_ser, &leaves_a)?;
    let leaf_pairs = leaves_a
        .iter()
        .map(|leaf| {
            Ok(LeafPair {
                center_position: required_f64(leaf.offset_y, "MLCLeaf.OffsetY")? / 10.0,
                width: positive_f64(leaf.width, "MLCLeaf.Width")? / 10.0,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let raw_positions = control_points
        .iter()
        .map(|control_point| encode_mlc_positions(control_point, &leaves_a, &leaves_b).map(Some))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(MlcProjection {
        leaf_pairs,
        raw_positions,
    })
}

fn validate_mlc_rotation(add_on_ser: i64, rotation: Option<f64>) -> Result<(), String> {
    let rotation = required_f64(rotation, "MLC.Rotation")?;
    if rotation.abs() > 1e-9 {
        return Err(format!(
            "MLC AddOnSer {} rotation {} is unsupported; only MLCX rotation 0 is validated",
            add_on_ser, rotation
        ));
    }
    Ok(())
}

fn validate_mlcx_leaf_layout(
    add_on_ser: i64,
    leaves: &[&EclipseMlcLeafRecord],
) -> Result<(), String> {
    if leaves.len() < 2 || !leaves.len().is_multiple_of(2) {
        return Err(format!(
            "MLC AddOnSer {} requires a nonzero even leaf-pair count",
            add_on_ser
        ));
    }
    let mut edges = Vec::with_capacity(leaves.len());
    for leaf in leaves {
        let center = required_f64(leaf.offset_y, "MLCLeaf.OffsetY")?;
        let width = positive_f64(leaf.width, "MLCLeaf.Width")?;
        edges.push((center - width / 2.0, center + width / 2.0, center));
    }
    for pair in edges.windows(2) {
        if (pair[0].1 - pair[1].0).abs() > 1e-6 {
            return Err(format!(
                "MLC AddOnSer {} leaf boundaries are not contiguous",
                add_on_ser
            ));
        }
    }
    let half = edges.len() / 2;
    if edges[..half].iter().any(|edge| edge.2 >= 0.0)
        || edges[half..].iter().any(|edge| edge.2 <= 0.0)
        || edges[half - 1].1.abs() > 1e-6
        || edges[half].0.abs() > 1e-6
    {
        return Err(format!(
            "MLC AddOnSer {} is not a zero-centered MLCX layout",
            add_on_ser
        ));
    }
    Ok(())
}

fn encode_mlc_positions(
    control_point: &EclipseControlPointRecord,
    leaves_a: &[&EclipseMlcLeafRecord],
    leaves_b: &[&EclipseMlcLeafRecord],
) -> Result<String, String> {
    let mut values = Vec::with_capacity(leaves_a.len() * 2);
    for (leaf_a, leaf_b) in leaves_a.iter().zip(leaves_b) {
        let index_a = usize::try_from(leaf_a.leaf_number - 1)
            .map_err(|_| "MLC bank A leaf number is invalid".to_string())?;
        let index_b = usize::try_from(leaf_b.leaf_number - 1)
            .map_err(|_| "MLC bank B leaf number is invalid".to_string())?;
        let position_a = control_point
            .leaf_positions_a
            .get(index_a)
            .copied()
            .flatten()
            .filter(|value| value.is_finite())
            .ok_or_else(|| {
                format!(
                    "ControlPointSer {} bank A leaf {} position is missing",
                    control_point.control_point_ser, leaf_a.leaf_number
                )
            })?;
        let position_b = control_point
            .leaf_positions_b
            .get(index_b)
            .copied()
            .flatten()
            .filter(|value| value.is_finite())
            .ok_or_else(|| {
                format!(
                    "ControlPointSer {} bank B leaf {} position is missing",
                    control_point.control_point_ser, leaf_b.leaf_number
                )
            })?;
        // Eclipse's DICOM export stores bank B (PlanPosLeafNB) as the first
        // bank (X1) and bank A (PlanPosLeafNA) as the second bank (X2), so the
        // interleaved neutral order is [B, A] rather than [A, B].
        values.push(format_decimal(position_b / 1000.0));
        values.push(format_decimal(position_a / 1000.0));
    }
    Ok(values.join(","))
}

fn project_control_point(
    common: &EclipseExternalFieldCommonRecord,
    field: &EclipseExternalFieldRecord,
    control_point: &EclipseControlPointRecord,
    mlc_leaf_positions_raw: Option<String>,
    plan_iso_center_mm: [f64; 3],
) -> Result<ControlPointInput, String> {
    let iso_center_mm = match (
        control_point.iso_center_position_x,
        control_point.iso_center_position_y,
        control_point.iso_center_position_z,
    ) {
        (Some(x), Some(y), Some(z)) if x.is_finite() && y.is_finite() && z.is_finite() => {
            [x * 10.0, y * 10.0, z * 10.0]
        }
        (None, None, None) => plan_iso_center_mm,
        _ => return Err("ControlPoint isocenter is incomplete or non-finite".to_string()),
    };
    if !points_match(iso_center_mm, plan_iso_center_mm) {
        return Err(format!(
            "ControlPointSer {} isocenter differs from its beam",
            control_point.control_point_ser
        ));
    }
    let [x1, x2, y1, y2] = resolved_jaws(control_point, field)?;
    let off_plane = control_point.off_plane_angle.unwrap_or(0.0);
    if !off_plane.is_finite() || off_plane.abs() > 1e-9 {
        return Err("non-zero ControlPoint OffPlaneAngle is unsupported".to_string());
    }
    Ok(ControlPointInput {
        weight: required_f64(control_point.meterset_weight, "MetersetWeight")?,
        left_jaw_position: -x1,
        right_jaw_position: x2,
        top_jaw_position: y2,
        bottom_jaw_position: -y1,
        mlc_leaf_positions_raw,
        gantry: required_f64(control_point.gantry_rtn.or(field.gantry_rtn), "GantryRtn")?,
        collimator: required_f64(control_point.coll_rtn.or(field.coll_rtn), "CollRtn")?,
        couch: required_f64(
            control_point
                .patient_support_angle
                .or(common.patient_support_angle),
            "PatientSupportAngle",
        )?,
        wedge_name: None,
        wedge_angle: None,
        wedge_orientation: None,
        isocenter_position: None,
        table_top_vertical_position: common.couch_vrt.map(|value| value * 10.0),
        table_top_longitudinal_position: common.couch_lng.map(|value| value * 10.0),
        table_top_lateral_position: common.couch_lat.map(|value| value * 10.0),
        table_top_pitch_angle: common.table_top_pitch_angle,
        table_top_roll_angle: common.table_top_roll_angle,
        private_tags: Vec::new(),
    })
}

fn unique_record<'a, T>(
    mut records: impl Iterator<Item = &'a T>,
    label: &str,
) -> Result<&'a T, String> {
    let first = records
        .next()
        .ok_or_else(|| format!("{} is missing", label))?;
    if records.next().is_some() {
        return Err(format!("{} is not unique", label));
    }
    Ok(first)
}

fn radiation_modality(
    energy_radiation_type: Option<&str>,
    radiation_type: Option<&str>,
) -> Result<String, String> {
    let energy_type = energy_radiation_type
        .unwrap_or_default()
        .trim()
        .to_ascii_uppercase();
    let beam_type = radiation_type
        .unwrap_or_default()
        .trim()
        .to_ascii_uppercase();
    if matches!(energy_type.as_str(), "E" | "ELECTRON") || beam_type.contains("ELECTRON") {
        Err("electron beam projection is not yet supported".to_string())
    } else if matches!(energy_type.as_str(), "X" | "PHOTON") {
        Ok("Photons".to_string())
    } else {
        Err(format!(
            "unsupported radiation type {:?}/{:?}",
            energy_radiation_type, radiation_type
        ))
    }
}

fn gantry_direction(raw: Option<&str>) -> Result<(Option<i64>, Option<i64>), String> {
    match raw.unwrap_or("NONE").trim().to_ascii_uppercase().as_str() {
        "" | "NONE" => Ok((None, None)),
        "CW" | "CLOCKWISE" => Ok((Some(1), None)),
        "CC" | "CCW" | "COUNTERCLOCKWISE" => Ok((None, Some(1))),
        value => Err(format!("unsupported GantryRtnDirection {:?}", value)),
    }
}

fn energy_mev_text(source_energy: f64) -> String {
    format_decimal(energy_mev(source_energy))
}

fn energy_mev(source_energy: f64) -> f64 {
    if source_energy > 100.0 {
        source_energy / 1000.0
    } else {
        source_energy
    }
}

pub fn points_match(left: [f64; 3], right: [f64; 3]) -> bool {
    left.iter()
        .zip(right)
        .all(|(left, right)| (left - right).abs() <= POSITION_TOLERANCE_MM)
}

fn optional_f64_match(left: Option<f64>, right: Option<f64>) -> bool {
    match (left, right) {
        (Some(left), Some(right)) => (left - right).abs() <= 1e-9,
        (None, None) => true,
        _ => false,
    }
}

fn required_text<'a>(value: Option<&'a str>, label: &str) -> Result<&'a str, String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("{} is missing", label))
}

fn required_f64(value: Option<f64>, label: &str) -> Result<f64, String> {
    value
        .filter(|value| value.is_finite())
        .ok_or_else(|| format!("{} is missing or non-finite", label))
}

fn positive_f64(value: Option<f64>, label: &str) -> Result<f64, String> {
    required_f64(value, label).and_then(|value| {
        if value > 0.0 {
            Ok(value)
        } else {
            Err(format!("{} must be positive, got {}", label, value))
        }
    })
}

fn format_decimal(value: f64) -> String {
    let text = format!("{:.12}", value);
    let trimmed = text.trim_end_matches('0').trim_end_matches('.');
    if trimmed == "-0" {
        "0".to_string()
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_control_point(index: i32, weight: f64, x1: f64) -> EclipseControlPointRecord {
        EclipseControlPointRecord {
            control_point_ser: i64::from(index) + 1,
            radiation_ser: 2,
            control_point_index: index,
            control_point_type: Some("ControlPoint".to_string()),
            meterset_weight: Some(weight),
            nominal_energy: None,
            coll_x1: Some(x1),
            coll_x2: Some(5.0),
            coll_y1: Some(-5.0),
            coll_y2: Some(5.0),
            gantry_rtn: Some(0.0),
            coll_rtn: Some(0.0),
            off_plane_angle: Some(0.0),
            patient_support_angle: Some(0.0),
            iso_center_position_x: None,
            iso_center_position_y: None,
            iso_center_position_z: None,
            leaf_positions_a: Vec::new(),
            leaf_positions_b: Vec::new(),
        }
    }

    fn test_field() -> EclipseExternalFieldRecord {
        EclipseExternalFieldRecord {
            radiation_ser: 2,
            gantry_rtn: Some(0.0),
            coll_rtn: Some(0.0),
            coll_mode: None,
            coll_x1: Some(-5.0),
            coll_y1: Some(-5.0),
            coll_x2: Some(5.0),
            coll_y2: Some(5.0),
            gantry_rtn_direction: Some("NONE".to_string()),
            stop_angle: None,
            dose_rate: Some(600.0),
            weight_factor: Some(1.0),
            fld_norm_factor: Some(1.0),
        }
    }

    fn test_leaf(number: i32, center: f64, width: f64) -> EclipseMlcLeafRecord {
        EclipseMlcLeafRecord {
            mlc_leaf_ser: i64::from(number),
            mlc_bank_ser: 1,
            leaf_number: number,
            offset_y: Some(center),
            width: Some(width),
        }
    }

    #[test]
    fn converts_eclipse_kev_to_dicom_mev_text() {
        assert_eq!(energy_mev_text(6000.0), "6");
        assert_eq!(energy_mev_text(18_000.0), "18");
        assert_eq!(energy_mev_text(6.0), "6");
    }

    #[test]
    fn refuses_sparse_rotating_or_modulated_treatment() {
        let radiation: EclipseRadiationRecord = serde_json::from_value(serde_json::json!({
            "RadiationSer": 2, "PlanSetupSer": 1
        }))
        .unwrap();
        let mut field = test_field();
        validate_sparse_field(&field, &radiation, "TREATMENT", 0).unwrap();
        field.stop_angle = Some(180.0);
        assert!(validate_sparse_field(&field, &radiation, "TREATMENT", 0).is_err());
        field.stop_angle = Some(360.0);
        validate_sparse_field(&field, &radiation, "TREATMENT", 0).unwrap();
        field.gantry_rtn_direction = Some("CW".to_string());
        assert!(validate_sparse_field(&field, &radiation, "TREATMENT", 0).is_err());
        field.stop_angle = Some(180.0);
        validate_sparse_field(&field, &radiation, "TREATMENT", 0).unwrap();
        assert!(validate_sparse_field(&field, &radiation, "TREATMENT", 1).is_err());
        validate_sparse_field(&field, &radiation, "TREATMENT", 2).unwrap();
        validate_sparse_field(&field, &radiation, "SETUP", 0).unwrap();
        field.gantry_rtn_direction = Some("NONE".to_string());
        let mut dynamic = radiation;
        dynamic.technique_label = Some("ARC".to_string());
        assert!(validate_sparse_field(&field, &dynamic, "TREATMENT", 0).is_err());
    }

    #[test]
    fn projects_sparse_source_arc_with_real_stop_angle() {
        let records: EclipseSnapshotRecords = serde_json::from_value(serde_json::json!({
            "rt_plans": [{"RTPlanSer": 1, "PlanSetupSer": 1}],
            "radiations": [{"RadiationSer": 2, "ResourceSer": 3, "PlanSetupSer": 1, "RadiationNumber": 1}],
            "external_field_common": [{"RadiationSer": 2, "SetupFieldFlag": 0, "EnergyModeSer": 4, "IsoCenterPositionX": 0.0, "IsoCenterPositionY": 0.0, "IsoCenterPositionZ": 0.0, "PatientSupportAngle": 0.0}],
            "external_fields": [{"RadiationSer": 2, "GantryRtn": 350.0, "StopAngle": 10.0, "GantryRtnDirection": "CW", "CollRtn": 0.0, "CollX1": -5.0, "CollX2": 5.0, "CollY1": -5.0, "CollY2": 5.0}],
            "machines": [{"ResourceSer": 3, "MachineId": "SyntheticMachine"}],
            "energy_modes": [{"EnergyModeSer": 4, "ResourceSer": 3, "RadiationType": "X", "Energy": 6000.0}]
        })).unwrap();
        let projected =
            project_beam(&records, &records.rt_plans[0], &records.radiations[0], 0.0).unwrap();
        assert_eq!(projected.beam.set_beam_type, "DYNAMIC");
        assert_eq!(projected.beam.control_points.len(), 2);
        assert_eq!(projected.beam.control_points[0].gantry, 350.0);
        assert_eq!(projected.beam.control_points[1].gantry, 10.0);
        assert_eq!(projected.beam.control_points[1].weight, 1.0);
        assert_eq!(projected.beam.gantry_is_cw, Some(1));
    }

    #[test]
    fn refuses_unimplemented_delivery_accessories() {
        for kind in ["Applicator", "Unknown"] {
            let records: EclipseSnapshotRecords = serde_json::from_value(serde_json::json!({
                "add_ons": [{"AddOnSer": 5, "AddOnType": kind}],
                "field_add_ons": [{"AddOnSer": 5, "RadiationSer": 2}]
            }))
            .unwrap();
            let error = project_mlc(&records, 2, &[]).err().unwrap();
            assert!(error.contains("unsupported delivery accessory"));
        }
    }

    #[test]
    fn resolves_only_authoritative_fluence_attachments() {
        let mut records: EclipseSnapshotRecords = serde_json::from_value(serde_json::json!({
            "add_ons": [{"AddOnSer": 5, "ResourceSer": 3, "AddOnType": "PrimaryFluenceMode", "AddOnId": "FFF"}],
            "field_add_ons": [{"AddOnSer": 5, "RadiationSer": 2}]
        })).unwrap();
        assert_eq!(
            source_fluence_mode(&records, 2, 3).unwrap(),
            ("NON_STANDARD".to_string(), Some("FFF".to_string()))
        );
        assert_eq!(
            source_fluence_mode(&records, 9, 3).unwrap(),
            ("STANDARD".to_string(), None)
        );
        assert!(source_fluence_mode(&records, 2, 4).is_err());
        records.add_ons[0].add_on_id = Some("UNKNOWN".to_string());
        assert!(source_fluence_mode(&records, 2, 3).is_err());
        records.add_ons[0].add_on_id = Some("STANDARD".to_string());
        assert_eq!(
            source_fluence_mode(&records, 2, 3).unwrap(),
            ("STANDARD".to_string(), None)
        );
        let mut conflicting = records.add_ons[0].clone();
        conflicting.add_on_ser = 6;
        conflicting.add_on_id = Some("FFF".to_string());
        records.add_ons.push(conflicting);
        let mut link = records.field_add_ons[0].clone();
        link.add_on_ser = 6;
        records.field_add_ons.push(link);
        assert!(source_fluence_mode(&records, 2, 3).is_err());
    }

    #[test]
    fn beam_dose_uses_the_matching_plan_and_designated_reference() {
        let mut records: EclipseSnapshotRecords = serde_json::from_value(serde_json::json!({
            "radiation_ref_points": [
                {"RTPlanSer": 1, "RadiationSer": 2, "RefPointSer": 3, "DoseSpecificationFlag": 1, "FieldDose": 0.75},
                {"RTPlanSer": 9, "RadiationSer": 2, "RefPointSer": 3, "DoseSpecificationFlag": 1, "FieldDose": 99.0},
                {"RTPlanSer": 1, "RadiationSer": 2, "RefPointSer": 4, "DoseSpecificationFlag": 0, "FieldDose": 50.0}
            ]
        })).unwrap();
        assert_eq!(source_beam_dose(&records, 1, 2).unwrap(), Some(0.75));
        assert_eq!(source_beam_dose(&records, 1, 8).unwrap(), None);
        records
            .radiation_ref_points
            .push(records.radiation_ref_points[0].clone());
        assert!(source_beam_dose(&records, 1, 2).is_err());
    }

    #[test]
    fn projects_source_wedge_without_name_inference() {
        let mut records: EclipseSnapshotRecords = serde_json::from_value(serde_json::json!({
            "add_ons": [{"AddOnSer": 5, "ResourceSer": 3, "AddOnType": "Wedge", "AddOnId": "SOURCE-WEDGE"}],
            "field_add_ons": [{"AddOnSer": 5, "RadiationSer": 2}],
            "wedges": [{"AddOnSer": 5, "WedgeType": "StandardWedge", "WedgeAngle": 15, "ThinEdgeToX1Flag": 1, "ThinEdgeToX2Flag": 0, "ThinEdgeToY1Flag": 0, "ThinEdgeToY2Flag": 0}]
        })).unwrap();
        let (wedge, tray) = source_accessories(&records, 2, 3).unwrap();
        let wedge = wedge.unwrap();
        assert_eq!(wedge.id, "SOURCE-WEDGE");
        assert_eq!(wedge.angle, 15);
        assert_eq!(wedge.orientation, 90);
        assert!(tray.is_none());
        records.wedges[0].thin_edge_to_x2_flag = 1;
        assert!(source_accessories(&records, 2, 3).is_err());
    }

    #[test]
    fn cross_checks_optional_control_point_nominal_energy() {
        let mut first = test_control_point(0, 0.0, -5.0);
        let mut last = test_control_point(1, 1.0, -5.0);
        first.nominal_energy = Some(6.0);
        last.nominal_energy = Some(6000.0);
        validate_control_point_nominal_energy(&[&first, &last], 6000.0, 2).unwrap();

        last.nominal_energy = Some(10.0);
        assert!(
            validate_control_point_nominal_energy(&[&first, &last], 6000.0, 2)
                .unwrap_err()
                .contains("does not match EnergyMode")
        );
    }

    #[test]
    fn source_mlc_inverse_mapping_preserves_signed_positions() {
        let mut control_point = test_control_point(0, 0.0, -5.0);
        control_point.leaf_positions_a = vec![Some(-4149.0), Some(6000.0)];
        control_point.leaf_positions_b = vec![Some(-4199.0), Some(5950.0)];
        let leaves = [
            EclipseMlcLeafRecord {
                mlc_leaf_ser: 1,
                mlc_bank_ser: 1,
                leaf_number: 1,
                offset_y: Some(-5.0),
                width: Some(5.0),
            },
            EclipseMlcLeafRecord {
                mlc_leaf_ser: 2,
                mlc_bank_ser: 1,
                leaf_number: 2,
                offset_y: Some(5.0),
                width: Some(5.0),
            },
        ];
        let encoded = encode_mlc_positions(
            &control_point,
            &[&leaves[0], &leaves[1]],
            &[&leaves[0], &leaves[1]],
        )
        .unwrap();

        assert_eq!(encoded, "-4.199,-4.149,5.95,6");
    }

    #[test]
    fn preserves_dynamic_hold_control_points() {
        let single = test_control_point(0, 0.0, -5.0);
        assert!(classify_beam_type(&[&single], 2)
            .unwrap_err()
            .contains("endpoint expansion"));

        let first = test_control_point(0, 0.0, -5.0);
        let middle = test_control_point(1, 0.5, -5.0);
        let last = test_control_point(2, 1.0, -5.0);
        assert_eq!(
            classify_beam_type(&[&first, &middle, &last], 2).unwrap(),
            "DYNAMIC"
        );

        let hold = test_control_point(2, 0.5, -5.0);
        assert_eq!(
            classify_beam_type(&[&first, &middle, &hold], 2).unwrap(),
            "DYNAMIC"
        );
    }

    #[test]
    fn preserves_source_jaw_tracking_values() {
        let first = test_control_point(0, 0.0, -5.0);
        let tracked = test_control_point(1, 1.0, -4.5);
        assert_eq!(
            resolved_jaws(&first, &test_field()).unwrap(),
            [-5.0, 5.0, -5.0, 5.0]
        );
        assert_eq!(
            resolved_jaws(&tracked, &test_field()).unwrap(),
            [-4.5, 5.0, -5.0, 5.0]
        );
    }

    #[test]
    fn accepts_only_zero_rotation_contiguous_zero_centered_mlcx() {
        validate_mlc_rotation(1, Some(0.0)).unwrap();
        assert!(validate_mlc_rotation(1, Some(90.0))
            .unwrap_err()
            .contains("rotation"));

        let left = test_leaf(1, -1.25, 2.5);
        let right = test_leaf(2, 1.25, 2.5);
        validate_mlcx_leaf_layout(1, &[&left, &right]).unwrap();

        let shifted_left = test_leaf(1, -2.0, 2.0);
        let shifted_right = test_leaf(2, 2.0, 2.0);
        assert!(
            validate_mlcx_leaf_layout(1, &[&shifted_left, &shifted_right])
                .unwrap_err()
                .contains("not contiguous")
        );
    }

    #[test]
    fn rejects_electron_beams_without_photon_fallback() {
        assert_eq!(
            radiation_modality(Some("X"), Some("BeamLinac")).unwrap(),
            "Photons"
        );
        assert!(radiation_modality(Some("E"), Some("BeamLinac"))
            .unwrap_err()
            .contains("electron"));
    }

    #[test]
    fn resolves_treatment_and_setup_fields() {
        assert_eq!(resolve_delivery_type(2, Some(0)).unwrap(), "TREATMENT");
        assert_eq!(resolve_delivery_type(2, Some(1)).unwrap(), "SETUP");
        assert!(resolve_delivery_type(2, Some(2))
            .unwrap_err()
            .contains("is unsupported"));
        assert!(resolve_delivery_type(2, None)
            .unwrap_err()
            .contains("is missing"));
    }

    #[test]
    fn rejects_unverified_control_point_types() {
        let supported = test_control_point(0, 0.0, -5.0);
        validate_control_points(&[&supported], 2).unwrap();

        let mut unsupported = test_control_point(0, 0.0, -5.0);
        unsupported.control_point_type = Some("Segment".to_string());
        assert!(validate_control_points(&[&unsupported], 2)
            .unwrap_err()
            .contains("unsupported ControlPointType"));

        let mut missing = test_control_point(0, 0.0, -5.0);
        missing.control_point_type = None;
        assert!(validate_control_points(&[&missing], 2)
            .unwrap_err()
            .contains("ControlPoint.ControlPointType is missing"));
    }
}
