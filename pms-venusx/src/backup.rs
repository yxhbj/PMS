//! Microsoft Tape Format probe for a VenusX `.bak` container.
//!
//! VenusX backs the patient database up with SQL Server, which writes a
//! Microsoft Tape Format container: a `TAPE` descriptor followed by media and
//! data set descriptors. The probe reports that structure so a caller can see
//! what the file is without a SQL Server instance.

use std::fs;
use std::io::Read;
use std::path::Path;

use serde::Serialize;

/// Bytes read from the head of a backup by default.
pub const DEFAULT_SCAN_BYTES: usize = 1 << 20;

/// MTF descriptor tokens written by SQL Server.
const MTF_TOKENS: [&[u8; 4]; 11] = [
    b"TAPE", b"SSET", b"VOLB", b"DIRB", b"FILE", b"CFIL", b"ESET", b"ESG ", b"SFMB", b"SPAD",
    b"RAID",
];

/// Recognized container shape.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MtfDescriptor {
    /// The file starts with the MTF `TAPE` descriptor.
    Tape,
    /// The file does not start with an MTF descriptor.
    Unknown,
}

/// Result of probing one backup container.
#[derive(Clone, Debug, Serialize)]
pub struct BackupProbe {
    pub file_name: String,
    pub size_bytes: u64,
    pub scanned_bytes: u64,
    pub descriptor: MtfDescriptor,
    /// Byte offset of the UTF-16 `SQL Server` media marker, when present.
    pub sql_server_marker_offset: Option<u64>,
    /// MTF descriptor tokens seen in the scanned window with their counts.
    pub mtf_tokens: Vec<(String, u64)>,
    /// Count of `DICM` DICOM markers in the scanned window.
    pub dicm_marker_count: u64,
    pub notes: Vec<String>,
}

/// Probes the head of a backup container.
pub fn probe_backup_file(path: &Path) -> Result<BackupProbe, String> {
    probe_backup_file_with_scan(path, DEFAULT_SCAN_BYTES)
}

/// Probes the head of a backup container with an explicit scan window.
pub fn probe_backup_file_with_scan(path: &Path, scan_bytes: usize) -> Result<BackupProbe, String> {
    let metadata = fs::metadata(path)
        .map_err(|error| format!("Failed to stat VenusX backup {}: {}", path.display(), error))?;
    let mut file = fs::File::open(path)
        .map_err(|error| format!("Failed to open VenusX backup {}: {}", path.display(), error))?;
    let mut buffer = vec![0u8; scan_bytes.min(metadata.len() as usize)];
    let read = file
        .read(&mut buffer)
        .map_err(|error| format!("Failed to read VenusX backup {}: {}", path.display(), error))?;
    buffer.truncate(read);

    let descriptor = if buffer.starts_with(b"TAPE") {
        MtfDescriptor::Tape
    } else {
        MtfDescriptor::Unknown
    };
    let mut notes = Vec::new();
    if descriptor == MtfDescriptor::Unknown {
        notes.push("Container does not start with the MTF TAPE descriptor".to_string());
    }

    let sql_marker = find_utf16(&buffer, "SQL Server");
    if let Some(offset) = sql_marker {
        notes.push(format!(
            "SQL Server media marker at byte {offset}: the container is a database backup, not a file archive"
        ));
    }

    let mut mtf_tokens = Vec::new();
    for token in MTF_TOKENS {
        let count = count_occurrences(&buffer, token);
        if count > 0 {
            mtf_tokens.push((String::from_utf8_lossy(token).trim().to_string(), count));
        }
    }
    let dicm_marker_count = count_occurrences(&buffer, b"DICM");
    if dicm_marker_count == 0 {
        notes.push(
            "No DICOM data set marker in the scanned window; this probe does not decode the database tables"
                .to_string(),
        );
    }

    Ok(BackupProbe {
        file_name: path
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
            .to_string(),
        size_bytes: metadata.len(),
        scanned_bytes: buffer.len() as u64,
        descriptor,
        sql_server_marker_offset: sql_marker.map(|offset| offset as u64),
        mtf_tokens,
        dicm_marker_count,
        notes,
    })
}

fn find_utf16(haystack: &[u8], needle: &str) -> Option<usize> {
    let pattern = needle
        .encode_utf16()
        .flat_map(|unit| unit.to_le_bytes())
        .collect::<Vec<_>>();
    haystack
        .windows(pattern.len())
        .position(|window| window == pattern.as_slice())
}

fn count_occurrences(haystack: &[u8], needle: &[u8]) -> u64 {
    if needle.is_empty() || haystack.len() < needle.len() {
        return 0;
    }
    haystack
        .windows(needle.len())
        .filter(|window| *window == needle)
        .count() as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn temp_file(label: &str, bytes: &[u8]) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "pms-venusx-reader-{}-{}.bak",
            label,
            std::process::id()
        ));
        let mut file = fs::File::create(&path).unwrap();
        file.write_all(bytes).unwrap();
        path
    }

    fn fake_backup() -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"TAPE");
        bytes.extend_from_slice(&[0u8; 108]);
        for unit in "Microsoft SQL Server".encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes.extend_from_slice(b"SSET");
        bytes.extend_from_slice(&[0u8; 64]);
        bytes
    }

    #[test]
    fn detects_the_mtf_descriptor_and_sql_server_marker() {
        let path = temp_file("mtf", &fake_backup());
        let probe = probe_backup_file(&path).unwrap();
        assert_eq!(probe.descriptor, MtfDescriptor::Tape);
        // "Microsoft " occupies 20 UTF-16 bytes before "SQL Server".
        assert_eq!(probe.sql_server_marker_offset, Some(132));
        assert_eq!(probe.dicm_marker_count, 0);
        assert!(probe.mtf_tokens.iter().any(|(token, _)| token == "TAPE"));
        assert!(probe
            .notes
            .iter()
            .any(|note| note.contains("database backup")));
        let _ = fs::remove_file(path);
    }

    #[test]
    fn flags_a_container_that_is_not_mtf() {
        let path = temp_file("plain", b"not a backup");
        let probe = probe_backup_file(&path).unwrap();
        assert_eq!(probe.descriptor, MtfDescriptor::Unknown);
        assert!(probe
            .notes
            .iter()
            .any(|note| note.contains("does not start with the MTF")));
        let _ = fs::remove_file(path);
    }
}
