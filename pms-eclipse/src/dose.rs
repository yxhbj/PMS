//! Eclipse compressed dose decoding.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use md5::{Digest as Md5Digest, Md5};
use serde::Serialize;
use sha2::Sha256;

const HEADER_SIZE: usize = 512;
const MAX_DOSE_VOXELS: usize = 100_000_000;
const MAGIC_V11: &str = "VARIAN_VA_INTERNAL_DOSE_COMP_1.1";
const MD5_OFFSET: usize = 240;
const SERIAL_OFFSET: usize = 256;
const SIZE_X_OFFSET: usize = 272;
const SIZE_Y_OFFSET: usize = 276;
const SIZE_Z_OFFSET: usize = 280;

#[derive(Clone, Debug)]
pub struct EclipseDosePixels {
    pub size_x: usize,
    pub size_y: usize,
    pub size_z: usize,
    pub pixels: Vec<u32>,
}

#[derive(Serialize)]
pub struct DoseProbeJson {
    path: String,
    dose_matrix_ser: i64,
    size_x: usize,
    size_y: usize,
    size_z: usize,
    pixel_count: usize,
    pixel_min: u32,
    pixel_max: u32,
    pixel_sha256: String,
}

pub fn decode_dose_file(
    path: &Path,
    dose_matrix_ser: i64,
    size_x: usize,
    size_y: usize,
    size_z: usize,
) -> Result<EclipseDosePixels, String> {
    let pixel_count = checked_dose_pixel_count(size_x, size_y, size_z)?;
    let maximum_file_size = HEADER_SIZE
        .checked_add(
            pixel_count
                .checked_mul(5)
                .ok_or_else(|| "dose encoded-size bound overflows usize".to_string())?,
        )
        .ok_or_else(|| "dose file-size bound overflows usize".to_string())?;
    let file = File::open(path).map_err(|error| {
        format!(
            "Failed to open Eclipse dose file {}: {}",
            path.display(),
            error
        )
    })?;
    let file_size = file
        .metadata()
        .map_err(|error| {
            format!(
                "Failed to inspect Eclipse dose file {}: {}",
                path.display(),
                error
            )
        })?
        .len();
    if file_size > maximum_file_size as u64 {
        return Err(format!(
            "Eclipse dose file {} has {} bytes; safety bound is {}",
            path.display(),
            file_size,
            maximum_file_size
        ));
    }
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(file_size as usize)
        .map_err(|error| format!("Failed to reserve dose file buffer: {}", error))?;
    file.take(maximum_file_size as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| {
            format!(
                "Failed to read Eclipse dose file {}: {}",
                path.display(),
                error
            )
        })?;
    if bytes.len() > maximum_file_size {
        return Err(format!(
            "Eclipse dose file {} grew beyond safety bound {}",
            path.display(),
            maximum_file_size
        ));
    }
    decode_dose_bytes(&bytes, dose_matrix_ser, size_x, size_y, size_z)
        .map_err(|error| format!("Invalid Eclipse dose file {}: {}", path.display(), error))
}

pub fn decode_dose_bytes(
    bytes: &[u8],
    dose_matrix_ser: i64,
    size_x: usize,
    size_y: usize,
    size_z: usize,
) -> Result<EclipseDosePixels, String> {
    if bytes.len() < HEADER_SIZE {
        return Err(format!(
            "file has {} bytes; expected at least {}",
            bytes.len(),
            HEADER_SIZE
        ));
    }
    let magic = parse_fixed_ascii(&bytes[..64])?;
    if magic != MAGIC_V11 {
        return Err(format!("unsupported dose file format {:?}", magic));
    }
    let declared_length = usize::try_from(read_u32_le(bytes, 64)?)
        .map_err(|_| "declared file length does not fit usize".to_string())?;
    if declared_length != bytes.len() {
        return Err(format!(
            "declared file length {} does not match {} bytes",
            declared_length,
            bytes.len()
        ));
    }
    let header_serial = read_u64_le(bytes, SERIAL_OFFSET)?;
    if header_serial != dose_matrix_ser as u64 {
        return Err(format!(
            "file DoseMatrixSer {} does not match SQL DoseMatrixSer {}",
            header_serial, dose_matrix_ser
        ));
    }
    let header_dimensions = [
        usize::try_from(read_u32_le(bytes, SIZE_X_OFFSET)?)
            .map_err(|_| "header SizeX does not fit usize".to_string())?,
        usize::try_from(read_u32_le(bytes, SIZE_Y_OFFSET)?)
            .map_err(|_| "header SizeY does not fit usize".to_string())?,
        usize::try_from(read_u32_le(bytes, SIZE_Z_OFFSET)?)
            .map_err(|_| "header SizeZ does not fit usize".to_string())?,
    ];
    if header_dimensions != [size_x, size_y, size_z] {
        return Err(format!(
            "file dimensions {:?} do not match SQL [{}, {}, {}]",
            header_dimensions, size_x, size_y, size_z
        ));
    }
    let pixel_count = checked_dose_pixel_count(size_x, size_y, size_z)?;
    let residuals = decode_stream(&bytes[HEADER_SIZE..], pixel_count)?;
    let pixels = integrate_residuals(residuals, size_x)?;
    let mut pixel_bytes = Vec::with_capacity(pixel_count * 4);
    for pixel in &pixels {
        pixel_bytes.extend_from_slice(&pixel.to_le_bytes());
    }
    let actual_md5 = Md5::digest(&pixel_bytes);
    let expected_md5 = bytes
        .get(MD5_OFFSET..MD5_OFFSET + 16)
        .ok_or_else(|| "dose header MD5 is truncated".to_string())?;
    if actual_md5.as_slice() != expected_md5 {
        return Err(format!(
            "dose voxel MD5 {} does not match header {}",
            hex(&actual_md5),
            hex(expected_md5)
        ));
    }
    Ok(EclipseDosePixels {
        size_x,
        size_y,
        size_z,
        pixels,
    })
}

