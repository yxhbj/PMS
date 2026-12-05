//! Monaco dense dose payload parsing and decoding.

use crate::grid::{parse_monaco_dose_grid_header, MonacoDoseGridHeader};
use crate::lzw::decode_monaco_v6_lzw;

const MONACO_V5_DENSE_DOSE_MAGIC: &[u8] = b"009e101e";
const MONACO_V6_COMPRESSED_DOSE_MAGIC: &[u8] = b"00d3301e";
const MONACO_V6_DENSE_ELEMENT_BYTES: usize = 4;

#[derive(Clone, Debug, PartialEq)]
pub struct MonacoDosePayloadParse {
    pub total_bytes: usize,
    pub header_lines: Vec<Vec<u8>>,
    pub declared_payload_bytes: Option<usize>,
    pub payload_start_offset: Option<usize>,
    pub actual_payload_bytes: Option<usize>,
    pub payload_length_delta: Option<isize>,
    pub expected_dense_payload_bytes: Option<usize>,
    pub dense_encoding: Option<String>,
    pub dose_scale: Option<f64>,
    pub grid: Option<MonacoDoseGridHeader>,
    pub warnings: Vec<String>,
}

pub fn parse_monaco_dose_payload_bytes(bytes: &[u8]) -> MonacoDosePayloadParse {
    if let Some(parsed) = parse_monaco_v5_dense_dose_payload(bytes) {
        return parsed;
    }

    let mut header_lines = Vec::<Vec<u8>>::new();
    let mut position = 0usize;
    for _ in 0..45 {
        if position >= bytes.len() {
            break;
        }
        let line_start = position;
        while position < bytes.len() && bytes[position] != b'\n' {
            position += 1;
        }
        let mut line = bytes[line_start..position].to_vec();
        while matches!(line.last(), Some(b'\r' | 0 | 2)) {
            line.pop();
        }
        header_lines.push(line);
        if position < bytes.len() && bytes[position] == b'\n' {
            position += 1;
        }
    }

    let declared_payload_bytes = header_lines
        .get(43)
        .and_then(|line| ascii_digits_to_usize(line));
    let payload_start_offset = declared_payload_bytes.and_then(|declared| {
        if declared <= bytes.len() {
            Some(bytes.len() - declared)
        } else {
            None
        }
    });
    let actual_payload_bytes =
        payload_start_offset.map(|offset| bytes.len().saturating_sub(offset));
    let payload_length_delta = match (declared_payload_bytes, actual_payload_bytes) {
        (Some(declared), Some(actual)) => Some(actual as isize - declared as isize),
        _ => None,
    };
    let grid = header_lines
        .iter()
        .find_map(|line| parse_monaco_dose_grid_header(line));
    let is_monaco_v6 = header_lines
        .first()
        .map(|line| line.as_slice() == MONACO_V6_COMPRESSED_DOSE_MAGIC)
        .unwrap_or(false);
    let expected_dense_payload_bytes = if is_monaco_v6
        && header_lines
            .get(39)
            .map(|line| line.as_slice() == b"4")
            .unwrap_or(false)
    {
        grid.as_ref()
            .and_then(|grid| grid.voxel_count.checked_mul(MONACO_V6_DENSE_ELEMENT_BYTES))
    } else {
        None
    };
    let mut warnings = Vec::<String>::new();
    if declared_payload_bytes.is_none() {
        warnings.push("line 43 did not contain a declared payload byte count".to_string());
    }
    if payload_start_offset.is_none() {
        warnings.push("declared payload length could not be mapped to a file offset".to_string());
    }
    if let Some(delta) = payload_length_delta {
        if delta != 0 {
            warnings.push(format!(
                "actual bytes from inferred payload start differ from declared payload by {} byte(s)",
                delta
            ));
        }
    }
    if grid.is_none() {
        warnings.push(
            "no Monaco dose grid line with 10 comma-separated values was decoded".to_string(),
        );
    }
    let v6_boundary_is_valid = payload_start_offset
        .zip(declared_payload_bytes)
        .map(|(start, declared)| {
            start >= 2
                && bytes.get(start - 2..start) == Some([0, 2].as_slice())
                && start - 2 + declared <= bytes.len()
                && bytes.get(start - 2 + declared..) == Some(b"0,".as_slice())
        })
        .unwrap_or(false);
    if is_monaco_v6 && !v6_boundary_is_valid {
        warnings.push(
            "Monaco 6 compressed payload does not have the required leading 00 02 logical range and terminal 30 2c footer"
                .to_string(),
        );
    }
    if let Some(expected_bytes) = expected_dense_payload_bytes {
        warnings.push(format!(
            "Monaco 6 LZW-compressed dose format detected: decoder must produce exactly {} dense bytes",
            expected_bytes
        ));
    }
    let dense_encoding =
        if is_monaco_v6 && expected_dense_payload_bytes.is_some() && v6_boundary_is_valid {
            Some("monaco6_lzw_u32_be_scaled".to_string())
        } else {
            None
        };
    let dose_scale = dense_encoding
        .as_ref()
        .and_then(|_| parse_monaco_dose_scale_at(&header_lines, 5));

    MonacoDosePayloadParse {
        total_bytes: bytes.len(),
        header_lines,
        declared_payload_bytes,
        payload_start_offset,
        actual_payload_bytes,
        payload_length_delta,
        expected_dense_payload_bytes,
        dense_encoding,
        dose_scale,
        grid,
        warnings,
    }
}

