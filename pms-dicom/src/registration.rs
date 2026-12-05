use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;

use dicom_core::header::{HasLength, Length};
use dicom_core::value::DataSetSequence;
use dicom_core::{DataElement, PrimitiveValue, Tag, VR};
use dicom_dictionary_std::tags;
use dicom_object::{FileMetaTableBuilder, InMemDicomObject};
use pms_core::geometry::validate_rigid_matrix;

use crate::decimal::format_dicom_decimal;
use crate::identity::{generate_dicom_series_uid, validate_dicom_uid};

const TRANSFER_SYNTAX_UID: &str = "1.2.840.10008.1.2";
const IMPLEMENTATION_CLASS_UID: &str = "1.2.826.0.1.3680043.8.498.75006884747854523615841001";
const SPATIAL_REGISTRATION_SOP_CLASS_UID: &str = "1.2.840.10008.5.1.4.1.1.66.1";
const SPECIFIC_CHARACTER_SET: &str = "ISO_IR 192";
const MODALITY: &str = "REG";
const MANUFACTURER: &str = "CHTech";
const MANUFACTURER_MODEL_NAME: &str = "PMS";

const CONTENT_LABEL_TAG: Tag = Tag(0x0070, 0x0080);
const CONTENT_DESCRIPTION_TAG: Tag = Tag(0x0070, 0x0081);
const CONTENT_CREATORS_NAME_TAG: Tag = Tag(0x0070, 0x0084);
const REGISTRATION_SEQUENCE_TAG: Tag = Tag(0x0070, 0x0308);
const MATRIX_REGISTRATION_SEQUENCE_TAG: Tag = Tag(0x0070, 0x0309);
const MATRIX_SEQUENCE_TAG: Tag = Tag(0x0070, 0x030A);
const FRAME_OF_REFERENCE_TRANSFORMATION_MATRIX_TYPE_TAG: Tag = Tag(0x0070, 0x030C);
const REGISTRATION_TYPE_CODE_SEQUENCE_TAG: Tag = Tag(0x0070, 0x030D);
const FRAME_OF_REFERENCE_TRANSFORMATION_MATRIX_TAG: Tag = Tag(0x3006, 0x00C6);
const REFERENCED_IMAGE_SEQUENCE_TAG: Tag = Tag(0x0008, 0x1140);
const REFERENCED_SERIES_SEQUENCE_TAG: Tag = Tag(0x0008, 0x1115);
const REFERENCED_INSTANCE_SEQUENCE_TAG: Tag = Tag(0x0008, 0x114A);
const STUDIES_CONTAINING_OTHER_REFERENCED_INSTANCES_SEQUENCE_TAG: Tag = Tag(0x0008, 0x1200);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpatialRegistrationInstanceReference {
    pub sop_class_uid: String,
    pub sop_instance_uid: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpatialRegistrationImageReference {
    pub study_instance_uid: String,
    pub series_instance_uid: String,
    pub frame_of_reference_uid: String,
    pub instances: Vec<SpatialRegistrationInstanceReference>,
}

#[derive(Clone, Debug)]
pub struct WriteSpatialRegistrationRequest {
    pub output_file: PathBuf,
    pub sop_instance_uid: String,
    pub series_instance_uid: String,
    pub instance_creation_date: String,
    pub instance_creation_time: String,
    pub content_date: String,
    pub content_time: String,
    pub patient_name: String,
    pub patient_id: String,
    pub patient_birth_date: String,
    pub patient_sex: String,
    pub study_date: String,
    pub study_time: String,
    pub study_id: String,
    pub study_instance_uid: String,
    pub referring_physician_name: String,
    pub physicians_of_record: String,
    pub content_label: String,
    pub content_description: String,
    pub software_versions: Vec<String>,
    pub source: SpatialRegistrationImageReference,
    pub registered: SpatialRegistrationImageReference,
    pub source_to_registered_matrix_mm: [f64; 16],
}

pub fn write_spatial_registration(
    request: &WriteSpatialRegistrationRequest,
) -> Result<PathBuf, String> {
    validate_request(request)?;
    if let Some(parent) = request.output_file.parent() {
        fs::create_dir_all(parent).map_err(|error| {
            format!(
                "Failed to create spatial registration output directory {}: {}",
                parent.display(),
                error
            )
        })?;
    }

    let series_instance_uid = if request.series_instance_uid.trim().is_empty()
        || request.series_instance_uid == request.sop_instance_uid
    {
        generate_dicom_series_uid(MODALITY, &request.sop_instance_uid)
    } else {
        request.series_instance_uid.clone()
    };

    let mut object = InMemDicomObject::new_empty();
    put_string(
        &mut object,
        tags::SPECIFIC_CHARACTER_SET,
        VR::CS,
        SPECIFIC_CHARACTER_SET,
    );
    put_string(
        &mut object,
        tags::INSTANCE_CREATION_DATE,
        VR::DA,
        &request.instance_creation_date,
    );
    put_string(
        &mut object,
        tags::INSTANCE_CREATION_TIME,
        VR::TM,
        &request.instance_creation_time,
    );
    put_string(
        &mut object,
        tags::SOP_CLASS_UID,
        VR::UI,
        SPATIAL_REGISTRATION_SOP_CLASS_UID,
    );
    put_string(
        &mut object,
        tags::SOP_INSTANCE_UID,
        VR::UI,
        &request.sop_instance_uid,
    );
    put_string(&mut object, tags::STUDY_DATE, VR::DA, &request.study_date);
    put_string(&mut object, tags::STUDY_TIME, VR::TM, &request.study_time);
    put_string(&mut object, tags::ACCESSION_NUMBER, VR::SH, "");
    put_string(&mut object, tags::MODALITY, VR::CS, MODALITY);
    put_string(&mut object, tags::MANUFACTURER, VR::LO, MANUFACTURER);
    put_string(
        &mut object,
        tags::MANUFACTURER_MODEL_NAME,
        VR::LO,
        MANUFACTURER_MODEL_NAME,
    );
    put_string(
        &mut object,
        tags::REFERRING_PHYSICIAN_NAME,
        VR::PN,
        &request.referring_physician_name,
    );
    put_string(
        &mut object,
        tags::PHYSICIANS_OF_RECORD,
        VR::PN,
        &request.physicians_of_record,
    );
    put_string(
        &mut object,
        tags::PATIENT_NAME,
        VR::PN,
        &request.patient_name,
    );
    put_string(&mut object, tags::PATIENT_ID, VR::LO, &request.patient_id);
    put_string(
        &mut object,
        tags::PATIENT_BIRTH_DATE,
        VR::DA,
        &request.patient_birth_date,
    );
    put_string(&mut object, tags::PATIENT_SEX, VR::CS, &request.patient_sex);
    put_string(&mut object, tags::STUDY_ID, VR::SH, &request.study_id);
    put_string(
        &mut object,
        tags::STUDY_INSTANCE_UID,
        VR::UI,
        &request.study_instance_uid,
    );
    put_string(
        &mut object,
        tags::SERIES_INSTANCE_UID,
        VR::UI,
        &series_instance_uid,
    );
    put_string(&mut object, tags::SERIES_NUMBER, VR::IS, "1");
    put_string(&mut object, tags::INSTANCE_NUMBER, VR::IS, "1");
    put_string(
        &mut object,
        tags::FRAME_OF_REFERENCE_UID,
        VR::UI,
        &request.registered.frame_of_reference_uid,
    );
    put_string(&mut object, tags::POSITION_REFERENCE_INDICATOR, VR::LO, "");
    if !request.software_versions.is_empty() {
        put_string(
            &mut object,
            tags::SOFTWARE_VERSIONS,
            VR::LO,
            &request.software_versions.join("\\"),
        );
    }
    put_string(
        &mut object,
        tags::CONTENT_DATE,
        VR::DA,
        &request.content_date,
    );
    put_string(
        &mut object,
        tags::CONTENT_TIME,
        VR::TM,
        &request.content_time,
    );
    put_string(
        &mut object,
        CONTENT_LABEL_TAG,
        VR::CS,
        &request.content_label,
    );
    put_string(
        &mut object,
        CONTENT_DESCRIPTION_TAG,
        VR::LO,
        &request.content_description,
    );
    put_string(&mut object, CONTENT_CREATORS_NAME_TAG, VR::PN, "");

    put_sequence(
        &mut object,
        REGISTRATION_SEQUENCE_TAG,
        vec![
            build_registration_item(&request.registered, &identity_matrix()),
            build_registration_item(&request.source, &request.source_to_registered_matrix_mm),
        ],
    );
    write_common_instance_references(
        &mut object,
        &request.study_instance_uid,
        [&request.registered, &request.source],
    );

    let file_object = object
        .with_meta(
            FileMetaTableBuilder::new()
                .transfer_syntax(TRANSFER_SYNTAX_UID)
                .media_storage_sop_class_uid(SPATIAL_REGISTRATION_SOP_CLASS_UID)
                .media_storage_sop_instance_uid(&request.sop_instance_uid)
                .implementation_class_uid(IMPLEMENTATION_CLASS_UID),
        )
        .map_err(|error| format!("Failed to build spatial registration file meta: {}", error))?;
    file_object
        .write_to_file(&request.output_file)
        .map_err(|error| {
            format!(
                "Failed to write spatial registration file {}: {}",
                request.output_file.display(),
                error
            )
        })?;
    Ok(request.output_file.clone())
}

pub fn compose_raystation_examination_transform_mm(
    parent_from_to_cm: &[f64],
    child_rigid_cm: &[f64],
) -> Result<[f64; 16], String> {
    let parent = rigid_matrix(parent_from_to_cm, "parent frame-of-reference registration")?;
    let child = rigid_matrix(child_rigid_cm, "child structure registration")?;
    let mut total = multiply_matrix(&child, &invert_rigid_matrix(&parent));
    total[3] *= 10.0;
    total[7] *= 10.0;
    total[11] *= 10.0;
    validate_rigid_matrix(&total, "composed DICOM registration")?;
    Ok(total)
}

fn validate_request(request: &WriteSpatialRegistrationRequest) -> Result<(), String> {
    validate_dicom_uid(
        &request.sop_instance_uid,
        "Spatial Registration SOP Instance UID",
    )?;
    validate_dicom_uid(
        &request.study_instance_uid,
        "Spatial Registration Study Instance UID",
    )?;
    validate_image_reference(&request.source, "source")?;
    validate_image_reference(&request.registered, "registered")?;
    validate_rigid_matrix(
        &request.source_to_registered_matrix_mm,
        "source-to-registered",
    )?;
    if request.content_date.len() != 8 || request.content_time.len() < 6 {
        return Err("Spatial Registration content date/time is incomplete".to_string());
    }
    if request.content_label.is_empty() || request.content_label.len() > 16 {
        return Err(
            "Spatial Registration content label must contain 1 to 16 characters".to_string(),
        );
    }
    Ok(())
}

fn validate_image_reference(
    reference: &SpatialRegistrationImageReference,
    label: &str,
) -> Result<(), String> {
    validate_dicom_uid(
        &reference.study_instance_uid,
        &format!("{} Study Instance UID", label),
    )?;
    validate_dicom_uid(
        &reference.series_instance_uid,
        &format!("{} Series Instance UID", label),
    )?;
    validate_dicom_uid(
        &reference.frame_of_reference_uid,
        &format!("{} Frame of Reference UID", label),
    )?;
    if reference.instances.is_empty() {
        return Err(format!("{} registration image reference is empty", label));
    }
    let mut seen = BTreeSet::new();
    for instance in &reference.instances {
        validate_dicom_uid(
            &instance.sop_class_uid,
            &format!("{} referenced SOP Class UID", label),
        )?;
        validate_dicom_uid(
            &instance.sop_instance_uid,
            &format!("{} referenced SOP Instance UID", label),
        )?;
        if !seen.insert(&instance.sop_instance_uid) {
            return Err(format!(
                "{} registration image reference repeats SOP Instance UID {}",
                label, instance.sop_instance_uid
            ));
        }
    }
    Ok(())
}

fn build_registration_item(
    reference: &SpatialRegistrationImageReference,
    matrix: &[f64; 16],
) -> InMemDicomObject {
    let mut item = InMemDicomObject::new_empty();
    put_string(
        &mut item,
        tags::FRAME_OF_REFERENCE_UID,
        VR::UI,
        &reference.frame_of_reference_uid,
    );
    put_sequence(
        &mut item,
        REFERENCED_IMAGE_SEQUENCE_TAG,
        reference
            .instances
            .iter()
            .map(build_instance_reference_item)
            .collect(),
    );

    let mut matrix_item = InMemDicomObject::new_empty();
    put_string(
        &mut matrix_item,
        FRAME_OF_REFERENCE_TRANSFORMATION_MATRIX_TAG,
        VR::DS,
        &matrix
            .iter()
            .map(|value| format_dicom_decimal(*value))
            .collect::<Vec<_>>()
            .join("\\"),
    );
    put_string(
        &mut matrix_item,
        FRAME_OF_REFERENCE_TRANSFORMATION_MATRIX_TYPE_TAG,
        VR::CS,
        "RIGID",
    );

    let mut matrix_registration_item = InMemDicomObject::new_empty();
    put_sequence(
        &mut matrix_registration_item,
        REGISTRATION_TYPE_CODE_SEQUENCE_TAG,
        Vec::new(),
    );
    put_sequence(
        &mut matrix_registration_item,
        MATRIX_SEQUENCE_TAG,
        vec![matrix_item],
    );
    put_sequence(
        &mut item,
        MATRIX_REGISTRATION_SEQUENCE_TAG,
        vec![matrix_registration_item],
    );
    item
}

fn build_instance_reference_item(
    reference: &SpatialRegistrationInstanceReference,
) -> InMemDicomObject {
    let mut item = InMemDicomObject::new_empty();
    put_string(
        &mut item,
        tags::REFERENCED_SOP_CLASS_UID,
        VR::UI,
        &reference.sop_class_uid,
    );
    put_string(
        &mut item,
        tags::REFERENCED_SOP_INSTANCE_UID,
        VR::UI,
        &reference.sop_instance_uid,
    );
    item
}

fn write_common_instance_references<'a>(
    object: &mut InMemDicomObject,
    registration_study_uid: &str,
    references: impl IntoIterator<Item = &'a SpatialRegistrationImageReference>,
) {
    let mut by_study = BTreeMap::<String, Vec<&SpatialRegistrationImageReference>>::new();
    for reference in references {
        by_study
            .entry(reference.study_instance_uid.clone())
            .or_default()
            .push(reference);
    }

    let local = by_study.remove(registration_study_uid).unwrap_or_default();
    if !local.is_empty() {
        put_sequence(
            object,
            REFERENCED_SERIES_SEQUENCE_TAG,
            local
                .into_iter()
                .map(build_referenced_series_item)
                .collect(),
        );
    }

    if !by_study.is_empty() {
        let studies = by_study
            .into_iter()
            .map(|(study_uid, series)| {
                let mut item = InMemDicomObject::new_empty();
                put_string(&mut item, tags::STUDY_INSTANCE_UID, VR::UI, &study_uid);
                put_sequence(
                    &mut item,
                    REFERENCED_SERIES_SEQUENCE_TAG,
                    series
                        .into_iter()
                        .map(build_referenced_series_item)
                        .collect(),
                );
                item
            })
            .collect();
        put_sequence(
            object,
            STUDIES_CONTAINING_OTHER_REFERENCED_INSTANCES_SEQUENCE_TAG,
            studies,
        );
    }
}

