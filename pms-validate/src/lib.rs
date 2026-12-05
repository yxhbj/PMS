//! DICOM RT output validation and anonymization.
//!
//! Built directly on the DICOM standard and [`dicom-rs`]. No viewer
//! dependency; no code is shared with any proprietary viewer implementation.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use dicom_core::{DataElement, PrimitiveValue, Tag, VR};
use dicom_dictionary_std::tags;
use dicom_object::{open_file, DefaultDicomObject, InMemDicomObject};
use serde::Serialize;

/// Fixed date substituted for DICOM date elements during anonymization.
const FIXED_DATE: &str = "20000101";

/// The set of structural requirements applied when validating DICOM RT output.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DicomRtValidationProfile {
    #[default]
    Standard,
    PmsOutput,
    SourceOutput,
}

impl DicomRtValidationProfile {
    pub fn parse(value: &str) -> Result<Self, String> {
        match value.trim().to_ascii_lowercase().as_str() {
            "" | "standard" | "dicom" => Ok(Self::Standard),
            "pms" | "pms-output" | "output" => Ok(Self::PmsOutput),
            "source-output" => Ok(Self::SourceOutput),
            other => Err(format!("unknown DICOM RT validation profile '{other}'")),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::PmsOutput => "pms",
            Self::SourceOutput => "source-output",
        }
    }
}

