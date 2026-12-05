//! Explicit-model TaiChi export with staged publication and technical validation.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use pms_dicom::{
    format_dicom_decimal, generate_dicom_series_uid, write_ct_slice, write_rtstruct_file,
    ContourEntry, ContourImageRef, CtSliceWriteRequest, StructureEntry, WriteRtStructRequest,
    CT_IMAGE_SOP_CLASS_UID,
};
use pms_taichi::{
    parse_graph_identity, scan_image_geometry, scan_model_collections, scan_roi_geometry,
    TaichiGraphIdentity, TaichiModelSelection, TaichiSeriesMetadata,
};
use serde::Serialize;

pub const MANIFEST_NAME: &str = "taichi_research_manifest.json";

#[derive(Debug, Serialize)]
pub struct TaichiWrittenImage {
    pub source_uid: String,
    pub sop_instance_uid: String,
    pub file: String,
}

#[derive(Debug, Serialize)]
pub struct TaichiWrittenRoi {
    pub source_uid: Option<String>,
    pub source_marker_offset: Option<usize>,
    pub source_scope: String,
    pub name: String,
    pub number: usize,
    pub excluded_non_image_contours: usize,
    pub palette_index: Option<u32>,
    pub type_code: Option<u32>,
    pub interpreted_type: String,
    pub generation_algorithm: String,
    pub display_color: Option<[u8; 3]>,
    pub properties_offset: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_marker_properties: Option<[u32; 3]>,
}

#[derive(Debug, Serialize)]
pub struct TaichiResearchManifest {
    pub schema_version: u32,
    pub research_only: bool,
    pub limitations: Vec<String>,
    pub identity: TaichiGraphIdentity,
    pub selection: TaichiModelSelection,
    pub source_series: TaichiSeriesMetadata,
    pub plan_kind: pms_taichi::series::TaichiPlanKind,
    pub plan_kind_basis: String,
    pub warnings: Vec<String>,
    pub ct_series_instance_uid: String,
    pub rtstruct_sop_instance_uid: String,
    pub rtstruct_series_instance_uid: String,
    pub rtstruct_file: String,
    pub images: Vec<TaichiWrittenImage>,
    pub rois: Vec<TaichiWrittenRoi>,
    pub technical_integrity: pms_validate::DicomRtOutputValidation,
    pub study_date: String,
    pub acquisition_date: String,
    pub study_date_policy: String,
    pub roi_attribute_dictionary: String,
    pub source_model_controls: pms_taichi::model_controls::TaichiModelControls,
    pub source_graph_audit: pms_taichi::TaichiGraphAudit,
    pub source_patient_save_evidence: pms_taichi::TaichiPatientSaveEvidence,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_dose: Option<crate::taichi_plan_export::TaichiWrittenPlanDose>,
}

/// Writes a new directory, publishing it only after CT/RTSTRUCT integrity checks.
/// The destination parent must exist; existing destinations are never reused.
pub fn export_taichi_model(
    input: &Path,
    model_uid: &str,
    destination: &Path,
) -> Result<TaichiResearchManifest, String> {
    export_selected_model(input, model_uid, destination, false, false, None)?
        .manifest
        .ok_or("TaiChi model manifest unavailable".into())
}

/// Writes CT/RTSTRUCT/RTPLAN/RTDOSE for one explicitly selected source model.
pub fn export_taichi_plan(
    input: &Path,
    model_uid: &str,
    destination: &Path,
) -> Result<TaichiResearchManifest, String> {
    export_selected_model(input, model_uid, destination, true, false, None)?
        .manifest
        .ok_or("TaiChi plan manifest unavailable".into())
}

pub struct TaichiConversionAttempt {
    pub manifest: Option<TaichiResearchManifest>,
    pub output_count: usize,
    pub object_issues: Vec<crate::conversion_outcome::ConversionIssue>,
}

pub fn export_taichi_best_effort(
    input: &Path,
    model_uid: &str,
    destination: &Path,
    modalities: &[String],
) -> Result<TaichiConversionAttempt, String> {
    let with_plan = modalities.is_empty()
        || modalities
            .iter()
            .any(|modality| modality == "RTPLAN" || modality == "RTDOSE");
    export_selected_model(
        input,
        model_uid,
        destination,
        with_plan,
        true,
        Some(modalities),
    )
}

