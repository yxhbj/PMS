//! Clean-room beam's-eye-view (BEV) aperture computation.
//!
//! This crate reads a DICOM RT Plan and reconstructs, for a chosen beam, the
//! final delivered collimator aperture in the beam's-eye-view plane. It is
//! written from scratch using only DICOM RT Plan semantics and beam geometry;
//! it does not depend on any TPS viewer code.
//!
//! # Coordinate convention
//!
//! In the BEV plane, `x` is the lateral axis (the MLC travel direction, X1/X2
//! jaw axis) and `y` is the vertical axis (the leaf stacking direction, Y1/Y2
//! jaw axis). Values are millimetres projected to the isocenter plane.
//!
//! For this first implementation the BEV frame is assumed to be already
//! aligned for zero gantry and couch angles: no gantry/couch rotation is
//! applied to the aperture corners. The collimator angle *is* applied as a
//! rotation of each aperture rectangle corner about the BEV z axis (pointing
//! from the source toward the isocenter), using the DICOM sign convention
//! (rotate by `-collimator_deg`). The stored MLC extents are the axis-aligned
//! bounding box of the rotated rectangle.

use std::path::Path;

use dicom_core::Tag;
use dicom_object::{open_file, InMemDicomObject};
use serde::Serialize;

// DICOM RT Plan tags used by this crate.
const BEAM_SEQUENCE: Tag = Tag(0x300A, 0x00B0);
const BEAM_NUMBER: Tag = Tag(0x300A, 0x00C0);
const BEAM_LIMITING_DEVICE_SEQUENCE: Tag = Tag(0x300A, 0x00B6);
const RT_BEAM_LIMITING_DEVICE_TYPE: Tag = Tag(0x300A, 0x00B8);
const NUMBER_OF_LEAF_JAW_PAIRS: Tag = Tag(0x300A, 0x00BC);
const LEAF_POSITION_BOUNDARIES: Tag = Tag(0x300A, 0x00BE);
const CONTROL_POINT_SEQUENCE: Tag = Tag(0x300A, 0x0111);
const BEAM_LIMITING_DEVICE_POSITION_SEQUENCE: Tag = Tag(0x300A, 0x011A);
const LEAF_JAW_POSITIONS: Tag = Tag(0x300A, 0x011C);
const GANTRY_ANGLE: Tag = Tag(0x300A, 0x011E);
const BEAM_LIMITING_DEVICE_ANGLE: Tag = Tag(0x300A, 0x0120);
const PATIENT_SUPPORT_ANGLE: Tag = Tag(0x300A, 0x0122);
const ISOCENTER_POSITION: Tag = Tag(0x300A, 0x012C);

/// The reconstructed beam's-eye-view aperture of one beam.
#[derive(Debug, Clone, Serialize)]
pub struct BevAperture {
    pub gantry_deg: f64,
    pub collimator_deg: f64,
    pub couch_deg: f64,
    pub isocenter_mm: [f64; 3],
    pub jaw_x1: f64,
    pub jaw_x2: f64,
    pub jaw_y1: f64,
    pub jaw_y2: f64,
    /// Per-leaf BEV extents `[min_x, max_x, min_y, max_y]` in mm at isocenter
    /// distance, one entry per leaf pair.
    pub mlc: Vec<[f64; 4]>,
    /// The beam-level MLCX `LeafPositionBoundaries` (N + 1 values in mm).
    pub leaf_boundaries_mm: Vec<f64>,
}

/// Open an RT Plan and compute the BEV aperture for the beam whose
/// `BeamNumber` equals `beam_number`.
pub fn compute_bev(rtplan_path: &Path, beam_number: usize) -> Result<BevAperture, String> {
    compute_bev_impl(rtplan_path, beam_number, None)
}

/// Computes the BEV aperture of one specific control point (subfield) of a
/// beam. The setup angles and isocenter are still taken from the first
/// control point; only the MLC/jaw shape comes from the requested point.
pub fn compute_bev_at(
    rtplan_path: &Path,
    beam_number: usize,
    cp_index: usize,
) -> Result<BevAperture, String> {
    compute_bev_impl(rtplan_path, beam_number, Some(cp_index))
}