/// Structural report produced by DICOM RT output validation.
#[derive(Debug, Default, Serialize)]
pub struct DicomRtOutputValidation {
    pub pass: bool,
    pub profile: String,
    pub dicom_file_count: usize,
    pub modality_counts: BTreeMap<String, usize>,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

/// Anonymize every DICOM file in `path` (recursively): scrub
/// patient-identifying elements, replace date elements with a fixed date,
/// write each object back to the same path, and return a JSON summary.
pub fn anonymize_dicom_dir_json(path: &Path) -> Result<String, String> {
    if !path.is_dir() {
        return Err(format!("'{}' is not a directory", path.display()));
    }

    let files = collect_files(path)?;
    let mut anonymized = 0usize;
    let mut skipped = 0usize;

    for file in &files {
        let mut object = match open_file(file) {
            Ok(object) => object,
            Err(_) => {
                skipped += 1;
                continue;
            }
        };
        anonymize_object(&mut object);
        if let Err(err) = object.write_to_file(file) {
            return Err(format!(
                "failed to write anonymized DICOM '{}': {err}",
                file.display()
            ));
        }
        anonymized += 1;
    }

    let summary = serde_json::json!({
        "files": anonymized,
        "skipped": skipped,
    });
    serde_json::to_string(&summary).map_err(|err| err.to_string())
}

/// Validate a directory of DICOM RT output using the [`DicomRtValidationProfile::Standard`] profile.
pub fn validate_dicomrt_output(path: &Path) -> Result<DicomRtOutputValidation, String> {
    validate_dicomrt_output_with_profile(path, DicomRtValidationProfile::Standard)
}

/// Validate a directory of DICOM RT output with an explicit profile.
pub fn validate_dicomrt_output_with_profile(
    path: &Path,
    profile: DicomRtValidationProfile,
) -> Result<DicomRtOutputValidation, String> {
    if !path.is_dir() {
        return Err(format!("'{}' is not a directory", path.display()));
    }

    let files = collect_files(path)?;

    let mut report = DicomRtOutputValidation {
        pass: true,
        profile: profile.as_str().to_string(),
        ..Default::default()
    };

    // Reference sets gathered from CT images, used for cross-reference checks.
    let mut ct_series: BTreeSet<String> = BTreeSet::new();
    let mut ct_studies: BTreeSet<String> = BTreeSet::new();
    let mut ct_frame_of_references: BTreeSet<String> = BTreeSet::new();
    // References recorded by RT objects, resolved after the scan completes.
    let mut pending: Vec<PendingReference> = Vec::new();

    for file in &files {
        let object = match open_file(file) {
            Ok(object) => object,
            Err(err) => {
                report.warnings.push(format!(
                    "failed to open '{}' as DICOM: {err}",
                    file.display()
                ));
                continue;
            }
        };

        let has_sop_class_uid = object.element(tags::SOP_CLASS_UID).is_ok();
        let has_modality = object.element(tags::MODALITY).is_ok();
        if !has_sop_class_uid && !has_modality {
            continue;
        }

        report.dicom_file_count += 1;
        let modality =
            element_text(&object, tags::MODALITY).unwrap_or_else(|| "UNKNOWN".to_string());
        *report.modality_counts.entry(modality.clone()).or_insert(0) += 1;

        match modality.as_str() {
            "CT" => check_ct(
                &object,
                file,
                &mut report,
                &mut ct_series,
                &mut ct_studies,
                &mut ct_frame_of_references,
            ),
            "RTSTRUCT" => check_rtstruct(&object, file, &mut report, &mut pending),
            "RTPLAN" => check_rtplan(&object, file, &mut report, &mut pending),
            "RTDOSE" => check_rtdose(&object, file, &mut report, profile, &mut pending),
            "REG" => check_reg(&object, file, &mut report),
            _ => {}
        }
    }

    if ct_series.len() > 1 {
        report.errors.push(format!(
            "CT files have inconsistent SeriesInstanceUID values ({} distinct series)",
            ct_series.len()
        ));
    }

    for reference in &pending {
        let mut missing = Vec::new();
        if let Some(uid) = &reference.study_uid {
            if !ct_studies.contains(uid) {
                missing.push(format!("StudyInstanceUID {uid}"));
            }
        }
        if let Some(uid) = &reference.frame_of_reference_uid {
            if !ct_frame_of_references.contains(uid) {
                missing.push(format!("FrameOfReferenceUID {uid}"));
            }
        }
        for target in missing {
            let message = format!(
                "{} '{}' references {} not found among CT files",
                reference.kind, reference.file, target
            );
            if profile == DicomRtValidationProfile::Standard {
                report.warnings.push(message);
            } else {
                report.errors.push(message);
            }
        }
    }

    report.pass = report.errors.is_empty();
    Ok(report)
}

/// A cross-reference recorded by an RT object against the CT image set.
struct PendingReference {
    kind: &'static str,
    file: String,
    study_uid: Option<String>,
    frame_of_reference_uid: Option<String>,
}

fn push_refs(
    pending: &mut Vec<PendingReference>,
    kind: &'static str,
    file: &Path,
    study_uids: Vec<String>,
    frame_of_reference_uids: Vec<String>,
) {
    let file = file.display().to_string();
    for uid in study_uids {
        pending.push(PendingReference {
            kind,
            file: file.clone(),
            study_uid: Some(uid),
            frame_of_reference_uid: None,
        });
    }
    for uid in frame_of_reference_uids {
        pending.push(PendingReference {
            kind,
            file: file.clone(),
            study_uid: None,
            frame_of_reference_uid: Some(uid),
        });
    }
}

fn check_ct(
    object: &DefaultDicomObject,
    file: &Path,
    report: &mut DicomRtOutputValidation,
    ct_series: &mut BTreeSet<String>,
    ct_studies: &mut BTreeSet<String>,
    ct_frame_of_references: &mut BTreeSet<String>,
) {
    let mut missing = Vec::new();
    for (tag, name) in [
        (tags::ROWS, "Rows"),
        (tags::COLUMNS, "Columns"),
        (tags::PIXEL_SPACING, "PixelSpacing"),
        (tags::IMAGE_POSITION_PATIENT, "ImagePositionPatient"),
        (tags::IMAGE_ORIENTATION_PATIENT, "ImageOrientationPatient"),
    ] {
        if object.element(tag).is_err() {
            missing.push(name);
        }
    }
    if !missing.is_empty() {
        report.errors.push(format!(
            "CT '{}' is missing geometry tags: {}",
            file.display(),
            missing.join(", ")
        ));
    }

    match element_text(object, tags::SERIES_INSTANCE_UID) {
        Some(uid) => {
            ct_series.insert(uid);
        }
        None => report.errors.push(format!(
            "CT '{}' is missing SeriesInstanceUID",
            file.display()
        )),
    }

    if let Some(uid) = element_text(object, tags::STUDY_INSTANCE_UID) {
        ct_studies.insert(uid);
    }
    if let Some(uid) = element_text(object, tags::FRAME_OF_REFERENCE_UID) {
        ct_frame_of_references.insert(uid);
    }
}

fn check_rtstruct(
    object: &DefaultDicomObject,
    file: &Path,
    report: &mut DicomRtOutputValidation,
    pending: &mut Vec<PendingReference>,
) {
    if object.element(tags::STRUCTURE_SET_ROI_SEQUENCE).is_err() {
        report.errors.push(format!(
            "RTSTRUCT '{}' is missing StructureSetROISequence",
            file.display()
        ));
    }
    if object.element(tags::ROI_CONTOUR_SEQUENCE).is_err() {
        report.errors.push(format!(
            "RTSTRUCT '{}' is missing ROIContourSequence",
            file.display()
        ));
    }

    // A structure set ROI without a matching non-empty contour sequence is
    // reported as a warning (an ROI may legitimately carry no contours).
    let mut contoured_rois: BTreeSet<String> = BTreeSet::new();
    if let Ok(sequence) = object.element(tags::ROI_CONTOUR_SEQUENCE) {
        if let Some(items) = sequence.items() {
            for item in items {
                if item_sequence_non_empty(item, tags::CONTOUR_SEQUENCE) {
                    if let Some(number) = item_text(item, tags::REFERENCED_ROI_NUMBER) {
                        contoured_rois.insert(number);
                    }
                }
            }
        }
    }
    if let Ok(sequence) = object.element(tags::STRUCTURE_SET_ROI_SEQUENCE) {
        if let Some(items) = sequence.items() {
            for item in items {
                if let Some(number) = item_text(item, tags::ROI_NUMBER) {
                    if !contoured_rois.contains(&number) {
                        report.warnings.push(format!(
                            "RTSTRUCT '{}' ROI {} has no contours",
                            file.display(),
                            number
                        ));
                    }
                }
            }
        }
    }

    let mut study_uids = Vec::new();
    let mut frame_of_reference_uids = Vec::new();
    if let Some(uid) = element_text(object, tags::STUDY_INSTANCE_UID) {
        study_uids.push(uid);
    }
    if let Some(uid) = element_text(object, tags::FRAME_OF_REFERENCE_UID) {
        frame_of_reference_uids.push(uid);
    }
    collect_rtstruct_refs(object, &mut study_uids, &mut frame_of_reference_uids);
    push_refs(
        pending,
        "RTSTRUCT",
        file,
        study_uids,
        frame_of_reference_uids,
    );
}

fn collect_rtstruct_refs(
    object: &DefaultDicomObject,
    study_uids: &mut Vec<String>,
    frame_of_reference_uids: &mut Vec<String>,
) {
    let Ok(sequence) = object.element(tags::REFERENCED_FRAME_OF_REFERENCE_SEQUENCE) else {
        return;
    };
    let Some(items) = sequence.items() else {
        return;
    };
    for item in items {
        if let Some(uid) = item_text(item, tags::FRAME_OF_REFERENCE_UID) {
            frame_of_reference_uids.push(uid);
        }
        if let Ok(study_sequence) = item.element(tags::RT_REFERENCED_STUDY_SEQUENCE) {
            if let Some(study_items) = study_sequence.items() {
                for study_item in study_items {
                    if let Some(uid) = item_text(study_item, tags::REFERENCED_SOP_INSTANCE_UID) {
                        study_uids.push(uid);
                    }
                }
            }
        }
    }
}

fn check_rtplan(
    object: &DefaultDicomObject,
    file: &Path,
    report: &mut DicomRtOutputValidation,
    pending: &mut Vec<PendingReference>,
) {
    let beams_present = object
        .element(tags::BEAM_SEQUENCE)
        .ok()
        .and_then(|element| element.items())
        .is_some_and(|items| !items.is_empty());
    if !beams_present {
        report.errors.push(format!(
            "RTPLAN '{}' has an empty or missing BeamSequence",
            file.display()
        ));
    }
    if object.element(tags::FRACTION_GROUP_SEQUENCE).is_err() {
        report.errors.push(format!(
            "RTPLAN '{}' is missing FractionGroupSequence",
            file.display()
        ));
    }

    let mut study_uids = Vec::new();
    let mut frame_of_reference_uids = Vec::new();
    if let Some(uid) = element_text(object, tags::STUDY_INSTANCE_UID) {
        study_uids.push(uid);
    }
    if let Some(uid) = element_text(object, tags::FRAME_OF_REFERENCE_UID) {
        frame_of_reference_uids.push(uid);
    }
    push_refs(pending, "RTPLAN", file, study_uids, frame_of_reference_uids);
}

fn check_rtdose(
    object: &DefaultDicomObject,
    file: &Path,
    report: &mut DicomRtOutputValidation,
    profile: DicomRtValidationProfile,
    pending: &mut Vec<PendingReference>,
) {
    if object.element(tags::PIXEL_DATA).is_err() {
        report
            .errors
            .push(format!("RTDOSE '{}' is missing PixelData", file.display()));
    }
    if object.element(tags::DOSE_GRID_SCALING).is_err() {
        report.errors.push(format!(
            "RTDOSE '{}' is missing DoseGridScaling",
            file.display()
        ));
    }
    if object.element(tags::GRID_FRAME_OFFSET_VECTOR).is_err() {
        report.warnings.push(format!(
            "RTDOSE '{}' is missing GridFrameOffsetVector",
            file.display()
        ));
    }

    if profile != DicomRtValidationProfile::Standard && object.element(tags::PIXEL_DATA).is_ok() {
        let has_nonzero_pixels = object
            .element(tags::PIXEL_DATA)
            .ok()
            .and_then(|element| element.to_bytes().ok())
            .is_some_and(|bytes| bytes.iter().take(4096).any(|byte| *byte != 0));
        if !has_nonzero_pixels {
            report.errors.push(format!(
                "RTDOSE '{}' has empty (all-zero) dose pixels",
                file.display()
            ));
        }
    }

    let mut study_uids = Vec::new();
    let mut frame_of_reference_uids = Vec::new();
    if let Some(uid) = element_text(object, tags::STUDY_INSTANCE_UID) {
        study_uids.push(uid);
    }
    if let Some(uid) = element_text(object, tags::FRAME_OF_REFERENCE_UID) {
        frame_of_reference_uids.push(uid);
    }
    push_refs(pending, "RTDOSE", file, study_uids, frame_of_reference_uids);
}

fn check_reg(object: &DefaultDicomObject, file: &Path, report: &mut DicomRtOutputValidation) {
    if object.element(tags::REFERENCED_SERIES_SEQUENCE).is_err() {
        report.errors.push(format!(
            "REG '{}' is missing ReferencedSeriesSequence",
            file.display()
        ));
    }
}

fn anonymize_object(object: &mut DefaultDicomObject) {
    for (tag, vr) in [
        (tags::PATIENT_NAME, VR::PN),
        (tags::PATIENT_ID, VR::LO),
        (tags::PATIENT_BIRTH_DATE, VR::DA),
        (tags::PATIENT_SEX, VR::CS),
        (tags::ACCESSION_NUMBER, VR::SH),
        (tags::REFERRING_PHYSICIAN_NAME, VR::PN),
        (tags::PHYSICIANS_OF_RECORD, VR::PN),
        (tags::PATIENT_ADDRESS, VR::LO),
        (tags::PATIENT_TELEPHONE_NUMBERS, VR::SH),
        (Tag(0x0010, 0x1000), VR::LO), // Other Patient IDs (retired)
        (tags::OTHER_PATIENT_NAMES, VR::PN),
        (tags::PATIENT_BIRTH_TIME, VR::TM),
        (tags::PATIENT_AGE, VR::AS),
        (tags::PATIENT_SIZE, VR::DS),
        (tags::PATIENT_WEIGHT, VR::DS),
        (tags::ETHNIC_GROUP, VR::SH),
        (tags::OCCUPATION, VR::SH),
        (tags::ADDITIONAL_PATIENT_HISTORY, VR::LT),
        (tags::PATIENT_COMMENTS, VR::LT),
        (tags::STUDY_ID, VR::SH),
        (tags::STUDY_DESCRIPTION, VR::LO),
        (tags::SERIES_DESCRIPTION, VR::LO),
        (tags::DEVICE_SERIAL_NUMBER, VR::LO),
        (tags::INSTITUTION_NAME, VR::LO),
        (tags::INSTITUTION_ADDRESS, VR::ST),
        (tags::STATION_NAME, VR::SH),
        (tags::OPERATORS_NAME, VR::PN),
        (tags::PERFORMING_PHYSICIAN_NAME, VR::PN),
        (tags::REQUESTING_PHYSICIAN, VR::PN),
        (tags::REQUESTING_SERVICE, VR::LO),
        (tags::REQUESTED_PROCEDURE_DESCRIPTION, VR::LO),
    ] {
        if object.get(tag).is_some() {
            let _ = object.put(DataElement::new(
                tag,
                vr,
                PrimitiveValue::from(String::new()),
            ));
        }
    }

    for (tag, vr) in [
        (tags::STUDY_DATE, VR::DA),
        (tags::SERIES_DATE, VR::DA),
        (tags::ACQUISITION_DATE, VR::DA),
        (tags::CONTENT_DATE, VR::DA),
    ] {
        if object.get(tag).is_some() {
            let _ = object.put(DataElement::new(
                tag,
                vr,
                PrimitiveValue::from(FIXED_DATE.to_string()),
            ));
        }
    }
}

fn element_text(object: &DefaultDicomObject, tag: Tag) -> Option<String> {
    object
        .element(tag)
        .ok()
        .and_then(|element| element.to_str().ok())
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
}

fn item_text(item: &InMemDicomObject, tag: Tag) -> Option<String> {
    item.element(tag)
        .ok()
        .and_then(|element| element.to_str().ok())
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
}

fn item_sequence_non_empty(item: &InMemDicomObject, tag: Tag) -> bool {
    item.element(tag)
        .ok()
        .and_then(|element| element.items())
        .is_some_and(|items| !items.is_empty())
}

fn collect_files(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let entries = std::fs::read_dir(&current)
            .map_err(|err| format!("cannot read directory '{}': {err}", current.display()))?;
        for entry in entries {
            let entry = entry
                .map_err(|err| format!("cannot read entry in '{}': {err}", current.display()))?;
            let path = entry.path();
            let file_type = entry
                .file_type()
                .map_err(|err| format!("cannot stat '{}': {err}", path.display()))?;
            if file_type.is_dir() {
                stack.push(path);
            } else if file_type.is_file() {
                files.push(path);
            }
        }
    }
    files.sort();
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    use dicom_core::{DataElement, PrimitiveValue, VR};
    use dicom_dictionary_std::uids;
    use dicom_object::{FileMetaTableBuilder, InMemDicomObject};

