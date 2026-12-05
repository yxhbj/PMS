use std::fs;
use std::path::Path;

use dicom_core::header::{HasLength, Length};
use dicom_core::value::DataSetSequence;
use dicom_core::{DataElement, PrimitiveValue, Tag, VR};
use dicom_dictionary_std::tags;
use dicom_object::{FileMetaTableBuilder, InMemDicomObject};
use serde::Deserialize;

use crate::generate_dicom_series_uid;

const G_TRANSFER_SYNTAX_UID: &str = "1.2.840.10008.1.2";
const G_IMPLEMENTATION_CLASS_UID: &str = "1.2.826.0.1.3680043.8.498.75006884747854523615841001";
const RTSTRUCT_MODALITY: &str = "RTSTRUCT";
const RTSTRUCT_SOP_CLASS_UID: &str = "1.2.840.10008.5.1.4.1.1.481.3";
const CT_IMAGE_SOP_CLASS_UID: &str = "1.2.840.10008.5.1.4.1.1.2";
const SPECIFIC_CHARACTER_SET: &str = "ISO_IR 192";
const MANUFACTURER: &str = "CHTech";
const STATION_NAME: &str = "pms";
const REFERENCED_STUDY_SOP_CLASS_UID: &str = "1.2.840.10008.3.1.2.3.2";
const STRUCTURE_SET_LABEL_TAG: Tag = Tag(0x3006, 0x0002);
const STRUCTURE_SET_NAME_TAG: Tag = Tag(0x3006, 0x0004);
const STRUCTURE_SET_DATE_TAG: Tag = Tag(0x3006, 0x0008);
const STRUCTURE_SET_TIME_TAG: Tag = Tag(0x3006, 0x0009);
const REFERENCED_FRAME_OF_REFERENCE_SEQUENCE_TAG: Tag = Tag(0x3006, 0x0010);
const RT_REFERENCED_STUDY_SEQUENCE_TAG: Tag = Tag(0x3006, 0x0012);
const RT_REFERENCED_SERIES_SEQUENCE_TAG: Tag = Tag(0x3006, 0x0014);
const CONTOUR_IMAGE_SEQUENCE_TAG: Tag = Tag(0x3006, 0x0016);
const STRUCTURE_SET_ROI_SEQUENCE_TAG: Tag = Tag(0x3006, 0x0020);
const ROI_NUMBER_TAG: Tag = Tag(0x3006, 0x0022);
const REFERENCED_FRAME_OF_REFERENCE_UID_TAG: Tag = Tag(0x3006, 0x0024);
const ROI_NAME_TAG: Tag = Tag(0x3006, 0x0026);
const ROI_DISPLAY_COLOR_TAG: Tag = Tag(0x3006, 0x002A);
const ROI_VOLUME_TAG: Tag = Tag(0x3006, 0x002C);
const ROI_GENERATION_ALGORITHM_TAG: Tag = Tag(0x3006, 0x0036);
const ROI_CONTOUR_SEQUENCE_TAG: Tag = Tag(0x3006, 0x0039);
const CONTOUR_SEQUENCE_TAG: Tag = Tag(0x3006, 0x0040);
const CONTOUR_GEOMETRIC_TYPE_TAG: Tag = Tag(0x3006, 0x0042);
const NUMBER_OF_CONTOUR_POINTS_TAG: Tag = Tag(0x3006, 0x0046);
const CONTOUR_DATA_TAG: Tag = Tag(0x3006, 0x0050);
const RT_ROI_OBSERVATIONS_SEQUENCE_TAG: Tag = Tag(0x3006, 0x0080);
const OBSERVATION_NUMBER_TAG: Tag = Tag(0x3006, 0x0082);
const REFERENCED_ROI_NUMBER_TAG: Tag = Tag(0x3006, 0x0084);
const RT_ROI_INTERPRETED_TYPE_TAG: Tag = Tag(0x3006, 0x00A4);
const ROI_INTERPRETER_TAG: Tag = Tag(0x3006, 0x00A6);

