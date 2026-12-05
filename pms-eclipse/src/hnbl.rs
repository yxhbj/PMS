//! Eclipse HNBL compressed image decoding.
//!
//! Pure, self-contained decoder for the VARIAN HNBL compressed image format
//! used by Eclipse FileData slices. It intentionally has no CLI or logging
//! dependencies; the CLI adapter only supplies a stdio probe command.

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use serde::Serialize;
use sha2::{Digest, Sha256};

const FILE_HEADER_SIZE: usize = 512;
const STREAM_HEADER_SIZE: usize = 16;
const MAX_HNBL_PIXELS: usize = 67_108_864;
const STREAM_SIGNATURE: [u8; 8] = [0xf0, 0x03, 0x19, 0x9a, 0x2c, 0xff, 0x00, 0x00];
const SUPPORTED_FILE_FORMATS: [&str; 2] = [
    "VARIAN_VA_INTERNAL_HNBL_COMP_1.0",
    "VARIAN_VA_INTERNAL_HNBL_COMP_1.1",
];

#[derive(Clone, Debug)]
pub struct HnblImage {
    pub file_format: String,
    pub slice_ser: i64,
    pub width: usize,
    pub height: usize,
    pub error_bound: u16,
    pub pixels: Vec<u16>,
}

#[derive(Serialize)]
pub struct HnblProbeJson {
    path: String,
    file_format: String,
    slice_ser: i64,
    width: usize,
    height: usize,
    error_bound: u16,
    pixel_count: usize,
    pixel_min: u16,
    pixel_max: u16,
    pixel_sha256: String,
}

pub fn decode_file(path: &Path, expected_slice_ser: Option<i64>) -> Result<HnblImage, String> {
    decode_file_with_dimensions(path, expected_slice_ser, None)
}

pub fn decode_file_with_dimensions(
    path: &Path,
    expected_slice_ser: Option<i64>,
    expected_dimensions: Option<(usize, usize)>,
) -> Result<HnblImage, String> {
    let mut file = std::fs::File::open(path).map_err(|error| {
        format!(
            "Failed to open Eclipse HNBL image {}: {}",
            path.display(),
            error
        )
    })?;
    let metadata = file.metadata().map_err(|error| {
        format!(
            "Failed to inspect Eclipse HNBL image {}: {}",
            path.display(),
            error
        )
    })?;
    if metadata.len() < (FILE_HEADER_SIZE + STREAM_HEADER_SIZE) as u64 {
        return Err(format!(
            "Invalid Eclipse HNBL image {}: file has {} bytes; expected at least {}",
            path.display(),
            metadata.len(),
            FILE_HEADER_SIZE + STREAM_HEADER_SIZE
        ));
    }
    let mut header = [0u8; FILE_HEADER_SIZE];
    file.read_exact(&mut header).map_err(|error| {
        format!(
            "Failed to read Eclipse HNBL header {}: {}",
            path.display(),
            error
        )
    })?;
    let width = positive_dimension(read_i32_le(&header, 120)?, "width")?;
    let height = positive_dimension(read_i32_le(&header, 124)?, "height")?;
    if let Some(expected) = expected_dimensions {
        if (width, height) != expected {
            return Err(format!(
                "Invalid Eclipse HNBL image {}: file dimensions {}x{} do not match SQL {}x{}",
                path.display(),
                width,
                height,
                expected.0,
                expected.1
            ));
        }
    }
    let pixel_count = width
        .checked_mul(height)
        .filter(|value| *value <= MAX_HNBL_PIXELS)
        .ok_or_else(|| {
            format!(
                "Invalid Eclipse HNBL image {}: pixel count is invalid or exceeds {}",
                path.display(),
                MAX_HNBL_PIXELS
            )
        })?;
    let maximum_file_size = FILE_HEADER_SIZE
        .checked_add(STREAM_HEADER_SIZE)
        .and_then(|value| {
            pixel_count
                .checked_mul(3)
                .and_then(|encoded| value.checked_add(encoded))
        })
        .and_then(|value| value.checked_add(1))
        .ok_or_else(|| "HNBL maximum encoded size overflows usize".to_string())?;
    if metadata.len() > maximum_file_size as u64 {
        return Err(format!(
            "Invalid Eclipse HNBL image {}: file has {} bytes; safety bound is {}",
            path.display(),
            metadata.len(),
            maximum_file_size
        ));
    }
    file.seek(SeekFrom::Start(0)).map_err(|error| {
        format!(
            "Failed to rewind Eclipse HNBL image {}: {}",
            path.display(),
            error
        )
    })?;
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(metadata.len() as usize)
        .map_err(|error| format!("Failed to reserve Eclipse HNBL file buffer: {}", error))?;
    file.take(maximum_file_size as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| {
            format!(
                "Failed to read Eclipse HNBL image {}: {}",
                path.display(),
                error
            )
        })?;
    if bytes.len() > maximum_file_size {
        return Err(format!(
            "Invalid Eclipse HNBL image {}: file grew beyond safety bound {}",
            path.display(),
            maximum_file_size
        ));
    }
    decode_bytes_with_dimensions(&bytes, expected_slice_ser, expected_dimensions)
        .map_err(|error| format!("Invalid Eclipse HNBL image {}: {}", path.display(), error))
}

