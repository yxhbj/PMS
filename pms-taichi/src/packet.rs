//! Observed counted `PatientPacket-*.pkt` arrays and their source graph grids.
//!
//! Raw decoding alone applies no prescription, normalization or export-derived
//! scale. A separate version-scoped projector requires same-plan prescription,
//! fraction and packet/image/model links for Gy values. The observed raw index is
//! `x + nx * (y + ny * z)` in the increasing source axes; this is not DICOM
//! patient ordering. The trailing byte array has only contained `1` so far;
//! its clinical meaning is unknown and other encodings are rejected.

use serde::Serialize;

use crate::serialization::Reader;
use crate::{
    beam::TaichiBeamCollection,
    image_geometry::TaichiImageGeometryScan,
    model_collections::TaichiModelCollectionScan,
    plan::{TaichiPlanDelivery, TaichiPlanMetadata},
};

const MAX_VOXELS: usize = 256_000_000;
const MAX_AXIS: usize = 16_384;

#[derive(Clone, Debug)]
pub struct TaichiPacket {
    pub values: Vec<f32>,
    pub flags: Vec<u8>,
}

#[derive(Clone, Debug, Serialize)]
pub struct TaichiPacketSummary {
    pub voxel_count: usize,
    pub values_offset: usize,
    pub flags_offset: usize,
    pub minimum: f32,
    pub maximum: f32,
    pub all_flags_one: bool,
    pub calibrated_gy: bool,
}

/// A bounded fragment starting at a framed packet block UID in PatientData.
/// The fragment does not establish current plan/model ownership.
#[derive(Clone, Debug, Serialize)]
pub struct TaichiPacketGrid {
    pub offset: usize,
    pub end_offset: usize,
    pub packet_uid: String,
    /// Other framed UID occurrences without the observed grid header.
    pub non_grid_reference_offsets: Vec<usize>,
    pub source_bounds_mm: [[f64; 3]; 2],
    pub source_reference_point_mm: [f64; 3],
    pub auxiliary_point: [f64; 3],
    pub dimensions_xyz: [usize; 3],
    pub axes_mm: [Vec<f32>; 3],
    pub stored_maximum: f64,
    pub auxiliary_values: [f32; 3],
}

#[derive(Clone, Debug, Serialize)]
pub struct TaichiPlanDoseProjection {
    pub plan_offset: usize,
    pub beam_collection_offset: usize,
    pub delivery_offset: usize,
    pub model_uid: String,
    pub source_image_uids: Vec<String>,
    pub packet_uid: String,
    pub fractions: u32,
    pub prescription_cgy: f64,
    pub dimensions_xyz: [usize; 3],
    pub origin_mm: [f64; 3],
    pub orientation: [f64; 6],
    pub spacing_xyz_mm: [f64; 3],
    pub frame_offsets_mm: Vec<f64>,
    pub maximum_gy: f64,
    /// x fastest, DICOM-positive patient Y/Z; source Y/Z have been reversed.
    #[serde(skip_serializing)]
    pub values_gy: Vec<f32>,
}