fn export_selected_model(
    input: &Path,
    model_uid: &str,
    destination: &Path,
    with_plan_dose: bool,
    keep_partial: bool,
    modalities: Option<&[String]>,
) -> Result<TaichiConversionAttempt, String> {
    let source = input
        .canonicalize()
        .map_err(|e| format!("Cannot resolve TaiChi source: {e}"))?;
    let parent = destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let parent = parent
        .canonicalize()
        .map_err(|e| format!("Cannot resolve output parent: {e}"))?;
    let name = destination
        .file_name()
        .ok_or("TaiChi output must name a new directory")?;
    let destination = parent.join(name);
    if destination.starts_with(&source) || source.starts_with(&destination) {
        return Err("TaiChi output must be outside the source directory".into());
    }
    require_absent(&destination)?;
    let stage = parent.join(format!(
        ".taichi-research-stage-{}",
        fresh_uid("TAICHI-STAGE", model_uid)
    ));
    fs::create_dir(&stage).map_err(|e| format!("Cannot create TaiChi output stage: {e}"))?;
    let image_only = modalities.is_some_and(|modalities| {
        !modalities.is_empty() && modalities.iter().all(|modality| modality == "CT")
    });
    let want_dose = modalities.is_none_or(|modalities| {
        modalities.is_empty() || modalities.iter().any(|modality| modality == "RTDOSE")
    });
    let result = write_model(
        &source,
        model_uid,
        &stage,
        with_plan_dose,
        image_only,
        want_dose,
    );
    let result = match result {
        Ok(Some(manifest)) => Ok(TaichiConversionAttempt {
            output_count: manifest.technical_integrity.dicom_file_count,
            manifest: Some(manifest),
            object_issues: Vec::new(),
        }),
        Ok(None) => {
            let report = pms_validate::validate_dicomrt_output(&stage)?;
            if !report.pass {
                return Err(format!(
                    "TaiChi CT output failed technical integrity: {:?}",
                    report.errors
                ));
            }
            Ok(TaichiConversionAttempt {
                output_count: report.dicom_file_count,
                manifest: None,
                object_issues: Vec::new(),
            })
        }
        Err(error) if keep_partial => {
            let issue = crate::conversion_outcome::issue_from_error("export", error);
            let has_dicom = fs::read_dir(&stage)
                .map_err(|error| error.to_string())?
                .flatten()
                .any(|entry| {
                    entry
                        .path()
                        .extension()
                        .is_some_and(|extension| extension == "dcm")
                });
            if has_dicom {
                let report = pms_validate::validate_dicomrt_output(&stage)?;
                if !report.pass {
                    fs::remove_dir_all(&stage).map_err(|error| error.to_string())?;
                    return Err(format!(
                        "TaiChi partial output failed technical integrity: {:?}",
                        report.errors
                    ));
                }
                Ok(TaichiConversionAttempt {
                    manifest: None,
                    output_count: report.dicom_file_count,
                    object_issues: vec![issue],
                })
            } else {
                fs::remove_dir_all(&stage).map_err(|error| error.to_string())?;
                return Ok(TaichiConversionAttempt {
                    manifest: None,
                    output_count: 0,
                    object_issues: vec![issue],
                });
            }
        }
        Err(error) => Err(error),
    }
    .and_then(|attempt| {
        require_absent(&destination)?;
        fs::rename(&stage, &destination)
            .map_err(|e| format!("Cannot publish TaiChi output: {e}"))?;
        Ok(attempt)
    });
    match result {
        Ok(manifest) => Ok(manifest),
        Err(error) => {
            fs::remove_dir_all(&stage).map_err(|cleanup| {
                format!(
                    "{error}; cannot remove stage {}: {cleanup}",
                    stage.display()
                )
            })?;
            Err(error)
        }
    }
}

fn require_absent(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!(
            "Cannot inspect TaiChi destination {}: {error}",
            path.display()
        )),
        Ok(_) => Err(format!(
            "TaiChi destination already exists: {}",
            path.display()
        )),
    }
}

fn read_payload(path: &Path) -> Result<(Vec<u8>, String), String> {
    let bytes = fs::read(path).map_err(|error| {
        let prefix = if error.kind() == std::io::ErrorKind::NotFound {
            crate::conversion_outcome::SOURCE_MISSING
        } else {
            ""
        };
        format!("{}Cannot read {}: {}", prefix, path.display(), error)
    })?;
    let block = pms_taichi::container::parse_block_bytes(&bytes)
        .map_err(|e| format!("Invalid container {}: {e}", path.display()))?;
    let data = pms_taichi::decompress_payload(block.payload_bytes(&bytes))
        .map_err(|e| format!("Cannot decode {}: {e}", path.display()))?;
    Ok((data, block.version))
}