pub fn decode_monaco_dense_payload(
    bytes: &[u8],
    parsed: &MonacoDosePayloadParse,
) -> Result<Vec<u8>, String> {
    let encoding = parsed
        .dense_encoding
        .as_deref()
        .ok_or_else(|| "Monaco dose payload has no supported dense encoding".to_string())?;
    let expected_bytes = parsed
        .expected_dense_payload_bytes
        .ok_or_else(|| "Monaco dose payload has no expected dense byte count".to_string())?;
    let payload_start = parsed
        .payload_start_offset
        .ok_or_else(|| "Monaco dose payload has no payload offset".to_string())?;

    match encoding {
        "u32_be_scaled" => {
            let payload = bytes
                .get(payload_start..)
                .ok_or_else(|| "Monaco 5 dense payload offset is outside the file".to_string())?;
            if payload.len() != expected_bytes {
                return Err(format!(
                    "Monaco 5 dense payload length mismatch: expected {} but found {}",
                    expected_bytes,
                    payload.len()
                ));
            }
            Ok(payload.to_vec())
        }
        "monaco6_lzw_u32_be_scaled" => {
            let declared_bytes = parsed.declared_payload_bytes.ok_or_else(|| {
                "Monaco 6 compressed payload has no declared byte count".to_string()
            })?;
            let stream_start = payload_start.checked_sub(2).ok_or_else(|| {
                "Monaco 6 compressed payload is missing its leading 00 02 bytes".to_string()
            })?;
            let stream_end = stream_start
                .checked_add(declared_bytes)
                .ok_or_else(|| "Monaco 6 compressed payload range overflow".to_string())?;
            let stream = bytes.get(stream_start..stream_end).ok_or_else(|| {
                "Monaco 6 compressed payload range is outside the file".to_string()
            })?;
            if !stream.starts_with(&[0, 2]) {
                return Err(
                    "Monaco 6 compressed payload is missing leading 00 02 bytes".to_string()
                );
            }
            if bytes.get(stream_end..) != Some(b"0,".as_slice()) {
                return Err(
                    "Monaco 6 compressed payload is missing terminal 30 2c footer".to_string(),
                );
            }
            decode_monaco_v6_lzw(stream, expected_bytes)
        }
        other => Err(format!("unsupported Monaco dense encoding {}", other)),
    }
}

