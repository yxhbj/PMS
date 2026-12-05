//! Eclipse structure payload parsing.
//!
//! Self-contained parser for the Eclipse CONTOUR and SEGMENT structure files.
//! It has no CLI or logging dependencies; the CLI adapter only supplies a
//! stdio probe command.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use serde::Serialize;
use sha2::{Digest, Sha256};

const SUPPORTED_FORMATS: [&str; 3] = ["5.0.05", "7.5.00", "13.0.1"];
const MAX_STRUCTURE_FILE_BYTES: usize = 536_870_912;
const MAX_CURVES: usize = 1_000_000;
const MAX_POINTS_PER_CURVE: usize = 2_000_000;
const MAX_TOTAL_CONTOUR_POINTS: usize = 5_000_000;
// Eclipse 16.1 structures can use 640x640x251 grids (102,656,000 voxels),
// slightly above the historical 100 M bound. 128 MiB of u8 voxels is still a
// bounded, fail-closed allocation for one ROI at a time.
const MAX_SEGMENT_VOXELS: usize = 134_217_728;

#[derive(Clone, Debug)]
pub struct EclipseContourFile {
    pub file_format: String,
    pub structure_ser: i64,
    pub curves: Vec<EclipseCurve>,
}

#[derive(Clone, Debug)]
pub struct EclipseCurve {
    pub editing_transform: Option<[[f64; 3]; 4]>,
    pub closed: bool,
    pub closed_planar_xor: bool,
    pub points: Vec<[f64; 3]>,
}

#[derive(Clone, Debug)]
pub enum EclipseStructurePayload {
    Contours(EclipseContourFile),
    Segment(EclipseSegmentVolume),
}

#[derive(Clone, Debug)]
pub struct EclipseSegmentVolume {
    pub dimensions: [usize; 3],
    pub resolution_mm: [f64; 3],
    pub crossing_value: u8,
    pub voxels: Vec<u8>,
}

#[derive(Serialize)]
pub struct StructureProbeJson {
    first_curve_transform: Option<[[f64; 3]; 4]>,
    first_curve_point: Option<[f64; 3]>,
    path: String,
    file_format: String,
    structure_ser: i64,
    payload: String,
    curve_count: usize,
    point_count: usize,
    closed_curve_count: usize,
    bounds_min: Option<[f64; 3]>,
    bounds_max: Option<[f64; 3]>,
    dimensions: Option<[usize; 3]>,
    resolution_mm: Option<[f64; 3]>,
    crossing_value: Option<u8>,
    voxel_min: Option<u8>,
    voxel_max: Option<u8>,
    voxel_sha256: Option<String>,
}

pub fn read_structure_file(
    path: &Path,
    expected_structure_ser: Option<i64>,
) -> Result<EclipseStructurePayload, String> {
    let file = File::open(path).map_err(|error| {
        format!(
            "Failed to open Eclipse structure file {}: {}",
            path.display(),
            error
        )
    })?;
    let file_size = usize::try_from(
        file.metadata()
            .map_err(|error| {
                format!(
                    "Failed to inspect Eclipse structure file {}: {}",
                    path.display(),
                    error
                )
            })?
            .len(),
    )
    .map_err(|_| "Eclipse structure file size does not fit usize".to_string())?;
    if file_size > MAX_STRUCTURE_FILE_BYTES {
        return Err(format!(
            "Eclipse structure file {} has {} bytes; safety limit is {}",
            path.display(),
            file_size,
            MAX_STRUCTURE_FILE_BYTES
        ));
    }
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(file_size)
        .map_err(|error| format!("Failed to reserve structure file buffer: {}", error))?;
    file.take(MAX_STRUCTURE_FILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| {
            format!(
                "Failed to read Eclipse structure file {}: {}",
                path.display(),
                error
            )
        })?;
    if bytes.len() > MAX_STRUCTURE_FILE_BYTES {
        return Err(format!(
            "Eclipse structure file {} grew beyond safety limit {}",
            path.display(),
            MAX_STRUCTURE_FILE_BYTES
        ));
    }
    parse_structure_bytes(&bytes, expected_structure_ser).map_err(|error| {
        format!(
            "Invalid Eclipse structure file {}: {}",
            path.display(),
            error
        )
    })
}