fn write_model(
    input: &Path,
    model_uid: &str,
    stage: &Path,
    with_plan_dose: bool,
    image_only: bool,
    want_dose: bool,
) -> Result<Option<TaichiResearchManifest>, String> {
    let (data, container_version) = read_payload(&input.join("PatientData.dat"))?;
    if container_version != "6.30.4981"
        || pms_taichi::series::parse_graph_producer(&data)? != "Prowess Panther 18"
    {
        return Err("Research ROI attribute mappings are limited to Panther 18 / 6.30.4981".into());
    }
    let identity = parse_graph_identity(&data)?;
    let source_graph_audit = pms_taichi::parse_graph_audit(&data)?;
    let source_patient_save_evidence = source_graph_audit.patient_save_evidence()?;
    let mut warnings = Vec::new();
    let header = pms_taichi::inventory::read_patient_header(input, &mut warnings);
    if !warnings.is_empty() {
        return Err(format!(
            "TaiChi header diagnostics: {}",
            warnings.join("; ")
        ));
    }
    if header.patient_uid != identity.patient_uid {
        return Err("TaiChi header patient UID differs from PatientData graph identity".into());
    }
    if source_graph_audit.patient_record.id != header.patient_id {
        return Err("Source graph patient record ID differs from the patient header".into());
    }
    let study_date = registration_study_date(&header.register_date_time)?;
    let geometry = scan_image_geometry(&data);
    let rois = scan_roi_geometry(&data);
    let models = scan_model_collections(&data, &rois, &geometry);
    let selection = models.select(model_uid, &rois, &geometry)?;
    if geometry.truncated
        || rois.truncated
        || !geometry.rejected_candidates.is_empty()
        || !rois.rejected_candidates.is_empty()
    {
        return Err(format!(
            "Incomplete TaiChi discovery: {:?}; {:?}",
            geometry.rejected_candidates, rois.rejected_candidates
        ));
    }
    let model = models
        .models
        .iter()
        .find(|m| m.uid == model_uid)
        .ok_or("Selected model disappeared")?;
    if !selection.image_linked_roi_uids.is_empty() {
        return Err(
            "Research writing requires declared control ROI membership, not image-link association"
                .into(),
        );
    }
    let model_list = pms_taichi::parse_model_list_at(
        &data,
        source_graph_audit.patient_record.end_offset,
        &rois,
        &geometry,
    )?;
    let image_list = pms_taichi::parse_image_list_at(&data, model_list.end_offset)?;
    image_list.validate_models(&model_list, &geometry)?;
    if !model_list.models.iter().any(|envelope| {
        envelope.model_collection_offset == model.offset && envelope.model_uid == model.uid
    }) {
        return Err("Selected CT/RTSTRUCT model is outside the counted model list".into());
    }
    let source_series = image_list.series(&model.series_uid)?;
    let series = &source_series.metadata;
    if series.patient_position != "HFS" || series.secondary_position != "HFS" {
        return Err(
            "Only the paired-verified HFS source position is supported for research export".into(),
        );
    }
    let patient = source_series.patient.clone();
    let acquisition_date = birth_date(series.date_value)?;
    let plan_kind = pms_taichi::series::classify_plan_kind(&header.patient_id, &patient.id);
    if plan_kind == pms_taichi::series::TaichiPlanKind::Unknown {
        return Err(
            "Cannot classify selected model: missing source image or archive patient ID".into(),
        );
    }
    if plan_kind == pms_taichi::series::TaichiPlanKind::Clinical
        && (source_graph_audit.patient_record.birth_julian_day != patient.birth_julian_day
            || source_graph_audit.patient_record.sex_code != patient.sex_code)
    {
        return Err(
            "Source graph patient birth/sex differs from the selected series patient".into(),
        );
    }
    let birth_date = source_birth_date(patient.birth_julian_day, plan_kind)?;
    let sex = match patient.sex_code {
        0 => "M",
        1 => "F",
        2 if plan_kind == pms_taichi::series::TaichiPlanKind::Qa => "",
        other => return Err(format!("Unsupported source sex code {other}")),
    };
    let mut selected = selection
        .image_uids
        .iter()
        .map(|uid| geometry.image(uid))
        .collect::<Result<Vec<_>, _>>()?;
    series.validate_image_planes(&selected)?;
    selected.sort_by(|a, b| a.matrix[14].total_cmp(&b.matrix[14]));
    if selected
        .windows(2)
        .any(|v| (v[0].matrix[14] - v[1].matrix[14]).abs() < 0.0001)
    {
        return Err("Selected model has duplicate/ambiguous axial slice positions".into());
    }
    let files = image_files(input)?;
    let ct_series_uid = fresh_uid("TAICHI-CT-SERIES", model_uid);
    let mut written_images = Vec::new();
    let mut uid_map = HashMap::new();
    for (index, image) in selected.iter().enumerate() {
        let path = files.get(&image.uid).ok_or_else(|| {
            format!(
                "{}Missing image block {}",
                crate::conversion_outcome::SOURCE_MISSING,
                image.uid
            )
        })?;
        let bytes = fs::read(path).map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
        let block = pms_taichi::container::parse_block_bytes(&bytes)?;
        if block.block_name != image.uid {
            return Err(format!(
                "Source image block identity changed while reading {}",
                path.display()
            ));
        }
        let pixels = pms_taichi::decode_image_payload(block.payload_bytes(&bytes))?;
        if pixels.columns != Some(image.dimensions[0] as usize)
            || pixels.rows != Some(image.dimensions[1] as usize)
        {
            return Err(format!(
                "Image dimensions differ from source metadata: {}",
                path.display()
            ));
        }
        source_series
            .images
            .iter()
            .find(|record| record.uid == image.uid)
            .ok_or("Selected source image lacks a counted image record")?
            .validate_hu_pixels(&pixels.image)?;
        let sop_uid = fresh_uid("TAICHI-CT-SOP", &image.uid);
        let file = format!("CT_{:04}.dcm", index + 1);
        let origin = image.project_point([
            0.0,
            f64::from(image.dimensions[1]) * image.spacing[1],
            image.plane_position,
        ])?;
        if (origin[2] - image.matrix[14]).abs() > 0.001
            || !image.slice_thickness.is_finite()
            || image.slice_thickness <= 0.0
        {
            return Err(format!("Inconsistent source slice geometry {}", image.uid));
        }
        write_ct_slice(&CtSliceWriteRequest {
            output_file: stage.join(&file), sop_instance_uid:sop_uid.clone(),
            study_instance_uid:identity.study_uid.clone(), series_instance_uid:ct_series_uid.clone(),
            frame_of_reference_uid:series.frame_of_reference_uid.clone(),
            patient_name:patient.name.clone(),patient_id:patient.id.clone(),patient_birth_date:birth_date.clone(),patient_sex:sex.into(),
            patient_position:Some(series.patient_position.clone()),position_reference_indicator:String::new(),
            acquisition_number:None,kvp:None,study_date:study_date.clone(),study_time:String::new(),
            series_date:Some(acquisition_date.clone()),acquisition_date:acquisition_date.clone(),acquisition_time:String::new(),study_id:String::new(),accession_number:String::new(),
            referring_physician_name:String::new(),study_description:String::new(),series_description:series.description.clone(),
            derivation_description:"Research-only PMS TaiChiPro decoding of source int16 HU pixels; rows reversed; source-only axial geometry".into(),
            series_number:1,instance_number:i32::try_from(index+1).map_err(|_|"Too many CT slices")?,
            image_position_patient:origin,image_orientation_patient:[1.0,0.0,0.0,0.0,1.0,0.0],
            pixel_spacing:[image.spacing[1],image.spacing[0]],slice_thickness:image.slice_thickness,slice_location:Some(origin[2]),
            rows:u16::try_from(image.dimensions[1]).map_err(|_|"CT rows overflow")?,
            columns:u16::try_from(image.dimensions[0]).map_err(|_|"CT columns overflow")?,
            bits_allocated:16,bits_stored:16,high_bit:15,pixel_representation:1,rescale_intercept:0.0,rescale_slope:1.0,
            window_center:None,window_width:None,pixel_data:pixels.rows_top_down().iter().flat_map(|v|v.to_le_bytes()).collect(),
        })?;
        uid_map.insert(image.uid.clone(), sop_uid.clone());
        written_images.push(TaichiWrittenImage {
            source_uid: image.uid.clone(),
            sop_instance_uid: sop_uid,
            file,
        });
    }
    if image_only {
        return Ok(None);
    }
    let mut entries = Vec::new();
    let mut written_rois = Vec::new();
    for (scope, uids) in [
        ("declared_volume_member", &selection.member_roi_uids),
        ("declared_control_member", &selection.control_roi_uids),
    ] {
        for uid in uids {
            let mut matches = rois.rois.iter().filter(|roi| &roi.uid == uid);
            let roi = matches
                .next()
                .ok_or_else(|| format!("Missing selected ROI {uid}"))?;
            if matches.next().is_some() {
                return Err(format!("Ambiguous selected ROI {uid}"));
            }
            let mut contours = Vec::new();
            let mut excluded = 0;
            for contour in &roi.contours {
                if contour.reference_kind == 1 {
                    excluded += 1;
                    continue;
                }
                let points = geometry.project_contour(contour)?;
                if points.len() < 3 {
                    return Err(format!("ROI {} has fewer than 3 contour points", roi.name));
                }
                let image_uid = &geometry.frame(&contour.primary_uid)?.image_uid;
                let sop = uid_map
                    .get(image_uid)
                    .ok_or("ROI contour references image outside selected model")?;
                contours.push(contour_entry(points, "CLOSED_PLANAR", Some(sop.clone())));
            }
            if contours.is_empty() {
                return Err(format!(
                    "Selected ROI {} has no image-plane contours",
                    roi.name
                ));
            }
            let number = entries.len() + 1;
            let (palette_index, type_code, interpreted_type, properties_offset) =
                if scope == "declared_volume_member" {
                    let volume = model
                        .volumes
                        .iter()
                        .find(|v| &v.uid == uid)
                        .ok_or("Selected volume properties missing")?;
                    (
                        volume.properties.palette_index,
                        Some(volume.properties.type_code),
                        volume.properties.interpreted_type()?,
                        volume.properties.offset,
                    )
                } else {
                    let properties = &model
                        .controls
                        .rois
                        .iter()
                        .find(|r| &r.uid == uid)
                        .ok_or("Selected control ROI properties missing")?
                        .properties;
                    (
                        properties.palette_index,
                        Some(properties.values[0]),
                        properties.interpreted_type()?,
                        properties.offset,
                    )
                };
            let display_color = pms_taichi::roi_properties::observed_palette_rgb(palette_index)?;
            let mut entry =
                structure_entry(number, &roi.name, &series.frame_of_reference_uid, contours);
            entry.roi_display_color = Some(display_color.map(i32::from).to_vec());
            entry.interpreted_type = interpreted_type.into();
            entries.push(entry);
            written_rois.push(TaichiWrittenRoi {
                source_uid: Some(uid.clone()),
                source_marker_offset: None,
                source_scope: scope.into(),
                name: roi.name.clone(),
                number,
                excluded_non_image_contours: excluded,
                palette_index: Some(palette_index),
                type_code,
                interpreted_type: interpreted_type.into(),
                generation_algorithm: String::new(),
                display_color: Some(display_color),
                properties_offset,
                source_marker_properties: None,
            });
        }
    }
    for marker in &model.markers {
        let point = geometry.project_marker(marker)?;
        let number = entries.len() + 1;
        let unmapped_qa_marker = plan_kind == pms_taichi::series::TaichiPlanKind::Qa
            && matches!(marker.properties, [0, 0, 0] | [1, 1, 0] | [2, 2, 0]);
        let palette_index = if unmapped_qa_marker {
            let warning = format!("QA marker {}: optional display color omitted; source properties {:?} have no verified palette mapping", marker.name, marker.properties);
            warnings.push(warning);
            None
        } else {
            Some(pms_taichi::roi_properties::observed_marker_palette(
                marker.properties,
            )?)
        };
        let display_color = palette_index
            .map(pms_taichi::roi_properties::observed_palette_rgb)
            .transpose()?;
        let mut entry = structure_entry(
            number,
            &marker.name,
            &series.frame_of_reference_uid,
            vec![contour_entry(vec![point], "POINT", None)],
        );
        entry.roi_display_color = display_color.map(|color| color.map(i32::from).to_vec());
        entry.interpreted_type = "MARKER".into();
        entry.generation_algorithm = "MANUAL".into();
        entries.push(entry);
        written_rois.push(TaichiWrittenRoi {
            source_uid: None,
            source_marker_offset: Some(marker.offset),
            source_scope: "model_point_marker".into(),
            name: marker.name.clone(),
            number,
            excluded_non_image_contours: 0,
            palette_index,
            type_code: None,
            interpreted_type: "MARKER".into(),
            generation_algorithm: "MANUAL".into(),
            display_color,
            properties_offset: marker.offset,
            source_marker_properties: Some(marker.properties),
        });
    }
    if entries.is_empty() {
        return Err(format!(
            "{}Selected model contains no ROI contours or markers",
            crate::conversion_outcome::SOURCE_MISSING
        ));
    }
    let struct_uid = fresh_uid("TAICHI-RS-SOP", model_uid);
    let struct_series_uid = fresh_uid("TAICHI-RS-SERIES", model_uid);
    let struct_file = "RS_research.dcm".to_string();
    let now = time::OffsetDateTime::now_utc();
    let creation_date = format!(
        "{:04}{:02}{:02}",
        now.year(),
        u8::from(now.month()),
        now.day()
    );
    let creation_time = format!("{:02}{:02}{:02}", now.hour(), now.minute(), now.second());
    write_rtstruct_file(&WriteRtStructRequest {
        output_file: stage
            .join(&struct_file)
            .to_str()
            .ok_or("Non-UTF8 output path")?
            .into(),
        struct_instance_uid: struct_uid.clone(),
        struct_series_instance_uid: struct_series_uid.clone(),
        instance_creation_date: creation_date.clone(),
        instance_creation_time: creation_time.clone(),
        study_date: study_date.clone(),
        study_time: String::new(),
        structure_set_date: Some(creation_date.clone()),
        structure_set_time: Some(creation_time.clone()),
        patient_name: patient.name.clone(),
        patient_id: patient.id.clone(),
        patient_birth_date: birth_date.clone(),
        patient_sex: sex.into(),
        referring_physician_name: String::new(),
        physicians_of_record: String::new(),
        study_description: String::new(),
        structure_set_label: "TAICHI_RESEARCH".into(),
        study_id: String::new(),
        manufacturer_model_name: "PMS TaiChi research-only".into(),
        software_versions: vec![env!("CARGO_PKG_VERSION").into()],
        study_instance_uid: identity.study_uid.clone(),
        referenced_study_instance_uid: identity.study_uid.clone(),
        frame_of_reference_uid: series.frame_of_reference_uid.clone(),
        referenced_series_instance_uid: ct_series_uid.clone(),
        structure_set_name: "Research-only explicit TaiChi source model".into(),
        series_number: "2".into(),
        contour_images: written_images
            .iter()
            .map(|i| ContourImageRef {
                referenced_sop_class_uid: CT_IMAGE_SOP_CLASS_UID.into(),
                referenced_sop_instance_uid: i.sop_instance_uid.clone(),
            })
            .collect(),
        structure_entries: entries,
    })?;
    let plan_dose = if with_plan_dose {
        crate::taichi_plan_export::write_plan_dose(
            crate::taichi_plan_export::TaichiPlanWriteContext {
                input,
                data: &data,
                stage,
                model_uid,
                model_list: &model_list,
                models: &models,
                geometry: &geometry,
                patient: &patient,
                series,
                study_uid: &identity.study_uid,
                struct_uid: &struct_uid,
                study_date: &study_date,
                birth_date: &birth_date,
                sex,
                creation_date: &creation_date,
                creation_time: &creation_time,
                want_dose,
            },
        )?
    } else {
        None
    };
    let technical_integrity = pms_validate::validate_dicomrt_output(stage)?;
    let expected_files = written_images.len()
        + 1
        + usize::from(with_plan_dose)
        + usize::from(with_plan_dose && want_dose);
    if !technical_integrity.pass || technical_integrity.dicom_file_count != expected_files {
        return Err(format!(
            "Written TaiChi DICOM failed technical integrity: {:?}",
            technical_integrity.errors
        ));
    }
    let manifest=TaichiResearchManifest {
        schema_version:2,research_only:true,
        limitations:vec![
            "Explicit source model selection; uninterpreted flags are not clinical active/approved indicators.".into(),
            "Counted audit records expose historical acceptance and patient saves, not current model approval or a model-save timestamp. Save evidence uses serialized event order, not the largest clock value.".into(),
            "Control ROIs belong to the sequential counted control array; kind-1 non-image contours are counted and excluded from DICOM output. Auxiliary record roles remain unassigned.".into(),
            "New CT series/SOP and RTSTRUCT identities; source study/frame UIDs retained. ROI numbers are output-local.".into(),
            "QA classification compares the source image patient ID with the archive patient ID. QA retains source image/phantom identity; zero birth date and unassigned sex code 2 are emitted empty, not copied from the clinical patient.".into(),
            if with_plan_dose {
                "RTPLAN/RTDOSE included; machine name is source-verbatim. Unknown SAD/SSD/device distances omitted, MLC boundaries empty. Generated plan UNAPPROVED; timestamps are PMS UTC, not vendor approval/save time.".into()
            } else {
                "CT/RTSTRUCT-only API; RTPLAN/RTDOSE not requested.".into()
            },
            "Acquisition times and source model-save dates remain unresolved. Generated structure/creation timestamp is PMS UTC, not vendor export time.".into(),
            "ROI palette and classifications use a bounded empirical Panther 18 dictionary from the paired evidence, not a complete embedded vendor color table.".into(),
        ],
        identity,selection,source_series:series.clone(),plan_kind,
        plan_kind_basis:"source_image_patient_id".into(),warnings,
        ct_series_instance_uid:ct_series_uid,rtstruct_sop_instance_uid:struct_uid,
        rtstruct_series_instance_uid:struct_series_uid,rtstruct_file:struct_file,images:written_images,rois:written_rois,technical_integrity,
        study_date,acquisition_date,
        study_date_policy:"Source patient registration calendar date; matches the observed vendor study-date policy, not CT acquisition time".into(),
        roi_attribute_dictionary:"panther-18-observed-pairs-v1".into(),
        source_model_controls:model.controls.clone(),
        source_graph_audit,source_patient_save_evidence,
        plan_dose,
    };
    fs::write(
        stage.join(MANIFEST_NAME),
        serde_json::to_vec_pretty(&manifest).map_err(|e| e.to_string())?,
    )
    .map_err(|e| format!("Cannot write TaiChi research manifest: {e}"))?;
    Ok(Some(manifest))
}