#[cfg(test)]
fn decode_bytes(bytes: &[u8], expected_slice_ser: Option<i64>) -> Result<HnblImage, String> {
    decode_bytes_with_dimensions(bytes, expected_slice_ser, None)
}

fn decode_bytes_with_dimensions(
    bytes: &[u8],
    expected_slice_ser: Option<i64>,
    expected_dimensions: Option<(usize, usize)>,
) -> Result<HnblImage, String> {
    if bytes.len() < FILE_HEADER_SIZE + STREAM_HEADER_SIZE {
        return Err(format!(
            "file has {} bytes; expected at least {}",
            bytes.len(),
            FILE_HEADER_SIZE + STREAM_HEADER_SIZE
        ));
    }

    let file_format = parse_fixed_string(&bytes[..32])?;
    if !SUPPORTED_FILE_FORMATS.contains(&file_format.as_str()) {
        return Err(format!("unsupported file format {:?}", file_format));
    }
    let slice_ser = i64::from(read_i32_le(bytes, 116)?);
    if let Some(expected) = expected_slice_ser {
        if slice_ser != expected {
            return Err(format!(
                "file SliceSer {} does not match SQL SliceSer {}",
                slice_ser, expected
            ));
        }
    }
    let width = positive_dimension(read_i32_le(bytes, 120)?, "width")?;
    let height = positive_dimension(read_i32_le(bytes, 124)?, "height")?;
    if let Some(expected) = expected_dimensions {
        if (width, height) != expected {
            return Err(format!(
                "file dimensions {}x{} do not match SQL {}x{}",
                width, height, expected.0, expected.1
            ));
        }
    }
    let pixel_count = width
        .checked_mul(height)
        .ok_or_else(|| "pixel count overflows usize".to_string())?;
    if pixel_count > MAX_HNBL_PIXELS {
        return Err(format!(
            "pixel count {} exceeds safety limit {}",
            pixel_count, MAX_HNBL_PIXELS
        ));
    }
    let decoded_byte_count = pixel_count
        .checked_mul(2)
        .ok_or_else(|| "decoded byte count overflows usize".to_string())?;
    let declared_file_size = usize::try_from(read_u32_le(bytes, 32)?)
        .map_err(|_| "declared uncompressed file size does not fit usize".to_string())?;
    let expected_declared_size = FILE_HEADER_SIZE
        .checked_add(decoded_byte_count)
        .ok_or_else(|| "declared file size overflows usize".to_string())?;
    if declared_file_size != expected_declared_size {
        return Err(format!(
            "declared uncompressed file size {} does not match header plus pixels {}",
            declared_file_size, expected_declared_size
        ));
    }

    let stream = &bytes[FILE_HEADER_SIZE..];
    if stream[..8] != STREAM_SIGNATURE {
        return Err("HNBL stream signature does not match".to_string());
    }
    let error_bound = u16::from_be_bytes([stream[8], stream[9]]);
    let stream_width = usize::from(u16::from_be_bytes([stream[10], stream[11]]));
    let stream_height = usize::from(u16::from_be_bytes([stream[12], stream[13]]));
    if (stream_width, stream_height) != (width, height) {
        return Err(format!(
            "HNBL stream dimensions {}x{} do not match file header {}x{}",
            stream_width, stream_height, width, height
        ));
    }
    let expected_checksum = u16::from_be_bytes([stream[14], stream[15]]);
    let residuals = decode_entropy(
        &stream[STREAM_HEADER_SIZE..],
        pixel_count,
        expected_checksum,
    )?;
    let pixels = inverse_predict(width, height, &residuals)?;

    Ok(HnblImage {
        file_format,
        slice_ser,
        width,
        height,
        error_bound,
        pixels,
    })
}

