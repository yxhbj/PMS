use std::path::PathBuf;

use dicom_core::{DataElement, PrimitiveValue, VR};
use dicom_dictionary_std::tags;
use dicom_object::{FileMetaTableBuilder, InMemDicomObject};

use crate::{format_dicom_decimal, validate_dicom_uid};

const IMPLICIT_VR_LITTLE_ENDIAN: &str = "1.2.840.10008.1.2";
const IMPLEMENTATION_CLASS_UID: &str = "1.2.826.0.1.3680043.8.498.75006884747854523615841001";
pub const CT_IMAGE_SOP_CLASS_UID: &str = "1.2.840.10008.5.1.4.1.1.2";

#[derive(Clone, Debug)]
pub struct CtSliceWriteRequest {
    pub output_file: PathBuf,
    pub sop_instance_uid: String,
    pub study_instance_uid: String,
    pub series_instance_uid: String,
    pub frame_of_reference_uid: String,
    pub patient_name: String,
    pub patient_id: String,
    pub patient_birth_date: String,
    pub patient_sex: String,
    pub patient_position: Option<String>,
    pub position_reference_indicator: String,
    pub acquisition_number: Option<i32>,
    pub kvp: Option<f64>,
    pub study_date: String,
    pub study_time: String,
    pub series_date: Option<String>,
    pub acquisition_date: String,
    pub acquisition_time: String,
    pub study_id: String,
    pub accession_number: String,
    pub referring_physician_name: String,
    pub study_description: String,
    pub series_description: String,
    pub derivation_description: String,
    pub series_number: i32,
    pub instance_number: i32,
    pub image_position_patient: [f64; 3],
    pub image_orientation_patient: [f64; 6],
    pub pixel_spacing: [f64; 2],
    pub slice_thickness: f64,
    pub slice_location: Option<f64>,
    pub rows: u16,
    pub columns: u16,
    pub bits_allocated: u16,
    pub bits_stored: u16,
    pub high_bit: u16,
    pub pixel_representation: u16,
    pub rescale_intercept: f64,
    pub rescale_slope: f64,
    pub window_center: Option<f64>,
    pub window_width: Option<f64>,
    pub pixel_data: Vec<u8>,
}

#[derive(Clone, Debug, Default)]
pub struct CtAcquisitionMetadata {
    pub body_part_examined: Option<String>,
    pub scan_options: Option<String>,
    pub data_collection_diameter: Option<f64>,
    pub reconstruction_diameter: Option<f64>,
    pub source_detector_distance: Option<f64>,
    pub source_patient_distance: Option<f64>,
    pub gantry_tilt: Option<f64>,
    pub rotation_direction: Option<String>,
    pub exposure_time: Option<i32>,
    pub x_ray_tube_current: Option<i32>,
    pub exposure: Option<i32>,
    pub filter_type: Option<String>,
    pub generator_power: Option<i32>,
    pub focal_spot: Option<f64>,
    pub convolution_kernel: Option<String>,
}

pub fn write_ct_slice(request: &CtSliceWriteRequest) -> Result<PathBuf, String> {
    write_ct_slice_with_acquisition(request, &CtAcquisitionMetadata::default())
}