pub fn parse_structure_bytes(
    bytes: &[u8],
    expected_structure_ser: Option<i64>,
) -> Result<EclipseStructurePayload, String> {
    let mut reader = BinaryReader::new(bytes);
    let file_format = reader.read_nul_ascii("file format")?;
    if !SUPPORTED_FORMATS.contains(&file_format.as_str()) {
        return Err(format!(
            "unsupported structure file format {:?}",
            file_format
        ));
    }
    let structure_ser = i64::from(reader.read_u32_le("StructureSer")?);
    if let Some(expected) = expected_structure_ser {
        if structure_ser != expected {
            return Err(format!(
                "file StructureSer {} does not match SQL StructureSer {}",
                structure_ser, expected
            ));
        }
    }
    let declared_curve_count = usize::try_from(reader.read_u32_le("curve count")?)
        .map_err(|_| "curve count does not fit usize".to_string())?;
    let declared_label_count = usize::try_from(reader.read_u32_le("label count")?)
        .map_err(|_| "label count does not fit usize".to_string())?;
    if declared_curve_count > MAX_CURVES {
        return Err(format!(
            "declared curve count {} exceeds safety limit {}",
            declared_curve_count, MAX_CURVES
        ));
    }
    if declared_label_count != 0 {
        return Err(format!(
            "LABEL payloads are not supported (declared count {})",
            declared_label_count
        ));
    }

    let mut curves = Vec::new();
    curves
        .try_reserve_exact(declared_curve_count)
        .map_err(|error| format!("Failed to reserve structure curve list: {}", error))?;
    let mut total_contour_points = 0usize;
    let mut segment = None;
    while !reader.is_eof() {
        let tag = reader.read_nul_ascii("payload tag")?;
        match tag.as_str() {
            "CONTOUR" => curves.push(read_curve(&mut reader, &mut total_contour_points)?),
            "SEGMENT" => {
                if segment.is_some() {
                    return Err("file contains more than one SEGMENT payload".to_string());
                }
                segment = Some(read_segment(&mut reader)?);
            }
            "TRIANGLEMESH" => skip_triangle_mesh(&mut reader)?,
            "MD5" => {
                if file_format != "13.0.1" {
                    return Err("MD5 tag is only valid for structure format 13.0.1".to_string());
                }
                reader.skip(16, "MD5 hash")?;
            }
            other => return Err(format!("unknown structure payload tag {:?}", other)),
        }
    }

    if curves.len() != declared_curve_count {
        return Err(format!(
            "decoded {} curves, header declares {}",
            curves.len(),
            declared_curve_count
        ));
    }
    if let Some(segment) = segment {
        if !curves.is_empty() {
            return Err("mixed CONTOUR and SEGMENT payload is not supported".to_string());
        }
        return Ok(EclipseStructurePayload::Segment(segment));
    }
    Ok(EclipseStructurePayload::Contours(EclipseContourFile {
        file_format,
        structure_ser,
        curves,
    }))
}

/// Parses and summarizes a structure file without any CLI-specific output.
pub fn probe_structure(path: &Path, expected: Option<i64>) -> Result<StructureProbeJson, String> {
    let payload = read_structure_file(path, expected)?;
    Ok(match payload {
        EclipseStructurePayload::Segment(volume) => {
            let mut hasher = Sha256::new();
            hasher.update(&volume.voxels);
            StructureProbeJson {
                first_curve_transform: None,
                first_curve_point: None,
                path: path.display().to_string(),
                file_format: String::new(),
                structure_ser: expected.unwrap_or_default(),
                payload: "SEGMENT".to_string(),
                curve_count: 0,
                point_count: 0,
                closed_curve_count: 0,
                bounds_min: None,
                bounds_max: None,
                dimensions: Some(volume.dimensions),
                resolution_mm: Some(volume.resolution_mm),
                crossing_value: Some(volume.crossing_value),
                voxel_min: volume.voxels.iter().copied().min(),
                voxel_max: volume.voxels.iter().copied().max(),
                voxel_sha256: Some(format!("{:x}", hasher.finalize())),
            }
        }
        EclipseStructurePayload::Contours(file) => {
            let mut bounds_min = [f64::INFINITY; 3];
            let mut bounds_max = [f64::NEG_INFINITY; 3];
            let mut point_count = 0usize;
            for point in file.curves.iter().flat_map(|curve| &curve.points) {
                point_count += 1;
                for axis in 0..3 {
                    bounds_min[axis] = bounds_min[axis].min(point[axis]);
                    bounds_max[axis] = bounds_max[axis].max(point[axis]);
                }
            }
            StructureProbeJson {
                first_curve_transform: file
                    .curves
                    .first()
                    .and_then(|curve| curve.editing_transform),
                first_curve_point: file
                    .curves
                    .first()
                    .and_then(|curve| curve.points.first().copied()),
                path: path.display().to_string(),
                file_format: file.file_format,
                structure_ser: file.structure_ser,
                payload: "CONTOUR".to_string(),
                curve_count: file.curves.len(),
                point_count,
                closed_curve_count: file.curves.iter().filter(|curve| curve.closed).count(),
                bounds_min: (point_count > 0).then_some(bounds_min),
                bounds_max: (point_count > 0).then_some(bounds_max),
                dimensions: None,
                resolution_mm: None,
                crossing_value: None,
                voxel_min: None,
                voxel_max: None,
                voxel_sha256: None,
            }
        }
    })
}

