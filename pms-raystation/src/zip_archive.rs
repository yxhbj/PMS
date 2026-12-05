use std::fs::File;
use std::io::Read;
use std::path::Path;

use pms_core::patient::{PatientEntry, PatientIdentity};
use pms_zip::ZipArchive;
use zip::result::ZipError;

use crate::archive::RayStationArchiveSummary;
use crate::header::parse_archive_header_text;

pub fn read_archive_header_text(archive_path: &Path) -> Result<Option<String>, String> {
    let file = match File::open(archive_path) {
        Ok(file) => file,
        Err(error) => {
            return Err(format!(
                "Failed to open RayStation archive {}: {}",
                archive_path.display(),
                error
            ));
        }
    };

    let mut zip = match ZipArchive::new(file) {
        Ok(zip) => zip,
        Err(ZipError::InvalidArchive(_)) | Err(ZipError::UnsupportedArchive(_)) => return Ok(None),
        Err(error) => {
            return Err(format!(
                "Failed to read ZIP container {}: {}",
                archive_path.display(),
                error
            ));
        }
    };

    let mut entry = match zip.by_name("ArchiveHeader") {
        Ok(entry) => entry,
        Err(ZipError::FileNotFound) => return Ok(None),
        Err(error) => {
            return Err(format!(
                "Failed to read ArchiveHeader from {}: {}",
                archive_path.display(),
                error
            ));
        }
    };

    let mut text = String::new();
    entry.read_to_string(&mut text).map_err(|error| {
        format!(
            "Failed to decode ArchiveHeader from {}: {}",
            archive_path.display(),
            error
        )
    })?;
    Ok(Some(text))
}

pub fn read_archive_summary(
    archive_path: &Path,
) -> Result<Option<RayStationArchiveSummary>, String> {
    if let Some(header_text) = read_archive_header_text(archive_path)? {
        let mut summary = parse_archive_header_text(&header_text)?;
        summary.archive_path = archive_path.to_path_buf();
        return Ok(Some(summary));
    }
    crate::legacy_archive::read_legacy_summary(archive_path)
}

/// Returns true when the archive uses the legacy RayStation 2.x layout
/// (`FileHeader.xml` + `MainFile.xml`) rather than the SQLite3 ArchiveHeader.
pub fn has_readable_legacy_payload(archive_path: &Path) -> Result<bool, String> {
    crate::legacy_archive::has_legacy_layout(archive_path)
}

pub fn has_readable_sqlite_payload(
    archive_path: &Path,
    summary: &RayStationArchiveSummary,
) -> Result<bool, String> {
    let file = File::open(archive_path).map_err(|error| {
        format!(
            "Failed to open RayStation archive {}: {}",
            archive_path.display(),
            error
        )
    })?;
    let mut zip = ZipArchive::new(file).map_err(|error| {
        format!(
            "Failed to read ZIP container {}: {}",
            archive_path.display(),
            error
        )
    })?;

    for payload in summary
        .payloads
        .iter()
        .filter(|payload| payload.dialect.trim().eq_ignore_ascii_case("sqlite3"))
    {
        let entry_name = if zip.index_for_name(&payload.internal_path).is_some() {
            Some(payload.internal_path.as_str())
        } else if payload.name != payload.internal_path
            && zip.index_for_name(&payload.name).is_some()
        {
            Some(payload.name.as_str())
        } else {
            None
        };
        let Some(entry_name) = entry_name else {
            continue;
        };
        let mut entry = zip.by_name(entry_name).map_err(|error| {
            format!(
                "Failed to inspect RayStation payload {} from {}: {}",
                entry_name,
                archive_path.display(),
                error
            )
        })?;
        let mut magic = [0_u8; 16];
        match entry.read_exact(&mut magic) {
            Ok(()) if &magic == b"SQLite format 3\0" => return Ok(true),
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => {}
            Err(error) => {
                return Err(format!(
                    "Failed to inspect RayStation payload {} from {}: {}",
                    entry_name,
                    archive_path.display(),
                    error
                ));
            }
        }
    }

    Ok(false)
}

pub fn list_archive_patients(
    archive_path: &Path,
    temp_dir: &Path,
) -> Result<Vec<PatientEntry>, String> {
    let Some(summary) = read_archive_summary(archive_path)? else {
        return Ok(Vec::new());
    };

    let folder_name = summary.patient_folder_name();
    let patient_id = if summary.patient.patient_id.trim().is_empty() {
        archive_path
            .file_stem()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
            .to_string()
    } else {
        summary.patient.patient_id.clone()
    };

    Ok(vec![PatientEntry::new(
        temp_dir.join(&folder_name),
        archive_path.display().to_string(),
        PatientIdentity::new(folder_name, patient_id.clone(), patient_id),
    )])
}
