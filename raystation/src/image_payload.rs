use std::io::Read;

use flate2::read::GzDecoder;

use crate::model::{DicomDatasetShape, RayStationImageStack};
use crate::sqlite_load::{
    parse_binaryformatter_array_record_info, parse_binaryformatter_header,
    primitive_type_size_bytes, read_le_i32, read_u8, snappy_payload_candidates,
    summarize_binaryformatter_record,
};

pub fn per_slice_pixel_bytes(shape: &DicomDatasetShape) -> Option<usize> {
    let pixels_per_frame = shape.rows.checked_mul(shape.columns)?;
    let frame_count = shape.frames.max(1);
    let sample_count = shape.samples_per_pixel.max(1);
    let bits = shape.bits_allocated.max(1);
    let total_bits = pixels_per_frame
        .checked_mul(frame_count)?
        .checked_mul(sample_count)?
        .checked_mul(bits)?;
    Some(total_bits / 8)
}

pub fn select_exact_pixel_payload(bytes: &[u8], expected_total: usize) -> Option<Vec<u8>> {
    for candidate in snappy_payload_candidates(bytes) {
        if candidate.len() == expected_total {
            return Some(candidate);
        }
    }
    if bytes.len() == expected_total {
        return Some(bytes.to_vec());
    }
    None
}

pub fn image_stack_slice_count(image_stack: &RayStationImageStack) -> Option<usize> {
    image_stack
        .dimensions
        .get(2)
        .and_then(|value| usize::try_from(*value).ok())
        .filter(|value| *value > 0)
        .or_else(|| {
            (!image_stack.imported_dicom_slice_uids.is_empty())
                .then_some(image_stack.imported_dicom_slice_uids.len())
        })
        .or_else(|| {
            (image_stack.slice_positions_count > 0).then_some(image_stack.slice_positions_count)
        })
}

pub fn raystation_uses_spatial_pixel_dataset_order(application_version: &str) -> bool {
    application_version.trim() == "3.99.0.2"
}

pub fn extract_binaryformatter_jagged_byte_arrays(bytes: &[u8], max_arrays: usize) -> Vec<Vec<u8>> {
    if max_arrays == 0 {
        return Vec::new();
    }
    if bytes.get(0..9) != Some([0x00, 0x01, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0xFF, 0xFF].as_slice()) {
        return Vec::new();
    }

    let Some((_, mut offset)) = parse_binaryformatter_header(bytes) else {
        return Vec::new();
    };

    let mut arrays = Vec::new();
    let mut saw_jagged_byte_array_root = false;
    let mut safety_counter = 0usize;
    while offset < bytes.len() && arrays.len() < max_arrays && safety_counter < 10_000 {
        safety_counter += 1;
        let Some(record_type) = read_u8(bytes, &mut offset) else {
            break;
        };

        match record_type {
            7 => {
                let Some((_object_id, _rank, _lengths, array_type, type_summary)) =
                    parse_binaryformatter_array_record_info(bytes, &mut offset)
                else {
                    break;
                };
                if array_type == 1 && type_summary == "PrimitiveArray:Byte" {
                    saw_jagged_byte_array_root = true;
                }
            }
            15 => {
                let Some(_object_id) = read_le_i32(bytes, &mut offset) else {
                    break;
                };
                let Some(length) = read_le_i32(bytes, &mut offset) else {
                    break;
                };
                let Some(primitive_type) = read_u8(bytes, &mut offset) else {
                    break;
                };
                let Some(item_size) = primitive_type_size_bytes(primitive_type) else {
                    break;
                };
                let Ok(item_count) = usize::try_from(length) else {
                    break;
                };
                let Some(total_size) = item_count.checked_mul(item_size) else {
                    break;
                };
                let Some(payload) = bytes.get(offset..offset + total_size) else {
                    break;
                };
                if saw_jagged_byte_array_root && primitive_type == 2 {
                    arrays.push(payload.to_vec());
                }
                offset += total_size;
            }
            11 => break,
            _ => {
                if summarize_binaryformatter_record(bytes, &mut offset, record_type).is_none() {
                    break;
                }
            }
        }
    }

    arrays
}

pub fn scan_gzip_header_offsets(bytes: &[u8], max_matches: usize) -> Vec<usize> {
    const HEADER: [u8; 3] = [0x1F, 0x8B, 0x08];
    if bytes.len() < HEADER.len() {
        return Vec::new();
    }

    let mut offsets = Vec::new();
    for start in 0..=bytes.len().saturating_sub(HEADER.len()) {
        if bytes[start..].starts_with(&HEADER) {
            offsets.push(start);
            if offsets.len() >= max_matches {
                break;
            }
        }
    }
    offsets
}

pub fn try_gzip_decompress(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut decoder = GzDecoder::new(bytes);
    let mut decoded = Vec::new();
    decoder.read_to_end(&mut decoded).ok()?;
    Some(decoded)
}

pub fn gzip_payload_candidates(bytes: &[u8]) -> Vec<Vec<u8>> {
    let mut candidates = Vec::new();
    for offset in scan_gzip_header_offsets(bytes, 8) {
        if let Some(decoded) = try_gzip_decompress(&bytes[offset..]) {
            if !candidates.iter().any(|existing| existing == &decoded) {
                candidates.push(decoded);
            }
        }
    }
    candidates
}
