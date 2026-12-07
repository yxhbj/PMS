use std::fs;
use std::path::Path;
use std::sync::Arc;

use dicom_core::value::DataSetSequence;
use dicom_core::{DataElement, PrimitiveValue, Tag, VR};
use dicom_dictionary_std::tags;
use dicom_object::{FileMetaTableBuilder, InMemDicomObject};
use serde::{Deserialize, Serialize};

use crate::{format_dicom_decimal, format_dicom_decimal_with_fraction, generate_dicom_series_uid};

const G_TRANSFER_SYNTAX_UID: &str = "1.2.840.10008.1.2";
const G_IMPLEMENTATION_CLASS_UID: &str = "1.2.826.0.1.3680043.8.498.75006884747854523615841001";
const RTDOSE_MODALITY: &str = "RTDOSE";
const RTDOSE_SOP_CLASS_UID: &str = "1.2.840.10008.5.1.4.1.1.481.2";
const RTPLAN_SOP_CLASS_UID: &str = "1.2.840.10008.5.1.4.1.1.481.5";
const RTSTRUCT_SOP_CLASS_UID: &str = "1.2.840.10008.5.1.4.1.1.481.3";
const SPECIFIC_CHARACTER_SET: &str = "ISO_IR 192";
const INSTANCE_CREATION_TIME: &str = "000000";
const MANUFACTURER: &str = "CHTech";
const PHOTOMETRIC_INTERPRETATION: &str = "MONOCHROME2";
const DOSE_UNITS: &str = "GY";
const DOSE_TYPE: &str = "PHYSICAL";
const DOSE_SUMMATION_TYPE_PLAN: &str = "PLAN";
const DOSE_SUMMATION_TYPE_BEAM: &str = "BEAM";
const DOSE_SUMMATION_TYPE_FRACTION: &str = "FRACTION";
const TISSUE_HETEROGENEITY_CORRECTION: &str = "IMAGE";
const REFERENCED_RT_PLAN_SEQUENCE_TAG: Tag = Tag(0x300C, 0x0002);
const REFERENCED_STRUCTURE_SET_SEQUENCE_TAG: Tag = Tag(0x300C, 0x0060);
const REFERENCED_BEAM_SEQUENCE_TAG: Tag = Tag(0x300C, 0x0004);
const REFERENCED_BEAM_NUMBER_TAG: Tag = Tag(0x300C, 0x0006);
const REFERENCED_FRACTION_GROUP_NUMBER_TAG: Tag = Tag(0x300C, 0x0022);
const REFERENCED_FRACTION_GROUP_SEQUENCE_TAG: Tag = Tag(0x300C, 0x0020);
const DOSE_UNITS_TAG: Tag = Tag(0x3004, 0x0002);
const DOSE_TYPE_TAG: Tag = Tag(0x3004, 0x0004);
const DOSE_SUMMATION_TYPE_TAG: Tag = Tag(0x3004, 0x000A);
const GRID_FRAME_OFFSET_VECTOR_TAG: Tag = Tag(0x3004, 0x000C);
const DOSE_GRID_SCALING_TAG: Tag = Tag(0x3004, 0x000E);
const TISSUE_HETEROGENEITY_CORRECTION_TAG: Tag = Tag(0x3004, 0x0014);

#[derive(Debug, Deserialize)]
pub struct WriteRtDoseRequest {
    pub output_file: String,
    pub dose_instance_uid: String,
    pub instance_creation_date: String,
    pub study_date: String,
    pub study_time: String,
    pub manufacturer_model_name: String,
    pub software_versions: Vec<String>,
    pub physicians_of_record: String,
    pub patient_name: String,
    pub patient_birth_date: String,
    pub patient_id: String,
    pub patient_sex: String,
    pub slice_thickness: f64,
    pub study_instance_uid: String,
    pub frame_of_reference_uid: String,
    pub study_id: String,
    pub image_position_patient: Vec<f64>,
    pub image_orientation_patient: Vec<f64>,
    pub prepare_request: PrepareRtDoseRequest,
}

