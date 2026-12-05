//! RayStation source-image export orchestration helpers.
//!
//! These helpers read source DICOM metadata out of an already-resolved
//! RayStation image payload and translate it into neutral export-model
//! structures (`ExportImageSliceRef`/`ExportImageLookupEntry`), plus a thin
//! decode-blocker gate. They are orchestration (they name export-model types),
//! so they live in `pms-convert` rather than in `raystation-reader`.

use std::fs;
use std::path::{Path, PathBuf};

use dicom_core::{DataElement, PrimitiveValue, VR};
use dicom_dictionary_std::tags;
use dicom_object::DefaultDicomObject;

use pms_raystation::dicom_util::{read_dicom_multi_float, read_dicom_string};
use pms_raystation::image_decode::{open_dicom_bytes_lossy, resolve_raystation_image_payload};
use pms_raystation::image_payload::per_slice_pixel_bytes;
use pms_raystation::model::{DicomDatasetShape, RayStationImageStack};

use crate::export_model::{ExportImageInput, ExportImageLookupEntry, ExportImageSliceRef};
use pms_core::patient::PatientMeta;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RayStationSourceDicomImageMetadata {
    pub study_date: String,
    pub study_time: String,
    pub study_instance_uid: String,
    pub frame_of_reference_uid: String,
    pub series_instance_uid: String,
    pub slice_refs: Vec<ExportImageSliceRef>,
    pub dicom_slice_lookup: Vec<ExportImageLookupEntry>,
}

pub fn raystation_image_export_decode_blockers(
    archive_path: &Path,
    image_stack: &RayStationImageStack,
) -> Vec<String> {
    match resolve_raystation_image_payload(archive_path, image_stack) {
        Ok(_) => Vec::new(),
        Err(error) => vec![format!("RayStation image payload decode failed: {}", error)],
    }
}

