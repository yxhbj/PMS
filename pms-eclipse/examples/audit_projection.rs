use std::collections::BTreeMap;
use std::io::{self, Read};

use pms_eclipse::plan_beam::project_beam;
use pms_eclipse::EclipseSnapshotRecords;
use serde_json::json;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::args().nth(1).as_deref() == Some("--stdin") {
        return audit_source_records();
    }
    let records: EclipseSnapshotRecords = serde_json::from_value(json!({
        "rt_plans": [{"RTPlanSer": 1, "PlanSetupSer": 1}],
        "radiations": [{
            "RadiationSer": 2, "ResourceSer": 3, "PlanSetupSer": 1,
            "RadiationNumber": 1, "RadiationName": "AuditBeam",
            "RadiationType": "Photon", "TechniqueLabel": "ARC",
            "Comment": "Synthetic source beam description"
        }],
        "external_field_common": [{
            "RadiationSer": 2, "SetupFieldFlag": 0, "EnergyModeSer": 4,
            "IsoCenterPositionX": 0.0, "IsoCenterPositionY": 0.0,
            "IsoCenterPositionZ": 0.0, "PatientSupportAngle": 0.0,
            "CouchLat": 1.0, "CouchLng": 2.0, "CouchVrt": 3.0,
            "TableTopPitchAngle": 1.0, "TableTopRollAngle": 2.0
        }],
        "external_fields": [{
            "RadiationSer": 2, "GantryRtn": 0.0, "CollRtn": 0.0,
            "CollX1": -5.0, "CollX2": 5.0, "CollY1": -5.0,
            "CollY2": 5.0, "GantryRtnDirection": "CW", "DoseRate": 600.0,
            "StopAngle": 180.0
        }],
        "field_mus": [{"RadiationSer": 2, "RTPlanSer": 1, "PlanSetupSer": 1, "MU": 100.0}],
        "machines": [{"ResourceSer": 3, "MachineId": "SyntheticMachine"}],
        "energy_modes": [{"EnergyModeSer": 4, "ResourceSer": 3, "RadiationType": "X", "Energy": 6000.0}],
        "add_ons": [{"AddOnSer": 5, "ResourceSer": 3, "AddOnType": "Wedge", "AddOnId": "SyntheticWedge"}],
        "field_add_ons": [{"AddOnSer": 5, "RadiationSer": 2}],
        "wedges": [{"AddOnSer": 5, "WedgeType": "StandardWedge", "WedgeAngle": 15, "ThinEdgeToX1Flag": 1, "ThinEdgeToX2Flag": 0, "ThinEdgeToY1Flag": 0, "ThinEdgeToY2Flag": 0}]
    }))?;
    let rt_plan = &records.rt_plans[0];
    let radiation = &records.radiations[0];
    let projection = match project_beam(&records, rt_plan, radiation, 6000.0) {
        Ok(projection) => projection,
        Err(error) => {
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "schema": "pms.eclipse16.synthetic-projection-audit.v1",
                    "blocked": true,
                    "reason": error,
                }))?
            );
            return Ok(());
        }
    };
    let first = &projection.beam.control_points[0];
    let last = projection
        .beam
        .control_points
        .last()
        .ok_or("no projected control points")?;
    let wedge_preserved = projection.beam.control_points.iter().any(|point| {
        projection.wedge.is_some()
            || point.wedge_name.is_some()
            || point.wedge_angle.is_some()
            || point.wedge_orientation.is_some()
    });
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "schema": "pms.eclipse16.synthetic-projection-audit.v1",
            "source_technique": radiation.technique_label,
            "source_control_points": records.control_points.len(),
            "projected_beam_type": projection.beam.set_beam_type,
            "projected_control_points": projection.beam.control_points.len(),
            "projected_first_gantry": first.gantry,
            "projected_last_gantry": last.gantry,
            "source_beam_comment_nonempty": radiation.comment.as_ref().is_some_and(|value| !value.is_empty()),
            "projected_beam_description": projection.beam.beam_description,
            "source_non_mlc_addons": records.field_add_ons.len(),
            "projected_wedge_present": wedge_preserved,
            "projected_sad_mm": projection.beam.source_axis_distance_mm,
            "projected_table_xyz_mm": [first.table_top_lateral_position, first.table_top_longitudinal_position, first.table_top_vertical_position],
            "projected_pitch_roll": [first.table_top_pitch_angle, first.table_top_roll_angle],
            "interpretation": "Synthetic diagnostic observations, not a passing correctness test or evidence of field prevalence."
        }))?
    );
    Ok(())
}

fn audit_source_records() -> Result<(), Box<dyn std::error::Error>> {
    let mut input = String::new();
    io::stdin().read_to_string(&mut input)?;
    let records: EclipseSnapshotRecords = serde_json::from_str(&input)?;
    let mut counts = BTreeMap::<&str, usize>::new();
    for structure in &records.structures {
        match structure.physical_properties() {
            Ok(properties) => {
                *counts.entry("source_rois_checked").or_default() += 1;
                *counts
                    .entry("source_physical_properties_decoded")
                    .or_default() += properties.len();
            }
            Err(_) => *counts.entry("source_rois_invalid_properties").or_default() += 1,
        }
    }
    for radiation in &records.radiations {
        for plan in records
            .rt_plans
            .iter()
            .filter(|plan| plan.plan_setup_ser == radiation.plan_setup_ser)
        {
            *counts.entry("projections_attempted").or_default() += 1;
            let source_wedge = records.field_add_ons.iter().any(|link| {
                link.radiation_ser == radiation.radiation_ser
                    && records.add_ons.iter().any(|addon| {
                        addon.add_on_ser == link.add_on_ser
                            && addon
                                .add_on_type
                                .as_deref()
                                .is_some_and(|kind| kind.eq_ignore_ascii_case("Wedge"))
                    })
            });
            match project_beam(&records, plan, radiation, 0.0) {
                Ok(projection) => {
                    *counts.entry("projections_accepted").or_default() += 1;
                    if projection.primary_fluence_mode_id.as_deref() == Some("FFF") {
                        *counts.entry("accepted_source_fff_preserved").or_default() += 1;
                    }
                    let no_source_points = !records
                        .control_points
                        .iter()
                        .any(|point| point.radiation_ser == radiation.radiation_ser);
                    if no_source_points && projection.beam.set_beam_type == "STATIC" {
                        *counts.entry("accepted_zero_cp_as_static").or_default() += 1;
                    }
                    if no_source_points && projection.beam.set_beam_type == "DYNAMIC" {
                        *counts.entry("accepted_source_arc_preserved").or_default() += 1;
                    }
                    if source_wedge && projection.wedge.is_some() {
                        *counts.entry("accepted_source_wedge_preserved").or_default() += 1;
                    }
                    if source_wedge
                        && projection.wedge.is_none()
                        && projection.beam.control_points.iter().all(|point| {
                            point.wedge_name.is_none()
                                && point.wedge_angle.is_none()
                                && point.wedge_orientation.is_none()
                        })
                    {
                        *counts
                            .entry("accepted_with_source_wedge_not_projected")
                            .or_default() += 1;
                    }
                }
                Err(_) => {
                    *counts.entry("projections_blocked").or_default() += 1;
                    if source_wedge {
                        *counts.entry("source_wedge_blocked").or_default() += 1;
                    }
                }
            }
        }
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "schema": "pms.eclipse16.source-projection-audit.v1",
            "source_radiations": records.radiations.len(),
            "counts": counts,
            "interpretation": "Source-model projection only; no DICOM is written and no patient or object identifiers are retained. The caller defines the candidate cohort."
        }))?
    );
    Ok(())
}
