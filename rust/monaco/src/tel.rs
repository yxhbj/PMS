//! Monaco HYP/TEL plan geometry parsing.

use crate::grid::f64_to_positive_usize;
use crate::parse::{parse_coordinate_values, parse_f64, parse_i64, parse_usize};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MonacoHypBeamDefinition {
    pub description: String,
    pub gantry: f64,
    pub couch: f64,
    pub collimator: f64,
    pub arc: f64,
    pub arc_increment: f64,
    pub dynamic_collimators: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MonacoHypPrescription {
    pub fraction_count: Option<usize>,
    pub total_dose_gy: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MonacoTelPlanGeometry {
    pub leaf_boundaries_mm: Vec<f64>,
    pub beams: Vec<MonacoTelBeamGeometry>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MonacoTelBeamGeometry {
    pub source_axis_distance_mm: f64,
    pub source_surface_distance_mm: Option<f64>,
    pub control_points: Vec<MonacoTelControlPoint>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MonacoTelControlPoint {
    pub incremental_meterset: f64,
    pub gantry: f64,
    pub collimator: f64,
    pub couch: f64,
    pub jaw_bounds_mm: [f64; 4],
    pub leaf_positions_mm: Vec<f64>,
}

pub fn parse_monaco_hyp_beam_definition_text(text: &str) -> Vec<MonacoHypBeamDefinition> {
    let mut definitions = Vec::<MonacoHypBeamDefinition>::new();
    let mut current = None::<MonacoHypBeamDefinition>;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed == "!BEAMDEF" {
            if let Some(definition) = current.take() {
                definitions.push(definition);
            }
            current = Some(MonacoHypBeamDefinition::default());
            continue;
        }
        let Some(definition) = current.as_mut() else {
            continue;
        };
        if trimmed == "!END" {
            definitions.push(current.take().unwrap_or_default());
            continue;
        }
        let Some((key, value)) = trimmed.split_once('=') else {
            continue;
        };
        match key.trim().to_ascii_lowercase().as_str() {
            "description" => definition.description = value.trim().to_string(),
            "gantry" => definition.gantry = parse_f64(value).unwrap_or_default(),
            "couch" => definition.couch = parse_f64(value).unwrap_or_default(),
            "collimator" => definition.collimator = parse_f64(value).unwrap_or_default(),
            "arc" => definition.arc = parse_f64(value).unwrap_or_default(),
            "arcincrement" => definition.arc_increment = parse_f64(value).unwrap_or_default(),
            "dynamiccollimators" => {
                definition.dynamic_collimators = parse_i64(value).unwrap_or_default() != 0
            }
            _ => {}
        }
    }
    if let Some(definition) = current {
        definitions.push(definition);
    }
    definitions
}

pub fn parse_monaco_hyp_prescription_text(text: &str) -> MonacoHypPrescription {
    let mut result = MonacoHypPrescription::default();
    for line in text.lines().map(str::trim) {
        if let Some(raw) = line.strip_prefix("!FRACTIONS") {
            result.fraction_count = raw
                .split_whitespace()
                .next()
                .and_then(|value| value.parse::<usize>().ok())
                .filter(|value| *value > 0);
        } else if let Some(raw) = line.strip_prefix("!PRESCRIPTION") {
            result.total_dose_gy = raw
                .split_whitespace()
                .next()
                .and_then(|value| value.parse::<f64>().ok())
                .filter(|value| value.is_finite() && *value > 0.0);
        }
    }
    result
}

pub fn parse_monaco_tel_plan_geometry_lines(
    lines: &[String],
    definitions: &[MonacoHypBeamDefinition],
) -> Result<MonacoTelPlanGeometry, String> {
    let drp_starts = lines
        .iter()
        .enumerate()
        .filter_map(|(index, line)| (line.trim() == "DRP").then_some(index))
        .collect::<Vec<_>>();
    if drp_starts.len() != definitions.len() {
        return Err(format!(
            "Monaco HYP/TEL beam count mismatch: HYP={} TEL={}",
            definitions.len(),
            drp_starts.len()
        ));
    }

    let mut plan_boundaries = None::<Vec<f64>>;
    let mut beams = Vec::<MonacoTelBeamGeometry>::with_capacity(drp_starts.len());
    for (beam_index, drp_start) in drp_starts.iter().copied().enumerate() {
        let drp_end = drp_starts
            .get(beam_index + 1)
            .copied()
            .unwrap_or(lines.len());
        let magic_index = drp_start + 40;
        let magic = lines
            .get(magic_index)
            .map(|line| line.trim())
            .ok_or_else(|| format!("Monaco TEL beam {} has no device record", beam_index + 1))?;
        let control_prefix_lines = match magic {
            "009e1050" => 2usize,
            "00d31050" => 3usize,
            other => {
                return Err(format!(
                    "unsupported Monaco TEL beam device record {} for beam {}",
                    other,
                    beam_index + 1
                ))
            }
        };
        let device_header = parse_monaco_numeric_line(lines, magic_index + 1)?;
        let leaf_pair_count = device_header
            .get(2)
            .and_then(|value| f64_to_positive_usize(*value))
            .ok_or_else(|| format!("Monaco TEL beam {} has no leaf-pair count", beam_index + 1))?;
        let distance_values = parse_monaco_numeric_line(lines, magic_index + 2)?;
        let source_axis_distance_mm = distance_values.first().copied().unwrap_or_default();
        if !source_axis_distance_mm.is_finite() || source_axis_distance_mm <= 0.0 {
            return Err(format!(
                "Monaco TEL beam {} has invalid SAD {}",
                beam_index + 1,
                source_axis_distance_mm
            ));
        }

        let mut boundaries = Vec::<f64>::with_capacity(leaf_pair_count + 1);
        for row_index in 0..leaf_pair_count {
            let values = parse_monaco_numeric_line(lines, magic_index + 3 + row_index)?;
            boundaries.push(*values.first().ok_or_else(|| {
                format!(
                    "Monaco TEL beam {} leaf boundary row {} is empty",
                    beam_index + 1,
                    row_index
                )
            })?);
        }
        boundaries.push(
            *parse_monaco_numeric_line(lines, magic_index + 3 + leaf_pair_count)?
                .first()
                .ok_or_else(|| {
                    format!(
                        "Monaco TEL beam {} has no final leaf boundary",
                        beam_index + 1
                    )
                })?,
        );
        if boundaries
            .windows(2)
            .any(|pair| !pair[0].is_finite() || !pair[1].is_finite() || pair[1] <= pair[0])
        {
            return Err(format!(
                "Monaco TEL beam {} leaf boundaries are not strictly increasing",
                beam_index + 1
            ));
        }
        if let Some(expected) = plan_boundaries.as_ref() {
            if expected != &boundaries {
                return Err(format!(
                    "Monaco TEL beam {} uses different MLC boundaries",
                    beam_index + 1
                ));
            }
        } else {
            plan_boundaries = Some(boundaries.clone());
        }

        let leaf_value_count = leaf_pair_count.saturating_mul(2);
        let leaf_line_count = leaf_value_count.div_ceil(10);
        let status_line_count = leaf_pair_count.div_ceil(6);
        let marker_offset = control_prefix_lines + leaf_line_count + status_line_count;
        let control_stride = marker_offset + 5;
        let final_boundary_index = magic_index + 3 + leaf_pair_count;
        let (control_point_count_index, control_point_count) = find_monaco_tel_control_point_count(
            lines,
            final_boundary_index + 1,
            drp_end,
            leaf_value_count,
            leaf_line_count,
            marker_offset,
            control_stride,
            control_prefix_lines,
        )
        .ok_or_else(|| {
            format!(
                "Monaco TEL beam {} has no control-point count",
                beam_index + 1
            )
        })?;
        let control_start = control_point_count_index + 1;
        let control_end = control_start
            .checked_add(control_point_count.saturating_mul(control_stride))
            .ok_or_else(|| "Monaco TEL control-point range overflow".to_string())?;
        if control_end > drp_end {
            return Err(format!(
                "Monaco TEL beam {} declares {} control points beyond its DRP record",
                beam_index + 1,
                control_point_count
            ));
        }

        let mut control_points = Vec::<MonacoTelControlPoint>::with_capacity(control_point_count);
        for control_index in 0..control_point_count {
            let start = control_start + control_index * control_stride;
            let leaf_start = start + control_prefix_lines;
            let leaf_positions_mm =
                parse_coordinate_values(&lines[leaf_start..leaf_start + leaf_line_count]);
            if leaf_positions_mm.len() != leaf_value_count {
                return Err(format!(
                    "Monaco TEL beam {} control point {} expected {} leaf values but found {}",
                    beam_index + 1,
                    control_index,
                    leaf_value_count,
                    leaf_positions_mm.len()
                ));
            }
            if leaf_positions_mm
                .as_chunks::<2>()
                .0
                .iter()
                .any(|pair| pair[0] > pair[1])
            {
                return Err(format!(
                    "Monaco TEL beam {} control point {} has crossed leaf positions",
                    beam_index + 1,
                    control_index
                ));
            }

            let marker_index = start + marker_offset;
            let angles = parse_monaco_numeric_line(lines, marker_index)?;
            let collimator_values = parse_monaco_numeric_line(lines, marker_index + 1)?;
            let meterset_values = parse_monaco_numeric_line(lines, marker_index + 3)?;
            let jaw_box = parse_monaco_numeric_line(lines, marker_index + 4)?;
            if angles.len() != 2 || collimator_values.is_empty() || meterset_values.is_empty() {
                return Err(format!(
                    "Monaco TEL beam {} control point {} has incomplete angle or meterset metadata",
                    beam_index + 1,
                    control_index
                ));
            }
            if jaw_box.len() != 4 {
                return Err(format!(
                    "Monaco TEL beam {} control point {} has {} jaw-box values",
                    beam_index + 1,
                    control_index,
                    jaw_box.len()
                ));
            }
            let [width, height, center_x, center_y] =
                [jaw_box[0], jaw_box[1], jaw_box[2], jaw_box[3]];
            if width < 0.0 || height < 0.0 {
                return Err(format!(
                    "Monaco TEL beam {} control point {} has negative jaw-box size",
                    beam_index + 1,
                    control_index
                ));
            }
            control_points.push(MonacoTelControlPoint {
                incremental_meterset: meterset_values[0],
                gantry: normalize_monaco_angle(angles[1]),
                collimator: normalize_monaco_angle(collimator_values[0]),
                couch: normalize_monaco_angle(angles[0]),
                jaw_bounds_mm: [
                    center_x - width / 2.0,
                    center_x + width / 2.0,
                    center_y - height / 2.0,
                    center_y + height / 2.0,
                ],
                leaf_positions_mm,
            });
        }
        validate_monaco_tel_beam_geometry(beam_index, &definitions[beam_index], &control_points)?;

        let beam_header = parse_monaco_numeric_line(lines, drp_start.saturating_sub(1))?;
        beams.push(MonacoTelBeamGeometry {
            source_axis_distance_mm,
            source_surface_distance_mm: beam_header.get(4).copied(),
            control_points,
        });
    }

    Ok(MonacoTelPlanGeometry {
        leaf_boundaries_mm: plan_boundaries.unwrap_or_default(),
        beams,
    })
}

#[allow(clippy::too_many_arguments)]
fn find_monaco_tel_control_point_count(
    lines: &[String],
    search_start: usize,
    drp_end: usize,
    leaf_value_count: usize,
    leaf_line_count: usize,
    marker_offset: usize,
    control_stride: usize,
    control_prefix_lines: usize,
) -> Option<(usize, usize)> {
    let search_end = drp_end.min(search_start.saturating_add(128));
    for count_index in search_start..search_end {
        let Some(count) = lines
            .get(count_index)
            .and_then(|line| parse_usize(line))
            .filter(|count| *count > 0)
        else {
            continue;
        };
        let control_start = count_index + 1;
        let control_end = control_start.checked_add(count.checked_mul(control_stride)?)?;
        if control_end > drp_end {
            continue;
        }
        let record_is_valid = |control_index: usize| {
            let start = control_start + control_index * control_stride;
            let leaf_start = start + control_prefix_lines;
            let leaf_end = leaf_start + leaf_line_count;
            let marker_index = start + marker_offset;
            leaf_end <= lines.len()
                && parse_coordinate_values(&lines[leaf_start..leaf_end]).len() == leaf_value_count
                && parse_monaco_numeric_line(lines, marker_index)
                    .map(|values| values.len() == 2)
                    .unwrap_or(false)
                && parse_monaco_numeric_line(lines, marker_index + 4)
                    .map(|values| values.len() == 4)
                    .unwrap_or(false)
        };
        if record_is_valid(0) && record_is_valid(count - 1) {
            return Some((count_index, count));
        }
    }
    None
}

fn validate_monaco_tel_beam_geometry(
    beam_index: usize,
    definition: &MonacoHypBeamDefinition,
    control_points: &[MonacoTelControlPoint],
) -> Result<(), String> {
    let first = control_points
        .first()
        .ok_or_else(|| format!("Monaco TEL beam {} has no control points", beam_index + 1))?;
    if angular_distance(first.gantry, normalize_monaco_angle(definition.gantry)) > 0.01 {
        return Err(format!(
            "Monaco HYP/TEL beam {} start gantry mismatch: HYP={} TEL={}",
            beam_index + 1,
            definition.gantry,
            first.gantry
        ));
    }
    if control_points.iter().any(|control_point| {
        angular_distance(
            control_point.collimator,
            normalize_monaco_angle(definition.collimator),
        ) > 0.01
            || angular_distance(
                control_point.couch,
                normalize_monaco_angle(definition.couch),
            ) > 0.01
            || !control_point.incremental_meterset.is_finite()
            || control_point.incremental_meterset < 0.0
    }) {
        return Err(format!(
            "Monaco HYP/TEL beam {} has inconsistent angles or meterset",
            beam_index + 1
        ));
    }
    if definition.arc.abs() > 0.000001 {
        let expected_end = normalize_monaco_angle(definition.gantry + definition.arc);
        let actual_end = control_points
            .last()
            .map(|point| point.gantry)
            .unwrap_or(first.gantry);
        if angular_distance(actual_end, expected_end) > 0.1 {
            // Monaco also delivers an arc as an out-and-back sweep: the gantry
            // runs from the HYP start angle to the arc end and then returns to
            // the start, with meterset accumulating on both legs (observed as a
            // 149-control-point beam whose last gantry equals its first and that
            // passes through `gantry + arc` at the turning point). Accept that
            // shape only when the trajectory actually reaches the declared arc
            // end and comes back to the start.
            let reaches_arc_end = control_points
                .iter()
                .any(|point| angular_distance(point.gantry, expected_end) <= 0.1);
            let returns_to_start = angular_distance(actual_end, first.gantry) <= 0.1;
            if !(reaches_arc_end && returns_to_start) {
                return Err(format!(
                    "Monaco HYP/TEL beam {} arc end mismatch: expected {} found {}",
                    beam_index + 1,
                    expected_end,
                    actual_end
                ));
            }
        }
    } else if control_points
        .iter()
        .any(|point| angular_distance(point.gantry, first.gantry) > 0.01)
    {
        return Err(format!(
            "Monaco non-arc beam {} changes gantry angle",
            beam_index + 1
        ));
    }
    if control_points
        .iter()
        .map(|point| point.incremental_meterset)
        .sum::<f64>()
        <= 0.0
    {
        return Err(format!(
            "Monaco TEL beam {} has zero total meterset",
            beam_index + 1
        ));
    }
    Ok(())
}

fn parse_monaco_numeric_line(lines: &[String], index: usize) -> Result<Vec<f64>, String> {
    let line = lines
        .get(index)
        .ok_or_else(|| format!("Monaco TEL line {} is missing", index))?;
    let values = line
        .split(',')
        .map(|value| parse_f64(value).ok_or_else(|| format!("invalid number {:?}", value)))
        .collect::<Result<Vec<_>, _>>()?;
    if values.is_empty() {
        return Err(format!("Monaco TEL line {} is empty", index));
    }
    Ok(values)
}

fn normalize_monaco_angle(value: f64) -> f64 {
    value.rem_euclid(360.0)
}

fn angular_distance(left: f64, right: f64) -> f64 {
    let difference = (normalize_monaco_angle(left) - normalize_monaco_angle(right)).abs();
    difference.min(360.0 - difference)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arc_definition(gantry: f64, arc: f64) -> MonacoHypBeamDefinition {
        MonacoHypBeamDefinition {
            description: String::new(),
            gantry,
            couch: 0.0,
            collimator: 0.0,
            arc,
            arc_increment: 10.0,
            dynamic_collimators: true,
        }
    }

    fn control_points(gantries: &[f64]) -> Vec<MonacoTelControlPoint> {
        gantries
            .iter()
            .map(|gantry| MonacoTelControlPoint {
                incremental_meterset: 1.0,
                gantry: *gantry,
                collimator: 0.0,
                couch: 0.0,
                jaw_bounds_mm: [-100.0, 100.0, -100.0, 100.0],
                leaf_positions_mm: vec![-100.0, 100.0],
            })
            .collect()
    }

    #[test]
    fn accepts_single_pass_arc() {
        let points = control_points(&[305.0, 320.0, 10.0, 120.0, 160.0]);
        assert!(
            validate_monaco_tel_beam_geometry(0, &arc_definition(305.0, 215.0), &points).is_ok()
        );
    }

    #[test]
    fn accepts_out_and_back_arc_sweep() {
        // Observed Monaco delivery: 305 -> 160 (arc end) -> back to 305, with
        // meterset accumulating on both legs.
        let points = control_points(&[
            305.0, 330.0, 10.0, 120.0, 160.0, 160.0, 120.0, 10.0, 330.0, 305.0,
        ]);
        assert!(
            validate_monaco_tel_beam_geometry(0, &arc_definition(305.0, 215.0), &points).is_ok()
        );
    }

    #[test]
    fn rejects_trajectory_that_never_reaches_the_arc_end() {
        let points = control_points(&[305.0, 320.0, 340.0, 350.0, 305.0]);
        assert!(
            validate_monaco_tel_beam_geometry(0, &arc_definition(305.0, 215.0), &points).is_err()
        );
    }
}
