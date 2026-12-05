use std::env;
use std::fs;
use std::path::Path;
use std::sync::atomic::Ordering;

use dicom_dictionary_std::{tags, uids};
use dicom_object::file::ReadPreamble;
use dicom_object::{
    open_file, DefaultDicomObject, DicomCollectorOptions, FileMetaTableBuilder, InMemDicomObject,
};
use rusqlite::{Connection, OpenFlags};

use crate::dicom_util::{probe_dicom_string, probe_dicom_usize, read_dicom_multi_float};
use crate::image_payload::{
    extract_binaryformatter_jagged_byte_arrays, gzip_payload_candidates, image_stack_slice_count,
    per_slice_pixel_bytes, raystation_uses_spatial_pixel_dataset_order, select_exact_pixel_payload,
};
use crate::model::{
    DicomDatasetShape, RayStationImagePayloadRecord, RayStationImageStack,
    ResolvedRayStationImagePayload,
};
use crate::payload_io::{extract_payload_to_temp_file, TEMP_PAYLOAD_COUNTER};
use crate::sqlite_load::{load_image_payload_records, snappy_payload_candidates};
use crate::zip_archive::read_archive_summary;

const G_IMPLEMENTATION_CLASS_UID: &str = "1.2.826.0.1.3680043.8.498.75006884747854523615841001";