#[derive(Clone, Debug, Deserialize)]
pub struct PrepareRtDoseRequest {
    pub patient_position: String,
    pub internal_anchor_mode: bool,
    pub image_orientation_patient_override: Option<Vec<f64>>,
    pub referenced_rtplan_sop_instance_uid: String,
    /// RTSTRUCT referenced by a `PLAN` dose object. Written only when known.
    #[serde(default)]
    pub referenced_struct_sop_instance_uid: Option<String>,
    pub dose_summation_type: String,
    #[serde(default = "default_tissue_heterogeneity_correction")]
    pub tissue_heterogeneity_correction: String,
    pub fraction_group_number: Option<i64>,
    pub dimensions: [usize; 3],
    pub spacing_mm: [f64; 3],
    pub image_position_patient: [f64; 3],
    pub dose_grid_origin_cm: [f64; 3],
    pub dose_grid_spacing_cm: [f64; 3],
    pub pixel_data_output_path: String,
    pub trial_prescription_dose: Option<f64>,
    pub trial_prescription_percent: Option<f64>,
    pub beams: Vec<DoseBeamInput>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct DoseBeamInput {
    pub beam_name: String,
    pub beam_number: Option<i64>,
    pub referenced_beam_number: Option<i64>,
    pub binary_file: String,
    pub prescription_point_mm: Vec<f64>,
    pub prescription_point_internal_cm: Option<Vec<f64>>,
    pub prescription_grid_index: Option<Vec<f64>>,
    pub prescription_dose: f64,
    pub number_of_fractions: f64,
    pub monitor_units: Option<f64>,
    #[serde(skip)]
    pub binary_data: Option<Arc<Vec<u8>>>,
}

#[derive(Debug, Serialize)]
pub struct PrepareRtDoseResponse {
    pub has_output: bool,
    pub dose_grid_scaling: Option<f64>,
    pub dicom_meta: DoseDicomMeta,
    pub dataset_meta: DoseDatasetMeta,
    pub diagnostics: Vec<DoseDiagnostic>,
}

#[derive(Debug, Serialize)]
pub struct DoseDicomMeta {
    pub object_metadata: Option<crate::dicom_io::RtObjectWriteMetadata>,
    pub source_study: Option<crate::dicom_io::SourceStudyMetadata>,
    pub write_conversion_content_time: bool,
    pub transfer_syntax_uid: String,
    pub implementation_class_uid: String,
    pub modality: String,
    pub sop_class_uid: String,
    pub referenced_rtplan_sop_class_uid: String,
    pub specific_character_set: String,
    pub instance_creation_time: String,
    pub manufacturer: String,
    pub image_orientation_patient: Vec<f64>,
    pub flip_pixel_array_axis0: bool,
}

#[derive(Debug, Serialize)]
pub struct DoseDatasetMeta {
    pub samples_per_pixel: i64,
    pub photometric_interpretation: String,
    pub number_of_frames: usize,
    pub rows: usize,
    pub columns: usize,
    pub pixel_spacing: Vec<f64>,
    pub bits_allocated: i64,
    pub bits_stored: i64,
    pub high_bit: i64,
    pub pixel_representation: i64,
    pub dose_units: String,
    pub dose_type: String,
    pub dose_summation_type: String,
    pub referenced_rtplan_sop_instance_uid: String,
    pub referenced_struct_sop_instance_uid: Option<String>,
    pub fraction_group_number: Option<i64>,
    pub tissue_heterogeneity_correction: String,
    pub grid_frame_offset_vector: Vec<f64>,
}

#[derive(Debug, Serialize)]
pub struct DoseDiagnostic {
    pub beam_name: String,
    pub beam_number: Option<i64>,
    pub referenced_beam_number: Option<i64>,
    pub binary_file: String,
    pub expected_size: Option<usize>,
    pub actual_size: Option<usize>,
    pub truncation_count: usize,
    pub partial_read_count: usize,
    pub lookup_mode: String,
    pub prescription_point_internal_cm: Option<Vec<f64>>,
    pub prescription_point_mm: Vec<f64>,
    pub prescription_grid_index: Option<Vec<f64>>,
    pub interpolation_in_bounds: bool,
    pub cgy_mu: Option<f64>,
    pub beam_mu: Option<f64>,
    pub used: bool,
}

#[derive(Debug, PartialEq)]
pub struct EncodedDoseGrid {
    pub dose_grid_scaling: f64,
    pub pixel_bytes: Vec<u8>,
}

fn default_tissue_heterogeneity_correction() -> String {
    TISSUE_HETEROGENEITY_CORRECTION.to_string()
}

pub fn build_prepare_meta(request: &PrepareRtDoseRequest) -> (DoseDicomMeta, DoseDatasetMeta) {
    let dose_summation_type = normalize_dose_summation_type(&request.dose_summation_type);
    let dicom_meta = DoseDicomMeta {
        object_metadata: None,
        source_study: None,
        write_conversion_content_time: false,
        transfer_syntax_uid: G_TRANSFER_SYNTAX_UID.to_string(),
        implementation_class_uid: G_IMPLEMENTATION_CLASS_UID.to_string(),
        modality: RTDOSE_MODALITY.to_string(),
        sop_class_uid: RTDOSE_SOP_CLASS_UID.to_string(),
        referenced_rtplan_sop_class_uid: RTPLAN_SOP_CLASS_UID.to_string(),
        specific_character_set: SPECIFIC_CHARACTER_SET.to_string(),
        instance_creation_time: INSTANCE_CREATION_TIME.to_string(),
        manufacturer: MANUFACTURER.to_string(),
        image_orientation_patient: request
            .image_orientation_patient_override
            .clone()
            .unwrap_or_else(|| image_orientation_patient(&request.patient_position)),
        flip_pixel_array_axis0: request.image_orientation_patient_override.is_none()
            && matches!(request.patient_position.as_str(), "FFS" | "FFP"),
    };
    let dataset_meta = DoseDatasetMeta {
        samples_per_pixel: 1,
        photometric_interpretation: PHOTOMETRIC_INTERPRETATION.to_string(),
        number_of_frames: request.dimensions[2],
        rows: request.dimensions[1],
        columns: request.dimensions[0],
        pixel_spacing: vec![request.spacing_mm[1], request.spacing_mm[0]],
        bits_allocated: 16,
        bits_stored: 16,
        high_bit: 15,
        pixel_representation: 0,
        dose_units: DOSE_UNITS.to_string(),
        dose_type: DOSE_TYPE.to_string(),
        dose_summation_type,
        referenced_rtplan_sop_instance_uid: request.referenced_rtplan_sop_instance_uid.clone(),
        referenced_struct_sop_instance_uid: request.referenced_struct_sop_instance_uid.clone(),
        fraction_group_number: request.fraction_group_number,
        tissue_heterogeneity_correction: request.tissue_heterogeneity_correction.clone(),
        grid_frame_offset_vector: (0..request.dimensions[2])
            .map(|index| (index as f64) * request.spacing_mm[2])
            .collect(),
    };

    (dicom_meta, dataset_meta)
}

pub fn prepare_preordered_rtdose_f64(
    request: &PrepareRtDoseRequest,
    preordered_values_f64: &[f64],
) -> Result<PrepareRtDoseResponse, String> {
    let (dicom_meta, dataset_meta) = build_prepare_meta(request);
    let expected_count = request.dimensions[0]
        .saturating_mul(request.dimensions[1])
        .saturating_mul(request.dimensions[2]);

    if expected_count == 0 {
        return Ok(PrepareRtDoseResponse {
            has_output: false,
            dose_grid_scaling: None,
            dicom_meta,
            dataset_meta,
            diagnostics: Vec::new(),
        });
    }

    if preordered_values_f64.len() != expected_count {
        return Err(format!(
            "Preordered RTDOSE grid size mismatch: expected {} voxels but got {}.",
            expected_count,
            preordered_values_f64.len()
        ));
    }

    let encoded = encode_dose_grid_f64(preordered_values_f64);
    write_rtdose_pixel_file(&request.pixel_data_output_path, &encoded.pixel_bytes)?;

    Ok(PrepareRtDoseResponse {
        has_output: true,
        dose_grid_scaling: Some(encoded.dose_grid_scaling),
        dicom_meta,
        dataset_meta,
        diagnostics: Vec::new(),
    })
}

pub fn prepare_source_scaled_rtdose_u32(
    request: &PrepareRtDoseRequest,
    source_pixels: &[u32],
    dose_units: &str,
    dose_grid_scaling: f64,
) -> Result<PrepareRtDoseResponse, String> {
    let (dicom_meta, mut dataset_meta) = build_prepare_meta(request);
    let expected_count = request
        .dimensions
        .iter()
        .try_fold(1usize, |total, dimension| {
            total
                .checked_mul(*dimension)
                .ok_or_else(|| "Source RTDOSE voxel count overflows usize".to_string())
        })?;
    if expected_count == 0 {
        return Err("Source RTDOSE dimensions must be positive".to_string());
    }
    if source_pixels.len() != expected_count {
        return Err(format!(
            "Source RTDOSE grid size mismatch: expected {} voxels but got {}",
            expected_count,
            source_pixels.len()
        ));
    }
    if !dose_grid_scaling.is_finite() || dose_grid_scaling <= 0.0 {
        return Err(format!(
            "Source RTDOSE DoseGridScaling must be finite and positive, got {}",
            dose_grid_scaling
        ));
    }
    let dose_units = dose_units.trim().to_ascii_uppercase();
    if !matches!(dose_units.as_str(), "GY" | "RELATIVE") {
        return Err(format!(
            "Source RTDOSE units must be GY or RELATIVE, got {:?}",
            dose_units
        ));
    }

    let byte_count = expected_count
        .checked_mul(std::mem::size_of::<u32>())
        .ok_or_else(|| "Source RTDOSE byte count overflows usize".to_string())?;
    let mut pixel_bytes = Vec::new();
    pixel_bytes
        .try_reserve_exact(byte_count)
        .map_err(|error| format!("Failed to reserve source RTDOSE pixel buffer: {}", error))?;
    for pixel in source_pixels {
        pixel_bytes.extend_from_slice(&pixel.to_le_bytes());
    }
    write_rtdose_pixel_file(&request.pixel_data_output_path, &pixel_bytes)?;

    dataset_meta.bits_allocated = 32;
    dataset_meta.bits_stored = 32;
    dataset_meta.high_bit = 31;
    dataset_meta.pixel_representation = 0;
    dataset_meta.dose_units = dose_units;
    let diagnostics = request
        .beams
        .iter()
        .map(|beam| DoseDiagnostic {
            beam_name: beam.beam_name.clone(),
            beam_number: beam.beam_number,
            referenced_beam_number: beam.referenced_beam_number,
            binary_file: String::new(),
            expected_size: None,
            actual_size: None,
            truncation_count: 0,
            partial_read_count: 0,
            lookup_mode: "source_scaled_u32".to_string(),
            prescription_point_internal_cm: None,
            prescription_point_mm: Vec::new(),
            prescription_grid_index: None,
            interpolation_in_bounds: false,
            cgy_mu: None,
            beam_mu: beam.monitor_units,
            used: true,
        })
        .collect();
    Ok(PrepareRtDoseResponse {
        has_output: true,
        dose_grid_scaling: Some(dose_grid_scaling),
        dicom_meta,
        dataset_meta,
        diagnostics,
    })
}

pub fn export_preordered_rtdose_f64(
    request: &WriteRtDoseRequest,
    preordered_values_f64: &[f64],
) -> Result<PrepareRtDoseResponse, String> {
    let prepared = prepare_preordered_rtdose_f64(&request.prepare_request, preordered_values_f64)?;
    if prepared.has_output {
        write_rtdose_file(request, &prepared)?;
    }
    Ok(prepared)
}

pub fn export_source_scaled_rtdose_u32(
    request: &WriteRtDoseRequest,
    source_pixels: &[u32],
    dose_units: &str,
    dose_grid_scaling: f64,
) -> Result<PrepareRtDoseResponse, String> {
    let prepared = prepare_source_scaled_rtdose_u32(
        &request.prepare_request,
        source_pixels,
        dose_units,
        dose_grid_scaling,
    )?;
    write_rtdose_file(request, &prepared)?;
    Ok(prepared)
}

pub fn write_rtdose_file(
    request: &WriteRtDoseRequest,
    prepared: &PrepareRtDoseResponse,
) -> Result<(), String> {
    let dicom_meta = &prepared.dicom_meta;
    let dataset_meta = &prepared.dataset_meta;
    let pixel_bytes = fs::read(&request.prepare_request.pixel_data_output_path)
        .map_err(|error| format!("Failed to read RTDOSE pixel temp file: {}", error))?;
    let pixel_bytes = if dicom_meta.flip_pixel_array_axis0 {
        flip_frame_axis0(
            &pixel_bytes,
            dataset_meta.rows,
            dataset_meta.columns,
            dataset_meta.number_of_frames,
            (dataset_meta.bits_allocated / 8) as usize,
        )
    } else {
        pixel_bytes
    };

    let mut object = InMemDicomObject::new_empty();
    put_string_inmem(
        &mut object,
        tags::SPECIFIC_CHARACTER_SET,
        VR::CS,
        dicom_meta.specific_character_set.clone(),
    );
    put_string_inmem(
        &mut object,
        tags::INSTANCE_CREATION_DATE,
        VR::DA,
        request.instance_creation_date.clone(),
    );
    put_string_inmem(
        &mut object,
        tags::INSTANCE_CREATION_TIME,
        VR::TM,
        dicom_meta.instance_creation_time.clone(),
    );
    if dicom_meta.write_conversion_content_time {
        put_string_inmem(
            &mut object,
            tags::CONTENT_DATE,
            VR::DA,
            request.instance_creation_date.clone(),
        );
        put_string_inmem(
            &mut object,
            tags::CONTENT_TIME,
            VR::TM,
            dicom_meta.instance_creation_time.clone(),
        );
    }
    put_string_inmem(
        &mut object,
        tags::SOP_CLASS_UID,
        VR::UI,
        dicom_meta.sop_class_uid.clone(),
    );
    put_string_inmem(
        &mut object,
        tags::SOP_INSTANCE_UID,
        VR::UI,
        request.dose_instance_uid.clone(),
    );
    put_string_inmem(
        &mut object,
        tags::STUDY_DATE,
        VR::DA,
        request.study_date.clone(),
    );
    put_string_inmem(
        &mut object,
        tags::STUDY_TIME,
        VR::TM,
        request.study_time.clone(),
    );
    put_string_inmem(&mut object, tags::ACCESSION_NUMBER, VR::SH, String::new());
    put_string_inmem(
        &mut object,
        tags::MODALITY,
        VR::CS,
        dicom_meta.modality.clone(),
    );
    put_string_inmem(
        &mut object,
        tags::MANUFACTURER,
        VR::LO,
        dicom_meta.manufacturer.clone(),
    );
    put_string_inmem(&mut object, tags::OPERATORS_NAME, VR::PN, String::new());
    put_string_inmem(
        &mut object,
        tags::MANUFACTURER_MODEL_NAME,
        VR::LO,
        request.manufacturer_model_name.clone(),
    );
    if !request.software_versions.is_empty() {
        put_string_inmem(
            &mut object,
            tags::SOFTWARE_VERSIONS,
            VR::LO,
            request.software_versions.join("\\"),
        );
    }
    put_string_inmem(
        &mut object,
        tags::PHYSICIANS_OF_RECORD,
        VR::PN,
        request.physicians_of_record.clone(),
    );
    put_string_inmem(
        &mut object,
        tags::PATIENT_NAME,
        VR::PN,
        request.patient_name.clone(),
    );
    put_string_inmem(
        &mut object,
        tags::PATIENT_BIRTH_DATE,
        VR::DA,
        request.patient_birth_date.clone(),
    );
    put_string_inmem(
        &mut object,
        tags::PATIENT_ID,
        VR::LO,
        request.patient_id.clone(),
    );
    put_string_inmem(
        &mut object,
        tags::PATIENT_SEX,
        VR::CS,
        request.patient_sex.clone(),
    );
    put_string_inmem(
        &mut object,
        tags::SLICE_THICKNESS,
        VR::DS,
        assigned_float_string(request.slice_thickness),
    );
    put_string_inmem(
        &mut object,
        tags::SERIES_INSTANCE_UID,
        VR::UI,
        generate_dicom_series_uid(RTDOSE_MODALITY, &request.dose_instance_uid),
    );
    put_string_inmem(
        &mut object,
        tags::STUDY_INSTANCE_UID,
        VR::UI,
        request.study_instance_uid.clone(),
    );
    put_string_inmem(
        &mut object,
        tags::FRAME_OF_REFERENCE_UID,
        VR::UI,
        request.frame_of_reference_uid.clone(),
    );
    put_string_inmem(
        &mut object,
        tags::STUDY_ID,
        VR::SH,
        request.study_id.clone(),
    );
    put_string_inmem(
        &mut object,
        tags::IMAGE_POSITION_PATIENT,
        VR::DS,
        join_assigned_float_values(&request.image_position_patient),
    );
    put_string_inmem(
        &mut object,
        tags::IMAGE_ORIENTATION_PATIENT,
        VR::DS,
        join_assigned_float_values(&request.image_orientation_patient),
    );
    put_string_inmem(
        &mut object,
        tags::POSITION_REFERENCE_INDICATOR,
        VR::LO,
        String::new(),
    );
    put_u16_inmem(
        &mut object,
        tags::SAMPLES_PER_PIXEL,
        VR::US,
        dataset_meta.samples_per_pixel as u16,
    );
    put_string_inmem(
        &mut object,
        tags::PHOTOMETRIC_INTERPRETATION,
        VR::CS,
        dataset_meta.photometric_interpretation.clone(),
    );
    put_string_inmem(
        &mut object,
        tags::NUMBER_OF_FRAMES,
        VR::IS,
        dataset_meta.number_of_frames.to_string(),
    );
    put_u16_inmem(&mut object, tags::ROWS, VR::US, dataset_meta.rows as u16);
    put_u16_inmem(
        &mut object,
        tags::COLUMNS,
        VR::US,
        dataset_meta.columns as u16,
    );
    put_string_inmem(
        &mut object,
        tags::PIXEL_SPACING,
        VR::DS,
        join_assigned_float_values(&dataset_meta.pixel_spacing),
    );
    put_u16_inmem(
        &mut object,
        tags::BITS_ALLOCATED,
        VR::US,
        dataset_meta.bits_allocated as u16,
    );
    put_u16_inmem(
        &mut object,
        tags::BITS_STORED,
        VR::US,
        dataset_meta.bits_stored as u16,
    );
    put_u16_inmem(
        &mut object,
        tags::HIGH_BIT,
        VR::US,
        dataset_meta.high_bit as u16,
    );
    put_u16_inmem(
        &mut object,
        tags::PIXEL_REPRESENTATION,
        VR::US,
        dataset_meta.pixel_representation as u16,
    );
    put_string_inmem(
        &mut object,
        DOSE_UNITS_TAG,
        VR::CS,
        dataset_meta.dose_units.clone(),
    );
    put_string_inmem(
        &mut object,
        DOSE_TYPE_TAG,
        VR::CS,
        dataset_meta.dose_type.clone(),
    );
    put_string_inmem(
        &mut object,
        DOSE_SUMMATION_TYPE_TAG,
        VR::CS,
        dataset_meta.dose_summation_type.clone(),
    );

    let referenced_plan =
        build_referenced_rtplan_item(dicom_meta, dataset_meta, &prepared.diagnostics);
    put_sequence_inmem(
        &mut object,
        REFERENCED_RT_PLAN_SEQUENCE_TAG,
        vec![referenced_plan],
    );
    if let Some(struct_uid) = dataset_meta
        .referenced_struct_sop_instance_uid
        .as_ref()
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
    {
        let mut referenced_struct = InMemDicomObject::new_empty();
        put_string_inmem(
            &mut referenced_struct,
            tags::REFERENCED_SOP_CLASS_UID,
            VR::UI,
            RTSTRUCT_SOP_CLASS_UID.to_string(),
        );
        put_string_inmem(
            &mut referenced_struct,
            tags::REFERENCED_SOP_INSTANCE_UID,
            VR::UI,
            struct_uid.to_string(),
        );
        put_sequence_inmem(
            &mut object,
            REFERENCED_STRUCTURE_SET_SEQUENCE_TAG,
            vec![referenced_struct],
        );
    }

    if !dataset_meta
        .tissue_heterogeneity_correction
        .trim()
        .is_empty()
    {
        put_string_inmem(
            &mut object,
            TISSUE_HETEROGENEITY_CORRECTION_TAG,
            VR::CS,
            dataset_meta.tissue_heterogeneity_correction.clone(),
        );
    }
    put_string_inmem(
        &mut object,
        GRID_FRAME_OFFSET_VECTOR_TAG,
        VR::DS,
        join_assigned_float_values(&dataset_meta.grid_frame_offset_vector),
    );
    object.put(DataElement::new(
        tags::FRAME_INCREMENT_POINTER,
        VR::AT,
        PrimitiveValue::Tags(vec![GRID_FRAME_OFFSET_VECTOR_TAG].into()),
    ));
    put_string_inmem(
        &mut object,
        DOSE_GRID_SCALING_TAG,
        VR::DS,
        prepared
            .dose_grid_scaling
            .map(float_string)
            .unwrap_or_else(|| "0".to_string()),
    );
    put_bytes_inmem(&mut object, tags::PIXEL_DATA, VR::OW, pixel_bytes);

    if let Some(parent) = Path::new(&request.output_file).parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|error| format!("Failed to create {}: {}", parent.display(), error))?;
        }
    }

    if let Some(study) = &dicom_meta.source_study {
        study.write_to(&mut object);
    }
    if let Some(metadata) = &dicom_meta.object_metadata {
        metadata.write_to(&mut object);
    }
    let mut file_meta = FileMetaTableBuilder::new()
        .transfer_syntax(&dicom_meta.transfer_syntax_uid)
        .media_storage_sop_class_uid(&dicom_meta.sop_class_uid)
        .media_storage_sop_instance_uid(&request.dose_instance_uid)
        .implementation_class_uid(&dicom_meta.implementation_class_uid);
    if dicom_meta.object_metadata.is_some() {
        file_meta = file_meta.implementation_version_name("PMS_RUST_01_00");
    }
    let file_object = object
        .with_meta(file_meta)
        .map_err(|error| format!("Failed to build RTDOSE file meta: {}", error))?;
    file_object
        .write_to_file(&request.output_file)
        .map_err(|error| {
            format!(
                "Failed to write RTDOSE file {}: {}",
                request.output_file, error
            )
        })?;
    Ok(())
}