pub fn write_ct_slice_with_acquisition(
    request: &CtSliceWriteRequest,
    acquisition: &CtAcquisitionMetadata,
) -> Result<PathBuf, String> {
    validate_request(request)?;
    if let Some(parent) = request.output_file.parent() {
        std::fs::create_dir_all(parent).map_err(|error| {
            format!(
                "Failed to create CT output directory {}: {}",
                parent.display(),
                error
            )
        })?;
    }
    let mut object = InMemDicomObject::new_empty();
    write_acquisition_metadata(&mut object, acquisition)?;
    if let Some(date) = &request.series_date {
        put_string(&mut object, tags::SERIES_DATE, VR::DA, date.clone());
    }
    for (tag, vr, value) in [
        (
            tags::SPECIFIC_CHARACTER_SET,
            VR::CS,
            "ISO_IR 192".to_string(),
        ),
        (
            tags::IMAGE_TYPE,
            VR::CS,
            "DERIVED\\SECONDARY\\AXIAL".to_string(),
        ),
        (
            tags::SOP_CLASS_UID,
            VR::UI,
            CT_IMAGE_SOP_CLASS_UID.to_string(),
        ),
        (
            tags::SOP_INSTANCE_UID,
            VR::UI,
            request.sop_instance_uid.clone(),
        ),
        (tags::MODALITY, VR::CS, "CT".to_string()),
        (tags::MANUFACTURER, VR::LO, String::new()),
        (tags::PATIENT_NAME, VR::PN, request.patient_name.clone()),
        (tags::PATIENT_ID, VR::LO, request.patient_id.clone()),
        (
            tags::PATIENT_BIRTH_DATE,
            VR::DA,
            request.patient_birth_date.clone(),
        ),
        (tags::PATIENT_SEX, VR::CS, request.patient_sex.clone()),
        (
            tags::POSITION_REFERENCE_INDICATOR,
            VR::LO,
            request.position_reference_indicator.clone(),
        ),
        (tags::STUDY_DATE, VR::DA, request.study_date.clone()),
        (tags::STUDY_TIME, VR::TM, request.study_time.clone()),
        (
            tags::ACQUISITION_DATE,
            VR::DA,
            request.acquisition_date.clone(),
        ),
        (
            tags::ACQUISITION_TIME,
            VR::TM,
            request.acquisition_time.clone(),
        ),
        (
            tags::STUDY_INSTANCE_UID,
            VR::UI,
            request.study_instance_uid.clone(),
        ),
        (
            tags::SERIES_INSTANCE_UID,
            VR::UI,
            request.series_instance_uid.clone(),
        ),
        (
            tags::FRAME_OF_REFERENCE_UID,
            VR::UI,
            request.frame_of_reference_uid.clone(),
        ),
        (tags::STUDY_ID, VR::SH, request.study_id.clone()),
        (
            tags::ACCESSION_NUMBER,
            VR::SH,
            request.accession_number.clone(),
        ),
        (
            tags::REFERRING_PHYSICIAN_NAME,
            VR::PN,
            request.referring_physician_name.clone(),
        ),
        (
            tags::STUDY_DESCRIPTION,
            VR::LO,
            request.study_description.clone(),
        ),
        (
            tags::SERIES_DESCRIPTION,
            VR::LO,
            request.series_description.clone(),
        ),
        (
            tags::SERIES_NUMBER,
            VR::IS,
            request.series_number.to_string(),
        ),
        (
            tags::INSTANCE_NUMBER,
            VR::IS,
            request.instance_number.to_string(),
        ),
        (
            tags::ACQUISITION_NUMBER,
            VR::IS,
            request
                .acquisition_number
                .map(|value| value.to_string())
                .unwrap_or_default(),
        ),
        (
            tags::KVP,
            VR::DS,
            request.kvp.map(format_dicom_decimal).unwrap_or_default(),
        ),
        (
            tags::DERIVATION_DESCRIPTION,
            VR::ST,
            request.derivation_description.clone(),
        ),
        (
            tags::IMAGE_POSITION_PATIENT,
            VR::DS,
            join_values(&request.image_position_patient),
        ),
        (
            tags::IMAGE_ORIENTATION_PATIENT,
            VR::DS,
            join_values(&request.image_orientation_patient),
        ),
        (
            tags::PIXEL_SPACING,
            VR::DS,
            join_values(&request.pixel_spacing),
        ),
        (
            tags::SLICE_THICKNESS,
            VR::DS,
            format_dicom_decimal(request.slice_thickness),
        ),
        (
            tags::PHOTOMETRIC_INTERPRETATION,
            VR::CS,
            "MONOCHROME2".to_string(),
        ),
        (
            tags::RESCALE_INTERCEPT,
            VR::DS,
            format_dicom_decimal(request.rescale_intercept),
        ),
        (
            tags::RESCALE_SLOPE,
            VR::DS,
            format_dicom_decimal(request.rescale_slope),
        ),
    ] {
        put_string(&mut object, tag, vr, value);
    }
    if let Some(value) = request
        .patient_position
        .as_deref()
        .filter(|value| !value.trim().is_empty())
    {
        put_string(
            &mut object,
            tags::PATIENT_POSITION,
            VR::CS,
            value.to_string(),
        );
    }
    if let Some(value) = request.slice_location {
        put_string(
            &mut object,
            tags::SLICE_LOCATION,
            VR::DS,
            format_dicom_decimal(value),
        );
    }
    if let Some(value) = request.window_center {
        put_string(
            &mut object,
            tags::WINDOW_CENTER,
            VR::DS,
            format_dicom_decimal(value),
        );
    }
    if let Some(value) = request.window_width {
        put_string(
            &mut object,
            tags::WINDOW_WIDTH,
            VR::DS,
            format_dicom_decimal(value),
        );
    }
    for (tag, value) in [
        (tags::SAMPLES_PER_PIXEL, 1),
        (tags::ROWS, request.rows),
        (tags::COLUMNS, request.columns),
        (tags::BITS_ALLOCATED, request.bits_allocated),
        (tags::BITS_STORED, request.bits_stored),
        (tags::HIGH_BIT, request.high_bit),
        (tags::PIXEL_REPRESENTATION, request.pixel_representation),
    ] {
        object.put(DataElement::new(tag, VR::US, PrimitiveValue::from(value)));
    }
    object.put(DataElement::new(
        tags::PIXEL_DATA,
        VR::OW,
        PrimitiveValue::from(request.pixel_data.clone()),
    ));
    let file = object
        .with_meta(
            FileMetaTableBuilder::new()
                .transfer_syntax(IMPLICIT_VR_LITTLE_ENDIAN)
                .media_storage_sop_class_uid(CT_IMAGE_SOP_CLASS_UID)
                .media_storage_sop_instance_uid(&request.sop_instance_uid)
                .implementation_class_uid(IMPLEMENTATION_CLASS_UID),
        )
        .map_err(|error| format!("Failed to build CT DICOM file meta: {}", error))?;
    file.write_to_file(&request.output_file).map_err(|error| {
        format!(
            "Failed to write CT DICOM {}: {}",
            request.output_file.display(),
            error
        )
    })?;
    Ok(request.output_file.clone())
}