fn read_segment(reader: &mut BinaryReader<'_>) -> Result<EclipseSegmentVolume, String> {
    let record_length = usize::try_from(reader.read_u32_be("SEGMENT record length")?)
        .map_err(|_| "SEGMENT record length does not fit usize".to_string())?;
    let record_end = reader
        .offset
        .checked_add(record_length)
        .ok_or_else(|| "SEGMENT record end overflows usize".to_string())?;
    if record_end > reader.bytes.len() {
        return Err("SEGMENT record exceeds file length".to_string());
    }
    let geometry_length = usize::try_from(reader.read_u32_be("SEGMENT geometry length")?)
        .map_err(|_| "SEGMENT geometry length does not fit usize".to_string())?;
    if geometry_length == 0 || geometry_length > 1024 {
        return Err(format!(
            "SEGMENT geometry length {} is outside 1..=1024",
            geometry_length
        ));
    }
    let geometry_bytes = reader.read_bytes(geometry_length, "SEGMENT geometry")?;
    let geometry_end = geometry_bytes
        .iter()
        .position(|value| *value == 0)
        .unwrap_or(geometry_bytes.len());
    let geometry = std::str::from_utf8(&geometry_bytes[..geometry_end])
        .map_err(|error| format!("SEGMENT geometry is not UTF-8: {}", error))?;
    let fields = geometry.split_whitespace().collect::<Vec<_>>();
    if fields.len() != 6 {
        return Err(format!(
            "SEGMENT geometry has {} fields; expected 6",
            fields.len()
        ));
    }
    let dimensions = [
        parse_positive_usize(fields[0], "SEGMENT SizeX")?,
        parse_positive_usize(fields[1], "SEGMENT SizeY")?,
        parse_positive_usize(fields[2], "SEGMENT SizeZ")?,
    ];
    let resolution_mm = [
        parse_finite_positive_f64(fields[3], "SEGMENT ResX")?,
        parse_finite_positive_f64(fields[4], "SEGMENT ResY")?,
        parse_finite_positive_f64(fields[5], "SEGMENT ResZ")?,
    ];
    let voxel_count = dimensions
        .into_iter()
        .try_fold(1usize, |total, value| total.checked_mul(value))
        .filter(|value| *value <= MAX_SEGMENT_VOXELS)
        .ok_or_else(|| {
            format!(
                "SEGMENT voxel count is zero, overflows, or exceeds {}",
                MAX_SEGMENT_VOXELS
            )
        })?;
    let encoded_length = record_end
        .checked_sub(reader.offset)
        .ok_or_else(|| "SEGMENT encoded length underflows".to_string())?;
    let encoded = reader.read_bytes(encoded_length, "SEGMENT RLE")?;
    let voxels = decode_segment_rle(&encoded, voxel_count)?;
    Ok(EclipseSegmentVolume {
        dimensions,
        resolution_mm,
        crossing_value: 128,
        voxels,
    })
}