pub(crate) fn fresh_uid(kind: &str, source: &str) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    generate_dicom_series_uid(
        kind,
        &format!(
            "{source}:{}:{}:{}",
            std::process::id(),
            time::OffsetDateTime::now_utc().unix_timestamp_nanos(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ),
    )
}

fn source_birth_date(
    julian_day: u32,
    kind: pms_taichi::series::TaichiPlanKind,
) -> Result<String, String> {
    if julian_day == 0 && kind == pms_taichi::series::TaichiPlanKind::Qa {
        return Ok(String::new());
    }
    birth_date(julian_day)
}

fn birth_date(julian_day: u32) -> Result<String, String> {
    let day = i32::try_from(julian_day).map_err(|_| "Source birth date overflows")?;
    let date = time::Date::from_julian_day(day)
        .map_err(|e| format!("Unsupported source birth date: {e}"))?;
    if !(1..=9999).contains(&date.year()) {
        return Err("Source birth date is outside DICOM range".into());
    }
    Ok(format!(
        "{:04}{:02}{:02}",
        date.year(),
        u8::from(date.month()),
        date.day()
    ))
}

fn registration_study_date(value: &str) -> Result<String, String> {
    let parts = value
        .split('/')
        .map(str::parse::<u32>)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("Invalid source registration timestamp: {e}"))?;
    if parts.len() != 6 {
        return Err(
            "Source registration timestamp must be month/day/year/hour/minute/second".into(),
        );
    }
    let year = i32::try_from(parts[2]).map_err(|_| "Registration year overflows")?;
    let month = u8::try_from(parts[0]).map_err(|_| "Registration month overflows")?;
    let day = u8::try_from(parts[1]).map_err(|_| "Registration day overflows")?;
    let month =
        time::Month::try_from(month).map_err(|e| format!("Invalid registration month: {e}"))?;
    let date = time::Date::from_calendar_date(year, month, day)
        .map_err(|e| format!("Invalid registration date: {e}"))?;
    let clock = parts[3..]
        .iter()
        .map(|v| u8::try_from(*v))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| "Registration clock field overflows")?;
    time::Time::from_hms(clock[0], clock[1], clock[2])
        .map_err(|e| format!("Invalid registration clock: {e}"))?;
    birth_date(u32::try_from(date.to_julian_day()).map_err(|_| "Registration date out of range")?)
}