pub fn write_rtdose_pixel_file(path: &str, pixel_bytes: &[u8]) -> Result<(), String> {
    fs::write(path, pixel_bytes)
        .map_err(|error| format!("Failed to write RTDOSE pixel temp file: {}", error))
}

fn flip_frame_axis0(
    pixel_bytes: &[u8],
    rows: usize,
    columns: usize,
    frames: usize,
    bytes_per_sample: usize,
) -> Vec<u8> {
    let frame_bytes = rows
        .saturating_mul(columns)
        .saturating_mul(bytes_per_sample);
    if frame_bytes == 0 || frames == 0 || pixel_bytes.len() != frame_bytes.saturating_mul(frames) {
        return pixel_bytes.to_vec();
    }
    let mut out = Vec::with_capacity(pixel_bytes.len());
    for frame_index in (0..frames).rev() {
        let start = frame_index * frame_bytes;
        out.extend_from_slice(&pixel_bytes[start..start + frame_bytes]);
    }
    out
}

fn normalize_dose_summation_type(value: &str) -> String {
    if value.eq_ignore_ascii_case(DOSE_SUMMATION_TYPE_BEAM) {
        DOSE_SUMMATION_TYPE_BEAM.to_string()
    } else if value.eq_ignore_ascii_case(DOSE_SUMMATION_TYPE_FRACTION) {
        DOSE_SUMMATION_TYPE_FRACTION.to_string()
    } else {
        DOSE_SUMMATION_TYPE_PLAN.to_string()
    }
}