fn decode_segment_rle(encoded: &[u8], expected_voxels: usize) -> Result<Vec<u8>, String> {
    let mut output = Vec::new();
    output
        .try_reserve_exact(expected_voxels)
        .map_err(|error| format!("Failed to reserve SEGMENT voxel buffer: {}", error))?;
    let mut offset = 0usize;
    let mut previous = None::<u8>;
    while offset < encoded.len() {
        let mut token = encoded[offset];
        offset += 1;
        if token == 0xa1 {
            let count = usize::try_from(read_be_u32(encoded, offset, "SEGMENT RLE run")?)
                .map_err(|_| "SEGMENT RLE run count does not fit usize".to_string())?;
            offset += 4;
            let value =
                previous.ok_or_else(|| "SEGMENT RLE run has no preceding literal".to_string())?;
            if output.len().saturating_add(count) > expected_voxels {
                return Err(format!(
                    "SEGMENT RLE run exceeds expected voxel count {}",
                    expected_voxels
                ));
            }
            output.resize(output.len() + count, value);
            continue;
        }
        if token == 0xa0 {
            token = *encoded
                .get(offset)
                .ok_or_else(|| "SEGMENT escaped literal is truncated".to_string())?;
            offset += 1;
        }
        if output.len() >= expected_voxels {
            return Err(format!(
                "SEGMENT stream produces more than {} voxels",
                expected_voxels
            ));
        }
        output.push(token);
        previous = Some(token);
    }
    if output.len() != expected_voxels {
        return Err(format!(
            "SEGMENT stream decoded {} voxels; expected {}",
            output.len(),
            expected_voxels
        ));
    }
    Ok(output)
}

fn read_be_u32(bytes: &[u8], offset: usize, label: &str) -> Result<u32, String> {
    Ok(u32::from_be_bytes(
        bytes
            .get(offset..offset + 4)
            .ok_or_else(|| format!("{} is truncated at byte {}", label, offset))?
            .try_into()
            .map_err(|_| format!("{} is truncated at byte {}", label, offset))?,
    ))
}

fn parse_positive_usize(raw: &str, label: &str) -> Result<usize, String> {
    let value = raw
        .parse::<usize>()
        .map_err(|error| format!("Invalid {}: {}", label, error))?;
    if value == 0 {
        return Err(format!("{} must be positive", label));
    }
    Ok(value)
}

fn parse_finite_positive_f64(raw: &str, label: &str) -> Result<f64, String> {
    let value = raw
        .parse::<f64>()
        .map_err(|error| format!("Invalid {}: {}", label, error))?;
    if !value.is_finite() || value <= 0.0 {
        return Err(format!("{} must be finite and positive", label));
    }
    Ok(value)
}

fn read_curve(
    reader: &mut BinaryReader<'_>,
    total_contour_points: &mut usize,
) -> Result<EclipseCurve, String> {
    let _curve_ser = reader.read_u32_le("ContourSer")?;
    let _opaque_parent_id = reader.read_u32_le("contour parent id")?;
    reader.skip_nul_string("contour id")?;
    reader.skip_nul_string("contour comment")?;
    let point_count = reader.read_i32_le("point count")?;
    let point_count = usize::try_from(point_count)
        .ok()
        .filter(|value| *value <= MAX_POINTS_PER_CURVE)
        .ok_or_else(|| format!("invalid contour point count {}", point_count))?;
    let closed = match reader.read_i32_le("closed flag")? {
        0 => false,
        1 => true,
        value => return Err(format!("invalid contour closed flag {}", value)),
    };
    let transform = read_transform(reader)?;
    reader.skip_nul_string("contour metadata")?;
    reader.skip_nul_string("contour user")?;
    reader.skip_nul_string("contour application")?;
    reader.skip(16, "contour timestamp")?;

    *total_contour_points = total_contour_points
        .checked_add(point_count)
        .filter(|value| *value <= MAX_TOTAL_CONTOUR_POINTS)
        .ok_or_else(|| {
            format!(
                "total contour point count exceeds safety limit {}",
                MAX_TOTAL_CONTOUR_POINTS
            )
        })?;
    let point_bytes = point_count
        .checked_mul(24)
        .ok_or_else(|| "contour point byte count overflows usize".to_string())?;
    if point_bytes > reader.remaining() {
        return Err(format!(
            "contour declares {} points ({} bytes), but only {} bytes remain",
            point_count,
            point_bytes,
            reader.remaining()
        ));
    }

    let mut points = Vec::new();
    points
        .try_reserve_exact(point_count)
        .map_err(|error| format!("Failed to reserve contour point buffer: {}", error))?;
    for _ in 0..point_count {
        let point = reader.read_vec3("contour point")?;
        if point.iter().any(|value| !value.is_finite()) {
            return Err("contour point is not finite".to_string());
        }
        points.push(point);
    }
    Ok(EclipseCurve {
        editing_transform: Some(transform),
        closed,
        closed_planar_xor: false,
        points,
    })
}