fn image_files(input: &Path) -> Result<HashMap<String, PathBuf>, String> {
    let mut images = HashMap::new();
    for entry in fs::read_dir(input).map_err(|e| format!("Cannot list {}: {e}", input.display()))? {
        let path = entry
            .map_err(|e| format!("Cannot read image directory entry: {e}"))?
            .path();
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or("Non-UTF8 source image filename")?
            .to_ascii_lowercase();
        if !name.starts_with("patientimage-") || !name.ends_with(".img") {
            continue;
        }
        let bytes = fs::read(&path).map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
        let block = pms_taichi::container::parse_block_bytes(&bytes)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if images.insert(block.block_name.clone(), path).is_some() {
            return Err(format!(
                "Duplicate source image block UID {}",
                block.block_name
            ));
        }
    }
    Ok(images)
}

fn contour_entry(points: Vec<[f64; 3]>, kind: &str, image_uid: Option<String>) -> ContourEntry {
    ContourEntry {
        geometric_type: kind.into(),
        number_of_points: points.len(),
        contour_data: points
            .into_iter()
            .flatten()
            .map(format_dicom_decimal)
            .collect(),
        referenced_sop_class_uid: CT_IMAGE_SOP_CLASS_UID.into(),
        referenced_sop_instance_uid: image_uid,
    }
}