/// Decodes and summarizes an HNBL file without any CLI-specific output.
pub fn probe_hnbl(path: &Path, expected_slice_ser: Option<i64>) -> Result<HnblProbeJson, String> {
    let image = decode_file(path, expected_slice_ser)?;
    let pixel_min = image.pixels.iter().copied().min().unwrap_or_default();
    let pixel_max = image.pixels.iter().copied().max().unwrap_or_default();
    let mut hasher = Sha256::new();
    for pixel in &image.pixels {
        hasher.update(pixel.to_le_bytes());
    }
    Ok(HnblProbeJson {
        path: path.display().to_string(),
        file_format: image.file_format,
        slice_ser: image.slice_ser,
        width: image.width,
        height: image.height,
        error_bound: image.error_bound,
        pixel_count: image.pixels.len(),
        pixel_min,
        pixel_max,
        pixel_sha256: format!("{:x}", hasher.finalize()),
    })
}

fn decode_entropy(
    encoded: &[u8],
    expected_values: usize,
    expected_checksum: u16,
) -> Result<Vec<u16>, String> {
    let mut reader = NibbleReader::new(encoded);
    let mut values = Vec::new();
    values
        .try_reserve_exact(expected_values)
        .map_err(|error| format!("failed to reserve HNBL residual buffer: {}", error))?;
    let mut checksum = 0u32;
    while values.len() < expected_values {
        let opcode = reader.read()?;
        match opcode {
            0..=5 => push_residual(&mut values, &mut checksum, u16::from(opcode)),
            6 => {
                let raw = reader.read_value(3)?;
                let value = if raw < 0x800 {
                    raw + 0x96
                } else {
                    raw.wrapping_sub(0x1095)
                };
                push_residual(&mut values, &mut checksum, value);
            }
            7 => {
                let marker = reader.read()?;
                if marker == 1 {
                    let value = reader.read_value(4)?;
                    push_residual(&mut values, &mut checksum, value);
                } else {
                    let run_length = if marker == 0 {
                        usize::from(reader.read_value(3)?)
                    } else {
                        usize::from(marker)
                    };
                    if run_length == 0 {
                        return Err("HNBL stream contains an empty zero run".to_string());
                    }
                    if values.len().saturating_add(run_length) > expected_values {
                        return Err(format!(
                            "HNBL zero run exceeds expected pixel count {}",
                            expected_values
                        ));
                    }
                    values.resize(values.len() + run_length, 0);
                }
            }
            8 => {
                let raw = reader.read_value(2)?;
                let value = if raw < 0x80 {
                    raw + 0x16
                } else {
                    raw.wrapping_sub(0x115)
                };
                push_residual(&mut values, &mut checksum, value);
            }
            9 => {
                let value = u16::from(reader.read()?) + 6;
                push_residual(&mut values, &mut checksum, value);
            }
            10 => {
                let value = 0xfffau16.wrapping_sub(u16::from(reader.read()?));
                push_residual(&mut values, &mut checksum, value);
            }
            11..=15 => {
                let value = u16::from(opcode).wrapping_sub(16);
                push_residual(&mut values, &mut checksum, value);
            }
            _ => unreachable!(),
        }
    }
    let actual_checksum = hnbl_checksum(checksum);
    if actual_checksum != expected_checksum {
        return Err(format!(
            "HNBL residual checksum 0x{:04x} does not match header 0x{:04x}",
            actual_checksum, expected_checksum
        ));
    }
    match reader.remaining_nibbles() {
        0 => {}
        1 if reader.read()? == 0 => {}
        remaining => {
            return Err(format!(
                "HNBL stream has {} trailing nibbles after decoding",
                remaining
            ));
        }
    }
    Ok(values)
}