fn build_referenced_series_item(reference: &SpatialRegistrationImageReference) -> InMemDicomObject {
    let mut item = InMemDicomObject::new_empty();
    put_string(
        &mut item,
        tags::SERIES_INSTANCE_UID,
        VR::UI,
        &reference.series_instance_uid,
    );
    put_sequence(
        &mut item,
        REFERENCED_INSTANCE_SEQUENCE_TAG,
        reference
            .instances
            .iter()
            .map(build_instance_reference_item)
            .collect(),
    );
    item
}

fn rigid_matrix(values: &[f64], label: &str) -> Result<[f64; 16], String> {
    let matrix: [f64; 16] = values
        .try_into()
        .map_err(|_| format!("{} matrix has {} values, expected 16", label, values.len()))?;
    validate_rigid_matrix(&matrix, label)?;
    Ok(matrix)
}

fn invert_rigid_matrix(matrix: &[f64; 16]) -> [f64; 16] {
    let mut inverse = identity_matrix();
    for row in 0..3 {
        for column in 0..3 {
            inverse[row * 4 + column] = matrix[column * 4 + row];
        }
        inverse[row * 4 + 3] = -(0..3)
            .map(|index| inverse[row * 4 + index] * matrix[index * 4 + 3])
            .sum::<f64>();
    }
    inverse
}

