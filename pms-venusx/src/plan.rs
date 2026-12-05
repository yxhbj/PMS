use std::collections::{BTreeMap, HashSet};

use serde::Serialize;

use crate::payload::counted_values;
use crate::source::{Beam, BeamAccessories, Plan, Prescription, Study, VenusxSnapshot};

#[derive(Debug, Serialize)]
pub struct PlanProjection {
    pub source_plan: Plan,
    pub prescriptions: Vec<Prescription>,
    pub beams: Vec<BeamProjection>,
    pub excluded_linked_beam_count: usize,
    pub rtplan_supported: bool,
    pub blocker: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rtplan: Option<RtPlanModel>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rtplan_issue: Option<RtPlanIssue>,
}

#[derive(Debug, Serialize)]
pub struct BeamProjection {
    pub source_beam: Beam,
    pub isocenter_patient_mm: Option<[f64; 3]>,
    pub control_points: Vec<ControlPointProjection>,
}

#[derive(Debug, Serialize)]
pub struct ControlPointProjection {
    pub source_number: usize,
    pub cumulative_weight: f64,
    pub gantry: f64,
    pub collimator: Option<f64>,
    pub couch: Option<f64>,
    pub layers: Vec<LeafLayerProjection>,
}

#[derive(Debug, Serialize)]
pub struct LeafLayerProjection {
    pub source_segment_id: i64,
    pub source_layer_name: String,
    pub left_leaves_cm: Vec<f64>,
    pub right_leaves_cm: Vec<f64>,
}

pub const OPTIONAL_MACHINE_POLICY: &str = "Source machine name and leaf boundaries are unknown Type 2/2C values and remain empty; optional energy, SAD, machine/device distances and fluence classification are omitted. No machine values are copied from official DICOM.";

#[derive(Debug, Serialize)]
pub struct RtPlanModel {
    pub fractions: i64,
    pub prescription_name: String,
    pub prescription_dose_gy: Option<f64>,
    pub beams: Vec<RtBeam>,
}

#[derive(Debug, Serialize)]
pub struct RtBeam {
    pub source_id: i64,
    pub name: String,
    pub isocenter_patient_mm: [f64; 3],
    pub collimator: f64,
    pub couch: f64,
    pub source_ssd_mm: Option<f64>,
    pub dose_rate: Option<f64>,
    pub primary_dosimeter_unit: String,
    pub unit_basis: String,
    pub source_meterset: f64,
    pub final_cumulative_weight: f64,
    pub gantry_direction: String,
    pub control_points: Vec<RtControlPoint>,
}

#[derive(Debug, Serialize)]
pub struct RtControlPoint {
    pub cumulative_weight: f64,
    pub gantry: f64,
    pub mlcx_mm: Vec<f64>,
    pub mlcy_mm: Vec<f64>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RtPlanIssueCategory {
    Unsupported,
    ConversionError,
}

#[derive(Debug, Serialize)]
pub struct RtPlanIssue {
    pub category: RtPlanIssueCategory,
    pub reason: String,
}

impl RtPlanIssue {
    fn unsupported(reason: &str) -> Self {
        Self {
            category: RtPlanIssueCategory::Unsupported,
            reason: reason.into(),
        }
    }