fn compute_bev_impl(
    rtplan_path: &Path,
    beam_number: usize,
    cp_index: Option<usize>,
) -> Result<BevAperture, String> {
    let object = open_file(rtplan_path)
        .map_err(|error| format!("failed to open RTPLAN {}: {error}", rtplan_path.display()))?;

    let beams = seq_items(&object, BEAM_SEQUENCE)?;
    let beam = beams
        .iter()
        .find(|beam| {
            elem_str(beam, BEAM_NUMBER)
                .ok()
                .and_then(|text| text.parse::<usize>().ok())
                == Some(beam_number)
        })
        .ok_or_else(|| format!("beam {beam_number} not found in RTPLAN"))?;

    let control_points = seq_items(beam, CONTROL_POINT_SEQUENCE)?;
    if control_points.is_empty() {
        return Err(format!("beam {beam_number} has no control points"));
    }
    let first_cp = control_points.first().unwrap();

    // Setup angles and isocenter come from the first control point.
    let gantry_deg = elem_float(first_cp, GANTRY_ANGLE).unwrap_or(0.0);
    let collimator_deg = elem_float(first_cp, BEAM_LIMITING_DEVICE_ANGLE).unwrap_or(0.0);
    let couch_deg = elem_float(first_cp, PATIENT_SUPPORT_ANGLE).unwrap_or(0.0);
    let isocenter = elem_floats(first_cp, ISOCENTER_POSITION)?;
    if isocenter.len() < 3 {
        return Err("IsocenterPosition must contain 3 values".to_string());
    }
    let isocenter_mm = [isocenter[0], isocenter[1], isocenter[2]];

    // Beam-level MLCX definition: number of leaf pairs and leaf boundaries.
    let beam_devices = seq_items(beam, BEAM_LIMITING_DEVICE_SEQUENCE)?;
    let mlcx_definition = find_device(beam_devices, "MLCX")
        .ok_or_else(|| "beam has no MLCX entry in BeamLimitingDeviceSequence".to_string())?;
    let num_pairs = elem_str(mlcx_definition, NUMBER_OF_LEAF_JAW_PAIRS)
        .ok()
        .and_then(|text| text.parse::<usize>().ok())
        .ok_or_else(|| "MLCX NumberOfLeafJawPairs is missing or invalid".to_string())?;
    let leaf_boundaries_mm = elem_floats(mlcx_definition, LEAF_POSITION_BOUNDARIES)?;
    if leaf_boundaries_mm.len() != num_pairs + 1 {
        return Err(format!(
            "MLCX LeafPositionBoundaries has {} values; expected {} for {} leaf pairs",
            leaf_boundaries_mm.len(),
            num_pairs + 1,
            num_pairs
        ));
    }

    // Resolve the control point that supplies the aperture: an explicit index
    // when paging subfields, otherwise the last control point that carries
    // MLCX positions (the synthesized terminal point of a static beam has
    // none, and jaw-only points must be skipped). Consecutive start/end
    // control points of a step-and-shoot segment share identical MLC
    // positions, so they are collapsed into one aperture each.
    let mlc_control_points = distinct_mlc_control_points(control_points);

    let aperture_cp = match cp_index {
        Some(index) => *mlc_control_points.get(index).ok_or_else(|| {
            format!(
                "beam {beam_number} has no deliverable control point {index} ({} available)",
                mlc_control_points.len()
            )
        })?,
        None => mlc_control_points
            .last()
            .copied()
            .or(control_points.last())
            .ok_or_else(|| format!("beam {beam_number} has no control points"))?,
    };

    let cp_devices =
        seq_items(aperture_cp, BEAM_LIMITING_DEVICE_POSITION_SEQUENCE).unwrap_or_default();
    let first_cp_devices =
        seq_items(first_cp, BEAM_LIMITING_DEVICE_POSITION_SEQUENCE).unwrap_or_default();
    let (jaw_x1, jaw_x2) = jaw_pair_from(cp_devices, "ASYMX")
        .or_else(|| jaw_pair_from(first_cp_devices, "ASYMX"))
        .ok_or_else(|| "no ASYMX jaw position found in the control points".to_string())?;
    let (jaw_y1, jaw_y2) = jaw_pair_from(cp_devices, "ASYMY")
        .or_else(|| jaw_pair_from(first_cp_devices, "ASYMY"))
        .ok_or_else(|| "no ASYMY jaw position found in the control points".to_string())?;

    let mlc_device = find_device(cp_devices, "MLCX")
        .ok_or_else(|| "control point has no MLCX position".to_string())?;
    let mlc_values = elem_floats(mlc_device, LEAF_JAW_POSITIONS)?;

    let (x1_bank, x2_bank) = split_bank_major_mlc(&mlc_values, num_pairs)?;
    let mlc = pair_mlc_leaves(&x1_bank, &x2_bank, &leaf_boundaries_mm, collimator_deg)?;

    Ok(BevAperture {
        gantry_deg,
        collimator_deg,
        couch_deg,
        isocenter_mm,
        jaw_x1,
        jaw_x2,
        jaw_y1,
        jaw_y2,
        mlc,
        leaf_boundaries_mm,
    })
}