fn write_acquisition_metadata(
    object: &mut InMemDicomObject,
    metadata: &CtAcquisitionMetadata,
) -> Result<(), String> {
    for (tag, value) in [
        (
            tags::DATA_COLLECTION_DIAMETER,
            metadata.data_collection_diameter,
        ),
        (
            tags::RECONSTRUCTION_DIAMETER,
            metadata.reconstruction_diameter,
        ),
        (
            tags::DISTANCE_SOURCE_TO_DETECTOR,
            metadata.source_detector_distance,
        ),
        (
            tags::DISTANCE_SOURCE_TO_PATIENT,
            metadata.source_patient_distance,
        ),
        (tags::GANTRY_DETECTOR_TILT, metadata.gantry_tilt),
        (tags::FOCAL_SPOTS, metadata.focal_spot),
    ] {
        if let Some(value) = value {
            if !value.is_finite() {
                return Err("CT acquisition metadata contains a non-finite value".to_string());
            }
            put_string(object, tag, VR::DS, format_dicom_decimal(value));
        }
    }
    for (tag, value) in [
        (tags::EXPOSURE_TIME, metadata.exposure_time),
        (tags::X_RAY_TUBE_CURRENT, metadata.x_ray_tube_current),
        (tags::EXPOSURE, metadata.exposure),
        (tags::GENERATOR_POWER, metadata.generator_power),
    ] {
        if let Some(value) = value {
            put_string(object, tag, VR::IS, value.to_string());
        }
    }
    for (tag, vr, value) in [
        (
            tags::BODY_PART_EXAMINED,
            VR::CS,
            &metadata.body_part_examined,
        ),
        (tags::SCAN_OPTIONS, VR::CS, &metadata.scan_options),
        (
            tags::ROTATION_DIRECTION,
            VR::CS,
            &metadata.rotation_direction,
        ),
        (tags::FILTER_TYPE, VR::SH, &metadata.filter_type),
        (
            tags::CONVOLUTION_KERNEL,
            VR::SH,
            &metadata.convolution_kernel,
        ),
    ] {
        if let Some(value) = value.as_ref().filter(|value| !value.trim().is_empty()) {
            put_string(object, tag, vr, value.clone());
        }
    }
    Ok(())
}

fn validate_request(request: &CtSliceWriteRequest) -> Result<(), String> {
    for (label, value) in [
        ("SOP Instance UID", request.sop_instance_uid.as_str()),
        ("Study Instance UID", request.study_instance_uid.as_str()),
        ("Series Instance UID", request.series_instance_uid.as_str()),
        (
            "Frame of Reference UID",
            request.frame_of_reference_uid.as_str(),
        ),
    ] {
        validate_dicom_uid(value, label)?;
    }
    if request.rows == 0 || request.columns == 0 {
        return Err("CT rows and columns must be positive".to_string());
    }
    let bytes_per_sample = usize::from(request.bits_allocated).div_ceil(8);
    let expected = usize::from(request.rows)
        .checked_mul(usize::from(request.columns))
        .and_then(|value| value.checked_mul(bytes_per_sample))
        .ok_or_else(|| "CT pixel byte count overflows usize".to_string())?;
    if bytes_per_sample == 0 || request.pixel_data.len() != expected {
        return Err(format!(
            "CT pixel payload has {} bytes; expected {}",
            request.pixel_data.len(),
            expected
        ));
    }
    if request
        .image_position_patient
        .iter()
        .chain(request.image_orientation_patient.iter())
        .chain(request.pixel_spacing.iter())
        .chain([request.slice_thickness].iter())
        .any(|value| !value.is_finite())
    {
        return Err("CT geometry contains a non-finite value".to_string());
    }
    Ok(())
}

fn put_string(
    object: &mut InMemDicomObject,
    tag: dicom_core::Tag,
    vr: VR,
    value: impl Into<String>,
) {
    object.put(DataElement::new(
        tag,
        vr,
        PrimitiveValue::from(value.into()),
    ));
}