#[derive(Clone, Debug, Deserialize)]
pub struct WriteRtStructRequest {
    pub output_file: String,
    pub struct_instance_uid: String,
    pub struct_series_instance_uid: String,
    pub instance_creation_date: String,
    pub instance_creation_time: String,
    pub study_date: String,
    pub study_time: String,
    #[serde(default)]
    pub structure_set_date: Option<String>,
    #[serde(default)]
    pub structure_set_time: Option<String>,
    pub patient_name: String,
    pub patient_id: String,
    pub patient_birth_date: String,
    pub patient_sex: String,
    pub referring_physician_name: String,
    pub physicians_of_record: String,
    pub study_description: String,
    pub structure_set_label: String,
    pub study_id: String,
    pub manufacturer_model_name: String,
    pub software_versions: Vec<String>,
    pub study_instance_uid: String,
    #[serde(default)]
    pub referenced_study_instance_uid: String,
    pub frame_of_reference_uid: String,
    pub referenced_series_instance_uid: String,
    pub structure_set_name: String,
    pub series_number: String,
    pub contour_images: Vec<ContourImageRef>,
    pub structure_entries: Vec<StructureEntry>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ContourImageRef {
    pub referenced_sop_class_uid: String,
    pub referenced_sop_instance_uid: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct StructureEntry {
    pub roi_number: usize,
    pub roi_name: String,
    pub roi_display_color: Option<Vec<i32>>,
    pub generation_algorithm: String,
    pub referenced_frame_of_reference_uid: String,
    pub roi_volume: Option<String>,
    pub populate_observation_fields: bool,
    pub observation_number: usize,
    pub interpreted_type: String,
    pub roi_interpreter: String,
    pub contours: Vec<ContourEntry>,
}

#[derive(Clone, Debug, Default)]
pub struct RoiSourceDetails {
    pub description: Option<String>,
    pub generation_description: Option<String>,
    pub material_id: Option<String>,
    pub observation_label: Option<String>,
    pub observation_description: Option<String>,
    pub identification_code: Option<RoiIdentificationCode>,
    pub physical_properties: Vec<(String, f64)>,
}

#[derive(Clone, Debug)]
pub struct RoiIdentificationCode {
    pub scheme: String,
    pub version: Option<String>,
    pub value: String,
    pub meaning: String,
    pub enhanced_context: Option<EnhancedCodeContext>,
}

#[derive(Clone, Debug)]
pub struct EnhancedCodeContext {
    pub mapping_resource: String,
    pub context_group_version: String,
    pub context_identifier: String,
    pub context_uid: String,
    pub mapping_resource_uid: String,
    pub mapping_resource_name: String,
}

#[derive(Clone, Debug, Default)]
pub struct RtStructSourceDetails {
    pub description: Option<String>,
    pub rois: std::collections::BTreeMap<usize, RoiSourceDetails>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ContourEntry {
    pub geometric_type: String,
    pub number_of_points: usize,
    pub contour_data: Vec<String>,
    pub referenced_sop_class_uid: String,
    pub referenced_sop_instance_uid: Option<String>,
}

pub fn write_rtstruct_file(request: &WriteRtStructRequest) -> Result<(), String> {
    write_rtstruct_file_with_source_study(request, None)
}

pub fn write_rtstruct_file_with_source_study(
    request: &WriteRtStructRequest,
    source_study: Option<&crate::dicom_io::SourceStudyMetadata>,
) -> Result<(), String> {
    write_rtstruct_file_with_metadata(request, source_study, None)
}

pub fn write_rtstruct_file_with_metadata(
    request: &WriteRtStructRequest,
    source_study: Option<&crate::dicom_io::SourceStudyMetadata>,
    object_metadata: Option<&crate::dicom_io::RtObjectWriteMetadata>,
) -> Result<(), String> {
    write_rtstruct_file_with_source_details(
        request,
        source_study,
        object_metadata,
        &RtStructSourceDetails::default(),
    )
}

pub fn write_rtstruct_file_with_source_details(
    request: &WriteRtStructRequest,
    source_study: Option<&crate::dicom_io::SourceStudyMetadata>,
    object_metadata: Option<&crate::dicom_io::RtObjectWriteMetadata>,
    details: &RtStructSourceDetails,
) -> Result<(), String> {
    let mut object = InMemDicomObject::new_empty();
    put_optional_source_text(
        &mut object,
        Tag(0x3006, 0x0006),
        VR::ST,
        details.description.as_ref(),
    );
    put_string_inmem(
        &mut object,
        tags::SPECIFIC_CHARACTER_SET,
        VR::CS,
        SPECIFIC_CHARACTER_SET.to_string(),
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
        request.instance_creation_time.clone(),
    );
    put_string_inmem(
        &mut object,
        tags::SOP_CLASS_UID,
        VR::UI,
        RTSTRUCT_SOP_CLASS_UID.to_string(),
    );
    put_string_inmem(
        &mut object,
        tags::SOP_INSTANCE_UID,
        VR::UI,
        request.struct_instance_uid.clone(),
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
        RTSTRUCT_MODALITY.to_string(),
    );
    put_string_inmem(
        &mut object,
        tags::MANUFACTURER,
        VR::LO,
        MANUFACTURER.to_string(),
    );
    put_string_inmem(
        &mut object,
        tags::STATION_NAME,
        VR::SH,
        STATION_NAME.to_string(),
    );
    put_string_inmem(
        &mut object,
        tags::REFERRING_PHYSICIAN_NAME,
        VR::PN,
        request.referring_physician_name.clone(),
    );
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
        tags::PATIENT_ID,
        VR::LO,
        request.patient_id.clone(),
    );
    put_string_inmem(
        &mut object,
        tags::PATIENT_BIRTH_DATE,
        VR::DA,
        request.patient_birth_date.clone(),
    );
    put_string_inmem(
        &mut object,
        tags::PATIENT_SEX,
        VR::CS,
        request.patient_sex.clone(),
    );
    put_string_inmem(
        &mut object,
        tags::STUDY_DESCRIPTION,
        VR::LO,
        request.study_description.clone(),
    );
    put_string_inmem(
        &mut object,
        tags::STUDY_ID,
        VR::SH,
        request.study_id.clone(),
    );
    put_string_inmem(
        &mut object,
        tags::STUDY_INSTANCE_UID,
        VR::UI,
        request.study_instance_uid.clone(),
    );
    let struct_series_instance_uid = if request.struct_series_instance_uid.trim().is_empty()
        || request.struct_series_instance_uid == request.struct_instance_uid
    {
        generate_dicom_series_uid(RTSTRUCT_MODALITY, &request.struct_instance_uid)
    } else {
        request.struct_series_instance_uid.clone()
    };
    put_string_inmem(
        &mut object,
        tags::SERIES_INSTANCE_UID,
        VR::UI,
        struct_series_instance_uid,
    );
    put_string_inmem(
        &mut object,
        tags::SERIES_NUMBER,
        VR::IS,
        request.series_number.clone(),
    );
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
        STRUCTURE_SET_LABEL_TAG,
        VR::SH,
        request.structure_set_label.clone(),
    );
    put_string_inmem(
        &mut object,
        STRUCTURE_SET_NAME_TAG,
        VR::LO,
        request.structure_set_name.clone(),
    );
    put_string_inmem(
        &mut object,
        STRUCTURE_SET_DATE_TAG,
        VR::DA,
        request
            .structure_set_date
            .as_ref()
            .unwrap_or(&request.study_date)
            .clone(),
    );
    put_string_inmem(
        &mut object,
        STRUCTURE_SET_TIME_TAG,
        VR::TM,
        request
            .structure_set_time
            .as_ref()
            .unwrap_or(&request.study_time)
            .clone(),
    );
    put_string_inmem(
        &mut object,
        tags::APPROVAL_STATUS,
        VR::CS,
        "UNAPPROVED".to_string(),
    );

    let referenced_study_instance_uid = if request.referenced_study_instance_uid.trim().is_empty() {
        request.study_instance_uid.clone()
    } else {
        request.referenced_study_instance_uid.clone()
    };
    let mut referenced_study = InMemDicomObject::new_empty();
    put_string_inmem(
        &mut referenced_study,
        tags::REFERENCED_SOP_CLASS_UID,
        VR::UI,
        REFERENCED_STUDY_SOP_CLASS_UID.to_string(),
    );
    put_string_inmem(
        &mut referenced_study,
        tags::REFERENCED_SOP_INSTANCE_UID,
        VR::UI,
        referenced_study_instance_uid.clone(),
    );
    put_sequence_inmem(
        &mut object,
        tags::REFERENCED_STUDY_SEQUENCE,
        vec![referenced_study],
    );

    let contour_images = request
        .contour_images
        .iter()
        .map(build_contour_image_item)
        .collect::<Vec<_>>();
    let mut referenced_series = InMemDicomObject::new_empty();
    put_string_inmem(
        &mut referenced_series,
        tags::SERIES_INSTANCE_UID,
        VR::UI,
        request.referenced_series_instance_uid.clone(),
    );
    put_sequence_inmem(
        &mut referenced_series,
        CONTOUR_IMAGE_SEQUENCE_TAG,
        contour_images,
    );

    let mut rt_referenced_study = InMemDicomObject::new_empty();
    put_string_inmem(
        &mut rt_referenced_study,
        tags::REFERENCED_SOP_CLASS_UID,
        VR::UI,
        REFERENCED_STUDY_SOP_CLASS_UID.to_string(),
    );
    put_string_inmem(
        &mut rt_referenced_study,
        tags::REFERENCED_SOP_INSTANCE_UID,
        VR::UI,
        referenced_study_instance_uid,
    );
    put_sequence_inmem(
        &mut rt_referenced_study,
        RT_REFERENCED_SERIES_SEQUENCE_TAG,
        vec![referenced_series],
    );

    let mut referenced_frame = InMemDicomObject::new_empty();
    put_string_inmem(
        &mut referenced_frame,
        tags::FRAME_OF_REFERENCE_UID,
        VR::UI,
        request.frame_of_reference_uid.clone(),
    );
    put_sequence_inmem(
        &mut referenced_frame,
        RT_REFERENCED_STUDY_SEQUENCE_TAG,
        vec![rt_referenced_study],
    );
    put_sequence_inmem(
        &mut object,
        REFERENCED_FRAME_OF_REFERENCE_SEQUENCE_TAG,
        vec![referenced_frame],
    );

    let roi_contours = request
        .structure_entries
        .iter()
        .map(build_roi_contour_item)
        .collect::<Vec<_>>();
    put_sequence_inmem(&mut object, ROI_CONTOUR_SEQUENCE_TAG, roi_contours);

    let structure_set_rois = request
        .structure_entries
        .iter()
        .map(|entry| {
            let mut item = build_structure_set_roi_item(entry);
            if let Some(source) = details.rois.get(&entry.roi_number) {
                put_optional_source_text(
                    &mut item,
                    Tag(0x3006, 0x0028),
                    VR::ST,
                    source.description.as_ref(),
                );
                put_optional_source_text(
                    &mut item,
                    Tag(0x3006, 0x0038),
                    VR::LO,
                    source.generation_description.as_ref(),
                );
            }
            item
        })
        .collect::<Vec<_>>();
    put_sequence_inmem(
        &mut object,
        STRUCTURE_SET_ROI_SEQUENCE_TAG,
        structure_set_rois,
    );

    let roi_observations = request
        .structure_entries
        .iter()
        .map(|entry| {
            let mut item = build_roi_observation_item(entry);
            if let Some(source) = details.rois.get(&entry.roi_number) {
                apply_roi_source_details(&mut item, source)?;
            }
            Ok(item)
        })
        .collect::<Result<Vec<_>, String>>()?;
    put_sequence_inmem(
        &mut object,
        RT_ROI_OBSERVATIONS_SEQUENCE_TAG,
        roi_observations,
    );

    if let Some(parent) = Path::new(&request.output_file).parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|error| format!("Failed to create {}: {}", parent.display(), error))?;
        }
    }

    if let Some(study) = source_study {
        study.write_to(&mut object);
    }
    if let Some(metadata) = object_metadata {
        metadata.write_to(&mut object);
    }
    let mut file_meta = FileMetaTableBuilder::new()
        .transfer_syntax(G_TRANSFER_SYNTAX_UID)
        .media_storage_sop_class_uid(RTSTRUCT_SOP_CLASS_UID)
        .media_storage_sop_instance_uid(&request.struct_instance_uid)
        .implementation_class_uid(G_IMPLEMENTATION_CLASS_UID);
    if object_metadata.is_some() {
        file_meta = file_meta.implementation_version_name("PMS_RUST_01_00");
    }
    let file_object = object
        .with_meta(file_meta)
        .map_err(|error| format!("Failed to build RTSTRUCT file meta: {}", error))?;
    file_object
        .write_to_file(&request.output_file)
        .map_err(|error| {
            format!(
                "Failed to write RTSTRUCT file {}: {}",
                request.output_file, error
            )
        })?;
    Ok(())
}