/// Split a bank-major `LeafJawPositions` list into the X1 bank (first
/// `num_pairs` values) and the X2 bank (next `num_pairs` values).
pub fn split_bank_major_mlc(
    values: &[f64],
    num_pairs: usize,
) -> Result<(Vec<f64>, Vec<f64>), String> {
    let expected = num_pairs
        .checked_mul(2)
        .ok_or_else(|| "leaf pair count overflow".to_string())?;
    if values.len() != expected {
        return Err(format!(
            "MLCX LeafJawPositions has {} values; expected {} (2 x {} leaf pairs)",
            values.len(),
            expected,
            num_pairs
        ));
    }
    Ok((values[..num_pairs].to_vec(), values[num_pairs..].to_vec()))
}

/// Pair the X1/X2 banks with the leaf boundaries and rotate each leaf
/// rectangle by the collimator angle, returning the axis-aligned BEV extents.
pub fn pair_mlc_leaves(
    x1_bank: &[f64],
    x2_bank: &[f64],
    boundaries: &[f64],
    collimator_deg: f64,
) -> Result<Vec<[f64; 4]>, String> {
    if x2_bank.len() != x1_bank.len() {
        return Err("X1 and X2 MLC banks have different lengths".to_string());
    }
    if boundaries.len() != x1_bank.len() + 1 {
        return Err(format!(
            "LeafPositionBoundaries has {} values; expected {}",
            boundaries.len(),
            x1_bank.len() + 1
        ));
    }
    Ok(x1_bank
        .iter()
        .zip(x2_bank.iter())
        .enumerate()
        .map(|(index, (&x1, &x2))| {
            leaf_bev_extent(
                x1,
                x2,
                boundaries[index],
                boundaries[index + 1],
                collimator_deg,
            )
        })
        .collect())
}

/// Rotate a point about the origin in the BEV x-y plane by `angle_deg`
/// (degrees, counter-clockwise).
pub fn rotate_point_deg(x: f64, y: f64, angle_deg: f64) -> (f64, f64) {
    let (sin, cos) = angle_deg.to_radians().sin_cos();
    (x * cos - y * sin, x * sin + y * cos)
}

/// The axis-aligned BEV extent `[min_x, max_x, min_y, max_y]` of one leaf
/// rectangle `[x1, x2] x [y_low, y_high]` after applying the collimator
/// rotation (DICOM sign convention: the corners are rotated by
/// `-collimator_deg`).
pub fn leaf_bev_extent(x1: f64, x2: f64, y_low: f64, y_high: f64, collimator_deg: f64) -> [f64; 4] {
    let rotation = -collimator_deg;
    let corners = [
        rotate_point_deg(x1, y_low, rotation),
        rotate_point_deg(x2, y_low, rotation),
        rotate_point_deg(x1, y_high, rotation),
        rotate_point_deg(x2, y_high, rotation),
    ];

    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for (x, y) in corners {
        min_x = min_x.min(x);
        max_x = max_x.max(x);
        min_y = min_y.min(y);
        max_y = max_y.max(y);
    }
    [min_x, max_x, min_y, max_y]
}