fn join_values<const N: usize>(values: &[f64; N]) -> String {
    values
        .iter()
        .map(|value| format_dicom_decimal(*value))
        .collect::<Vec<_>>()
        .join("\\")
}

#[cfg(test)]
mod tests {
    use super::*;
    use dicom_object::open_file;

    #[test]
    fn retains_optional_acquisition_metadata_without_inventing_values() {
        let mut object = InMemDicomObject::new_empty();
        write_acquisition_metadata(&mut object, &CtAcquisitionMetadata::default()).unwrap();
        assert!(object.element(tags::EXPOSURE_TIME).is_err());
        let mut metadata = CtAcquisitionMetadata {
            exposure_time: Some(123),
            x_ray_tube_current: Some(250),
            focal_spot: Some(1.2),
            body_part_examined: Some("CHEST".to_string()),
            convolution_kernel: Some("B30f".to_string()),
            ..Default::default()
        };
        write_acquisition_metadata(&mut object, &metadata).unwrap();
        assert_eq!(
            object
                .element(tags::EXPOSURE_TIME)
                .unwrap()
                .to_str()
                .unwrap(),
            "123"
        );
        assert_eq!(
            object.element(tags::FOCAL_SPOTS).unwrap().to_str().unwrap(),
            "1.2"
        );
        assert_eq!(
            object
                .element(tags::CONVOLUTION_KERNEL)
                .unwrap()
                .to_str()
                .unwrap(),
            "B30f"
        );
        metadata.focal_spot = Some(f64::NAN);
        assert!(write_acquisition_metadata(&mut object, &metadata).is_err());
    }

    #[test]
    fn writes_readable_ct_identity_geometry_and_pixels() {
        let output =
            std::env::temp_dir().join(format!("pms-export-ct-{}.dcm", std::process::id()));
        let _ = std::fs::remove_file(&output);
        write_ct_slice(&CtSliceWriteRequest {
            output_file: output.clone(),
            sop_instance_uid: "1.2.3.4.5".to_string(),
            study_instance_uid: "1.2.3.4.6".to_string(),
            series_instance_uid: "1.2.3.4.7".to_string(),
            frame_of_reference_uid: "1.2.3.4.8".to_string(),
            patient_name: "Fixture^CT".to_string(),
            patient_id: "CT-001".to_string(),
            patient_birth_date: "19700101".to_string(),
            patient_sex: "O".to_string(),
            patient_position: Some("HFS".to_string()),
            position_reference_indicator: "TABLE".to_string(),
            acquisition_number: Some(4),
            kvp: Some(120.0),
            study_date: "20200102".to_string(),
            study_time: "030405".to_string(),
            series_date: Some("20191231".into()),
            acquisition_date: "20200102".to_string(),
            acquisition_time: "030405".to_string(),
            study_id: "STUDY".to_string(),
            accession_number: String::new(),
            referring_physician_name: String::new(),
            study_description: "Planning CT".to_string(),
            series_description: "CT".to_string(),
            derivation_description: "Fixture source decoding".to_string(),
            series_number: 2,
            instance_number: 3,
            image_position_patient: [-100.0, -120.0, 42.5],
            image_orientation_patient: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0],
            pixel_spacing: [1.25, 1.25],
            slice_thickness: 2.5,
            slice_location: Some(42.0),
            rows: 2,
            columns: 2,
            bits_allocated: 16,
            bits_stored: 16,
            high_bit: 15,
            pixel_representation: 0,
            rescale_intercept: -1000.0,
            rescale_slope: 1.0,
            window_center: Some(40.0),
            window_width: Some(400.0),
            pixel_data: vec![0, 0, 1, 0, 2, 0, 3, 0],
        })
        .unwrap();
        let object = open_file(&output).unwrap();
        assert_eq!(
            object.element(tags::SERIES_DATE).unwrap().to_str().unwrap(),
            "20191231"
        );
        assert_eq!(
            object
                .element(tags::DERIVATION_DESCRIPTION)
                .unwrap()
                .to_str()
                .unwrap(),
            "Fixture source decoding"
        );
        assert_eq!(
            object
                .element(tags::SOP_INSTANCE_UID)
                .unwrap()
                .to_str()
                .unwrap(),
            "1.2.3.4.5"
        );
        assert_eq!(
            object.element(tags::ROWS).unwrap().to_int::<u16>().unwrap(),
            2
        );
        assert_eq!(
            object
                .element(tags::IMAGE_POSITION_PATIENT)
                .unwrap()
                .to_multi_float64()
                .unwrap(),
            vec![-100.0, -120.0, 42.5]
        );
        assert_eq!(
            object
                .element(tags::PIXEL_DATA)
                .unwrap()
                .to_bytes()
                .unwrap()
                .len(),
            8
        );
        let _ = std::fs::remove_file(output);
    }
}