fn checked_dose_pixel_count(size_x: usize, size_y: usize, size_z: usize) -> Result<usize, String> {
    size_x
        .checked_mul(size_y)
        .and_then(|value| value.checked_mul(size_z))
        .filter(|value| *value > 0 && *value <= MAX_DOSE_VOXELS)
        .ok_or_else(|| {
            format!(
                "dose pixel count is zero, overflows, or exceeds {}",
                MAX_DOSE_VOXELS
            )
        })
}

/// Decodes and summarizes a dose file without any CLI-specific output.
pub fn probe_dose(
    path: &Path,
    serial: i64,
    size_x: usize,
    size_y: usize,
    size_z: usize,
) -> Result<DoseProbeJson, String> {
    let decoded = decode_dose_file(path, serial, size_x, size_y, size_z)?;
    let mut hasher = Sha256::new();
    for pixel in &decoded.pixels {
        hasher.update(pixel.to_le_bytes());
    }
    Ok(DoseProbeJson {
        path: path.display().to_string(),
        dose_matrix_ser: serial,
        size_x: decoded.size_x,
        size_y: decoded.size_y,
        size_z: decoded.size_z,
        pixel_count: decoded.pixels.len(),
        pixel_min: decoded.pixels.iter().copied().min().unwrap_or_default(),
        pixel_max: decoded.pixels.iter().copied().max().unwrap_or_default(),
        pixel_sha256: format!("{:x}", hasher.finalize()),
    })
}

fn decode_stream(encoded: &[u8], expected_values: usize) -> Result<Vec<i32>, String> {
    let mut reader = ByteReader::new(encoded);
    let mut output = Vec::with_capacity(expected_values);
    let mut wide_state = false;
    while !reader.is_eof() {
        let first = reader.read()?;
        if wide_state {
            match first {
                0..=126 => {
                    let second = reader.read()?;
                    if first == 0 {
                        wide_state = false;
                    }
                    push_value(
                        &mut output,
                        expected_values,
                        i32::from((u16::from(first) << 8) | u16::from(second)),
                    )?;
                }
                127 => {
                    let value = (u32::from(reader.read()?) << 16)
                        | (u32::from(reader.read()?) << 8)
                        | u32::from(reader.read()?);
                    push_value(&mut output, expected_values, sign_extend(value, 24))?;
                }
                128 => {
                    let value = (u32::from(reader.read()?) << 24)
                        | (u32::from(reader.read()?) << 16)
                        | (u32::from(reader.read()?) << 8)
                        | u32::from(reader.read()?);
                    push_value(&mut output, expected_values, value as i32)?;
                }
                129..=255 => {
                    let second = reader.read()?;
                    if first == 255 {
                        wide_state = false;
                    }
                    let value = i32::from((u16::from(first) << 8) | u16::from(second)) - 65_536;
                    push_value(&mut output, expected_values, value)?;
                }
            }
        } else {
            match first {
                0..=117 => push_value(&mut output, expected_values, i32::from(first))?,
                118 => {
                    let value = (u32::from(reader.read()?) << 24)
                        | (u32::from(reader.read()?) << 16)
                        | (u32::from(reader.read()?) << 8)
                        | u32::from(reader.read()?);
                    push_value(&mut output, expected_values, value as i32)?;
                    wide_state = true;
                }
                119 => {
                    let value = (u16::from(reader.read()?) << 8) | u16::from(reader.read()?);
                    push_value(&mut output, expected_values, i32::from(value as i16))?;
                    wide_state = true;
                }
                120 => {
                    if output.len().saturating_add(8) > expected_values {
                        return Err("dose zero run exceeds expected pixel count".to_string());
                    }
                    output.resize(output.len() + 8, 0);
                }
                121..=136 => {
                    let value = (u32::from(first & 0x0f) << 8) | u32::from(reader.read()?);
                    push_value(&mut output, expected_values, sign_extend(value, 12))?;
                }
                137..=255 => {
                    push_value(&mut output, expected_values, i32::from(first) - 256)?;
                }
            }
        }
    }
    if output.len() != expected_values {
        return Err(format!(
            "decoded {} residuals; expected {}",
            output.len(),
            expected_values
        ));
    }
    Ok(output)
}