impl TaichiPacket {
    /// Sample-scoped percent-of-prescription mapping. Requires the same plan's
    /// counted packet/image membership and a unique source model; not approval.
    pub fn project_plan_dose(
        &self,
        grid: &TaichiPacketGrid,
        plan: &TaichiPlanMetadata,
        beams: &TaichiBeamCollection,
        delivery: &TaichiPlanDelivery,
        images: &TaichiImageGeometryScan,
        models: &TaichiModelCollectionScan,
    ) -> Result<TaichiPlanDoseProjection, String> {
        self.validate_grid(grid)?;
        plan.session_dose_cgy(beams, delivery)?;
        if grid.packet_uid != delivery.packet_uid
            || images.truncated
            || !images.rejected_candidates.is_empty()
        {
            return Err("TaiChi dose packet/plan link or image discovery is invalid".into());
        }
        let model = delivery.model(models)?;
        let spacing_xyz_mm = uniform_spacing(grid)?;
        let source_origin = [
            grid.source_bounds_mm[0][0],
            grid.source_bounds_mm[1][1],
            grid.source_bounds_mm[1][2],
        ];
        let first = delivery
            .image_frames
            .first()
            .ok_or("Missing TaiChi dose image frame")?;
        let origin_mm = images.project_source_point(&first.image_uid, source_origin)?;
        for frame in &delivery.image_frames {
            let candidate = images.project_source_point(&frame.image_uid, source_origin)?;
            if candidate
                .iter()
                .zip(origin_mm)
                .any(|(a, b)| (a - b).abs() > 0.0001)
            {
                return Err("Inconsistent TaiChi dose image transforms".into());
            }
        }
        let values_gy = project_values(self, grid.dimensions_xyz, f64::from(plan.dose_value))?;
        let maximum_gy = values_gy.iter().copied().fold(0.0f32, f32::max) as f64;
        Ok(TaichiPlanDoseProjection {
            plan_offset: plan.offset,
            beam_collection_offset: beams.offset,
            delivery_offset: delivery.offset,
            model_uid: model.uid.clone(),
            source_image_uids: model.image_uids.clone(),
            packet_uid: grid.packet_uid.clone(),
            fractions: delivery.fractions,
            prescription_cgy: f64::from(plan.dose_value),
            dimensions_xyz: grid.dimensions_xyz,
            origin_mm,
            orientation: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0],
            spacing_xyz_mm,
            frame_offsets_mm: (0..grid.dimensions_xyz[2])
                .map(|i| i as f64 * spacing_xyz_mm[2])
                .collect(),
            maximum_gy,
            values_gy,
        })
    }
}

fn uniform_spacing(grid: &TaichiPacketGrid) -> Result<[f64; 3], String> {
    let mut result = [0.0; 3];
    for (axis, spacing) in result.iter_mut().enumerate() {
        let n = grid.dimensions_xyz[axis];
        if n < 2 || grid.axes_mm[axis].len() != n {
            return Err("TaiChi dose projection requires at least two samples per axis".into());
        }
        let lower = grid.source_bounds_mm[0][axis];
        let upper = grid.source_bounds_mm[1][axis];
        *spacing = (upper - lower) / (n - 1) as f64;
        if !spacing.is_finite()
            || *spacing <= 0.0
            || grid.axes_mm[axis].iter().enumerate().any(|(i, value)| {
                !value.is_finite()
                    || (f64::from(*value) - (lower + i as f64 * *spacing)).abs() > 0.001
            })
        {
            return Err(format!("Nonuniform or invalid TaiChi dose axis {axis}"));
        }
    }
    Ok(result)
}

fn project_values(
    packet: &TaichiPacket,
    dimensions: [usize; 3],
    prescription_cgy: f64,
) -> Result<Vec<f32>, String> {
    let [nx, ny, nz] = dimensions;
    let n = nx
        .checked_mul(ny)
        .and_then(|n| n.checked_mul(nz))
        .ok_or("TaiChi dose dimensions overflow")?;
    if dimensions.contains(&0)
        || n != packet.values.len()
        || n != packet.flags.len()
        || !prescription_cgy.is_finite()
        || prescription_cgy <= 0.0
    {
        return Err("Invalid TaiChi dose dimensions or prescription".into());
    }
    let mut result = Vec::with_capacity(n);
    for z in (0..nz).rev() {
        for y in (0..ny).rev() {
            for x in 0..nx {
                let index = x + nx * (y + ny * z);
                let raw = packet.values[index];
                let gy = (f64::from(raw) * prescription_cgy / 10_000.0) as f32;
                if packet.flags[index] != 1 || !raw.is_finite() || raw < 0.0 || !gy.is_finite() {
                    return Err(format!(
                        "Invalid TaiChi projected dose at source voxel {index}"
                    ));
                }
                result.push(gy);
            }
        }
    }
    Ok(result)
}

/// Decompresses the normal TaiChi container payload before strict parsing.
pub fn decode_packet_payload(payload: &[u8]) -> Result<TaichiPacket, String> {
    parse_packet_bytes(&crate::container::decompress_payload(payload)?)
}