    #[test]
    fn profile_parse_mappings() {
        assert_eq!(
            DicomRtValidationProfile::parse("").unwrap(),
            DicomRtValidationProfile::Standard
        );
        assert_eq!(
            DicomRtValidationProfile::parse("standard").unwrap(),
            DicomRtValidationProfile::Standard
        );
        assert_eq!(
            DicomRtValidationProfile::parse("dicom").unwrap(),
            DicomRtValidationProfile::Standard
        );
        assert_eq!(
            DicomRtValidationProfile::parse("pms").unwrap(),
            DicomRtValidationProfile::PmsOutput
        );
        assert_eq!(
            DicomRtValidationProfile::parse("pms-output").unwrap(),
            DicomRtValidationProfile::PmsOutput
        );
        assert_eq!(
            DicomRtValidationProfile::parse("output").unwrap(),
            DicomRtValidationProfile::PmsOutput
        );
        assert_eq!(
            DicomRtValidationProfile::parse("source-output").unwrap(),
            DicomRtValidationProfile::SourceOutput
        );
        assert!(DicomRtValidationProfile::parse("bogus").is_err());
    }

    #[test]
    fn profile_as_str_mappings() {
        assert_eq!(DicomRtValidationProfile::Standard.as_str(), "standard");
        assert_eq!(DicomRtValidationProfile::PmsOutput.as_str(), "pms");
        assert_eq!(
            DicomRtValidationProfile::SourceOutput.as_str(),
            "source-output"
        );
    }