pub fn raystation_image_source_dicom_metadata(
    archive_path: &Path,
    image_stack: &RayStationImageStack,
) -> Result<Option<RayStationSourceDicomImageMetadata>, String> {
    if !image_stack.has_dicom_dataset_payload {
        return Ok(None);
    }

    let resolved = resolve_raystation_image_payload(archive_path, image_stack)?;
    let mut metadata = RayStationSourceDicomImageMetadata::default();

    for (slice_index, dataset_bytes) in resolved.slice_datasets.iter().enumerate() {
        let object = open_dicom_bytes_lossy(dataset_bytes, slice_index)?;
        if metadata.study_date.is_empty() {
            metadata.study_date = read_dicom_string(&object, tags::STUDY_DATE).unwrap_or_default();
        }
        if metadata.study_time.is_empty() {
            metadata.study_time = read_dicom_string(&object, tags::STUDY_TIME).unwrap_or_default();
        }
        if metadata.study_instance_uid.is_empty() {
            metadata.study_instance_uid =
                read_dicom_string(&object, tags::STUDY_INSTANCE_UID).unwrap_or_default();
        }
        if metadata.frame_of_reference_uid.is_empty() {
            metadata.frame_of_reference_uid =
                read_dicom_string(&object, tags::FRAME_OF_REFERENCE_UID).unwrap_or_default();
        }
        if metadata.series_instance_uid.is_empty() {
            metadata.series_instance_uid =
                read_dicom_string(&object, tags::SERIES_INSTANCE_UID).unwrap_or_default();
        }

        let instance_uid = read_dicom_string(&object, tags::SOP_INSTANCE_UID)
            .or_else(|| {
                image_stack
                    .imported_dicom_slice_uids
                    .get(slice_index)
                    .cloned()
            })
            .unwrap_or_default();
        let sop_class_uid = read_dicom_string(&object, tags::SOP_CLASS_UID).unwrap_or_default();
        let table_position = image_stack.slice_positions_cm.get(slice_index).copied();
        let image_position_patient =
            read_dicom_multi_float(&object, tags::IMAGE_POSITION_PATIENT).unwrap_or_default();
        let z_mm = image_position_patient
            .get(2)
            .copied()
            .or_else(|| table_position.map(|value| value * 10.0))
            .unwrap_or(slice_index as f64);

        metadata.slice_refs.push(ExportImageSliceRef {
            sop_class_uid,
            instance_uid: instance_uid.clone(),
            table_position,
        });
        metadata.dicom_slice_lookup.push(ExportImageLookupEntry {
            z_mm,
            instance_uid,
            table_position: table_position.unwrap_or(z_mm / 10.0),
            image_position_patient,
            source_index: slice_index,
        });
    }

    metadata
        .dicom_slice_lookup
        .sort_by(|left, right| left.z_mm.total_cmp(&right.z_mm));

    if metadata.study_date.is_empty()
        && metadata.study_time.is_empty()
        && metadata.study_instance_uid.is_empty()
        && metadata.frame_of_reference_uid.is_empty()
        && metadata.series_instance_uid.is_empty()
        && metadata.slice_refs.is_empty()
        && metadata.dicom_slice_lookup.is_empty()
    {
        return Ok(None);
    }

    Ok(Some(metadata))
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RayStationImageExportResult {
    pub output_files: Vec<PathBuf>,
}

pub fn export_raystation_image_set(
    archive_path: &Path,
    image_stack: &RayStationImageStack,
    export_input: &ExportImageInput,
    patient_meta: &PatientMeta,
    output_dir: &Path,
) -> Result<RayStationImageExportResult, String> {
    let resolved = resolve_raystation_image_payload(archive_path, image_stack)?;
    fs::create_dir_all(output_dir).map_err(|error| {
        format!(
            "Failed to create RayStation image output dir {}: {}",
            output_dir.display(),
            error
        )
    })?;

    let stage_dir = output_dir.join(format!(
        ".rust_rs_image_stage_{}",
        export_input.image_set_id
    ));
    reset_raystation_stage_dir(&stage_dir)?;

    let bytes_per_slice = per_slice_pixel_bytes(&resolved.shape).ok_or_else(|| {
        "RayStation image shape does not produce a valid per-slice pixel size".to_string()
    })?;
    let mut output_files = Vec::new();

    for (slice_index, dataset_bytes) in resolved.slice_datasets.iter().enumerate() {
        let pixel_start = slice_index
            .checked_mul(bytes_per_slice)
            .ok_or_else(|| "RayStation pixel chunk offset overflow".to_string())?;
        let pixel_end = pixel_start
            .checked_add(bytes_per_slice)
            .ok_or_else(|| "RayStation pixel chunk length overflow".to_string())?;
        let pixel_bytes = resolved
            .pixel_data
            .get(pixel_start..pixel_end)
            .ok_or_else(|| {
                format!(
                    "RayStation pixel payload is shorter than expected for slice {}",
                    slice_index
                )
            })?;

        let mut object = open_dicom_bytes_lossy(dataset_bytes, slice_index)?;
        populate_raystation_image_slice(
            &mut object,
            export_input,
            patient_meta,
            &resolved.shape,
            pixel_bytes,
            slice_index,
        )?;

        let output_name = format!(
            "{}.{}.{}.dcm",
            preferred_raystation_modality(&resolved.shape, export_input),
            export_input.image_set_id,
            slice_index + 1,
        );
        let output_path = stage_dir.join(output_name);
        object.write_to_file(&output_path).map_err(|error| {
            format!(
                "Failed to write reconstructed RayStation slice {}: {}",
                output_path.display(),
                error
            )
        })?;
        output_files.push(output_path);
    }

    commit_raystation_stage_dir(&stage_dir, output_dir)
}

fn populate_raystation_image_slice(
    object: &mut DefaultDicomObject,
    export_input: &ExportImageInput,
    patient_meta: &PatientMeta,
    shape: &DicomDatasetShape,
    pixel_bytes: &[u8],
    slice_index: usize,
) -> Result<(), String> {
    put_string_if_missing(
        object,
        tags::PATIENT_NAME,
        VR::PN,
        patient_meta.dicom_person_name(),
    );
    put_string_if_missing(
        object,
        tags::PATIENT_ID,
        VR::LO,
        patient_meta.canonical_patient_id().to_string(),
    );
    put_string_if_missing(
        object,
        tags::PATIENT_BIRTH_DATE,
        VR::DA,
        patient_meta.normalized_birth_date(),
    );
    put_string_if_missing(object, tags::PATIENT_SEX, VR::CS, patient_meta.dicom_sex());
    put_string_if_missing(
        object,
        tags::MODALITY,
        VR::CS,
        preferred_raystation_modality(shape, export_input),
    );
    put_string_if_missing(
        object,
        tags::STUDY_INSTANCE_UID,
        VR::UI,
        export_input.study_instance_uid.clone(),
    );
    put_string_if_missing(
        object,
        tags::SERIES_INSTANCE_UID,
        VR::UI,
        export_input.referenced_series_instance_uid.clone(),
    );
    put_string_if_missing(
        object,
        tags::FRAME_OF_REFERENCE_UID,
        VR::UI,
        export_input.frame_of_reference_uid.clone(),
    );
    put_string_if_missing(
        object,
        tags::PATIENT_POSITION,
        VR::CS,
        export_input.patient_position.clone(),
    );

    if let Some(slice_ref) = export_input.slice_refs.get(slice_index) {
        put_string_if_missing(
            object,
            tags::SOP_INSTANCE_UID,
            VR::UI,
            slice_ref.instance_uid.clone(),
        );
        put_string_if_missing(
            object,
            tags::SOP_CLASS_UID,
            VR::UI,
            slice_ref.sop_class_uid.clone(),
        );
    }
    put_string_if_missing(
        object,
        tags::INSTANCE_NUMBER,
        VR::IS,
        (slice_index + 1).to_string(),
    );
    put_u16_if_missing(object, tags::ROWS, VR::US, shape.rows as u16);
    put_u16_if_missing(object, tags::COLUMNS, VR::US, shape.columns as u16);
    put_u16_if_missing(
        object,
        tags::SAMPLES_PER_PIXEL,
        VR::US,
        shape.samples_per_pixel.max(1) as u16,
    );
    put_u16_if_missing(
        object,
        tags::BITS_ALLOCATED,
        VR::US,
        shape.bits_allocated.max(1) as u16,
    );
    put_string_if_missing(
        object,
        tags::PHOTOMETRIC_INTERPRETATION,
        VR::CS,
        "MONOCHROME2".to_string(),
    );
    object.put(DataElement::new(
        tags::PIXEL_DATA,
        VR::OW,
        PrimitiveValue::from(pixel_bytes.to_vec()),
    ));
    Ok(())
}

fn preferred_raystation_modality(
    shape: &DicomDatasetShape,
    export_input: &ExportImageInput,
) -> String {
    if !shape.modality.trim().is_empty() {
        shape.modality.clone()
    } else if !export_input.modality.trim().is_empty() {
        export_input.modality.clone()
    } else {
        "CT".to_string()
    }
}

fn put_string_if_missing(
    object: &mut DefaultDicomObject,
    tag: dicom_core::Tag,
    vr: VR,
    value: String,
) {
    if value.trim().is_empty() {
        return;
    }
    let is_missing = object
        .element(tag)
        .ok()
        .and_then(|element| element.to_str().ok())
        .map(|text| text.trim().is_empty())
        .unwrap_or(true);
    if is_missing {
        object.put(DataElement::new(tag, vr, PrimitiveValue::from(value)));
    }
}

fn put_u16_if_missing(object: &mut DefaultDicomObject, tag: dicom_core::Tag, vr: VR, value: u16) {
    let is_missing = object
        .element(tag)
        .ok()
        .and_then(|element| element.to_int::<u16>().ok())
        .map(|existing| existing == 0)
        .unwrap_or(true);
    if is_missing {
        object.put(DataElement::new(tag, vr, PrimitiveValue::from(value)));
    }
}

fn reset_raystation_stage_dir(path: &Path) -> Result<(), String> {
    if path.exists() {
        fs::remove_dir_all(path)
            .map_err(|error| format!("Failed to reset {}: {}", path.display(), error))?;
    }
    fs::create_dir_all(path)
        .map_err(|error| format!("Failed to create {}: {}", path.display(), error))
}

fn commit_raystation_stage_dir(
    stage_dir: &Path,
    output_dir: &Path,
) -> Result<RayStationImageExportResult, String> {
    let mut output_files = Vec::new();
    for entry in fs::read_dir(stage_dir)
        .map_err(|error| format!("Failed to read {}: {}", stage_dir.display(), error))?
    {
        let entry = entry
            .map_err(|error| format!("Failed to access staged RayStation image file: {}", error))?;
        let destination = output_dir.join(entry.file_name());
        fs::rename(entry.path(), &destination).map_err(|error| {
            format!(
                "Failed to move {} to {}: {}",
                entry.path().display(),
                destination.display(),
                error
            )
        })?;
        output_files.push(destination);
    }
    let _ = fs::remove_dir_all(stage_dir);
    Ok(RayStationImageExportResult { output_files })
}