fn structure_entry(
    number: usize,
    name: &str,
    frame: &str,
    contours: Vec<ContourEntry>,
) -> StructureEntry {
    StructureEntry {
        roi_number: number,
        roi_name: name.into(),
        roi_display_color: None,
        generation_algorithm: String::new(),
        referenced_frame_of_reference_uid: frame.into(),
        roi_volume: None,
        populate_observation_fields: true,
        observation_number: number,
        interpreted_type: String::new(),
        roi_interpreter: String::new(),
        contours,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn birth_date_uses_verified_julian_encoding_and_rejects_invalid_dates() {
        assert_eq!(birth_date(2440588).unwrap(), "19700101");
        assert!(birth_date(u32::MAX).is_err());
        assert!(birth_date(0).is_err());
        use pms_taichi::series::TaichiPlanKind;
        assert_eq!(source_birth_date(0, TaichiPlanKind::Qa).unwrap(), "");
        assert!(source_birth_date(0, TaichiPlanKind::Clinical).is_err());
        assert!(source_birth_date(u32::MAX, TaichiPlanKind::Qa).is_err());
        assert_eq!(
            source_birth_date(2440588, TaichiPlanKind::Qa).unwrap(),
            "19700101"
        );
    }

    #[test]
    fn research_object_uids_are_valid_and_not_reused_across_runs() {
        let first = fresh_uid("TAICHI-CT-SOP", "1.2.3");
        let second = fresh_uid("TAICHI-CT-SOP", "1.2.3");
        assert_ne!(first, second);
        assert_ne!(first, "1.2.3");
        pms_dicom::validate_dicom_uid(&first, "research UID").unwrap();
        pms_dicom::validate_dicom_uid(&second, "research UID").unwrap();
    }

    #[test]
    fn study_date_uses_registration_calendar_not_slice_acquisition_or_system_timezone() {
        assert_eq!(
            registration_study_date("10/14/2026/14/4/32").unwrap(),
            "20261014"
        );
        assert_eq!(
            registration_study_date("9/3/2026/9/21/32").unwrap(),
            "20260903"
        );
        assert_eq!(
            registration_study_date("2/29/2024/0/0/0").unwrap(),
            "20240229"
        );
        for value in [
            "",
            "2026-09-03",
            "2/29/2026/0/0/0",
            "1/1/2026/24/0/0",
            "1/1/2026/1/60/0",
            "1/1/2026/1/1/60",
            "1/1/2026/1/1/1/1",
        ] {
            assert!(registration_study_date(value).is_err(), "{value}");
        }
    }

    #[test]
    fn output_local_contours_keep_precision_and_point_reference_semantics() {
        let contour = contour_entry(vec![[1.234567, -0.25, 42.0]], "POINT", None);
        assert_eq!(contour.number_of_points, 1);
        assert_eq!(contour.contour_data[0].parse::<f64>().unwrap(), 1.234567);
        assert!(contour.referenced_sop_instance_uid.is_none());
        let entry = structure_entry(2, "source name", "1.2.3", vec![contour]);
        assert!(entry.roi_display_color.is_none());
        assert!(entry.interpreted_type.is_empty());
    }

    #[test]
    fn failure_removes_only_its_stage_and_preserves_existing_destination() {
        let root = std::env::temp_dir().join(format!(
            "taichi-output-test-{}",
            fresh_uid("TAICHI-TEST", "test")
        ));
        fs::create_dir(&root).unwrap();
        let source = root.join("source");
        fs::create_dir(&source).unwrap();
        let output = root.join("result");
        assert!(export_taichi_model(&source, "1.2.3", &output).is_err());
        assert!(!output.exists());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
        fs::create_dir(&output).unwrap();
        fs::write(output.join("sentinel"), b"keep").unwrap();
        assert!(export_taichi_model(&source, "1.2.3", &output)
            .unwrap_err()
            .contains("already exists"));
        assert_eq!(fs::read(output.join("sentinel")).unwrap(), b"keep");
        assert!(
            export_taichi_model(&source, "1.2.3", &source.join("inside"))
                .unwrap_err()
                .contains("outside")
        );
        fs::remove_dir_all(root).unwrap();
    }
}