    #[test]
    fn empty_directory_is_valid() {
        let dir = tempfile::tempdir().unwrap();
        let report = validate_dicomrt_output(dir.path()).unwrap();
        assert!(report.pass);
        assert_eq!(report.dicom_file_count, 0);
        assert!(report.errors.is_empty());
    }

    #[test]
    fn non_dicom_file_does_not_error() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("readme.txt"), b"this is not a DICOM file").unwrap();
        let report = validate_dicomrt_output(dir.path()).unwrap();
        assert!(report.pass);
        assert_eq!(report.dicom_file_count, 0);
        assert!(report.errors.is_empty());
    }

    #[test]
    fn anonymize_scrubs_patient_data_and_dates() {
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("image.dcm");

        let mut object = InMemDicomObject::new_empty();
        object.put(DataElement::new(
            tags::SOP_CLASS_UID,
            VR::UI,
            PrimitiveValue::from("1.2.840.10008.5.1.4.1.1.1".to_string()),
        ));
        object.put(DataElement::new(
            tags::SOP_INSTANCE_UID,
            VR::UI,
            PrimitiveValue::from("1.2.3.4.5.6.7.8.9".to_string()),
        ));
        object.put(DataElement::new(
            tags::MODALITY,
            VR::CS,
            PrimitiveValue::from("CT".to_string()),
        ));
        object.put(DataElement::new(
            tags::PATIENT_NAME,
            VR::PN,
            PrimitiveValue::from("Doe^Jane".to_string()),
        ));
        object.put(DataElement::new(
            tags::STUDY_DATE,
            VR::DA,
            PrimitiveValue::from("20240101".to_string()),
        ));

        let file_object = object
            .with_meta(
                FileMetaTableBuilder::new()
                    .transfer_syntax(uids::IMPLICIT_VR_LITTLE_ENDIAN)
                    .media_storage_sop_class_uid("1.2.840.10008.5.1.4.1.1.1"),
            )
            .unwrap();
        file_object.write_to_file(&file_path).unwrap();

        let summary = anonymize_dicom_dir_json(dir.path()).unwrap();
        let value: serde_json::Value = serde_json::from_str(&summary).unwrap();
        assert_eq!(value["files"], 1);
        assert_eq!(value["skipped"], 0);

        let reopened = open_file(&file_path).unwrap();
        assert_eq!(
            reopened
                .element(tags::PATIENT_NAME)
                .unwrap()
                .to_str()
                .unwrap()
                .trim(),
            ""
        );
        assert_eq!(
            reopened
                .element(tags::STUDY_DATE)
                .unwrap()
                .to_str()
                .unwrap()
                .trim(),
            "20000101"
        );
    }
}