fn should_write_referenced_beam_sequence(dataset_meta: &DoseDatasetMeta) -> bool {
    dataset_meta
        .dose_summation_type
        .eq_ignore_ascii_case(DOSE_SUMMATION_TYPE_BEAM)
}

fn should_write_referenced_fraction_group_sequence(dataset_meta: &DoseDatasetMeta) -> bool {
    dataset_meta
        .dose_summation_type
        .eq_ignore_ascii_case(DOSE_SUMMATION_TYPE_BEAM)
        || dataset_meta
            .dose_summation_type
            .eq_ignore_ascii_case(DOSE_SUMMATION_TYPE_FRACTION)
}

fn build_referenced_beam_item(referenced_beam_number: i64) -> InMemDicomObject {
    let mut object = InMemDicomObject::new_empty();
    put_string_inmem(
        &mut object,
        REFERENCED_BEAM_NUMBER_TAG,
        VR::IS,
        referenced_beam_number.to_string(),
    );
    object
}

fn build_referenced_beam_sequence_items(diagnostics: &[DoseDiagnostic]) -> Vec<InMemDicomObject> {
    let mut items = diagnostics
        .iter()
        .filter(|entry| entry.used)
        .filter_map(|entry| entry.referenced_beam_number)
        .map(build_referenced_beam_item)
        .collect::<Vec<_>>();

    if items.is_empty() {
        items = diagnostics
            .iter()
            .filter_map(|entry| entry.referenced_beam_number)
            .map(build_referenced_beam_item)
            .collect::<Vec<_>>();
    }

    items
}