fn build_contour_image_item(image: &ContourImageRef) -> InMemDicomObject {
    let mut object = InMemDicomObject::new_empty();
    put_string_inmem(
        &mut object,
        tags::REFERENCED_SOP_CLASS_UID,
        VR::UI,
        image.referenced_sop_class_uid.clone(),
    );
    put_string_inmem(
        &mut object,
        tags::REFERENCED_SOP_INSTANCE_UID,
        VR::UI,
        image.referenced_sop_instance_uid.clone(),
    );
    object
}

fn build_roi_contour_item(entry: &StructureEntry) -> InMemDicomObject {
    let mut object = InMemDicomObject::new_empty();
    put_string_inmem(
        &mut object,
        REFERENCED_ROI_NUMBER_TAG,
        VR::IS,
        entry.roi_number.to_string(),
    );
    if let Some(color) = entry.roi_display_color.as_ref() {
        put_string_inmem(
            &mut object,
            ROI_DISPLAY_COLOR_TAG,
            VR::IS,
            color
                .iter()
                .map(|value| value.to_string())
                .collect::<Vec<_>>()
                .join("\\"),
        );
    }
    let contour_items = entry
        .contours
        .iter()
        .map(build_contour_item)
        .collect::<Vec<_>>();
    put_sequence_inmem(&mut object, CONTOUR_SEQUENCE_TAG, contour_items);
    object
}