/// Read a sequence element's items.
fn seq_items(object: &InMemDicomObject, tag: Tag) -> Result<&[InMemDicomObject], String> {
    object
        .element(tag)
        .ok()
        .and_then(|element| element.items())
        .ok_or_else(|| format!("missing sequence {tag:?}"))
}

/// Read a string-valued element (CS/IS/LO/UI...).
fn elem_str(object: &InMemDicomObject, tag: Tag) -> Result<String, String> {
    object
        .element(tag)
        .map_err(|_| format!("missing element {tag:?}"))?
        .to_str()
        .map(|text| text.trim().to_string())
        .map_err(|error| format!("cannot decode {tag:?}: {error}"))
}

/// Read a multi-valued decimal element as `f64` values.
fn elem_floats(object: &InMemDicomObject, tag: Tag) -> Result<Vec<f64>, String> {
    object
        .element(tag)
        .map_err(|_| format!("missing element {tag:?}"))?
        .to_multi_float64()
        .map_err(|error| format!("cannot decode {tag:?}: {error}"))
}

/// Read a single decimal element as `f64`.
fn elem_float(object: &InMemDicomObject, tag: Tag) -> Option<f64> {
    object
        .element(tag)
        .ok()
        .and_then(|element| element.to_float64().ok())
}

/// Find the first device in a limiting-device sequence whose
/// `RTBeamLimitingDeviceType` matches (case-insensitive).
fn find_device<'a>(
    devices: &'a [InMemDicomObject],
    device_type: &str,
) -> Option<&'a InMemDicomObject> {
    devices.iter().find(|device| {
        device
            .element(RT_BEAM_LIMITING_DEVICE_TYPE)
            .ok()
            .and_then(|element| element.to_str().ok())
            .map(|text| text.trim().eq_ignore_ascii_case(device_type))
            .unwrap_or(false)
    })
}

/// Reads the MLCX leaf positions of a control point, when present.
fn mlc_positions_of(control_point: &InMemDicomObject) -> Option<Vec<f64>> {
    seq_items(control_point, BEAM_LIMITING_DEVICE_POSITION_SEQUENCE)
        .ok()
        .and_then(|devices| find_device(devices, "MLCX"))
        .and_then(|mlc| elem_floats(mlc, LEAF_JAW_POSITIONS).ok())
}

/// Returns the control points that define a distinct delivered aperture.
///
/// Step-and-shoot segments are stored as a start/end pair of control points
/// that carry identical MLC positions; consecutive duplicates are collapsed
/// so each segment counts once. Static beams contribute a single aperture
/// (their synthesized terminal point has no MLC and is already excluded).
fn distinct_mlc_control_points<'a>(
    control_points: &'a [InMemDicomObject],
) -> Vec<&'a InMemDicomObject> {
    let mut out: Vec<&'a InMemDicomObject> = Vec::new();
    for control_point in control_points {
        let Some(positions) = mlc_positions_of(control_point) else {
            continue;
        };
        if let Some(prev) = out.last().copied() {
            if mlc_positions_of(prev).as_deref() == Some(positions.as_slice()) {
                continue;
            }
        }
        out.push(control_point);
    }
    out
}

/// Read an asymmetric jaw pair (e.g. ASYMX, ASYMY) as `(neg, pos)` from a
/// device position sequence, returning `None` when the device is absent.
fn jaw_pair_from(devices: &[InMemDicomObject], device_type: &str) -> Option<(f64, f64)> {
    let device = find_device(devices, device_type)?;
    let values = elem_floats(device, LEAF_JAW_POSITIONS).ok()?;
    if values.len() < 2 {
        return None;
    }
    Some((values[0], values[1]))
}

const BEAM_NAME: Tag = Tag(0x300A, 0x00C2);
const BEAM_TYPE: Tag = Tag(0x300A, 0x00C4);
const FINAL_CUMULATIVE_METERSET_WEIGHT: Tag = Tag(0x300A, 0x010E);
const NOMINAL_BEAM_ENERGY: Tag = Tag(0x300A, 0x0114);
const CUMULATIVE_METERSET_WEIGHT: Tag = Tag(0x300A, 0x0134);