fn parse_monaco_v5_dense_dose_payload(bytes: &[u8]) -> Option<MonacoDosePayloadParse> {
    let first_line_end = bytes.iter().position(|byte| *byte == b'\n')?;
    if bytes.get(..first_line_end)?.trim_ascii_end() != MONACO_V5_DENSE_DOSE_MAGIC {
        return None;
    }

    let mut grid = None;
    let mut position = 0usize;
    while position < bytes.len() && position < 4096 {
        let line_start = position;
        while position < bytes.len() && bytes[position] != b'\n' {
            position += 1;
        }
        let line = &bytes[line_start..position];
        if grid.is_none() {
            grid = parse_monaco_dose_grid_header(line);
        }
        if position < bytes.len() {
            position += 1;
        }
        if grid.is_some() && position > 1024 {
            break;
        }
    }
    let grid = monaco_v5_grid_with_cell_spacing(grid?);
    let expected_payload_bytes = grid.voxel_count.checked_mul(4)?;
    if bytes.len() < expected_payload_bytes {
        return None;
    }
    let payload_start_offset = bytes.len() - expected_payload_bytes;
    if payload_start_offset == 0 || payload_start_offset > 4096 {
        return None;
    }
    let header_lines = bytes[..payload_start_offset]
        .split(|byte| *byte == b'\n')
        .map(|line| {
            let mut line = line.to_vec();
            while matches!(line.last(), Some(b'\r' | 0 | 2)) {
                line.pop();
            }
            line
        })
        .collect::<Vec<_>>();
    if !header_lines
        .iter()
        .any(|line| parse_monaco_dose_grid_header(line).is_some())
    {
        return None;
    }

    let dose_scale = parse_monaco_dose_scale(&header_lines)?;

    Some(MonacoDosePayloadParse {
        total_bytes: bytes.len(),
        header_lines,
        declared_payload_bytes: Some(expected_payload_bytes),
        payload_start_offset: Some(payload_start_offset),
        actual_payload_bytes: Some(expected_payload_bytes),
        payload_length_delta: Some(0),
        expected_dense_payload_bytes: Some(expected_payload_bytes),
        dense_encoding: Some("u32_be_scaled".to_string()),
        dose_scale: Some(dose_scale),
        grid: Some(grid),
        warnings: vec![
            "Monaco 5 dense dose format detected: payload decoded as big-endian uint32 values with header cGy scaling converted to Gy"
                .to_string(),
        ],
    })
}

fn monaco_v5_grid_with_cell_spacing(mut grid: MonacoDoseGridHeader) -> MonacoDoseGridHeader {
    grid.spacing_mm_from_extent = [
        grid.extent_mm[0] / grid.dimensions[0] as f64,
        grid.extent_mm[1] / grid.dimensions[1] as f64,
        grid.extent_mm[2] / grid.dimensions[2] as f64,
    ];
    grid
}

fn parse_monaco_dose_scale(header_lines: &[Vec<u8>]) -> Option<f64> {
    parse_monaco_dose_scale_at(header_lines, 4)
}

fn parse_monaco_dose_scale_at(header_lines: &[Vec<u8>], index: usize) -> Option<f64> {
    let line = std::str::from_utf8(header_lines.get(index)?).ok()?;
    let mut parts = line.split(',');
    let centigray_scale = parts.next()?.trim().parse::<f64>().ok()?;
    // The Monaco 6 header stores two factors, e.g. "1e-005,0.9952392674...".
    // The vendor RTDOSE export applies both; using only the cGy scale produced a
    // dose that was 0.48 % high against the official export of the same plan.
    let normalization = parts
        .next()
        .and_then(|value| value.trim().parse::<f64>().ok())
        .filter(|value| value.is_finite() && *value > 0.0)
        .unwrap_or(1.0);
    Some(centigray_scale / 100.0 * normalization)
}

fn ascii_digits_to_usize(bytes: &[u8]) -> Option<usize> {
    let digits = bytes
        .iter()
        .copied()
        .filter(|byte| byte.is_ascii_digit())
        .collect::<Vec<_>>();
    if digits.is_empty() {
        return None;
    }
    std::str::from_utf8(&digits).ok()?.parse::<usize>().ok()
}