fn build_contour_item(contour: &ContourEntry) -> InMemDicomObject {
    let mut object = InMemDicomObject::new_empty();
    put_string_inmem(
        &mut object,
        CONTOUR_GEOMETRIC_TYPE_TAG,
        VR::CS,
        contour.geometric_type.clone(),
    );
    put_string_inmem(
        &mut object,
        NUMBER_OF_CONTOUR_POINTS_TAG,
        VR::IS,
        contour.number_of_points.to_string(),
    );
    put_string_inmem(
        &mut object,
        CONTOUR_DATA_TAG,
        VR::DS,
        contour
            .contour_data
            .iter()
            .map(|value| assigned_float_like_string(value))
            .collect::<Vec<_>>()
            .join("\\"),
    );
    if let Some(value) = contour
        .referenced_sop_instance_uid
        .as_ref()
        .filter(|uid| !uid.is_empty())
    {
        let mut contour_image = InMemDicomObject::new_empty();
        put_string_inmem(
            &mut contour_image,
            tags::REFERENCED_SOP_CLASS_UID,
            VR::UI,
            if contour.referenced_sop_class_uid.is_empty() {
                CT_IMAGE_SOP_CLASS_UID.to_string()
            } else {
                contour.referenced_sop_class_uid.clone()
            },
        );
        put_string_inmem(
            &mut contour_image,
            tags::REFERENCED_SOP_INSTANCE_UID,
            VR::UI,
            value.clone(),
        );
        put_sequence_inmem(&mut object, CONTOUR_IMAGE_SEQUENCE_TAG, vec![contour_image]);
    }
    object
}

fn build_structure_set_roi_item(entry: &StructureEntry) -> InMemDicomObject {
    let mut object = InMemDicomObject::new_empty();
    put_string_inmem(
        &mut object,
        ROI_NUMBER_TAG,
        VR::IS,
        entry.roi_number.to_string(),
    );
    put_string_inmem(&mut object, ROI_NAME_TAG, VR::LO, entry.roi_name.clone());
    put_string_inmem(
        &mut object,
        ROI_GENERATION_ALGORITHM_TAG,
        VR::CS,
        entry.generation_algorithm.clone(),
    );
    put_string_inmem(
        &mut object,
        REFERENCED_FRAME_OF_REFERENCE_UID_TAG,
        VR::UI,
        entry.referenced_frame_of_reference_uid.clone(),
    );
    if let Some(value) = entry.roi_volume.as_ref() {
        if !value.is_empty() {
            put_string_inmem(
                &mut object,
                ROI_VOLUME_TAG,
                VR::DS,
                assigned_float_like_string(value),
            );
        }
    }
    object
}

fn build_roi_observation_item(entry: &StructureEntry) -> InMemDicomObject {
    let mut object = InMemDicomObject::new_empty();
    if !entry.populate_observation_fields {
        return object;
    }
    put_string_inmem(
        &mut object,
        OBSERVATION_NUMBER_TAG,
        VR::IS,
        entry.observation_number.to_string(),
    );
    put_string_inmem(
        &mut object,
        REFERENCED_ROI_NUMBER_TAG,
        VR::IS,
        entry.roi_number.to_string(),
    );
    put_string_inmem(
        &mut object,
        RT_ROI_INTERPRETED_TYPE_TAG,
        VR::CS,
        entry.interpreted_type.clone(),
    );
    put_string_inmem(
        &mut object,
        ROI_INTERPRETER_TAG,
        VR::PN,
        entry.roi_interpreter.clone(),
    );
    object
}