fn read_transform(reader: &mut BinaryReader<'_>) -> Result<[[f64; 3]; 4], String> {
    Ok([
        reader.read_vec3("transform X axis")?,
        reader.read_vec3("transform Y axis")?,
        reader.read_vec3("transform Z axis")?,
        reader.read_vec3("transform translation")?,
    ])
}

fn skip_triangle_mesh(reader: &mut BinaryReader<'_>) -> Result<(), String> {
    let _transform = read_transform(reader)?;
    let vertices = usize::try_from(reader.read_u32_le("triangle vertex count")?)
        .map_err(|_| "triangle vertex count does not fit usize".to_string())?;
    reader.skip(
        vertices
            .checked_mul(12)
            .ok_or_else(|| "triangle vertex payload overflows usize".to_string())?,
        "triangle vertices",
    )?;
    let normals = usize::try_from(reader.read_u32_le("triangle normal count")?)
        .map_err(|_| "triangle normal count does not fit usize".to_string())?;
    reader.skip(
        normals
            .checked_mul(12)
            .ok_or_else(|| "triangle normal payload overflows usize".to_string())?,
        "triangle normals",
    )?;
    let indices = usize::try_from(reader.read_u32_le("triangle index count")?)
        .map_err(|_| "triangle index count does not fit usize".to_string())?;
    reader.skip(
        indices
            .checked_mul(4)
            .ok_or_else(|| "triangle index payload overflows usize".to_string())?,
        "triangle indices",
    )
}