fn build_referenced_rtplan_item(
    dicom_meta: &DoseDicomMeta,
    dataset_meta: &DoseDatasetMeta,
    diagnostics: &[DoseDiagnostic],
) -> InMemDicomObject {
    let mut referenced_plan = InMemDicomObject::new_empty();
    put_string_inmem(
        &mut referenced_plan,
        tags::REFERENCED_SOP_CLASS_UID,
        VR::UI,
        dicom_meta.referenced_rtplan_sop_class_uid.clone(),
    );
    put_string_inmem(
        &mut referenced_plan,
        tags::REFERENCED_SOP_INSTANCE_UID,
        VR::UI,
        dataset_meta.referenced_rtplan_sop_instance_uid.clone(),
    );

    if should_write_referenced_fraction_group_sequence(dataset_meta) {
        if let Some(fraction_group_number) = dataset_meta.fraction_group_number {
            let mut fraction_group = InMemDicomObject::new_empty();
            put_string_inmem(
                &mut fraction_group,
                REFERENCED_FRACTION_GROUP_NUMBER_TAG,
                VR::IS,
                fraction_group_number.to_string(),
            );
            if should_write_referenced_beam_sequence(dataset_meta) {
                let beam_items = build_referenced_beam_sequence_items(diagnostics);
                if beam_items.is_empty() {
                    return referenced_plan;
                }
                put_sequence_inmem(
                    &mut fraction_group,
                    REFERENCED_BEAM_SEQUENCE_TAG,
                    beam_items,
                );
            }
            put_sequence_inmem(
                &mut referenced_plan,
                REFERENCED_FRACTION_GROUP_SEQUENCE_TAG,
                vec![fraction_group],
            );
        }
    }

    referenced_plan
}