fn put_optional_source_text(
    object: &mut InMemDicomObject,
    tag: Tag,
    vr: VR,
    value: Option<&String>,
) {
    if let Some(value) = value.filter(|value| !value.trim().is_empty()) {
        put_string_inmem(object, tag, vr, value.clone());
    }
}

fn apply_roi_source_details(
    object: &mut InMemDicomObject,
    source: &RoiSourceDetails,
) -> Result<(), String> {
    put_optional_source_text(
        object,
        Tag(0x3006, 0x0085),
        VR::SH,
        source.observation_label.as_ref(),
    );
    put_optional_source_text(
        object,
        Tag(0x3006, 0x0088),
        VR::ST,
        source.observation_description.as_ref(),
    );
    put_optional_source_text(
        object,
        Tag(0x300A, 0x00E1),
        VR::SH,
        source.material_id.as_ref(),
    );
    let mut properties = Vec::new();
    for (name, value) in &source.physical_properties {
        if !value.is_finite() || name.trim().is_empty() {
            return Err("Invalid ROI physical property".to_string());
        }
        let mut item = InMemDicomObject::new_empty();
        put_string_inmem(&mut item, Tag(0x3006, 0x00B2), VR::CS, name.clone());
        put_string_inmem(
            &mut item,
            Tag(0x3006, 0x00B4),
            VR::DS,
            crate::format_dicom_decimal(*value),
        );
        properties.push(item);
    }
    if !properties.is_empty() {
        put_sequence_inmem(object, Tag(0x3006, 0x00B0), properties);
    }
    if let Some(code) = &source.identification_code {
        if [&code.scheme, &code.value, &code.meaning]
            .iter()
            .any(|value| value.trim().is_empty())
        {
            return Err("ROI identification code is incomplete".to_string());
        }
        let mut item = InMemDicomObject::new_empty();
        put_string_inmem(&mut item, Tag(0x0008, 0x0102), VR::SH, code.scheme.clone());
        put_string_inmem(&mut item, Tag(0x0008, 0x0100), VR::SH, code.value.clone());
        put_string_inmem(&mut item, Tag(0x0008, 0x0104), VR::LO, code.meaning.clone());
        put_optional_source_text(
            &mut item,
            Tag(0x0008, 0x0103),
            VR::SH,
            code.version.as_ref(),
        );
        if let Some(context) = &code.enhanced_context {
            if [
                &context.mapping_resource,
                &context.context_group_version,
                &context.context_identifier,
                &context.context_uid,
                &context.mapping_resource_uid,
                &context.mapping_resource_name,
            ]
            .iter()
            .any(|value| value.trim().is_empty())
            {
                return Err("Enhanced ROI code context is incomplete".to_string());
            }
            crate::validate_dicom_uid(&context.context_uid, "ContextUID")?;
            crate::validate_dicom_uid(&context.mapping_resource_uid, "MappingResourceUID")?;
            for (tag, vr, value) in [
                (Tag(0x0008, 0x0105), VR::CS, &context.mapping_resource),
                (Tag(0x0008, 0x0106), VR::DT, &context.context_group_version),
                (Tag(0x0008, 0x010F), VR::CS, &context.context_identifier),
                (Tag(0x0008, 0x0117), VR::UI, &context.context_uid),
                (Tag(0x0008, 0x0118), VR::UI, &context.mapping_resource_uid),
                (Tag(0x0008, 0x0122), VR::LO, &context.mapping_resource_name),
            ] {
                put_string_inmem(&mut item, tag, vr, value.clone());
            }
        }
        put_sequence_inmem(object, Tag(0x3006, 0x0086), vec![item]);
    }
    Ok(())
}

fn put_string_inmem(object: &mut InMemDicomObject, tag: Tag, vr: VR, value: String) {
    object.put(DataElement::new(tag, vr, PrimitiveValue::from(value)));
}

fn put_sequence_inmem(object: &mut InMemDicomObject, tag: Tag, items: Vec<InMemDicomObject>) {
    let length = sequence_value_length(&items);
    object.put(DataElement::new(
        tag,
        VR::SQ,
        DataSetSequence::new(items, Length(length)),
    ));
}

fn sequence_value_length(items: &[InMemDicomObject]) -> u32 {
    items.iter().map(item_total_length).sum()
}

fn item_total_length(item: &InMemDicomObject) -> u32 {
    8 + dataset_total_length(item)
}

fn dataset_total_length(item: &InMemDicomObject) -> u32 {
    item.iter().map(element_total_length).sum()
}

fn element_total_length(element: &DataElement<InMemDicomObject>) -> u32 {
    8 + element.length().0
}