struct BinaryReader<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> BinaryReader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, offset: 0 }
    }

    fn is_eof(&self) -> bool {
        self.offset == self.bytes.len()
    }

    fn read_nul_ascii(&mut self, label: &str) -> Result<String, String> {
        let start = self.offset;
        let relative_end = self.bytes[start..]
            .iter()
            .position(|value| *value == 0)
            .ok_or_else(|| format!("{} is not NUL terminated", label))?;
        let end = start + relative_end;
        self.offset = end + 1;
        let value = std::str::from_utf8(&self.bytes[start..end])
            .map_err(|error| format!("{} is not ASCII/UTF-8: {}", label, error))?;
        if !value.is_ascii() {
            return Err(format!("{} is not ASCII", label));
        }
        Ok(value.to_string())
    }

    fn skip_nul_string(&mut self, label: &str) -> Result<(), String> {
        let relative_end = self.bytes[self.offset..]
            .iter()
            .position(|value| *value == 0)
            .ok_or_else(|| format!("{} is not NUL terminated", label))?;
        self.offset += relative_end + 1;
        Ok(())
    }

    fn read_u32_le(&mut self, label: &str) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.read_array(label)?))
    }

    fn read_u32_be(&mut self, label: &str) -> Result<u32, String> {
        Ok(u32::from_be_bytes(self.read_array(label)?))
    }

    fn read_i32_le(&mut self, label: &str) -> Result<i32, String> {
        Ok(i32::from_le_bytes(self.read_array(label)?))
    }

    fn read_f64_le(&mut self, label: &str) -> Result<f64, String> {
        let value = f64::from_le_bytes(self.read_array(label)?);
        if !value.is_finite() {
            return Err(format!("{} is not finite", label));
        }
        Ok(value)
    }

    fn read_vec3(&mut self, label: &str) -> Result<[f64; 3], String> {
        Ok([
            self.read_f64_le(label)?,
            self.read_f64_le(label)?,
            self.read_f64_le(label)?,
        ])
    }

    fn read_array<const N: usize>(&mut self, label: &str) -> Result<[u8; N], String> {
        let end = self
            .offset
            .checked_add(N)
            .ok_or_else(|| format!("{} offset overflows usize", label))?;
        let value = self
            .bytes
            .get(self.offset..end)
            .ok_or_else(|| format!("{} is truncated at byte {}", label, self.offset))?
            .try_into()
            .map_err(|_| format!("{} is truncated at byte {}", label, self.offset))?;
        self.offset = end;
        Ok(value)
    }

    fn skip(&mut self, count: usize, label: &str) -> Result<(), String> {
        let end = self
            .offset
            .checked_add(count)
            .ok_or_else(|| format!("{} length overflows usize", label))?;
        if end > self.bytes.len() {
            return Err(format!("{} is truncated at byte {}", label, self.offset));
        }
        self.offset = end;
        Ok(())
    }

    fn read_bytes(&mut self, count: usize, label: &str) -> Result<Vec<u8>, String> {
        let end = self
            .offset
            .checked_add(count)
            .ok_or_else(|| format!("{} length overflows usize", label))?;
        let value = self
            .bytes
            .get(self.offset..end)
            .ok_or_else(|| format!("{} is truncated at byte {}", label, self.offset))?
            .to_vec();
        self.offset = end;
        Ok(value)
    }

    fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.offset)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_contour_points_without_applying_private_transform() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"7.5.00\0");
        bytes.extend_from_slice(&42u32.to_le_bytes());
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(b"CONTOUR\0");
        bytes.extend_from_slice(&99u32.to_le_bytes());
        bytes.extend_from_slice(&42u32.to_le_bytes());
        bytes.extend_from_slice(b"\0\0");
        bytes.extend_from_slice(&1i32.to_le_bytes());
        bytes.extend_from_slice(&0i32.to_le_bytes());
        for value in [
            1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 10.0, 20.0, 30.0,
        ] {
            bytes.extend_from_slice(&f64::to_le_bytes(value));
        }
        bytes.extend_from_slice(b"\0user\0app\0");
        bytes.extend_from_slice(&[0u8; 16]);
        for value in [1.0, 2.0, 3.0] {
            bytes.extend_from_slice(&f64::to_le_bytes(value));
        }

        let EclipseStructurePayload::Contours(file) =
            parse_structure_bytes(&bytes, Some(42)).unwrap()
        else {
            panic!("expected contours");
        };
        assert_eq!(file.curves.len(), 1);
        assert_eq!(file.curves[0].points, vec![[1.0, 2.0, 3.0]]);
        assert_eq!(
            file.curves[0].editing_transform.unwrap()[3],
            [10.0, 20.0, 30.0]
        );
    }

    #[test]
    fn decodes_segment_rle_with_escaped_literals() {
        let encoded = [0, 0xa1, 0, 0, 0, 3, 1, 0xa0, 0xa1, 2];
        assert_eq!(
            decode_segment_rle(&encoded, 7).unwrap(),
            vec![0, 0, 0, 0, 1, 0xa1, 2]
        );
    }

    #[test]
    fn rejects_non_finite_segment_resolution() {
        assert!(parse_finite_positive_f64("NaN", "SEGMENT ResZ")
            .unwrap_err()
            .contains("finite and positive"));
        assert!(parse_finite_positive_f64("inf", "SEGMENT ResZ").is_err());
        assert!(parse_finite_positive_f64("0", "SEGMENT ResZ").is_err());
    }

    #[test]
    fn rejects_curve_point_count_larger_than_remaining_payload() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"7.5.00\0");
        bytes.extend_from_slice(&42u32.to_le_bytes());
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(b"CONTOUR\0");
        bytes.extend_from_slice(&99u32.to_le_bytes());
        bytes.extend_from_slice(&42u32.to_le_bytes());
        bytes.extend_from_slice(b"\0\0");
        bytes.extend_from_slice(&1_000_000i32.to_le_bytes());
        bytes.extend_from_slice(&1i32.to_le_bytes());
        for value in [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0] {
            bytes.extend_from_slice(&f64::to_le_bytes(value));
        }
        bytes.extend_from_slice(b"\0\0\0");
        bytes.extend_from_slice(&[0u8; 16]);
        assert!(parse_structure_bytes(&bytes, Some(42))
            .unwrap_err()
            .contains("but only 0 bytes remain"));
    }
}