fn image_orientation_patient(patient_position: &str) -> Vec<f64> {
    match patient_position {
        "FFDL" => vec![0.0, 1.0, 0.0, 1.0, 0.0, 0.0],
        "FFDR" => vec![0.0, -1.0, 0.0, -1.0, 0.0, 0.0],
        "FFP" => vec![1.0, 0.0, 0.0, 0.0, -1.0, 0.0],
        "FFS" => vec![-1.0, 0.0, 0.0, 0.0, 1.0, 0.0],
        "HFDL" => vec![0.0, -1.0, 0.0, 1.0, 0.0, 0.0],
        "HFDR" => vec![0.0, 1.0, 0.0, -1.0, 0.0, 0.0],
        "HFP" => vec![-1.0, 0.0, 0.0, 0.0, -1.0, 0.0],
        _ => vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0],
    }
}

pub fn encode_dose_grid_f32(values: &[f32]) -> EncodedDoseGrid {
    let max_value = values.iter().fold(0.0f32, |left, right| left.max(*right));
    let scale = max_value / 65535.0;
    let pixel_values = if scale != 0.0 {
        values
            .iter()
            .map(|value| round_half_even_f32(*value / scale) as u16)
            .collect::<Vec<_>>()
    } else {
        vec![0u16; values.len()]
    };

    EncodedDoseGrid {
        dose_grid_scaling: scale as f64,
        pixel_bytes: encode_u16_pixel_bytes(&pixel_values),
    }
}

pub fn encode_dose_grid_f64(values: &[f64]) -> EncodedDoseGrid {
    let max_value = values.iter().fold(0.0f64, |left, right| left.max(*right));
    let scale = max_value / 65535.0;
    let pixel_values = if scale != 0.0 {
        values
            .iter()
            .map(|value| round_half_even_f64(*value / scale) as u16)
            .collect::<Vec<_>>()
    } else {
        vec![0u16; values.len()]
    };

    EncodedDoseGrid {
        dose_grid_scaling: scale,
        pixel_bytes: encode_u16_pixel_bytes(&pixel_values),
    }
}