fn assigned_float_like_string(value: &str) -> String {
    match value.parse::<f64>() {
        Ok(parsed) if parsed.fract() == 0.0 => format!("{parsed:.1}"),
        Ok(_) => value.to_string(),
        Err(_) => value.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dicom_object::open_file;

    #[test]
    fn retains_material_codes_and_physical_properties() {
        let mut source = RoiSourceDetails {
            observation_description: Some("Full source ROI name".to_string()),
            material_id: Some("WATER".to_string()),
            physical_properties: vec![("REL_ELEC_DENSITY".to_string(), 1.05)],
            identification_code: Some(RoiIdentificationCode {
                scheme: "SCT".to_string(),
                version: None,
                value: "123".to_string(),
                meaning: "Synthetic tissue".to_string(),
                enhanced_context: Some(EnhancedCodeContext {
                    mapping_resource: "99TEST".to_string(),
                    context_group_version: "20260101".to_string(),
                    context_identifier: "TEST1".to_string(),
                    context_uid: "1.2.3.4".to_string(),
                    mapping_resource_uid: "1.2.3.5".to_string(),
                    mapping_resource_name: "Synthetic mapping resource".to_string(),
                }),
            }),
            ..Default::default()
        };
        let mut object = InMemDicomObject::new_empty();
        apply_roi_source_details(&mut object, &source).unwrap();
        assert_eq!(
            object
                .element(Tag(0x3006, 0x0088))
                .unwrap()
                .to_str()
                .unwrap(),
            "Full source ROI name"
        );
        assert_eq!(
            object
                .element(Tag(0x300A, 0x00E1))
                .unwrap()
                .to_str()
                .unwrap(),
            "WATER"
        );
        let properties = object
            .element(Tag(0x3006, 0x00B0))
            .unwrap()
            .items()
            .unwrap();
        assert_eq!(
            properties[0]
                .element(Tag(0x3006, 0x00B4))
                .unwrap()
                .to_str()
                .unwrap(),
            "1.05"
        );
        let codes = object
            .element(Tag(0x3006, 0x0086))
            .unwrap()
            .items()
            .unwrap();
        assert_eq!(
            codes[0]
                .element(Tag(0x0008, 0x0102))
                .unwrap()
                .to_str()
                .unwrap(),
            "SCT"
        );
        for (tag, value) in [
            (Tag(0x0008, 0x0105), "99TEST"),
            (Tag(0x0008, 0x0106), "20260101"),
            (Tag(0x0008, 0x010F), "TEST1"),
            (Tag(0x0008, 0x0117), "1.2.3.4"),
            (Tag(0x0008, 0x0118), "1.2.3.5"),
            (Tag(0x0008, 0x0122), "Synthetic mapping resource"),
        ] {
            assert_eq!(codes[0].element(tag).unwrap().to_str().unwrap(), value);
        }
        source
            .identification_code
            .as_mut()
            .unwrap()
            .enhanced_context
            .as_mut()
            .unwrap()
            .context_uid = "invalid".to_string();
        assert!(apply_roi_source_details(&mut object, &source).is_err());
        source
            .identification_code
            .as_mut()
            .unwrap()
            .enhanced_context = None;
        source.identification_code.as_mut().unwrap().meaning.clear();
        assert!(apply_roi_source_details(&mut object, &source).is_err());
    }

    #[test]
    fn contours_without_an_image_do_not_emit_a_class_only_reference() {
        let mut contour = ContourEntry {
            geometric_type: "POINT".into(),
            number_of_points: 1,
            contour_data: vec!["1".into(), "2".into(), "3".into()],
            referenced_sop_class_uid: CT_IMAGE_SOP_CLASS_UID.into(),
            referenced_sop_instance_uid: None,
        };
        assert!(build_contour_item(&contour)
            .element(CONTOUR_IMAGE_SEQUENCE_TAG)
            .is_err());
        contour.referenced_sop_instance_uid = Some(String::new());
        assert!(build_contour_item(&contour)
            .element(CONTOUR_IMAGE_SEQUENCE_TAG)
            .is_err());
        contour.referenced_sop_instance_uid = Some("1.2.3".into());
        let object = build_contour_item(&contour);
        assert_eq!(
            object
                .element(CONTOUR_IMAGE_SEQUENCE_TAG)
                .unwrap()
                .items()
                .unwrap()[0]
                .element(tags::REFERENCED_SOP_INSTANCE_UID)
                .unwrap()
                .to_str()
                .unwrap(),
            "1.2.3"
        );
    }

    #[test]
    fn writes_readable_rtstruct_identity_references_and_contour() {
        let output =
            std::env::temp_dir().join(format!("pms-export-rtstruct-{}.dcm", std::process::id()));
        let _ = std::fs::remove_file(&output);
        let request = WriteRtStructRequest {
            structure_set_date: None,
            structure_set_time: None,
            output_file: output.display().to_string(),
            struct_instance_uid: "1.2.3.10".to_string(),
            struct_series_instance_uid: String::new(),
            instance_creation_date: "20200101".to_string(),
            instance_creation_time: "010203".to_string(),
            study_date: "20200101".to_string(),
            study_time: "010203".to_string(),
            patient_name: "Fixture^Patient".to_string(),
            patient_id: "FIXTURE".to_string(),
            patient_birth_date: String::new(),
            patient_sex: "O".to_string(),
            referring_physician_name: String::new(),
            physicians_of_record: String::new(),
            study_description: "Structure study".to_string(),
            structure_set_label: "FIXTURE".to_string(),
            study_id: "STUDY".to_string(),
            manufacturer_model_name: "PMS".to_string(),
            software_versions: vec!["1.0".to_string(), "test".to_string()],
            study_instance_uid: "1.2.3.20".to_string(),
            referenced_study_instance_uid: String::new(),
            frame_of_reference_uid: "1.2.3.22".to_string(),
            referenced_series_instance_uid: "1.2.3.23".to_string(),
            structure_set_name: "Fixture".to_string(),
            series_number: "1".to_string(),
            contour_images: vec![ContourImageRef {
                referenced_sop_class_uid: CT_IMAGE_SOP_CLASS_UID.to_string(),
                referenced_sop_instance_uid: "1.2.3.30".to_string(),
            }],
            structure_entries: vec![StructureEntry {
                roi_number: 7,
                roi_name: "CTV".to_string(),
                roi_display_color: Some(vec![255, 0, 0]),
                generation_algorithm: "MANUAL".to_string(),
                referenced_frame_of_reference_uid: "1.2.3.22".to_string(),
                roi_volume: Some("12".to_string()),
                populate_observation_fields: true,
                observation_number: 9,
                interpreted_type: "TARGET".to_string(),
                roi_interpreter: "Doctor^A".to_string(),
                contours: vec![ContourEntry {
                    geometric_type: "CLOSED_PLANAR".to_string(),
                    number_of_points: 3,
                    contour_data: vec![
                        "1".to_string(),
                        "2.5".to_string(),
                        "3".to_string(),
                        "4".to_string(),
                        "5".to_string(),
                        "6".to_string(),
                        "7".to_string(),
                        "8".to_string(),
                        "9".to_string(),
                    ],
                    referenced_sop_class_uid: String::new(),
                    referenced_sop_instance_uid: Some("1.2.3.30".to_string()),
                }],
            }],
        };

        write_rtstruct_file(&request).unwrap();
        let object = open_file(&output).unwrap();
        assert_eq!(
            object
                .element(tags::SOP_CLASS_UID)
                .unwrap()
                .to_str()
                .unwrap(),
            RTSTRUCT_SOP_CLASS_UID
        );
        assert_eq!(
            object
                .element(tags::SOP_INSTANCE_UID)
                .unwrap()
                .to_str()
                .unwrap(),
            "1.2.3.10"
        );
        assert_eq!(
            object
                .element(tags::SERIES_INSTANCE_UID)
                .unwrap()
                .to_str()
                .unwrap(),
            generate_dicom_series_uid(RTSTRUCT_MODALITY, "1.2.3.10")
        );

        let referenced_study = &object
            .element(tags::REFERENCED_STUDY_SEQUENCE)
            .unwrap()
            .items()
            .unwrap()[0];
        assert_eq!(
            referenced_study
                .element(tags::REFERENCED_SOP_INSTANCE_UID)
                .unwrap()
                .to_str()
                .unwrap(),
            "1.2.3.20"
        );

        let referenced_frame = &object
            .element(REFERENCED_FRAME_OF_REFERENCE_SEQUENCE_TAG)
            .unwrap()
            .items()
            .unwrap()[0];
        let rt_referenced_study = &referenced_frame
            .element(RT_REFERENCED_STUDY_SEQUENCE_TAG)
            .unwrap()
            .items()
            .unwrap()[0];
        assert_eq!(
            rt_referenced_study
                .element(tags::REFERENCED_SOP_CLASS_UID)
                .unwrap()
                .to_str()
                .unwrap(),
            "1.2.840.10008.3.1.2.3.2"
        );
        assert_eq!(
            referenced_frame
                .element(tags::FRAME_OF_REFERENCE_UID)
                .unwrap()
                .to_str()
                .unwrap(),
            "1.2.3.22"
        );
        assert_eq!(
            rt_referenced_study
                .element(tags::REFERENCED_SOP_INSTANCE_UID)
                .unwrap()
                .to_str()
                .unwrap(),
            "1.2.3.20"
        );
        let referenced_series = &rt_referenced_study
            .element(RT_REFERENCED_SERIES_SEQUENCE_TAG)
            .unwrap()
            .items()
            .unwrap()[0];
        assert_eq!(
            referenced_series
                .element(tags::SERIES_INSTANCE_UID)
                .unwrap()
                .to_str()
                .unwrap(),
            "1.2.3.23"
        );
        let referenced_image = &referenced_series
            .element(CONTOUR_IMAGE_SEQUENCE_TAG)
            .unwrap()
            .items()
            .unwrap()[0];
        assert_eq!(
            referenced_image
                .element(tags::REFERENCED_SOP_CLASS_UID)
                .unwrap()
                .to_str()
                .unwrap(),
            CT_IMAGE_SOP_CLASS_UID
        );
        assert_eq!(
            referenced_image
                .element(tags::REFERENCED_SOP_INSTANCE_UID)
                .unwrap()
                .to_str()
                .unwrap(),
            "1.2.3.30"
        );

        let roi_contour = &object
            .element(ROI_CONTOUR_SEQUENCE_TAG)
            .unwrap()
            .items()
            .unwrap()[0];
        assert_eq!(
            roi_contour
                .element(REFERENCED_ROI_NUMBER_TAG)
                .unwrap()
                .to_str()
                .unwrap(),
            "7"
        );
        let contour = &roi_contour
            .element(CONTOUR_SEQUENCE_TAG)
            .unwrap()
            .items()
            .unwrap()[0];
        assert_eq!(
            contour
                .element(CONTOUR_GEOMETRIC_TYPE_TAG)
                .unwrap()
                .to_str()
                .unwrap(),
            "CLOSED_PLANAR"
        );
        assert_eq!(
            contour
                .element(NUMBER_OF_CONTOUR_POINTS_TAG)
                .unwrap()
                .to_str()
                .unwrap(),
            "3"
        );
        assert_eq!(
            contour
                .element(CONTOUR_DATA_TAG)
                .unwrap()
                .to_multi_float64()
                .unwrap(),
            vec![1.0, 2.5, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0]
        );
        let contour_image = &contour
            .element(CONTOUR_IMAGE_SEQUENCE_TAG)
            .unwrap()
            .items()
            .unwrap()[0];
        assert_eq!(
            contour_image
                .element(tags::REFERENCED_SOP_CLASS_UID)
                .unwrap()
                .to_str()
                .unwrap(),
            CT_IMAGE_SOP_CLASS_UID
        );
        assert_eq!(
            contour_image
                .element(tags::REFERENCED_SOP_INSTANCE_UID)
                .unwrap()
                .to_str()
                .unwrap(),
            "1.2.3.30"
        );

        let structure_set_roi = &object
            .element(STRUCTURE_SET_ROI_SEQUENCE_TAG)
            .unwrap()
            .items()
            .unwrap()[0];
        assert_eq!(
            structure_set_roi
                .element(ROI_NAME_TAG)
                .unwrap()
                .to_str()
                .unwrap(),
            "CTV"
        );
        let observation = &object
            .element(RT_ROI_OBSERVATIONS_SEQUENCE_TAG)
            .unwrap()
            .items()
            .unwrap()[0];
        assert_eq!(
            observation
                .element(OBSERVATION_NUMBER_TAG)
                .unwrap()
                .to_str()
                .unwrap(),
            "9"
        );
        assert_eq!(
            observation
                .element(RT_ROI_INTERPRETED_TYPE_TAG)
                .unwrap()
                .to_str()
                .unwrap(),
            "TARGET"
        );

        assert_eq!(
            object
                .element(STRUCTURE_SET_DATE_TAG)
                .unwrap()
                .to_str()
                .unwrap(),
            request.study_date
        );
        assert_eq!(
            object
                .element(STRUCTURE_SET_TIME_TAG)
                .unwrap()
                .to_str()
                .unwrap(),
            request.study_time
        );
        let mut overridden = request.clone();
        overridden.structure_set_date = Some("20261021".into());
        overridden.structure_set_time = Some("081234".into());
        write_rtstruct_file(&overridden).unwrap();
        let object = open_file(&output).unwrap();
        assert_eq!(
            object
                .element(STRUCTURE_SET_DATE_TAG)
                .unwrap()
                .to_str()
                .unwrap(),
            "20261021"
        );
        assert_eq!(
            object
                .element(STRUCTURE_SET_TIME_TAG)
                .unwrap()
                .to_str()
                .unwrap(),
            "081234"
        );
        assert_eq!(
            object.element(tags::STUDY_DATE).unwrap().to_str().unwrap(),
            request.study_date
        );
        assert_eq!(
            object.element(tags::STUDY_TIME).unwrap().to_str().unwrap(),
            request.study_time
        );
        overridden.structure_set_date = Some(String::new());
        overridden.structure_set_time = Some(String::new());
        write_rtstruct_file(&overridden).unwrap();
        let object = open_file(&output).unwrap();
        assert_eq!(
            object
                .element(STRUCTURE_SET_DATE_TAG)
                .unwrap()
                .to_str()
                .unwrap(),
            ""
        );
        assert_eq!(
            object
                .element(STRUCTURE_SET_TIME_TAG)
                .unwrap()
                .to_str()
                .unwrap(),
            ""
        );
        let details = RtStructSourceDetails {
            description: Some("Source structure description".into()),
            rois: [(
                7,
                RoiSourceDetails {
                    description: Some("Source ROI description".into()),
                    material_id: Some("WATER".into()),
                    physical_properties: vec![("REL_ELEC_DENSITY".into(), 1.05)],
                    ..Default::default()
                },
            )]
            .into_iter()
            .collect(),
        };
        write_rtstruct_file_with_source_details(&request, None, None, &details).unwrap();
        let object = open_file(&output).unwrap();
        assert_eq!(
            object
                .element(Tag(0x3006, 0x0006))
                .unwrap()
                .to_str()
                .unwrap(),
            "Source structure description"
        );
        let roi = &object
            .element(STRUCTURE_SET_ROI_SEQUENCE_TAG)
            .unwrap()
            .items()
            .unwrap()[0];
        assert_eq!(
            roi.element(Tag(0x3006, 0x0028)).unwrap().to_str().unwrap(),
            "Source ROI description"
        );
        let observation = &object
            .element(RT_ROI_OBSERVATIONS_SEQUENCE_TAG)
            .unwrap()
            .items()
            .unwrap()[0];
        assert_eq!(
            observation
                .element(Tag(0x300A, 0x00E1))
                .unwrap()
                .to_str()
                .unwrap(),
            "WATER"
        );
        let property = &observation
            .element(Tag(0x3006, 0x00B0))
            .unwrap()
            .items()
            .unwrap()[0];
        assert_eq!(
            property
                .element(Tag(0x3006, 0x00B4))
                .unwrap()
                .to_float64()
                .unwrap(),
            1.05
        );
        let _ = std::fs::remove_file(output);
    }

    #[test]
    fn legacy_json_can_omit_structure_set_date_and_time() {
        let mut values = serde_json::Map::new();
        for key in [
            "output_file",
            "struct_instance_uid",
            "struct_series_instance_uid",
            "instance_creation_date",
            "instance_creation_time",
            "study_date",
            "study_time",
            "patient_name",
            "patient_id",
            "patient_birth_date",
            "patient_sex",
            "referring_physician_name",
            "physicians_of_record",
            "study_description",
            "structure_set_label",
            "study_id",
            "manufacturer_model_name",
            "study_instance_uid",
            "frame_of_reference_uid",
            "referenced_series_instance_uid",
            "structure_set_name",
            "series_number",
        ] {
            values.insert(key.into(), serde_json::json!(""));
        }
        for key in ["software_versions", "contour_images", "structure_entries"] {
            values.insert(key.into(), serde_json::json!([]));
        }
        let request: WriteRtStructRequest = serde_json::from_value(values.into()).unwrap();
        assert!(request.structure_set_date.is_none());
        assert!(request.structure_set_time.is_none());
    }
}