/// Metadata for one beam in an RT Plan, used to populate the BEV beam list
/// and beam-detail panel.
#[derive(Debug, Clone, Serialize)]
pub struct BeamInfo {
    pub beam_number: usize,
    pub beam_name: String,
    pub beam_type: String,
    pub nominal_energy: String,
    pub gantry_deg: f64,
    pub collimator_deg: f64,
    pub couch_deg: f64,
    pub final_meterset_weight: f64,
    pub number_of_control_points: usize,
    /// Control points that actually carry an MLC shape (excludes the
    /// synthesized terminal point of static beams).
    pub deliverable_control_points: usize,
    pub number_of_leaf_jaw_pairs: usize,
    pub jaw_x1: f64,
    pub jaw_x2: f64,
    pub jaw_y1: f64,
    pub jaw_y2: f64,
}

/// Lists every beam in the RT Plan with its geometric and collimation setup.
pub fn list_beams(rtplan_path: &Path) -> Result<Vec<BeamInfo>, String> {
    let object = open_file(rtplan_path)
        .map_err(|error| format!("failed to open RTPLAN {}: {error}", rtplan_path.display()))?;
    let beams = seq_items(&object, BEAM_SEQUENCE)?;

    let mut result = Vec::new();
    for beam in beams {
        let beam_number = elem_str(beam, BEAM_NUMBER)
            .ok()
            .and_then(|text| text.parse::<usize>().ok())
            .unwrap_or(0);

        let control_points = seq_items(beam, CONTROL_POINT_SEQUENCE).unwrap_or_default();
        let first_cp = control_points
            .first()
            .ok_or_else(|| format!("beam {beam_number} has no control points"))?;
        let first_cp_devices =
            seq_items(first_cp, BEAM_LIMITING_DEVICE_POSITION_SEQUENCE).unwrap_or_default();

        let beam_devices = seq_items(beam, BEAM_LIMITING_DEVICE_SEQUENCE).unwrap_or_default();
        let number_of_leaf_jaw_pairs = find_device(beam_devices, "MLCX")
            .and_then(|device| {
                elem_str(device, NUMBER_OF_LEAF_JAW_PAIRS)
                    .ok()
                    .and_then(|text| text.parse::<usize>().ok())
            })
            .unwrap_or(0);

        let (jaw_x1, jaw_x2) = jaw_pair_from(first_cp_devices, "ASYMX").unwrap_or((0.0, 0.0));
        let (jaw_y1, jaw_y2) = jaw_pair_from(first_cp_devices, "ASYMY").unwrap_or((0.0, 0.0));

        // Prefer the beam-level final weight, otherwise fall back to the last
        // control point's cumulative weight.
        let final_meterset_weight = elem_float(beam, FINAL_CUMULATIVE_METERSET_WEIGHT)
            .or_else(|| {
                control_points
                    .last()
                    .and_then(|cp| elem_float(cp, CUMULATIVE_METERSET_WEIGHT))
            })
            .unwrap_or(0.0);

        result.push(BeamInfo {
            beam_number,
            beam_name: elem_str(beam, BEAM_NAME).unwrap_or_default(),
            beam_type: elem_str(beam, BEAM_TYPE).unwrap_or_default(),
            nominal_energy: elem_str(first_cp, NOMINAL_BEAM_ENERGY).unwrap_or_default(),
            gantry_deg: elem_float(first_cp, GANTRY_ANGLE).unwrap_or(0.0),
            collimator_deg: elem_float(first_cp, BEAM_LIMITING_DEVICE_ANGLE).unwrap_or(0.0),
            couch_deg: elem_float(first_cp, PATIENT_SUPPORT_ANGLE).unwrap_or(0.0),
            final_meterset_weight,
            number_of_control_points: control_points.len(),
            deliverable_control_points: distinct_mlc_control_points(control_points).len(),
            number_of_leaf_jaw_pairs,
            jaw_x1,
            jaw_x2,
            jaw_y1,
            jaw_y2,
        });
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dicom_core::value::DataSetSequence;
    use dicom_core::{DataElement, PrimitiveValue, VR};

    fn assert_approx(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() < 1e-9,
            "expected {expected}, got {actual}"
        );
    }

    /// Builds a control point carrying an MLCX device with the given leaf
    /// positions, mirroring the step-and-shoot items written by the converter.
    fn cp_with_mlc(positions: &[f64]) -> InMemDicomObject {
        let mut mlc = InMemDicomObject::new_empty();
        mlc.put(DataElement::new(
            RT_BEAM_LIMITING_DEVICE_TYPE,
            VR::CS,
            PrimitiveValue::from("MLCX"),
        ));
        mlc.put(DataElement::new(
            LEAF_JAW_POSITIONS,
            VR::DS,
            PrimitiveValue::F64(positions.to_vec().into()),
        ));
        let mut cp = InMemDicomObject::new_empty();
        cp.put(DataElement::new(
            BEAM_LIMITING_DEVICE_POSITION_SEQUENCE,
            VR::SQ,
            DataSetSequence::from(vec![mlc]),
        ));
        cp
    }

    /// A control point with no device positions (the synthesized terminal
    /// point of a static beam).
    fn cp_without_mlc() -> InMemDicomObject {
        InMemDicomObject::new_empty()
    }

    #[test]
    fn collapses_paired_step_and_shoot_control_points() {
        // Two segments, each stored as a start/end pair with identical MLC.
        let cps = vec![
            cp_with_mlc(&[1.0, 2.0, 3.0, 4.0]),
            cp_with_mlc(&[1.0, 2.0, 3.0, 4.0]),
            cp_with_mlc(&[5.0, 6.0, 7.0, 8.0]),
            cp_with_mlc(&[5.0, 6.0, 7.0, 8.0]),
        ];
        assert_eq!(distinct_mlc_control_points(&cps).len(), 2);
    }

    #[test]
    fn skips_control_points_without_mlc() {
        let cps = vec![
            cp_with_mlc(&[1.0, 2.0, 3.0, 4.0]),
            cp_without_mlc(),
            cp_with_mlc(&[5.0, 6.0, 7.0, 8.0]),
        ];
        assert_eq!(distinct_mlc_control_points(&cps).len(), 2);
    }

    #[test]
    fn splits_bank_major_mlc_into_x1_and_x2_banks() {
        let values: Vec<f64> = (0..120).map(|index| index as f64).collect();
        let (x1, x2) = split_bank_major_mlc(&values, 60).unwrap();
        assert_eq!(x1.len(), 60);
        assert_eq!(x2.len(), 60);
        assert_eq!(x1, values[..60]);
        assert_eq!(x2, values[60..]);
        assert_eq!(x1[0], 0.0);
        assert_eq!(x1[59], 59.0);
        assert_eq!(x2[0], 60.0);
        assert_eq!(x2[59], 119.0);
    }

    #[test]
    fn splits_reject_wrong_length() {
        let values = vec![1.0, 2.0, 3.0];
        assert!(split_bank_major_mlc(&values, 2).is_err());
    }

    #[test]
    fn leaf_extent_with_zero_collimator_is_identity() {
        let extent = leaf_bev_extent(-60.0, 60.0, -5.0, 5.0, 0.0);
        assert_eq!(extent[0], -60.0);
        assert_eq!(extent[1], 60.0);
        assert_eq!(extent[2], -5.0);
        assert_eq!(extent[3], 5.0);
    }

    #[test]
    fn leaf_extent_with_90_degree_collimator_swaps_axes() {
        // Rotating the rectangle by -90 deg maps (x, y) -> (y, -x), so the
        // x extent becomes the old y range and vice versa.
        let extent = leaf_bev_extent(-60.0, 60.0, -5.0, 5.0, 90.0);
        assert_approx(extent[0], -5.0);
        assert_approx(extent[1], 5.0);
        assert_approx(extent[2], -60.0);
        assert_approx(extent[3], 60.0);
    }

    #[test]
    fn pairs_leaves_with_boundaries() {
        let x1 = vec![-20.0, -10.0];
        let x2 = vec![10.0, 5.0];
        let boundaries = vec![-100.0, 0.0, 100.0];
        let leaves = pair_mlc_leaves(&x1, &x2, &boundaries, 0.0).unwrap();
        assert_eq!(leaves[0], [-20.0, 10.0, -100.0, 0.0]);
        assert_eq!(leaves[1], [-10.0, 5.0, 0.0, 100.0]);
    }
}