/// Parses exactly one observed packet, with no unconsumed suffix.
///
/// Layout for `n` voxels: `00 01 01`, `00`, framed u32 count, buffer
/// prefix `00 00`, `4*n` little-endian float bytes, `00`, repeated framed
/// u32 count, buffer prefix `00 00`, then `n` opaque flag bytes.
/// Thus values begin at 12, flags at `21 + 4*n`, total length `21 + 5*n`.
pub fn parse_packet_bytes(data: &[u8]) -> Result<TaichiPacket, String> {
    let mut reader = Reader { data, offset: 0 };
    if reader.take(3)? != [0, 1, 1] {
        return Err("Unsupported TaiChi packet prefix".into());
    }
    reader.zero()?;
    let count = reader.count(MAX_VOXELS, "packet voxels")?;
    if count == 0 {
        return Err("Empty TaiChi packet array".into());
    }
    let expected = count
        .checked_mul(5)
        .and_then(|size| size.checked_add(21))
        .ok_or("TaiChi packet length overflow")?;
    if data.len() != expected {
        return Err(format!(
            "TaiChi packet count {count} requires {expected} bytes, got {}",
            data.len()
        ));
    }
    let raw = reader.buffer(count * 4)?;
    reader.zero()?;
    let flag_count = reader.count(MAX_VOXELS, "packet flags")?;
    if flag_count != count {
        return Err(format!(
            "TaiChi packet flags {flag_count} differ from voxel count {count}"
        ));
    }
    let flags = reader.buffer(flag_count)?;
    if reader.remaining() != 0 {
        return Err("Unexpected TaiChi packet suffix".into());
    }
    if let Some(index) = flags.iter().position(|value| *value != 1) {
        return Err(format!(
            "Unsupported TaiChi packet flag {} at voxel {index}; raw payload must be retained",
            flags[index]
        ));
    }
    let values = raw
        .chunks_exact(4)
        .enumerate()
        .map(|(index, bytes)| {
            let value = f32::from_le_bytes(bytes.try_into().unwrap());
            if !value.is_finite() || value < 0.0 {
                Err(format!(
                    "Invalid TaiChi packet value {value} at voxel {index}"
                ))
            } else {
                Ok(value)
            }
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(TaichiPacket {
        values,
        flags: flags.to_vec(),
    })
}

impl TaichiPacket {
    pub fn summary(&self) -> TaichiPacketSummary {
        TaichiPacketSummary {
            voxel_count: self.values.len(),
            values_offset: 12,
            flags_offset: 21 + self.values.len() * 4,
            minimum: self.values.iter().copied().fold(f32::INFINITY, f32::min),
            maximum: self
                .values
                .iter()
                .copied()
                .fold(f32::NEG_INFINITY, f32::max),
            all_flags_one: self.flags.iter().all(|value| *value == 1),
            calibrated_gy: false,
        }
    }

    pub fn validate_grid(&self, grid: &TaichiPacketGrid) -> Result<(), String> {
        let count = grid
            .dimensions_xyz
            .iter()
            .try_fold(1usize, |count, size| count.checked_mul(*size))
            .ok_or("TaiChi packet grid size overflow")?;
        if count != self.values.len() {
            return Err(format!(
                "TaiChi packet grid product {count} differs from {} values",
                self.values.len()
            ));
        }
        let maximum = f64::from(self.summary().maximum);
        if !maximum.is_finite()
            || !grid.stored_maximum.is_finite()
            || grid.stored_maximum < 0.0
            || (maximum - grid.stored_maximum).abs() > 0.001
        {
            return Err(format!(
                "TaiChi source grid maximum {} differs from packet maximum {maximum}",
                grid.stored_maximum
            ));
        }
        Ok(())
    }
}

/// Resolves a complete block UID, never a filename suffix or nearest match.
/// Exactly one occurrence must have the observed grid header; other references
/// are retained but do not establish ownership. Duplicate grids fail closed.
pub fn find_packet_grid(data: &[u8], packet_uid: &str) -> Result<TaichiPacketGrid, String> {
    if packet_uid.is_empty() || packet_uid.len() > 64 {
        return Err("Invalid TaiChi packet UID search".into());
    }
    let encoded = packet_uid
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect::<Vec<_>>();
    let offsets = data
        .windows(encoded.len())
        .enumerate()
        .filter_map(|(offset, bytes)| (bytes == encoded).then_some(offset))
        .collect::<Vec<_>>();
    let mut grid_offsets = Vec::new();
    let mut other_offsets = Vec::new();
    for occurrence in offsets {
        let offset = occurrence
            .checked_sub(8)
            .ok_or("TaiChi packet UID has no framing")?;
        let mut reader = Reader { data, offset };
        if reader.uid().as_deref() != Ok(packet_uid) {
            return Err("TaiChi packet reference UID framing mismatch".into());
        }
        if data.get(reader.offset..reader.offset + 3) == Some(&[0, 0, 8]) {
            grid_offsets.push(offset);
        } else {
            other_offsets.push(offset);
        }
    }
    if grid_offsets.len() != 1 {
        return Err(format!(
            "TaiChi packet UID {packet_uid} has {} grid candidates, expected exactly one",
            grid_offsets.len()
        ));
    }
    let mut grid = parse_packet_grid_at(data, grid_offsets[0])?;
    if grid.packet_uid != packet_uid {
        return Err("TaiChi packet grid UID framing mismatch".into());
    }
    grid.non_grid_reference_offsets = other_offsets;
    Ok(grid)
}

/// Parses the observed grid immediately following its framed full block UID.
///
/// If `e` is the first byte after the UID text, `e` is zero, `e+1..e+121`
/// contains twelve framed f64s (lower bound, upper bound, reference point,
/// auxiliary point), `e+121..e+124` is `00 01 00`, and `e+124..e+142`
/// contains three framed u32 dimensions. Each subsequent axis has zero, a
/// framed u32 count, a framed raw f32 buffer. A framed f64 source maximum
/// and three framed f32 auxiliary values close this bounded fragment.
pub fn parse_packet_grid_at(data: &[u8], offset: usize) -> Result<TaichiPacketGrid, String> {
    let mut reader = Reader { data, offset };
    let packet_uid = reader.uid()?;
    reader.zero()?;
    let mut points = [[0.0; 3]; 4];
    for point in &mut points {
        for value in point {
            *value = reader.f64()?;
        }
    }
    if reader.take(3)? != [0, 1, 0] {
        return Err(format!(
            "Unsupported TaiChi packet grid marker at offset {}",
            reader.offset - 3
        ));
    }
    let dimensions_xyz = [
        reader.count(MAX_AXIS, "packet x axis")?,
        reader.count(MAX_AXIS, "packet y axis")?,
        reader.count(MAX_AXIS, "packet z axis")?,
    ];
    if dimensions_xyz.contains(&0) {
        return Err("Empty TaiChi packet grid dimension".into());
    }
    let mut axes_mm: [Vec<f32>; 3] = std::array::from_fn(|_| Vec::new());
    for (axis, values) in axes_mm.iter_mut().enumerate() {
        reader.zero()?;
        let count = reader.count(MAX_AXIS, "packet axis coordinates")?;
        if count != dimensions_xyz[axis] {
            return Err(format!("TaiChi packet axis {axis} count mismatch"));
        }
        let bytes = reader.buffer(count * 4)?;
        for chunk in bytes.chunks_exact(4) {
            let value = f32::from_le_bytes(chunk.try_into().unwrap());
            if !value.is_finite() || values.last().is_some_and(|last| *last >= value) {
                return Err(format!(
                    "Non-finite or non-increasing TaiChi packet axis {axis}"
                ));
            }
            values.push(value);
        }
        for (bound, value) in [values[0], values[count - 1]].into_iter().enumerate() {
            if (f64::from(value) - points[bound][axis]).abs() > 0.001 {
                return Err(format!("TaiChi packet axis {axis} bounds mismatch"));
            }
        }
    }
    let stored_maximum = reader.f64()?;
    if stored_maximum < 0.0 {
        return Err("Negative TaiChi packet source maximum".into());
    }
    let auxiliary_values = [reader.f32()?, reader.f32()?, reader.f32()?];
    Ok(TaichiPacketGrid {
        offset,
        end_offset: reader.offset,
        packet_uid,
        non_grid_reference_offsets: Vec::new(),
        source_bounds_mm: [points[0], points[1]],
        source_reference_point_mm: points[2],
        auxiliary_point: points[3],
        dimensions_xyz,
        axes_mm,
        stored_maximum,
        auxiliary_values,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn buffer(data: &mut Vec<u8>, bytes: &[u8]) {
        data.extend([
            0,
            if bytes.len() < 256 {
                bytes.len() as u8
            } else {
                0
            },
        ]);
        data.extend(bytes);
    }

    fn u32_value(data: &mut Vec<u8>, value: usize) {
        buffer(data, &(value as u32).to_le_bytes());
    }

    fn packet(values: &[f32]) -> Vec<u8> {
        let mut data = vec![0, 1, 1, 0];
        u32_value(&mut data, values.len());
        buffer(
            &mut data,
            &values
                .iter()
                .flat_map(|value| value.to_le_bytes())
                .collect::<Vec<_>>(),
        );
        data.push(0);
        u32_value(&mut data, values.len());
        buffer(&mut data, &vec![1; values.len()]);
        data
    }

    pub(crate) fn grid() -> Vec<u8> {
        let mut data = Vec::new();
        let uid = "1.2.3";
        u32_value(&mut data, uid.len());
        buffer(
            &mut data,
            &uid.encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>(),
        );
        data.push(0);
        for value in [
            1.0f64, 2.0, 3.0, 3.0, 4.0, 5.0, 2.0, 3.0, 4.0, 0.0, 0.0, 0.0,
        ] {
            buffer(&mut data, &value.to_le_bytes());
        }
        data.extend([0, 1, 0]);
        for _ in 0..3 {
            u32_value(&mut data, 2);
        }
        for first in [1.0f32, 2.0, 3.0] {
            data.push(0);
            u32_value(&mut data, 2);
            let values = [first, first + 2.0];
            buffer(
                &mut data,
                &values
                    .iter()
                    .flat_map(|v| v.to_le_bytes())
                    .collect::<Vec<_>>(),
            );
        }
        buffer(&mut data, &7.0f64.to_le_bytes());
        for value in [1.0f32, 0.0, 0.0] {
            buffer(&mut data, &value.to_le_bytes());
        }
        data
    }

    #[test]
    fn parses_counted_arrays_without_calibrating() {
        let data = packet(&[0.0, 12.5, 109.0716]);
        let decoded = parse_packet_bytes(&data).unwrap();
        assert_eq!(decoded.values, [0.0, 12.5, 109.0716]);
        assert_eq!(decoded.flags, [1, 1, 1]);
        assert!(!decoded.summary().calibrated_gy);
        assert_eq!(data.len(), 21 + 5 * 3);
    }

    #[test]
    fn rejects_unsupported_or_truncated_packet_without_partial_values() {
        let data = packet(&[0.0, 1.0]);
        for end in 0..data.len() {
            assert!(parse_packet_bytes(&data[..end]).is_err(), "{end}");
        }
        let mut bad = data.clone();
        bad.push(0);
        assert!(parse_packet_bytes(&bad).is_err());
        for index in [0, 3, 4, 5, 6, 10, 11, 20, 21, 22, 23, 24, 29, 30] {
            let mut bad = data.clone();
            bad[index] ^= 0xff;
            assert!(parse_packet_bytes(&bad).is_err(), "byte {index}");
        }
        for value in [f32::NAN, f32::INFINITY, -1.0] {
            assert!(parse_packet_bytes(&packet(&[value])).is_err());
        }
    }

    #[test]
    fn resolves_exact_grid_and_checks_source_shape_and_maximum() {
        let data = grid();
        let grid = find_packet_grid(&data, "1.2.3").unwrap();
        assert_eq!(grid.end_offset, data.len());
        assert_eq!(grid.dimensions_xyz, [2, 2, 2]);
        let packet =
            parse_packet_bytes(&packet(&[0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0])).unwrap();
        packet.validate_grid(&grid).unwrap();
        let mut bad = grid.clone();
        bad.dimensions_xyz[2] += 1;
        assert!(packet.validate_grid(&bad).is_err());
        bad = grid.clone();
        bad.stored_maximum += 1.0;
        assert!(packet.validate_grid(&bad).is_err());
        bad.stored_maximum = f64::NAN;
        assert!(packet.validate_grid(&bad).is_err());
        let duplicate = [data.as_slice(), data.as_slice()].concat();
        assert!(find_packet_grid(&duplicate, "1.2.3").is_err());
        assert!(find_packet_grid(&data, "1.2").is_err());
        let mut references = data.clone();
        let other_offset = references.len();
        references.extend(&data[..18]);
        references.extend([0, 0, 0, 4]);
        assert_eq!(
            find_packet_grid(&references, "1.2.3")
                .unwrap()
                .non_grid_reference_offsets,
            [other_offset]
        );
    }

    #[test]
    fn rejects_truncated_and_inconsistent_grid_axes() {
        let data = grid();
        for end in 0..data.len() {
            assert!(parse_packet_grid_at(&data[..end], 0).is_err(), "{end}");
        }
        let mut bad = data.clone();
        let grid = parse_packet_grid_at(&data, 0).unwrap();
        let first_axis = 8 + grid.packet_uid.len() * 2 + 121 + 3 + 18 + 9;
        bad[first_axis..first_axis + 4].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(parse_packet_grid_at(&bad, 0).is_err());
    }

    #[test]
    fn projects_same_plan_absolute_dose_and_reverses_y_z_not_x() {
        let (p, beams, mut delivery, geometry, models) = crate::plan::tests::projection_fixture();
        let grid = parse_packet_grid_at(&grid(), 0).unwrap();
        delivery.packet_uid = grid.packet_uid.clone();
        let packet =
            parse_packet_bytes(&packet(&[0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0])).unwrap();
        let projected = packet
            .project_plan_dose(&grid, &p, &beams, &delivery, &geometry, &models)
            .unwrap();
        assert_eq!(projected.origin_mm, [1.0, -2.0, -5.0]);
        assert_eq!(projected.orientation, [1.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
        assert_eq!(projected.spacing_xyz_mm, [2.0; 3]);
        assert_eq!(projected.frame_offsets_mm, [0.0, 2.0]);
        assert_eq!(
            projected.values_gy,
            [6.0f64, 7.0, 4.0, 5.0, 2.0, 3.0, 0.0, 1.0].map(|v| (v * 0.504) as f32)
        );
        assert_eq!(projected.fractions, 28);
        assert_eq!(projected.prescription_cgy, 5040.0);
        assert_eq!(projected.model_uid, models.models[0].uid);
    }

    #[test]
    fn projection_rejects_other_packets_nonuniform_grids_and_unverified_models() {
        let (p, beams, mut delivery, geometry, models) = crate::plan::tests::projection_fixture();
        let grid = parse_packet_grid_at(&grid(), 0).unwrap();
        let packet =
            parse_packet_bytes(&packet(&[0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0])).unwrap();
        assert!(packet
            .project_plan_dose(&grid, &p, &beams, &delivery, &geometry, &models)
            .is_err());
        delivery.packet_uid = grid.packet_uid.clone();
        let mut bad_grid = grid.clone();
        bad_grid.axes_mm[0][1] += 0.01;
        assert!(packet
            .project_plan_dose(&bad_grid, &p, &beams, &delivery, &geometry, &models)
            .is_err());
        let mut bad_geometry = geometry.clone();
        bad_geometry.images[0].matrix[0] = -1.0;
        assert!(packet
            .project_plan_dose(&grid, &p, &beams, &delivery, &bad_geometry, &models)
            .is_err());
        let mut bad_models = models.clone();
        bad_models.models.push(models.models[0].clone());
        assert!(packet
            .project_plan_dose(&grid, &p, &beams, &delivery, &geometry, &bad_models)
            .is_err());
        let mut bad = packet.clone();
        bad.flags[2] = 0;
        assert!(bad
            .project_plan_dose(&grid, &p, &beams, &delivery, &geometry, &models)
            .is_err());
        let mut bad_beams = beams.clone();
        bad_beams.beams[0].image_results[0].image_uid = "1.2.999".into();
        assert!(packet
            .project_plan_dose(&grid, &p, &bad_beams, &delivery, &geometry, &models)
            .is_err());
    }

    #[test]
    fn projected_value_validation_rejects_zero_overflow_and_bad_arrays() {
        let packet = parse_packet_bytes(&packet(&[0.0, 1.0])).unwrap();
        for (dimensions, dose) in [
            ([0, 1, 2], 100.0),
            ([usize::MAX, 2, 2], 100.0),
            ([1, 1, 2], 0.0),
            ([1, 1, 2], f64::NAN),
            ([1, 1, 2], f64::MAX),
        ] {
            assert!(project_values(&packet, dimensions, dose).is_err());
        }
        let mut bad = packet.clone();
        bad.values[0] = f32::NAN;
        assert!(project_values(&bad, [1, 1, 2], 100.0).is_err());
        bad.values[0] = -1.0;
        assert!(project_values(&bad, [1, 1, 2], 100.0).is_err());
        bad = packet;
        bad.flags.pop();
        assert!(project_values(&bad, [1, 1, 2], 100.0).is_err());
    }
}
