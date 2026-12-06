//! TaiChiPro container parsing.
//!
//! A container is a UTF-16 little-endian header text block followed by exactly
//! one binary payload. The last header line declares three integers: a constant
//! format marker, the payload length, and a content checksum that TaiChiPro also
//! repeats in `PatientHeader.dat`.

use std::fs;
use std::path::Path;

use serde::Serialize;

/// The header is UTF-16 little-endian with a byte order mark.
pub const TAICHI_HEADER_ENCODING: &str = "utf-16-le";

/// Headers are a few hundred bytes; anything beyond this is not a header.
const MAX_HEADER_SCAN_BYTES: usize = 64 * 1024;

/// One parsed TaiChiPro container.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TaichiBlock {
    /// Bytes occupied by the header text block.
    pub header_bytes: usize,
    /// Declared payload length.
    pub payload_len: usize,
    /// Constant format marker written before the payload length.
    pub format_marker: u64,
    /// Content checksum declared by the container. The algorithm is not
    /// published, so it is only reproduced, never verified.
    pub content_checksum: u64,
    /// `<Version: ... >` text when present.
    pub version: String,
    /// Block name line (`Empty` for `PatientData.dat`).
    pub block_name: String,
    /// Header text lines, trimmed, before the payload.
    pub header_lines: Vec<String>,
    /// Compression detected in the payload.
    pub compression: TaichiCompression,
    /// Non-fatal layout observations.
    pub warnings: Vec<String>,
}

impl TaichiBlock {
    pub fn payload_bytes<'a>(&self, file_bytes: &'a [u8]) -> &'a [u8] {
        file_bytes
            .get(self.header_bytes..self.header_bytes + self.payload_len)
            .unwrap_or_default()
    }
}

/// Reads and parses one container from disk.
pub fn parse_block(path: &Path) -> Result<TaichiBlock, String> {
    let bytes = fs::read(path).map_err(|error| {
        format!(
            "Failed to read TaiChiPro block {}: {}",
            path.display(),
            error
        )
    })?;
    parse_block_bytes(&bytes)
}

/// Parses one container from memory.
pub fn parse_block_bytes(bytes: &[u8]) -> Result<TaichiBlock, String> {
    let header = scan_header(bytes)?;
    let payload_len = header.payload_len;
    let payload_end = header.header_bytes + payload_len;
    if payload_end > bytes.len() {
        return Err(format!(
            "TaiChiPro block declares {} payload bytes after a {} byte header but is {} bytes",
            payload_len,
            header.header_bytes,
            bytes.len()
        ));
    }
    // Every container closes with a UTF-16 `<\DataBlock>` terminator.
    let terminator = &bytes[payload_end..];
    let mut warnings = Vec::new();
    if terminator.is_empty() {
        warnings.push("container has no closing <\\DataBlock> terminator".to_string());
    } else if !is_data_block_terminator(terminator) {
        return Err(format!(
            "TaiChiPro block declares {} payload bytes after a {} byte header but {} trailing bytes are not a <\\DataBlock> terminator",
            payload_len,
            header.header_bytes,
            terminator.len()
        ));
    }
    let version = header
        .lines
        .iter()
        .find_map(|line| {
            line.strip_prefix("<Version:")
                .and_then(|rest| rest.strip_suffix('>'))
                .map(|value| value.trim().to_string())
        })
        .unwrap_or_default();
    let block_name = header
        .lines
        .get(header.declaration_index.saturating_sub(1))
        .cloned()
        .unwrap_or_default();
    let payload = &bytes[header.header_bytes..payload_end];
    Ok(TaichiBlock {
        header_bytes: header.header_bytes,
        payload_len,
        format_marker: header.format_marker,
        content_checksum: header.content_checksum,
        version,
        block_name,
        header_lines: header.lines[..header.declaration_index].to_vec(),
        compression: detect_compression(payload),
        warnings,
    })
}

/// Compression found in a payload.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TaichiCompression {
    /// A zstd frame follows a fixed prefix.
    Zstd,
    /// No known compression marker.
    #[default]
    Unknown,
}

/// Byte offset of the zstd frame magic inside a payload.
pub const ZSTD_MAGIC: [u8; 4] = [0x28, 0xB5, 0x2F, 0xFD];

fn detect_compression(payload: &[u8]) -> TaichiCompression {
    let window = &payload[..payload.len().min(64)];
    if window.windows(4).any(|chunk| chunk == ZSTD_MAGIC) {
        TaichiCompression::Zstd
    } else {
        TaichiCompression::Unknown
    }
}

/// Decompresses a payload: skip the fixed prefix, then read the zstd frame.
pub fn decompress_payload(payload: &[u8]) -> Result<Vec<u8>, String> {
    let window = &payload[..payload.len().min(64)];
    let offset = window
        .windows(4)
        .position(|chunk| chunk == ZSTD_MAGIC)
        .ok_or_else(|| "TaiChiPro payload has no zstd frame".to_string())?;
    zstd::stream::decode_all(&payload[offset..])
        .map_err(|error| format!("Failed to decompress a TaiChiPro zstd payload: {}", error))
}

fn is_data_block_terminator(bytes: &[u8]) -> bool {
    if !bytes.len().is_multiple_of(2) {
        return false;
    }
    let mut units = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.as_chunks::<2>().0 {
        units.push(u16::from_le_bytes([pair[0], pair[1]]));
    }
    String::from_utf16_lossy(&units).trim_end_matches(['\r', '\n']) == "<\\DataBlock>"
}