fn encode_u16_pixel_bytes(values: &[u16]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(values.len() * 2);
    for value in values {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    bytes
}

fn round_half_even_f32(value: f32) -> f32 {
    let floor = value.floor();
    let diff = value - floor;
    if diff < 0.5 {
        floor
    } else if diff > 0.5 {
        floor + 1.0
    } else if (floor as i64) % 2 == 0 {
        floor
    } else {
        floor + 1.0
    }
}

fn round_half_even_f64(value: f64) -> f64 {
    let floor = value.floor();
    let diff = value - floor;
    if diff < 0.5 {
        floor
    } else if diff > 0.5 {
        floor + 1.0
    } else if (floor as i64) % 2 == 0 {
        floor
    } else {
        floor + 1.0
    }
}

fn put_string_inmem(object: &mut InMemDicomObject, tag: Tag, vr: VR, value: String) {
    object.put(DataElement::new(tag, vr, PrimitiveValue::from(value)));
}

fn put_u16_inmem(object: &mut InMemDicomObject, tag: Tag, vr: VR, value: u16) {
    object.put(DataElement::new(tag, vr, PrimitiveValue::from(value)));
}

fn put_bytes_inmem(object: &mut InMemDicomObject, tag: Tag, vr: VR, value: Vec<u8>) {
    object.put(DataElement::new(tag, vr, PrimitiveValue::from(value)));
}

fn put_sequence_inmem(object: &mut InMemDicomObject, tag: Tag, items: Vec<InMemDicomObject>) {
    object.put(DataElement::new(tag, VR::SQ, DataSetSequence::from(items)));
}

fn assigned_float_string(value: f64) -> String {
    format_dicom_decimal_with_fraction(value)
}

fn float_string(value: f64) -> String {
    format_dicom_decimal(value)
}

fn join_assigned_float_values(values: &[f64]) -> String {
    values
        .iter()
        .map(|value| assigned_float_string(*value))
        .collect::<Vec<_>>()
        .join("\\")
}

#[cfg(test)]
mod tests {
    use super::*;
    use dicom_object::open_file;
    use std::path::Path;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_OUTPUT_COUNTER: AtomicU64 = AtomicU64::new(1);

    fn build_test_write_request(temp_dir: &Path) -> WriteRtDoseRequest {
        let unique_id = TEST_OUTPUT_COUNTER.fetch_add(1, Ordering::Relaxed);
        let pixel_temp_path =
            temp_dir.join(format!("pms-dicom-export-rtdose-{}.pixels", unique_id));
        let output_path = temp_dir.join(format!("pms-dicom-export-rtdose-{}.dcm", unique_id));
        WriteRtDoseRequest {
            output_file: output_path.to_string_lossy().to_string(),
            dose_instance_uid: "1.2.826.0.1.3680043.8.498.1001".to_string(),
            instance_creation_date: "20260321".to_string(),
            study_date: "20260321".to_string(),
            study_time: "120000".to_string(),
            manufacturer_model_name: "PMS Test".to_string(),
            software_versions: vec!["test".to_string()],
            physicians_of_record: String::new(),
            patient_name: "Test^Patient".to_string(),
            patient_birth_date: "19700101".to_string(),
            patient_id: "TEST-001".to_string(),
            patient_sex: "O".to_string(),
            slice_thickness: 1.0,
            study_instance_uid: "1.2.826.0.1.3680043.8.498.2001".to_string(),
            frame_of_reference_uid: "1.2.826.0.1.3680043.8.498.3001".to_string(),
            study_id: "1".to_string(),
            image_position_patient: vec![0.0, 0.0, 0.0],
            image_orientation_patient: vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0],
            prepare_request: PrepareRtDoseRequest {
                patient_position: "HFS".to_string(),
                internal_anchor_mode: false,
                image_orientation_patient_override: None,
                referenced_rtplan_sop_instance_uid: "1.2.826.0.1.3680043.8.498.4001".to_string(),
                referenced_struct_sop_instance_uid: None,
                dose_summation_type: DOSE_SUMMATION_TYPE_PLAN.to_string(),
                tissue_heterogeneity_correction: TISSUE_HETEROGENEITY_CORRECTION.to_string(),
                fraction_group_number: Some(1),
                dimensions: [2, 2, 2],
                spacing_mm: [2.0, 3.0, 4.0],
                image_position_patient: [0.0, 0.0, 0.0],
                dose_grid_origin_cm: [0.0, 0.0, 0.0],
                dose_grid_spacing_cm: [0.2, 0.3, 0.4],
                pixel_data_output_path: pixel_temp_path.to_string_lossy().to_string(),
                trial_prescription_dose: None,
                trial_prescription_percent: None,
                beams: Vec::new(),
            },
        }
    }

    fn cleanup(request: &WriteRtDoseRequest) {
        let _ = std::fs::remove_file(&request.output_file);
        let _ = std::fs::remove_file(&request.prepare_request.pixel_data_output_path);
    }

    #[test]
    fn export_rtdose_reopens_with_identity_geometry_scaling_and_nonzero_pixels() {
        let temp_dir = std::env::temp_dir();
        let request = build_test_write_request(&temp_dir);
        cleanup(&request);

        let response =
            export_preordered_rtdose_f64(&request, &[0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0])
                .unwrap();
        assert!(response.has_output);

        let object = open_file(&request.output_file).unwrap();
        assert_eq!(
            object
                .element(tags::SOP_INSTANCE_UID)
                .unwrap()
                .to_str()
                .unwrap(),
            request.dose_instance_uid
        );
        assert_eq!(
            object
                .element(tags::NUMBER_OF_FRAMES)
                .unwrap()
                .to_str()
                .unwrap(),
            "2"
        );
        assert_eq!(
            object.element(tags::ROWS).unwrap().to_int::<u16>().unwrap(),
            2
        );
        assert_eq!(
            object
                .element(tags::COLUMNS)
                .unwrap()
                .to_int::<u16>()
                .unwrap(),
            2
        );
        let scaling: f64 = object
            .element(DOSE_GRID_SCALING_TAG)
            .unwrap()
            .to_str()
            .unwrap()
            .parse()
            .unwrap();
        assert!((scaling - 7.0_f64 / 65535.0).abs() < 1e-15);
        let pixel_bytes = object
            .element(tags::PIXEL_DATA)
            .unwrap()
            .to_bytes()
            .unwrap();
        assert_eq!(pixel_bytes.len(), 16);
        assert!(pixel_bytes
            .as_chunks::<2>()
            .0
            .iter()
            .any(|bytes| *bytes != [0, 0]));

        cleanup(&request);
    }

    #[test]
    fn export_beam_rtdose_writes_fraction_group_and_referenced_beam_sequences() {
        let temp_dir = std::env::temp_dir();
        let mut request = build_test_write_request(&temp_dir);
        request.prepare_request.dose_summation_type = DOSE_SUMMATION_TYPE_BEAM.to_string();
        request.prepare_request.beams.push(DoseBeamInput {
            beam_name: "Beam1".to_string(),
            beam_number: Some(1),
            referenced_beam_number: Some(7),
            binary_file: String::new(),
            prescription_point_mm: Vec::new(),
            prescription_point_internal_cm: None,
            prescription_grid_index: None,
            prescription_dose: 0.0,
            number_of_fractions: 1.0,
            monitor_units: Some(1.0),
            binary_data: None,
        });
        cleanup(&request);

        let mut response = prepare_source_scaled_rtdose_u32(
            &request.prepare_request,
            &[1, 2, 3, 4, 5, 6, 7, 8],
            "RELATIVE",
            1.0e-6,
        )
        .unwrap();
        response.dicom_meta.write_conversion_content_time = true;
        response.dicom_meta.instance_creation_time = "123456".to_string();
        response.dicom_meta.object_metadata = Some(crate::dicom_io::RtObjectWriteMetadata {
            series_instance_uid: Some("1.2.3.900".to_string()),
            instance_number: Some(2),
            study_description: "Source comment".to_string(),
            ..Default::default()
        });
        write_rtdose_file(&request, &response).unwrap();
        let object = open_file(&request.output_file).unwrap();
        assert_eq!(
            object
                .element(tags::CONTENT_TIME)
                .unwrap()
                .to_str()
                .unwrap(),
            "123456"
        );
        assert_eq!(
            object
                .element(tags::CONTENT_DATE)
                .unwrap()
                .to_str()
                .unwrap(),
            request.instance_creation_date
        );
        assert_eq!(
            object
                .element(tags::SERIES_INSTANCE_UID)
                .unwrap()
                .to_str()
                .unwrap(),
            "1.2.3.900"
        );
        assert_eq!(
            object
                .element(tags::SERIES_NUMBER)
                .unwrap()
                .to_str()
                .unwrap(),
            "1"
        );
        assert_eq!(
            object
                .element(tags::INSTANCE_NUMBER)
                .unwrap()
                .to_str()
                .unwrap(),
            "2"
        );
        assert_eq!(
            object
                .element(tags::STUDY_DESCRIPTION)
                .unwrap()
                .to_str()
                .unwrap(),
            "Source comment"
        );
        let plan_items = object
            .element(REFERENCED_RT_PLAN_SEQUENCE_TAG)
            .unwrap()
            .items()
            .unwrap();
        let fraction_items = plan_items[0]
            .element(REFERENCED_FRACTION_GROUP_SEQUENCE_TAG)
            .unwrap()
            .items()
            .unwrap();
        let beam_items = fraction_items[0]
            .element(REFERENCED_BEAM_SEQUENCE_TAG)
            .unwrap()
            .items()
            .unwrap();
        assert_eq!(
            fraction_items[0]
                .element(REFERENCED_FRACTION_GROUP_NUMBER_TAG)
                .unwrap()
                .to_str()
                .unwrap(),
            "1"
        );
        assert!(fraction_items[0].element(Tag(0x300A, 0x0071)).is_err());
        assert_eq!(
            beam_items[0]
                .element(REFERENCED_BEAM_NUMBER_TAG)
                .unwrap()
                .to_str()
                .unwrap(),
            "7"
        );

        cleanup(&request);
    }

    #[test]
    fn prepare_preordered_rtdose_rejects_voxel_count_mismatch() {
        let temp_dir = std::env::temp_dir();
        let request = build_test_write_request(&temp_dir);
        let error =
            prepare_preordered_rtdose_f64(&request.prepare_request, &[0.0, 1.0]).unwrap_err();
        assert!(error.contains("expected 8 voxels"));
        assert!(error.contains("got 2"));
        cleanup(&request);
    }

    #[test]
    fn source_scaled_rtdose_preserves_little_endian_pixels_scaling_and_units() {
        let temp_dir = std::env::temp_dir();
        let request = build_test_write_request(&temp_dir);
        cleanup(&request);
        let response = export_source_scaled_rtdose_u32(
            &request,
            &[0x0102_0304, 0xA0B0_C0D0, 0, 1, 2, 3, 4, 5],
            "RELATIVE",
            1.0e-6,
        )
        .unwrap();
        assert_eq!(response.dose_grid_scaling, Some(1.0e-6));
        assert_eq!(response.dataset_meta.dose_units, "RELATIVE");
        assert_eq!(response.dataset_meta.bits_allocated, 32);
        let pixel_bytes = std::fs::read(&request.prepare_request.pixel_data_output_path).unwrap();
        assert_eq!(
            &pixel_bytes[..8],
            [0x04, 0x03, 0x02, 0x01, 0xD0, 0xC0, 0xB0, 0xA0]
        );
        let object = open_file(&request.output_file).unwrap();
        assert_eq!(
            object.element(DOSE_UNITS_TAG).unwrap().to_str().unwrap(),
            "RELATIVE"
        );
        cleanup(&request);
    }
}