fn inverse_predict(width: usize, height: usize, residuals: &[u16]) -> Result<Vec<u16>, String> {
    let pixel_count = width
        .checked_mul(height)
        .ok_or_else(|| "pixel count overflows usize".to_string())?;
    if residuals.len() != pixel_count {
        return Err(format!(
            "residual count {} does not match dimensions {}x{}",
            residuals.len(),
            width,
            height
        ));
    }
    let mut state = PredictorState::new(width, height, residuals);

    let mut previous = 0u16;
    for y in (4..height).step_by(8) {
        for x in (4..width).step_by(8) {
            let value = state.put(x, y, previous)?;
            previous = value;
        }
    }

    for y in (0..height).step_by(8) {
        for x in (0..width).step_by(8) {
            let predicted = state.predict_diagonal(x, y, 4);
            state.put(x, y, predicted)?;
        }
    }

    for cell_size in [8usize, 4, 2] {
        let half = cell_size / 2;
        if cell_size != 8 {
            for y in (half..height).step_by(cell_size) {
                for x in (half..width).step_by(cell_size) {
                    let predicted = state.predict_diagonal(x, y, half);
                    state.put(x, y, predicted)?;
                }
            }
        }

        for y in (0..height).step_by(half) {
            let start_x = if (y / half) % 2 == 0 { half } else { 0 };
            for x in (start_x..width).step_by(cell_size) {
                let predicted = state.predict_cardinal(x, y, half);
                state.put(x, y, predicted)?;
            }
        }
    }

    if state.residual_index != residuals.len() || state.present.iter().any(|value| !value) {
        return Err(format!(
            "HNBL traversal consumed {}/{} residuals and reconstructed {}/{} pixels",
            state.residual_index,
            residuals.len(),
            state.present.iter().filter(|value| **value).count(),
            state.present.len()
        ));
    }
    Ok(state.pixels)
}

struct PredictorState<'a> {
    width: usize,
    height: usize,
    residuals: &'a [u16],
    residual_index: usize,
    pixels: Vec<u16>,
    present: Vec<bool>,
}

impl<'a> PredictorState<'a> {
    fn new(width: usize, height: usize, residuals: &'a [u16]) -> Self {
        let pixel_count = width * height;
        Self {
            width,
            height,
            residuals,
            residual_index: 0,
            pixels: vec![0; pixel_count],
            present: vec![false; pixel_count],
        }
    }

    fn put(&mut self, x: usize, y: usize, predicted: u16) -> Result<u16, String> {
        let index = y * self.width + x;
        if self.present[index] {
            return Err(format!("HNBL traversal reconstructed ({}, {}) twice", x, y));
        }
        let residual = self
            .residuals
            .get(self.residual_index)
            .copied()
            .ok_or_else(|| "HNBL traversal exhausted residuals".to_string())?;
        let value = predicted.wrapping_add(residual);
        self.pixels[index] = value;
        self.present[index] = true;
        self.residual_index += 1;
        Ok(value)
    }

    fn get(&self, x: isize, y: isize) -> Option<u16> {
        if x < 0 || y < 0 || x >= self.width as isize || y >= self.height as isize {
            return None;
        }
        let index = y as usize * self.width + x as usize;
        self.present[index].then_some(self.pixels[index])
    }

    fn predict_diagonal(&self, x: usize, y: usize, distance: usize) -> u16 {
        let x = x as isize;
        let y = y as isize;
        let distance = distance as isize;
        average_prediction([
            self.get(x - distance, y - distance),
            self.get(x + distance, y - distance),
            self.get(x - distance, y + distance),
            self.get(x + distance, y + distance),
        ])
    }

