use std::env;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use archive::ZipArchive;
use zip::result::ZipError;

use crate::archive::RayStationPayloadRef;
use crate::model::RayStationCaseMetadata;
use crate::sqlite_load::read_sqlite_payload_metadata;
use crate::zip_archive::read_archive_summary;

pub static TEMP_PAYLOAD_COUNTER: AtomicU64 = AtomicU64::new(0);

pub fn read_case_metadata_summary(
    archive_path: &Path,
) -> Result<Option<RayStationCaseMetadata>, String> {
    let Some(archive) = read_archive_summary(archive_path)? else {
        return Ok(None);
    };

    let sqlite_payloads = archive
        .payloads
        .iter()
        .filter(|payload| payload.dialect.eq_ignore_ascii_case("sqlite3"))
        .cloned()
        .collect::<Vec<_>>();

    if sqlite_payloads.is_empty() {
        return crate::legacy_archive::read_legacy_case_metadata(archive_path);
    }

    let mut metadata = RayStationCaseMetadata {
        archive,
        patient: None,
        examinations: Vec::new(),
        image_stacks: Vec::new(),
        rois: Vec::new(),
        dose_distributions: Vec::new(),
        dose_grids: Vec::new(),
        dose_values: Vec::new(),
        raw_dose_value_row_count: Some(0),
        mlc_geometries: Vec::new(),
        treatment_plans: Vec::new(),
        frame_of_reference_registrations: Vec::new(),
        structure_registrations: Vec::new(),
    };

    for payload in &sqlite_payloads {
        let temp_path = extract_payload_to_temp_file(archive_path, payload)?;
        let partial = read_sqlite_payload_metadata(&temp_path)?;
        metadata.merge(partial);
        let _ = fs::remove_file(&temp_path);
    }

    Ok(Some(metadata))
}

fn open_payload_entry<'a>(
    zip: &'a mut ZipArchive<File>,
    payload: &RayStationPayloadRef,
    archive_path: &Path,
) -> Result<zip::read::ZipFile<'a, File>, String> {
    let entry_name = if zip.index_for_name(&payload.internal_path).is_some() {
        payload.internal_path.as_str()
    } else if payload.name != payload.internal_path && zip.index_for_name(&payload.name).is_some() {
        payload.name.as_str()
    } else {
        return Err(format!(
            "Failed to read payload {} from {}: {}",
            payload.internal_path,
            archive_path.display(),
            ZipError::FileNotFound
        ));
    };

    zip.by_name(entry_name).map_err(|error| {
        format!(
            "Failed to read payload {} from {}: {}",
            payload.internal_path,
            archive_path.display(),
            error
        )
    })
}

pub fn extract_payload_to_temp_file(
    archive_path: &Path,
    payload: &RayStationPayloadRef,
) -> Result<PathBuf, String> {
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

    let mut entry = open_payload_entry(&mut zip, payload, archive_path)?;
    let temp_path = build_temp_payload_path(&payload.internal_path);
    let mut output = File::create(&temp_path).map_err(|error| {
        format!(
            "Failed to create temp RayStation payload {}: {}",
            temp_path.display(),
            error
        )
    })?;
    io::copy(&mut entry, &mut output).map_err(|error| {
        format!(
            "Failed to read payload {} from {}: {}",
            payload.internal_path,
            archive_path.display(),
            error
        )
    })?;
    Ok(temp_path)
}

fn build_temp_payload_path(seed: &str) -> PathBuf {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let counter = TEMP_PAYLOAD_COUNTER.fetch_add(1, Ordering::Relaxed);
    let sanitized = seed
        .chars()
        .map(|ch| match ch {
            '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            _ => ch,
        })
        .collect::<String>();
    env::temp_dir().join(format!(
        "pms-raystation-{}-{}-{}-{}.sqlite",
        std::process::id(),
        timestamp,
        counter,
        sanitized
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::{write::SimpleFileOptions, ZipWriter};

    #[test]
    fn decoded_payload_names_work_for_readiness_and_extraction_with_name_fallback() {
        let path = build_temp_payload_path("zip-name-fixture");
        let mut writer = ZipWriter::new(File::create(&path).unwrap());
        let content = b"SQLite format 3\0source payload";
        writer
            .start_file_with_options(SimpleFileOptions::default().name(b"data/caf\x82.sqlite"))
            .unwrap();
        writer.write_all(content).unwrap();
        writer.finish().unwrap();
        for internal_path in ["data/caf\u{e9}.sqlite", "missing.sqlite"] {
            let payload = RayStationPayloadRef {
                name: "data/caf\u{e9}.sqlite".into(),
                internal_path: internal_path.into(),
                domain_model_id: String::new(),
                dialect: "sqlite3".into(),
            };
            let summary = crate::archive::RayStationArchiveSummary {
                payloads: vec![payload.clone()],
                ..Default::default()
            };
            assert!(crate::zip_archive::has_readable_sqlite_payload(&path, &summary).unwrap());
            let extracted = extract_payload_to_temp_file(&path, &payload).unwrap();
            assert_eq!(fs::read(&extracted).unwrap(), content);
            fs::remove_file(extracted).unwrap();
        }
        fs::remove_file(path).unwrap();
    }
}