fn multiply_matrix(left: &[f64; 16], right: &[f64; 16]) -> [f64; 16] {
    let mut result = [0.0; 16];
    for row in 0..4 {
        for column in 0..4 {
            result[row * 4 + column] = (0..4)
                .map(|index| left[row * 4 + index] * right[index * 4 + column])
                .sum();
        }
    }
    result
}

fn identity_matrix() -> [f64; 16] {
    [
        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ]
}

fn put_string(object: &mut InMemDicomObject, tag: Tag, vr: VR, value: &str) {
    object.put(DataElement::new(
        tag,
        vr,
        PrimitiveValue::from(value.to_string()),
    ));
}

fn put_sequence(object: &mut InMemDicomObject, tag: Tag, items: Vec<InMemDicomObject>) {
    let length = items.iter().map(item_total_length).sum();
    object.put(DataElement::new(
        tag,
        VR::SQ,
        DataSetSequence::new(items, Length(length)),
    ));
}

fn item_total_length(item: &InMemDicomObject) -> u32 {
    8 + item.iter().map(element_total_length).sum::<u32>()
}

fn element_total_length(element: &DataElement<InMemDicomObject>) -> u32 {
    8 + element.length().0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ct::{write_ct_slice, CtSliceWriteRequest};
    use dicom_object::open_file;

    #[test]
    fn composes_raystation_exam_transform_and_converts_cm_translation_to_mm() {
        let parent = [
            1.0, 0.0, 0.0, -0.04, 0.0, 1.0, 0.0, 15.6, 0.0, 0.0, 1.0, -1.08, 0.0, 0.0, 0.0, 1.0,
        ];
        let child = [
            1.0, 0.0, 0.0, -0.05, 0.0, 1.0, 0.0, -0.1, 0.0, 0.0, 1.0, -0.94, 0.0, 0.0, 0.0, 1.0,
        ];

        let total = compose_raystation_examination_transform_mm(&parent, &child).unwrap();
        assert!((total[3] + 0.1).abs() < 1e-12);
        assert!((total[7] + 157.0).abs() < 1e-12);
        assert!((total[11] - 1.4).abs() < 1e-12);
        assert_eq!(&total[12..], &[0.0, 0.0, 0.0, 1.0]);
    }

    #[test]
    fn writes_spatial_registration_with_registered_identity_and_source_matrix() {
        let root = std::env::temp_dir().join("pms-spatial-registration-test");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let output_file = root.join("REG.test.dcm");
        let image_reference =
            |series: &str, frame: &str, instance: &str| SpatialRegistrationImageReference {
                study_instance_uid: "1.2.3".to_string(),
                series_instance_uid: series.to_string(),
                frame_of_reference_uid: frame.to_string(),
                instances: vec![SpatialRegistrationInstanceReference {
                    sop_class_uid: "1.2.840.10008.5.1.4.1.1.2".to_string(),
                    sop_instance_uid: instance.to_string(),
                }],
            };
        let matrix = [
            1.0, 0.0, 0.0, 12.5, 0.0, 1.0, 0.0, -3.5, 0.0, 0.0, 1.0, 2.0, 0.0, 0.0, 0.0, 1.0,
        ];
        write_spatial_registration(&WriteSpatialRegistrationRequest {
            output_file: output_file.clone(),
            sop_instance_uid: "1.2.3.10".to_string(),
            series_instance_uid: "1.2.3.11".to_string(),
            instance_creation_date: "20260815".to_string(),
            instance_creation_time: "120000".to_string(),
            content_date: "20260815".to_string(),
            content_time: "120000".to_string(),
            patient_name: "DOE^JANE".to_string(),
            patient_id: "P1".to_string(),
            patient_birth_date: "19700101".to_string(),
            patient_sex: "F".to_string(),
            study_date: "20260815".to_string(),
            study_time: "120000".to_string(),
            study_id: "P1".to_string(),
            study_instance_uid: "1.2.3".to_string(),
            referring_physician_name: String::new(),
            physicians_of_record: String::new(),
            content_label: "CT_TO_CBCT".to_string(),
            content_description: "Rigid CT to CBCT".to_string(),
            software_versions: vec!["4.0.2.9".to_string()],
            source: image_reference("1.2.3.20", "1.2.3.30", "1.2.3.40"),
            registered: image_reference("1.2.3.21", "1.2.3.31", "1.2.3.41"),
            source_to_registered_matrix_mm: matrix,
        })
        .unwrap();
        for (series_uid, frame_uid, instance_uid, x) in [
            ("1.2.3.20", "1.2.3.30", "1.2.3.40", 0.0),
            ("1.2.3.21", "1.2.3.31", "1.2.3.41", 1.0),
        ] {
            write_ct_slice(&CtSliceWriteRequest {
                series_date: None,
                derivation_description: "Registration test fixture".to_string(),
                output_file: root.join(format!("CT.{}.dcm", instance_uid)),
                sop_instance_uid: instance_uid.to_string(),
                study_instance_uid: "1.2.3".to_string(),
                series_instance_uid: series_uid.to_string(),
                frame_of_reference_uid: frame_uid.to_string(),
                patient_name: "DOE^JANE".to_string(),
                patient_id: "P1".to_string(),
                patient_birth_date: "19700101".to_string(),
                patient_sex: "F".to_string(),
                patient_position: Some("HFS".to_string()),
                position_reference_indicator: String::new(),
                acquisition_number: None,
                kvp: None,
                study_date: "20260815".to_string(),
                study_time: "120000".to_string(),
                acquisition_date: "20260815".to_string(),
                acquisition_time: "120000".to_string(),
                study_id: "P1".to_string(),
                accession_number: String::new(),
                referring_physician_name: String::new(),
                study_description: String::new(),
                series_description: String::new(),
                series_number: 1,
                instance_number: 1,
                image_position_patient: [x, 0.0, 0.0],
                image_orientation_patient: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0],
                pixel_spacing: [1.0, 1.0],
                slice_thickness: 1.0,
                slice_location: Some(0.0),
                rows: 1,
                columns: 1,
                bits_allocated: 16,
                bits_stored: 16,
                high_bit: 15,
                pixel_representation: 0,
                rescale_intercept: 0.0,
                rescale_slope: 1.0,
                window_center: Some(1.0),
                window_width: Some(2.0),
                pixel_data: vec![1, 0],
            })
            .unwrap();
        }

        let object = open_file(&output_file).unwrap();
        assert_eq!(
            object.element(tags::MODALITY).unwrap().to_str().unwrap(),
            "REG"
        );
        assert_eq!(
            object
                .element(tags::FRAME_OF_REFERENCE_UID)
                .unwrap()
                .to_str()
                .unwrap(),
            "1.2.3.31"
        );
        let registrations = object
            .element(REGISTRATION_SEQUENCE_TAG)
            .unwrap()
            .items()
            .unwrap();
        assert_eq!(registrations.len(), 2);
        let source_matrix = registrations[1]
            .element(MATRIX_REGISTRATION_SEQUENCE_TAG)
            .unwrap()
            .items()
            .unwrap()[0]
            .element(MATRIX_SEQUENCE_TAG)
            .unwrap()
            .items()
            .unwrap()[0]
            .element(FRAME_OF_REFERENCE_TRANSFORMATION_MATRIX_TAG)
            .unwrap()
            .to_multi_float64()
            .unwrap();
        assert_eq!(source_matrix, matrix);
        assert_eq!(
            object
                .element(REFERENCED_SERIES_SEQUENCE_TAG)
                .unwrap()
                .items()
                .unwrap()
                .len(),
            2
        );
        // The writer produced one REG file plus the two referenced CT slices.
        let dcm_files = fs::read_dir(&root)
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| {
                entry
                    .path()
                    .extension()
                    .map(|ext| ext == "dcm")
                    .unwrap_or(false)
            })
            .collect::<Vec<_>>();
        assert_eq!(dcm_files.len(), 3);

        let _ = fs::remove_dir_all(root);
    }
}