    fn predict_cardinal(&self, x: usize, y: usize, distance: usize) -> u16 {
        let x = x as isize;
        let y = y as isize;
        let distance = distance as isize;
        average_prediction([
            self.get(x - distance, y),
            self.get(x + distance, y),
            self.get(x, y - distance),
            self.get(x, y + distance),
        ])
    }
}

fn average_prediction(values: [Option<u16>; 4]) -> u16 {
    let mut count = 0u32;
    let mut sum = 0u32;
    for value in values.into_iter().flatten() {
        count += 1;
        sum += u32::from(value);
    }
    if count == 0 {
        return 0;
    }
    let predicted = (sum + count / 2) / count;
    if predicted < 3 {
        0
    } else {
        predicted as u16
    }
}

fn push_residual(values: &mut Vec<u16>, checksum: &mut u32, value: u16) {
    values.push(value);
    *checksum = checksum.wrapping_add(u32::from(value));
}

fn hnbl_checksum(sum: u32) -> u16 {
    let signed_sum = sum as i32;
    let adjusted = if signed_sum < 0 {
        signed_sum.wrapping_add(255)
    } else {
        signed_sum
    };
    (u16::from((adjusted >> 8) as u8) << 8) | u16::from(sum as u8)
}

struct NibbleReader<'a> {
    encoded: &'a [u8],
    index: usize,
}

impl<'a> NibbleReader<'a> {
    fn new(encoded: &'a [u8]) -> Self {
        Self { encoded, index: 0 }
    }

    fn read(&mut self) -> Result<u8, String> {
        if self.index >= self.encoded.len().saturating_mul(2) {
            return Err("unexpected end of HNBL nibble stream".to_string());
        }
        let byte = self.encoded[self.index / 2];
        let value = if self.index.is_multiple_of(2) {
            byte >> 4
        } else {
            byte & 0x0f
        };
        self.index += 1;
        Ok(value)
    }

    fn read_value(&mut self, count: usize) -> Result<u16, String> {
        let mut value = 0u16;
        for _ in 0..count {
            value = (value << 4) | u16::from(self.read()?);
        }
        Ok(value)
    }

    fn remaining_nibbles(&self) -> usize {
        self.encoded
            .len()
            .saturating_mul(2)
            .saturating_sub(self.index)
    }
}

fn parse_fixed_string(bytes: &[u8]) -> Result<String, String> {
    let end = bytes
        .iter()
        .position(|value| *value == 0)
        .unwrap_or(bytes.len());
    std::str::from_utf8(&bytes[..end])
        .map(str::to_string)
        .map_err(|error| format!("file header string is not UTF-8: {}", error))
}