struct ScannedHeader {
    lines: Vec<String>,
    header_bytes: usize,
    declaration_index: usize,
    format_marker: u64,
    payload_len: usize,
    content_checksum: u64,
}

/// Scans UTF-16 code units until the payload length declaration line ends.
fn scan_header(bytes: &[u8]) -> Result<ScannedHeader, String> {
    if bytes.len() < 4 {
        return Err("TaiChiPro block is too small to hold a header".to_string());
    }
    let body_offset = if bytes.starts_with(&[0xFF, 0xFE]) {
        2
    } else {
        0
    };
    let body = &bytes[body_offset..];
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut cursor = 0usize;
    while cursor + 1 < body.len() && cursor < MAX_HEADER_SCAN_BYTES {
        let unit = u16::from_le_bytes([body[cursor], body[cursor + 1]]);
        cursor += 2;
        if unit == u16::from(b'\r') {
            continue;
        }
        if unit == u16::from(b'\n') {
            let line = current.trim().to_string();
            current.clear();
            if let Some((format_marker, payload_len, content_checksum)) = parse_declaration(&line) {
                let declaration_index = lines.len();
                lines.push(line);
                return Ok(ScannedHeader {
                    lines,
                    header_bytes: body_offset + cursor,
                    declaration_index,
                    format_marker,
                    payload_len,
                    content_checksum,
                });
            }
            lines.push(line);
            continue;
        }
        current.push(char::from_u32(unit as u32).unwrap_or('\u{fffd}'));
    }
    Err("TaiChiPro header has no payload length declaration".to_string())
}

/// Parses the `<marker> <length> <checksum>` declaration line.
fn parse_declaration(line: &str) -> Option<(u64, usize, u64)> {
    let parts = line.split_whitespace().collect::<Vec<_>>();
    if parts.len() != 3 {
        return None;
    }
    let format_marker = parts[0].parse::<u64>().ok()?;
    let payload_len = parts[1].parse::<usize>().ok()?;
    let content_checksum = parts[2].parse::<u64>().ok()?;
    Some((format_marker, payload_len, content_checksum))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn container(version: &str, block_name: &str, payload: &[u8], checksum: u64) -> Vec<u8> {
        let mut text = String::new();
        text.push('\u{feff}');
        if !version.is_empty() {
            text.push_str(&format!("<Version: {version} >\r\n"));
        }
        text.push_str("1.2.840.113729.1.1.1\r\nGeng Jing Min\r\n<DataBlock>\r\n");
        text.push_str(&format!("{block_name}\r\n"));
        text.push_str(&format!("14038 {} {checksum}\r\n", payload.len()));
        let mut bytes = Vec::new();
        for unit in text.encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes.extend_from_slice(payload);
        for unit in "<\\DataBlock>\r\n".encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes
    }

    #[test]
    fn parses_version_block_name_and_payload_bounds() {
        let bytes = container("6.30.4981", "Empty", &[1, 2, 3, 4], 3_017_905_558);
        let block = parse_block_bytes(&bytes).unwrap();
        assert_eq!(block.version, "6.30.4981");
        assert_eq!(block.block_name, "Empty");
        assert_eq!(block.payload_len, 4);
        assert_eq!(block.format_marker, 14038);
        assert_eq!(block.content_checksum, 3_017_905_558);
        assert_eq!(block.payload_bytes(&bytes), &[1, 2, 3, 4]);
        assert!(block.header_lines.iter().any(|line| line == "<DataBlock>"));
    }

    #[test]
    fn rejects_a_length_that_does_not_match_the_file() {
        let mut bytes = container("6.30.4981", "Empty", &[1, 2, 3, 4], 1);
        bytes.push(9);
        let error = parse_block_bytes(&bytes).unwrap_err();
        assert!(error.contains("declares"));
    }

    #[test]
    fn decompresses_a_zstd_payload_after_its_prefix() {
        let body = b"TaiChiPro payload".to_vec();
        let compressed = zstd::stream::encode_all(body.as_slice(), 3).unwrap();
        let mut payload = vec![0x01, 0x00, 0x00, 0x00];
        payload.extend_from_slice(&compressed);
        let bytes = container("6.30.4981", "Empty", &payload, 0);
        let block = parse_block_bytes(&bytes).unwrap();
        assert_eq!(block.compression, TaichiCompression::Zstd);
        assert_eq!(
            decompress_payload(block.payload_bytes(&bytes)).unwrap(),
            body
        );
    }

    #[test]
    fn rejects_a_header_without_a_declaration() {
        let mut bytes = Vec::new();
        for unit in "\u{feff}<Version: 1 >\r\n<DataBlock>\r\n".encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        assert!(parse_block_bytes(&bytes)
            .unwrap_err()
            .contains("no payload length declaration"));
    }

    #[test]
    fn payload_bytes_survive_a_binary_body() {
        let payload = [0u8, 255, 13, 10, 0, 7];
        let bytes = container("6.30.4981", "1.2.840.113729.1.1", &payload, 7);
        let block = parse_block_bytes(&bytes).unwrap();
        assert_eq!(block.payload_bytes(&bytes), payload.as_slice());
    }
}