    fn invalid(reason: &str) -> Self {
        Self {
            category: RtPlanIssueCategory::ConversionError,
            reason: reason.into(),
        }
    }
}

pub fn project_plan(
    snapshot: &VenusxSnapshot,
    plan: &Plan,
    study: &Study,
) -> Result<PlanProjection, String> {
    study.validate_geometry()?;
    let prescriptions = snapshot
        .records
        .prescriptions
        .iter()
        .filter(|entry| entry.plan_id == plan.id)
        .cloned()
        .collect::<Vec<_>>();
    let prescription_ids = prescriptions
        .iter()
        .map(|entry| entry.id)
        .collect::<HashSet<_>>();
    let source_beams = snapshot
        .records
        .beams
        .iter()
        .filter(|entry| prescription_ids.contains(&entry.prescription_id))
        .collect::<Vec<_>>();
    let excluded_linked_beam_count = source_beams
        .iter()
        .filter(|entry| !entry.is_delivery_beam())
        .count();
    let mut beams = Vec::new();
    for beam in source_beams
        .into_iter()
        .filter(|entry| entry.is_delivery_beam())
    {
        let mut groups = BTreeMap::<usize, Vec<_>>::new();
        for segment in snapshot
            .records
            .segments
            .iter()
            .filter(|entry| entry.beam_id == beam.id)
        {
            groups.entry(segment.number).or_default().push(segment);
        }
        if groups.is_empty() {
            return Err(format!(
                "VenusX delivery beam {} has no source control points",
                beam.id
            ));
        }
        let mut control_points = Vec::new();
        let mut previous_weight = 0.0;
        let mut layer_set = None;
        for (index, (number, segments)) in groups.into_iter().enumerate() {
            if number != index + 1 {
                return Err(format!(
                    "VenusX beam {} control-point numbers are not contiguous",
                    beam.id
                ));
            }
            let first = segments[0];
            let gantry = first
                .gantry
                .filter(|value| value.is_finite())
                .ok_or("VenusX delivery control point has no source gantry angle")?;
            if !first.weight.is_finite()
                || first.weight < previous_weight
                || first.weight < 0.0
                || first.weight > 1.00001
            {
                return Err(format!(
                    "VenusX beam {} has invalid cumulative weights or angles",
                    beam.id
                ));
            }
            let mut names = HashSet::new();
            let mut layers = Vec::new();
            for segment in segments {
                if segment.weight != first.weight
                    || segment.gantry != first.gantry
                    || segment.collimator != first.collimator
                    || segment.couch != first.couch
                {
                    return Err(format!(
                        "VenusX beam {} layers disagree at control point {number}",
                        beam.id
                    ));
                }
                let name = segment
                    .layer_name
                    .as_deref()
                    .filter(|name| !name.trim().is_empty())
                    .ok_or("VenusX control point has no source layer identity")?;
                if !names.insert(name.to_string()) {
                    return Err("Duplicate VenusX leaf layer in one control point".into());
                }
                let left = counted_values(
                    segment
                        .left_leaves
                        .as_deref()
                        .ok_or("VenusX source left-leaf array is absent")?,
                    1,
                    "VenusX left leaves",
                )?;
                let right = counted_values(
                    segment
                        .right_leaves
                        .as_deref()
                        .ok_or("VenusX source right-leaf array is absent")?,
                    1,
                    "VenusX right leaves",
                )?;
                if left.is_empty() || left.len() != right.len() {
                    return Err("VenusX leaf banks have inconsistent lengths".into());
                }
                layers.push(LeafLayerProjection {
                    source_segment_id: segment.id,
                    source_layer_name: name.to_string(),
                    left_leaves_cm: left,
                    right_leaves_cm: right,
                });
            }
            if layer_set
                .as_ref()
                .is_some_and(|expected| expected != &names)
            {
                return Err("VenusX leaf-layer identities change within a delivery beam".into());
            }
            layer_set = Some(names);
            layers.sort_by(|left, right| left.source_layer_name.cmp(&right.source_layer_name));
            control_points.push(ControlPointProjection {
                source_number: number,
                cumulative_weight: first.weight,
                gantry,
                collimator: optional_set_value(first.collimator)?,
                couch: optional_set_value(first.couch)?,
                layers,
            });
            previous_weight = first.weight;
        }
        let isocenter_patient_mm = match (
            optional_set_value(beam.isocenter_w_cm)?,
            optional_set_value(beam.isocenter_l_cm)?,
            optional_set_value(beam.isocenter_h_cm)?,
        ) {
            (Some(w), Some(l), Some(h)) => Some(study.physical_point([w, l, h])),
            _ => None,
        };
        beams.push(BeamProjection {
            source_beam: beam.clone(),
            isocenter_patient_mm,
            control_points,
        });
    }
    let mut projection = PlanProjection {
        source_plan: plan.clone(),
        prescriptions,
        beams,
        excluded_linked_beam_count,
        rtplan_supported: false,
        blocker: None,
        rtplan: None,
        rtplan_issue: None,
    };
    match build_rtplan_model(snapshot, &projection) {
        Ok(model) => {
            projection.rtplan_supported = true;
            projection.rtplan = Some(model);
        }
        Err(issue) => {
            projection.blocker = Some(issue.reason.clone());
            projection.rtplan_issue = Some(issue);
        }
    }
    Ok(projection)
}

fn optional_set_value(value: Option<f64>) -> Result<Option<f64>, String> {
    match value {
        None => Ok(None),
        Some(value) if (value + f64::from(f32::MAX)).abs() <= f64::from(f32::MAX) * 1e-14 => {
            Ok(None)
        }
        Some(value) if value.is_finite() && value.abs() < 1e37 => Ok(Some(value)),
        Some(_) => Err("Invalid VenusX optional control-point value".into()),
    }
}

fn build_rtplan_model(
    snapshot: &VenusxSnapshot,
    projection: &PlanProjection,
) -> Result<RtPlanModel, RtPlanIssue> {
    let invalid = RtPlanIssue::invalid;
    let unsupported = RtPlanIssue::unsupported;
    if projection.source_plan.plan_type != Some(4000) || projection.prescriptions.len() != 1 {
        return Err(unsupported(
            "VenusX RTPLAN currently supports DB10 PlanType=4000 with one source prescription",
        ));
    }
    let prescription = &projection.prescriptions[0];
    if prescription.prescription_type != Some(4001) || prescription.dose_type != Some(3006) {
        return Err(unsupported(
            "Unsupported VenusX source prescription/dose semantics",
        ));
    }
    let fractions = prescription
        .fractions
        .filter(|value| *value > 0)
        .ok_or_else(|| invalid("Source VenusX prescription has no positive fraction count"))?;
    let dose = optional_set_value(prescription.dose_cgy).map_err(|error| invalid(&error))?;
    if dose.is_some_and(|dose| dose <= 0.0) {
        return Err(invalid("Source VenusX prescription dose must be positive"));
    }
    let accessories = snapshot.records.beam_accessories.as_ref()
                .ok_or_else(|| unsupported("VenusX RTPLAN requires an explicit source accessory inventory; re-extract this older SQL snapshot"))?;
    if projection.beams.is_empty() {
        return Err(invalid("Source VenusX plan has no enabled delivery beams"));
    }
    let mut beams = Vec::new();
    for beam in &projection.beams {
        let source = &beam.source_beam;
        if source.beam_on != Some(true)
            || source.beam_type.as_deref() != Some("Rotational")
            || source.modality_code != Some(2)
        {
            return Err(unsupported("VenusX RTPLAN currently supports enabled DB10 rotational photon beams (BeamModality=2) only"));
        }
        let accessory = accessories
            .iter()
            .find(|entry| entry.beam_id == source.id)
            .ok_or_else(|| invalid("Missing VenusX beam accessory ownership"))?;
        validate_accessories(accessory)?;
        for segment in snapshot
            .records
            .segments
            .iter()
            .filter(|entry| entry.beam_id == source.id)
        {
            if segment.carriage_group != Some(1) {
                return Err(unsupported("VenusX RTPLAN requires explicit single-carriage source segment geometry; re-extract older snapshots"));
            }
            // This DB10 per-layer slot is not the beam's physical gantry-pitch field.
            let auxiliary = optional_set_value(segment.pitch_auxiliary_value)
                .map_err(|error| invalid(&error))?;
            let expected = match segment.layer_name.as_deref() {
                Some("MultiLayers(LL)_1") => None,
                Some("MultiLayers(LL)_2") => {
                    source.dose_rate.filter(|value| *value > 0).map(f64::from)
                }
                _ => return Err(unsupported("Unknown source VenusX auxiliary/layer layout")),
            };
            if auxiliary != expected
                || (segment.layer_name.as_deref() == Some("MultiLayers(LL)_2")
                    && expected.is_none())
            {
                return Err(unsupported("Unverified VenusX per-layer SegGantryPitchAngle auxiliary payload; no pitch or dose-rate semantics are guessed"));
            }
            for jaw in [
                segment.jaw_x1_cm,
                segment.jaw_x2_cm,
                segment.jaw_y1_cm,
                segment.jaw_y2_cm,
            ] {
                if optional_set_value(jaw)
                    .map_err(|error| invalid(&error))?
                    .is_some_and(|value| value != 0.0)
                {
                    return Err(unsupported("Source VenusX control-point jaw motion cannot be dropped from a two-MLC-only plan"));
                }
            }
        }
        let isocenter = beam
            .isocenter_patient_mm
            .ok_or_else(|| invalid("Source VenusX delivery beam has no complete isocenter"))?;
        let collimator = optional_set_value(source.collimator)
            .map_err(|error| invalid(&error))?
            .ok_or_else(|| invalid("Source VenusX collimator angle is unset"))?;
        let couch = optional_set_value(source.couch)
            .map_err(|error| invalid(&error))?
            .ok_or_else(|| invalid("Source VenusX couch angle is unset"))?;
        if collimator != 0.0 || couch != 0.0 {
            return Err(unsupported("Nonzero VenusX collimator/couch rotations are outside the verified DB10 dual-layer scope"));
        }
        let direction = match source.rotation_direction.as_deref().map(str::trim) {
            Some("Clockwise") => "CW",
            Some("CounterClockwise") => "CC",
            _ => return Err(unsupported("Unsupported VenusX source gantry direction")),
        };
        let source_meterset = optional_set_value(source.meterset)
            .map_err(|error| invalid(&error))?
            .filter(|value| *value >= 0.0)
            .ok_or_else(|| invalid("Source VenusX beam meterset is absent or invalid"))?;
        let (unit, unit_basis) = source_unit(snapshot, source)?;
        let first = beam
            .control_points
            .first()
            .ok_or_else(|| invalid("Source control points are absent"))?;
        let last = beam
            .control_points
            .last()
            .ok_or_else(|| invalid("Source control points are absent"))?;
        if beam.control_points.len() < 2
            || first.cumulative_weight != 0.0
            || last.cumulative_weight <= 0.0
        {
            return Err(invalid(
                "VenusX RTPLAN requires a zero initial and positive final cumulative weight",
            ));
        }
        let start = optional_set_value(source.gantry_start)
            .map_err(|error| invalid(&error))?
            .ok_or_else(|| invalid("Source VenusX gantry start is unset"))?;
        let end = optional_set_value(source.gantry_end)
            .map_err(|error| invalid(&error))?
            .ok_or_else(|| invalid("Source VenusX gantry end is unset"))?;
        if angular_difference(first.gantry, start) > 0.0001
            || angular_difference(last.gantry, end) > 0.0001
        {
            return Err(invalid(
                "Source VenusX gantry endpoints disagree with their control points",
            ));
        }
        let mut points = Vec::new();
        let mut previous_gantry = first.gantry;
        for (index, point) in beam.control_points.iter().enumerate() {
            if point.collimator.is_some_and(|angle| angle != collimator)
                || point.couch.is_some_and(|angle| angle != couch)
                || !(0.0..=360.0).contains(&point.gantry)
            {
                return Err(unsupported(
                    "Changing collimator/couch or invalid gantry coordinates in VenusX delivery",
                ));
            }
            let step = if direction == "CW" {
                (point.gantry - previous_gantry).rem_euclid(360.0)
            } else {
                (previous_gantry - point.gantry).rem_euclid(360.0)
            };
            if step > 180.0 {
                return Err(invalid(
                    "VenusX source gantry trajectory contradicts its direction",
                ));
            }
            if index > 0 && step == 0.0 {
                return Err(unsupported("Repeated VenusX sampled gantry angles have unresolved full-turn versus stationary semantics"));
            }
            previous_gantry = point.gantry;
            if point.layers.len() != 2 {
                return Err(unsupported(
                    "VenusX RTPLAN requires the verified orthogonal two-layer MLC",
                ));
            }
            let y = point
                .layers
                .iter()
                .find(|layer| layer.source_layer_name == "MultiLayers(LL)_1")
                .ok_or_else(|| unsupported("Unknown VenusX MLCY source layer identity"))?;
            let x = point
                .layers
                .iter()
                .find(|layer| layer.source_layer_name == "MultiLayers(LL)_2")
                .ok_or_else(|| unsupported("Unknown VenusX MLCX source layer identity"))?;
            if [x, y]
                .iter()
                .any(|layer| layer.left_leaves_cm.len() != 51 || layer.right_leaves_cm.len() != 51)
            {
                return Err(unsupported(
                    "VenusX RTPLAN currently requires 51 source leaf pairs per layer",
                ));
            }
            let mlcy = y
                .right_leaves_cm
                .iter()
                .rev()
                .map(|value| -value * 10.0)
                .chain(y.left_leaves_cm.iter().rev().map(|value| value * 10.0))
                .collect::<Vec<_>>();
            let mlcx = x
                .left_leaves_cm
                .iter()
                .rev()
                .map(|value| -value * 10.0)
                .chain(x.right_leaves_cm.iter().rev().map(|value| value * 10.0))
                .collect::<Vec<_>>();
            if [mlcx.as_slice(), mlcy.as_slice()].iter().any(|positions| {
                positions[..51]
                    .iter()
                    .zip(&positions[51..])
                    .any(|(a, b)| a > b)
            }) {
                return Err(invalid(
                    "VenusX mapped MLC banks cross at a source control point",
                ));
            }
            points.push(RtControlPoint {
                cumulative_weight: point.cumulative_weight,
                gantry: point.gantry,
                mlcx_mm: mlcx,
                mlcy_mm: mlcy,
            });
        }
        let ssd = optional_set_value(source.ssd_cm).map_err(|error| invalid(&error))?;
        if ssd.is_some_and(|value| value <= 0.0) {
            return Err(invalid("Invalid source VenusX SSD"));
        }
        let dose_rate = match source.dose_rate {
            Some(value) if value > 0 => Some(f64::from(value)),
            None => None,
            _ => return Err(invalid("Invalid source VenusX dose rate")),
        };
        beams.push(RtBeam {
            source_id: source.id,
            name: source.name.clone(),
            isocenter_patient_mm: isocenter,
            collimator,
            couch,
            source_ssd_mm: ssd.map(|value| value * 10.0),
            dose_rate,
            primary_dosimeter_unit: unit.into(),
            unit_basis: unit_basis.into(),
            source_meterset,
            final_cumulative_weight: last.cumulative_weight,
            gantry_direction: direction.into(),
            control_points: points,
        });
    }
    Ok(RtPlanModel {
        fractions,
        prescription_name: prescription.name.clone().unwrap_or_default(),
        prescription_dose_gy: dose.map(|dose| dose / 100.0),
        beams,
    })
}

fn validate_accessories(source: &BeamAccessories) -> Result<(), RtPlanIssue> {
    let no_name = |value: &Option<String>, absent: &str| {
        value.as_deref().is_none_or(|value| {
            value.trim().is_empty() || value.trim().eq_ignore_ascii_case(absent)
        })
    };
    if source.delivery_tech != Some(3001)
        || source.gantry_pitch != Some(0.0)
        || source.turntable_angle != Some(0.0)
        || source.pedestal_angle != Some(0.0)
        || !no_name(&source.wedge_or_cone_name, "NONE")
        || !no_name(&source.wedge_angle, "OPEN")
        || !no_name(&source.wedge_orientation, "NONE")
        || !no_name(&source.bolus_name, "NONE")
        || source.bolus_thickness_cm != Some(0.0)
        || source.block_count != 0
    {
        return Err(RtPlanIssue::unsupported("VenusX RTPLAN requires source-confirmed unaccessorized coplanar DeliveryTech=3001; wedges/cones/bolus/blocks and nonzero pitch/table rotations are not silently dropped"));
    }
    Ok(())
}

fn source_unit<'a>(
    snapshot: &'a VenusxSnapshot,
    parent: &'a Beam,
) -> Result<(&'static str, &'static str), RtPlanIssue> {
    let explicit = parent.meterset_unit.as_deref().unwrap_or("").trim();
    if explicit == "MU" {
        return Ok(("MU", "source_beam.MuTimeUnits"));
    }
    if !explicit.is_empty() {
        return Err(RtPlanIssue::unsupported(
            "Unsupported VenusX source meterset unit",
        ));
    }
    let identity = parent.id.to_string();
    let linked = snapshot
        .records
        .beams
        .iter()
        .filter(|beam| {
            beam.parent_beam
                .as_deref()
                .is_some_and(|link| link.trim() == identity)
        })
        .collect::<Vec<_>>();
    if parent.machine_id.is_none_or(|id| id <= 0)
        || linked.is_empty()
        || linked.iter().any(|beam| {
            beam.prescription_id != parent.prescription_id
                || beam.machine_id != parent.machine_id
                || beam.modality_code != parent.modality_code
                || beam.meterset_unit.as_deref().map(str::trim) != Some("MU")
        })
    {
        return Err(RtPlanIssue::unsupported(
            "Blank VenusX arc meterset unit has no consistent source-linked MU definition",
        ));
    }
    Ok((
        "MU",
        "same-prescription/machine/modality linked source beams.MuTimeUnits",
    ))
}

fn angular_difference(left: f64, right: f64) -> f64 {
    ((left - right + 180.0).rem_euclid(360.0) - 180.0).abs()
}