/// Resolve the decoded per-slice DICOM datasets + pixel payload for a RayStation
/// image stack from the archive's SQLite payloads.
pub fn resolve_raystation_image_payload(
    archive_path: &Path,
    image_stack: &RayStationImageStack,
) -> Result<ResolvedRayStationImagePayload, String> {
    let Some(archive) = read_archive_summary(archive_path)? else {
        return Err(format!(
            "{} is not a recognized RayStation archive",
            archive_path.display()
        ));
    };

    let sqlite_payloads = archive
        .payloads
        .iter()
        .filter(|payload| payload.dialect.eq_ignore_ascii_case("sqlite3"))
        .cloned()
        .collect::<Vec<_>>();
    if sqlite_payloads.is_empty() {
        return crate::legacy_archive::resolve_legacy_image_payload(archive_path, image_stack);
    }
    let mut last_error = None;

    for payload in &sqlite_payloads {
        let temp_path = extract_payload_to_temp_file(archive_path, payload)?;
        let result = (|| {
            let connection =
                Connection::open_with_flags(&temp_path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(
                    |error| format!("Failed to open {}: {}", temp_path.display(), error),
                )?;
            let records = load_image_payload_records(&connection)?;
            for record in records {
                if record.image_stack != *image_stack {
                    continue;
                }
                return decode_raystation_image_payload_record(
                    &record,
                    image_stack_slice_count(image_stack),
                    &archive.application_version,
                );
            }
            Err("matching RS_ImageStack payload row not found in SQLite payload".to_string())
        })();
        let _ = fs::remove_file(&temp_path);

        match result {
            Ok(value) => return Ok(value),
            Err(error) => last_error = Some(error),
        }
    }

    Err(last_error.unwrap_or_else(|| {
        "matching RS_ImageStack payload row not found in RayStation archive".to_string()
    }))
}

pub fn decode_raystation_image_payload_record(
    record: &RayStationImagePayloadRecord,
    expected_slice_count: Option<usize>,
    application_version: &str,
) -> Result<ResolvedRayStationImagePayload, String> {
    if record.dicom_dataset_payload.is_empty() {
        return Err("image stack has no DicomDataSet payload".to_string());
    }
    if record.pixel_data_payload.is_empty() {
        return Err("image stack has no PixelData payload".to_string());
    }

    let (slice_datasets, shape) = decode_raystation_dataset_slice_collection(
        &record.dicom_dataset_payload,
        expected_slice_count,
    )?;
    let slice_datasets =
        reorder_raystation_slice_datasets_for_pixel_payload(application_version, slice_datasets)?;
    let bytes_per_slice = per_slice_pixel_bytes(&shape).ok_or_else(|| {
        "decoded DICOM dataset shape does not yield a valid pixel stride".to_string()
    })?;
    let expected_total = bytes_per_slice
        .checked_mul(slice_datasets.len())
        .ok_or_else(|| "decoded RayStation image payload size overflow".to_string())?;
    let pixel_data = select_exact_pixel_payload(&record.pixel_data_payload, expected_total)
        .ok_or_else(|| {
            format!(
                "unable to find PixelData payload candidate with exact decoded size {}",
                expected_total
            )
        })?;

    Ok(ResolvedRayStationImagePayload {
        slice_datasets,
        pixel_data,
        shape,
    })
}

fn reorder_raystation_slice_datasets_for_pixel_payload(
    application_version: &str,
    slice_datasets: Vec<Vec<u8>>,
) -> Result<Vec<Vec<u8>>, String> {
    if !raystation_uses_spatial_pixel_dataset_order(application_version) {
        return Ok(slice_datasets);
    }

    let mut positioned = Vec::with_capacity(slice_datasets.len());
    for (index, bytes) in slice_datasets.into_iter().enumerate() {
        let object = open_dicom_bytes_lossy(&bytes, index)?;
        let position = read_dicom_multi_float(&object, tags::IMAGE_POSITION_PATIENT)
            .filter(|values| values.len() >= 3)
            .ok_or_else(|| {
                format!(
                    "RayStation 3.99 slice {} has no valid ImagePositionPatient",
                    index
                )
            })?;
        let orientation = read_dicom_multi_float(&object, tags::IMAGE_ORIENTATION_PATIENT)
            .filter(|values| values.len() >= 6)
            .ok_or_else(|| {
                format!(
                    "RayStation 3.99 slice {} has no valid ImageOrientationPatient",
                    index
                )
            })?;
        let normal = [
            orientation[1] * orientation[5] - orientation[2] * orientation[4],
            orientation[2] * orientation[3] - orientation[0] * orientation[5],
            orientation[0] * orientation[4] - orientation[1] * orientation[3],
        ];
        let projection =
            position[0] * normal[0] + position[1] * normal[1] + position[2] * normal[2];
        if !projection.is_finite() {
            return Err(format!(
                "RayStation 3.99 slice {} has an invalid spatial projection",
                index
            ));
        }
        positioned.push((projection, index, bytes));
    }
    positioned.sort_by(|left, right| {
        left.0
            .total_cmp(&right.0)
            .then_with(|| left.1.cmp(&right.1))
    });
    Ok(positioned.into_iter().map(|(_, _, bytes)| bytes).collect())
}

fn decode_raystation_dataset_slice_collection(
    bytes: &[u8],
    expected_slice_count: Option<usize>,
) -> Result<(Vec<Vec<u8>>, DicomDatasetShape), String> {
    let mut fallback = None;
    let max_arrays = expected_slice_count.unwrap_or(2048).max(8);

    for candidate in snappy_payload_candidates(bytes) {
        for gzip_candidate in gzip_payload_candidates(&candidate) {
            let arrays = extract_binaryformatter_jagged_byte_arrays(&gzip_candidate, max_arrays);
            if arrays.is_empty() {
                continue;
            }
            let Some(shape) = inspect_dicom_dataset_shape(&arrays[0]) else {
                continue;
            };

            if expected_slice_count == Some(arrays.len()) || expected_slice_count.is_none() {
                return Ok((arrays, shape));
            }
            if fallback.is_none() {
                fallback = Some((arrays, shape));
            }
        }
    }

    fallback.ok_or_else(|| {
        "unable to decode RayStation DicomDataSet payload into stripped per-slice datasets"
            .to_string()
    })
}

pub fn open_dicom_bytes_lossy(
    bytes: &[u8],
    slice_index: usize,
) -> Result<DefaultDicomObject, String> {
    let temp_path = env::temp_dir().join(format!(
        "pms-raystation-export-slice-{}-{}-{}.bin",
        std::process::id(),
        TEMP_PAYLOAD_COUNTER.fetch_add(1, Ordering::Relaxed),
        slice_index
    ));
    fs::write(&temp_path, bytes).map_err(|error| {
        format!(
            "Failed to stage stripped RayStation dataset {}: {}",
            temp_path.display(),
            error
        )
    })?;
    let result = open_dicom_file_lossy(&temp_path);
    let _ = fs::remove_file(&temp_path);
    result
}

fn open_dicom_file_lossy(path: &Path) -> Result<DefaultDicomObject, String> {
    if let Ok(object) = open_file(path) {
        return Ok(object);
    }

    for transfer_syntax in [
        uids::EXPLICIT_VR_LITTLE_ENDIAN,
        uids::IMPLICIT_VR_LITTLE_ENDIAN,
    ] {
        for read_preamble in [ReadPreamble::Always, ReadPreamble::Never] {
            let mut collector = match DicomCollectorOptions::new()
                .read_preamble(read_preamble)
                .expected_ts(transfer_syntax)
                .open_file(path)
            {
                Ok(value) => value,
                Err(_) => continue,
            };
            let mut dataset = InMemDicomObject::new_empty();
            if collector.read_dataset_to_end(&mut dataset).is_err() {
                continue;
            }
            let sop_class_uid = match dataset
                .element(tags::SOP_CLASS_UID)
                .ok()
                .and_then(|value| value.to_str().ok().map(|text| text.trim().to_string()))
                .filter(|value| !value.is_empty())
            {
                Some(value) => value,
                None => continue,
            };
            let sop_instance_uid = match dataset
                .element(tags::SOP_INSTANCE_UID)
                .ok()
                .and_then(|value| value.to_str().ok().map(|text| text.trim().to_string()))
                .filter(|value| !value.is_empty())
            {
                Some(value) => value,
                None => continue,
            };
            if let Ok(object) = dataset.with_meta(
                FileMetaTableBuilder::new()
                    .transfer_syntax(transfer_syntax)
                    .media_storage_sop_class_uid(&sop_class_uid)
                    .media_storage_sop_instance_uid(&sop_instance_uid)
                    .implementation_class_uid(G_IMPLEMENTATION_CLASS_UID),
            ) {
                return Ok(object);
            }
        }
    }

    Err(format!(
        "Failed to open embedded DICOM {} with lossy fallback",
        path.display()
    ))
}

fn inspect_dicom_dataset_shape(bytes: &[u8]) -> Option<DicomDatasetShape> {
    let object = open_dicom_bytes_lossy(bytes, 0).ok()?;
    Some(DicomDatasetShape {
        modality: probe_dicom_string(&object, tags::MODALITY),
        rows: probe_dicom_usize(&object, tags::ROWS).unwrap_or(0),
        columns: probe_dicom_usize(&object, tags::COLUMNS).unwrap_or(0),
        frames: probe_dicom_usize(&object, tags::NUMBER_OF_FRAMES).unwrap_or(1),
        samples_per_pixel: probe_dicom_usize(&object, tags::SAMPLES_PER_PIXEL).unwrap_or(1),
        bits_allocated: probe_dicom_usize(&object, tags::BITS_ALLOCATED).unwrap_or(16),
    })
}