fn integrate_residuals(mut values: Vec<i32>, size_x: usize) -> Result<Vec<u32>, String> {
    if values.is_empty() || size_x == 0 {
        return Err("dose residual grid is empty".to_string());
    }
    let initial_count = values.len().min(
        size_x
            .checked_add(2)
            .ok_or_else(|| "dose predictor stride overflows usize".to_string())?,
    );
    let mut previous = 0i32;
    for value in values.iter_mut().take(initial_count) {
        previous = previous.wrapping_add(*value);
        *value = previous;
    }
    let mut row_index = 2usize;
    for index in initial_count..values.len() {
        let row_delta = values[row_index].wrapping_sub(values[row_index - 1]);
        previous = previous.wrapping_add(values[index]).wrapping_add(row_delta);
        values[index] = previous;
        row_index += 1;
    }
    Ok(values.into_iter().map(|value| value as u32).collect())
}

fn push_value(output: &mut Vec<i32>, expected: usize, value: i32) -> Result<(), String> {
    if output.len() >= expected {
        return Err(format!(
            "compressed dose stream produces more than {} residuals",
            expected
        ));
    }
    output.push(value);
    Ok(())
}

fn sign_extend(value: u32, bits: u32) -> i32 {
    let shift = 32 - bits;
    ((value << shift) as i32) >> shift
}

struct ByteReader<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> ByteReader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, offset: 0 }
    }

    fn is_eof(&self) -> bool {
        self.offset == self.bytes.len()
    }

    fn read(&mut self) -> Result<u8, String> {
        let value = self
            .bytes
            .get(self.offset)
            .copied()
            .ok_or_else(|| "unexpected end of compressed dose stream".to_string())?;
        self.offset += 1;
        Ok(value)
    }
}

fn parse_fixed_ascii(bytes: &[u8]) -> Result<String, String> {
    let end = bytes
        .iter()
        .position(|value| *value == 0)
        .unwrap_or(bytes.len());
    let value = std::str::from_utf8(&bytes[..end])
        .map_err(|error| format!("dose magic is not UTF-8: {}", error))?;
    if !value.is_ascii() {
        return Err("dose magic is not ASCII".to_string());
    }
    Ok(value.to_string())
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Result<u32, String> {
    Ok(u32::from_le_bytes(read_array(bytes, offset)?))
}

fn read_u64_le(bytes: &[u8], offset: usize) -> Result<u64, String> {
    Ok(u64::from_le_bytes(read_array(bytes, offset)?))
}

fn read_array<const N: usize>(bytes: &[u8], offset: usize) -> Result<[u8; N], String> {
    bytes
        .get(offset..offset + N)
        .ok_or_else(|| format!("dose header is truncated at byte {}", offset))?
        .try_into()
        .map_err(|_| format!("dose header is truncated at byte {}", offset))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{:02x}", byte)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_stream_state_transitions_and_zero_run() {
        let encoded = [
            5, 119, 0x08, 0x8d, 0xff, 0xc0, 120, 0x85, 0x09, 0x76, 0x00, 0x00, 0x00, 0x2a,
        ];
        let values = decode_stream(&encoded, 13).unwrap();
        assert_eq!(values, vec![5, 2189, -64, 0, 0, 0, 0, 0, 0, 0, 0, 1289, 42]);
    }

    #[test]
    fn rejects_dose_dimensions_above_voxel_safety_limit() {
        assert!(checked_dose_pixel_count(10_001, 10_000, 1)
            .unwrap_err()
            .contains("exceeds"));
    }
}