fn read_i32_le(bytes: &[u8], offset: usize) -> Result<i32, String> {
    Ok(i32::from_le_bytes(read_array(bytes, offset)?))
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Result<u32, String> {
    Ok(u32::from_le_bytes(read_array(bytes, offset)?))
}

fn read_array<const N: usize>(bytes: &[u8], offset: usize) -> Result<[u8; N], String> {
    bytes
        .get(offset..offset + N)
        .ok_or_else(|| format!("file header is truncated at byte {}", offset))?
        .try_into()
        .map_err(|_| format!("file header is truncated at byte {}", offset))
}

fn positive_dimension(value: i32, name: &str) -> Result<usize, String> {
    usize::try_from(value)
        .ok()
        .filter(|value| *value > 0)
        .ok_or_else(|| format!("{} must be positive, got {}", name, value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_constant_nine_by_nine_fixture() {
        let mut bytes = vec![0u8; FILE_HEADER_SIZE];
        bytes[..SUPPORTED_FILE_FORMATS[0].len()]
            .copy_from_slice(SUPPORTED_FILE_FORMATS[0].as_bytes());
        bytes[32..36].copy_from_slice(&(FILE_HEADER_SIZE as u32 + 9 * 9 * 2).to_le_bytes());
        bytes[116..120].copy_from_slice(&42i32.to_le_bytes());
        bytes[120..124].copy_from_slice(&9i32.to_le_bytes());
        bytes[124..128].copy_from_slice(&9i32.to_le_bytes());
        bytes.extend_from_slice(&STREAM_SIGNATURE);
        bytes.extend_from_slice(&0u16.to_be_bytes());
        bytes.extend_from_slice(&9u16.to_be_bytes());
        bytes.extend_from_slice(&9u16.to_be_bytes());
        bytes.extend_from_slice(&1000u16.to_be_bytes());
        bytes.extend_from_slice(&[0x63, 0x52, 0x70, 0x05, 0x00]);

        let image = decode_bytes(&bytes, Some(42)).unwrap();
        assert_eq!(image.width, 9);
        assert_eq!(image.height, 9);
        assert_eq!(image.pixels, vec![1000; 81]);
    }

    #[test]
    fn rejects_serial_mismatch() {
        let mut bytes = vec![0u8; FILE_HEADER_SIZE + STREAM_HEADER_SIZE];
        bytes[..SUPPORTED_FILE_FORMATS[0].len()]
            .copy_from_slice(SUPPORTED_FILE_FORMATS[0].as_bytes());
        bytes[32..36].copy_from_slice(&(FILE_HEADER_SIZE as u32 + 2).to_le_bytes());
        bytes[116..120].copy_from_slice(&42i32.to_le_bytes());
        bytes[120..124].copy_from_slice(&1i32.to_le_bytes());
        bytes[124..128].copy_from_slice(&1i32.to_le_bytes());

        assert!(decode_bytes(&bytes, Some(43))
            .unwrap_err()
            .contains("does not match SQL SliceSer"));
    }

    #[test]
    fn rejects_untrusted_dimensions_before_large_allocation() {
        let mut bytes = vec![0u8; FILE_HEADER_SIZE + STREAM_HEADER_SIZE];
        bytes[..SUPPORTED_FILE_FORMATS[0].len()]
            .copy_from_slice(SUPPORTED_FILE_FORMATS[0].as_bytes());
        bytes[116..120].copy_from_slice(&42i32.to_le_bytes());
        bytes[120..124].copy_from_slice(&32_767i32.to_le_bytes());
        bytes[124..128].copy_from_slice(&32_767i32.to_le_bytes());
        assert!(decode_bytes(&bytes, Some(42))
            .unwrap_err()
            .contains("exceeds safety limit"));
    }

    #[test]
    fn rejects_sql_dimension_mismatch_before_stream_decode() {
        let mut bytes = vec![0u8; FILE_HEADER_SIZE + STREAM_HEADER_SIZE];
        bytes[..SUPPORTED_FILE_FORMATS[0].len()]
            .copy_from_slice(SUPPORTED_FILE_FORMATS[0].as_bytes());
        bytes[116..120].copy_from_slice(&42i32.to_le_bytes());
        bytes[120..124].copy_from_slice(&512i32.to_le_bytes());
        bytes[124..128].copy_from_slice(&512i32.to_le_bytes());
        assert!(
            decode_bytes_with_dimensions(&bytes, Some(42), Some((256, 256)))
                .unwrap_err()
                .contains("do not match SQL")
        );
    }

    #[test]
    fn rejects_oversized_file_before_full_read() {
        let path =
            std::env::temp_dir().join(format!("pms-hnbl-oversized-{}.bin", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut bytes = vec![0u8; 600];
        bytes[..SUPPORTED_FILE_FORMATS[0].len()]
            .copy_from_slice(SUPPORTED_FILE_FORMATS[0].as_bytes());
        bytes[116..120].copy_from_slice(&42i32.to_le_bytes());
        bytes[120..124].copy_from_slice(&1i32.to_le_bytes());
        bytes[124..128].copy_from_slice(&1i32.to_le_bytes());
        std::fs::write(&path, bytes).unwrap();
        assert!(decode_file_with_dimensions(&path, Some(42), Some((1, 1)))
            .unwrap_err()
            .contains("safety bound"));
        let _ = std::fs::remove_file(path);
    }
}
