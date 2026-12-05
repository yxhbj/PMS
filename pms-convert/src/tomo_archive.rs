use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use dicom_core::{DataElement, PrimitiveValue, Tag, VR};
use dicom_dictionary_std::tags;
use dicom_object::{FileMetaTableBuilder, InMemDicomObject};
use pms_tomo::case::*;
use pms_tomo::inventory::{
    TomoDeliveryPlanSummary, TomoImageSummary, TomoPatientSummary, TomoPlanSummary,
    TomoRoiContourSummary,
};
use pms_tomo::naming::{
    first_non_empty, format_float, join_decimal_values, normalize_date, normalize_patient_sex,
    normalize_time, normalize_tomo_roi_type, patient_position, patient_position_for_plan,
    sanitize_path_component, sanitize_uid, tomo_patient_name,
};
use pms_tomo::pixels::{
    decode_tomo_fluence_leaf_open_fractions, decode_tomo_realized_leaf_open_fractions,
};
use pms_tomo::xml::tomo_prescription_total_cgy;
use serde::Serialize;
use time::{OffsetDateTime, UtcOffset};

use crate::conversion_outcome::{
    complete_issues, emit_conversion_result, has_conversion_error, record_export_error,
    record_issue, ConversionIssue, IssueCategory,
};
use crate::dose::export_preordered_rtdose_f64;
use crate::options::ExportOptions;
use crate::uids::generate_deterministic_uid;
use pms_dicom::rtdose::{PrepareRtDoseRequest, WriteRtDoseRequest};
use pms_dicom::rtplan::{
    export_rtplan, BeamInput, ControlPointInput, LeafPair, PhotonEnergy, PrepareRtPlanRequest,
    Prescription, PrivateTag, WriteRtPlanRequest,
};
use pms_dicom::rtstruct::{
    write_rtstruct_file, ContourEntry, ContourImageRef, StructureEntry, WriteRtStructRequest,
};

const UID_PREFIX: &str = "1.2.826.0.1.3680043.10.202.";
const G_TRANSFER_SYNTAX_UID: &str = "1.2.840.10008.1.2";
const G_IMPLEMENTATION_CLASS_UID: &str = "1.2.826.0.1.3680043.8.498.75006884747854523615841001";
const CT_IMAGE_SOP_CLASS_UID: &str = "1.2.840.10008.5.1.4.1.1.2";
const NUMBER_OF_SLICES_TAG: Tag = Tag(0x0054, 0x0081);
const TOMO_HELICAL_X_JAW_MM: f64 = 200.0;
const TOMO_HELICAL_BEAM_NUMBER: usize = 1;

#[derive(Clone, Debug, Default, Serialize)]
struct TomoExportSummary {
    source: String,
    case_count: usize,
    exported_ct_files: usize,
    exported_rtstruct_files: usize,
    exported_rtplan_files: usize,
    exported_rtdose_files: usize,
    skipped_cases: Vec<String>,
    cases: Vec<TomoCaseExportSummary>,
}

#[derive(Clone, Debug, Default, Serialize)]
struct TomoCaseExportSummary {
    case_folder: String,
    patient_id: String,
    patient_name: String,
    ct_files: usize,
    rtstruct_files: usize,
    rtplan_files: usize,
    rtdose_files: usize,
    blockers: Vec<String>,
    object_issues: Vec<ConversionIssue>,
    rtstruct_status: String,
    rtplan_status: String,
    rtdose_status: String,
    source_plan_to_sop: BTreeMap<String, String>,
    source_structure_to_sop: BTreeMap<String, String>,
    source_image_to_sops: BTreeMap<String, Vec<String>>,
    source_dose_to_sop: BTreeMap<String, String>,
}

#[derive(Clone, Debug)]
struct TomoExportedSlice {
    sop_class_uid: String,
    sop_instance_uid: String,
    study_instance_uid: String,
    series_instance_uid: String,
    frame_of_reference_uid: String,
    z_mm: f64,
    image_position_patient: [f64; 3],
}

pub fn detect_archive(archive_path: &Path) -> Result<bool, String> {
    Ok(probe_archive(archive_path)?.is_candidate)
}

pub fn probe_archive(archive_path: &Path) -> Result<TomoArchiveProbe, String> {
    let metadata = fs::metadata(archive_path).map_err(|error| {
        format!(
            "Failed to inspect TOMO candidate {}: {}",
            archive_path.display(),
            error
        )
    })?;
    let extension = normalized_extension(archive_path);
    let mut reasons = Vec::<String>::new();
    let mut has_internal_evidence = false;

    let inventory = if metadata.is_dir() {
        try_read_directory_inventory(archive_path)?
    } else {
        try_read_zip_inventory(archive_path)?
    };
    if let Some(inventory) = inventory.as_ref() {
        let cases_with_patient_xml = inventory
            .cases
            .iter()
            .filter(|case| !case.patient_xml_files.is_empty())
            .count();
        let roi_curve_xml_count = inventory
            .cases
            .iter()
            .map(|case| case.roi_curve_xml_count)
            .sum::<usize>();
        let cases_with_payload_families = inventory
            .cases
            .iter()
            .filter(|case| case.sin_count > 0 && case.img_count > 0 && case.dpe_count > 0)
            .count();

        if cases_with_patient_xml > 0 {
            has_internal_evidence = true;
            reasons.push(format!(
                "contains TOMO patient XML in {} patient folder(s)",
                cases_with_patient_xml
            ));
        }
        if roi_curve_xml_count > 0 {
            has_internal_evidence = true;
            reasons.push(format!(
                "contains {} ROI curve XML file(s)",
                roi_curve_xml_count
            ));
        }
        if cases_with_payload_families > 0 {
            has_internal_evidence = true;
            reasons.push(format!(
                "contains TOMO binary payload families in {} patient folder(s)",
                cases_with_payload_families
            ));
        }
        if inventory.cases.iter().any(|case| case.signature_count > 0) {
            reasons.push("contains archive signature manifest file(s)".to_string());
        }
    }

    let has_strong_extension =
        metadata.is_file() && ["tomo", "tomotherapy", "accuray"].contains(&extension.as_str());
    if has_strong_extension {
        reasons.push(format!("extension .{} is a TOMO candidate", extension));
    }

    reasons.sort();
    reasons.dedup();

    Ok(TomoArchiveProbe {
        is_candidate: has_internal_evidence || has_strong_extension,
        reasons,
        inventory,
    })
}

pub fn export_tomo_archive(
    archive_path: &Path,
    output_root: &Path,
    options: &ExportOptions,
    progress: &dyn Fn(&str),
) -> Result<u8, String> {
    let probe = probe_archive(archive_path)?;
    let inventory = probe.inventory.ok_or_else(|| {
        format!(
            "No TOMO patient inventory parsed from {}.",
            archive_path.display()
        )
    })?;
    if inventory.cases.is_empty() {
        return Err(format!("No TOMO case found in {}.", archive_path.display()));
    }

    let selected_cases = inventory
        .cases
        .iter()
        .filter(|case| {
            let patient_id = case
                .patient
                .as_ref()
                .map(|patient| patient.patient_id.as_str())
                .unwrap_or_default();
            options.patient_is_selected(patient_id, &case.folder_name)
        })
        .collect::<Vec<_>>();
    if selected_cases.is_empty() {
        return Err(format!(
            "No TOMO case in {} matched the requested patient filter.",
            archive_path.display()
        ));
    }

    fs::create_dir_all(output_root).map_err(|error| {
        format!(
            "Failed to create TOMO output root {}: {}",
            output_root.display(),
            error
        )
    })?;

    let selection = options.selection();
    let explicit_image_request =
        options.modalities.is_empty() || selection.rtimg_all || !selection.image_filters.is_empty();
    let explicitly_want_ct = explicit_image_request
        && (selection.rtimg_all
            || selection.image_filters.is_empty()
            || selection.image_filters.iter().any(|value| value == "CT"));
    let requested_rtstruct =
        options.modalities.is_empty() || options.modalities.iter().any(|value| value == "RTSTRUCT");
    let requested_rtplan =
        options.modalities.is_empty() || options.modalities.iter().any(|value| value == "RTPLAN");
    let want_rtdose = options.modalities.is_empty() || selection.want_rtdose;
    let require_plan_dose_link = want_rtdose && !requested_rtplan;
    let want_rtplan = requested_rtplan || want_rtdose;
    let want_rtstruct = requested_rtstruct || want_rtplan;
    let want_ct = explicitly_want_ct || want_rtstruct;
    let include_all_structure_sets = requested_rtstruct && !want_rtplan;
    let include_all_images = explicitly_want_ct && !want_rtstruct;

    let mut summary = TomoExportSummary {
        source: archive_path.display().to_string(),
        case_count: selected_cases.len(),
        ..Default::default()
    };

    for case in selected_cases {
        let mut selected_case = case.clone();
        if let Some(patient) = &mut selected_case.patient {
            patient
                .plans
                .retain(|plan| options.plan_is_selected(&plan.database_uid));
            if !options.plan_ids.is_empty() && patient.plans.len() != options.plan_ids.len() {
                return Err(
                    "TOMO explicit source plan UID selection is missing or ambiguous".into(),
                );
            }
            // Unlicensed runs are bounded per plan for every TPS, not just Pinnacle.
            options.enforce_unlicensed_plan_limit(patient.plans.len())?;
            if patient
                .plans
                .iter()
                .any(|plan| plan.planning_image_uid.is_empty())
            {
                return Err(
                    "TOMO selected plan requires one unambiguous plan-owned KVCT working image"
                        .into(),
                );
            }
            for structure in &mut patient.structure_sets {
                let image_uids = patient
                    .plans
                    .iter()
                    .filter(|p| p.reference_structure_set_uid == structure.database_uid)
                    .map(|p| p.planning_image_uid.as_str())
                    .filter(|s| !s.is_empty())
                    .collect::<BTreeSet<_>>();
                if image_uids.len() > 1 {
                    return Err("TOMO structure set has ambiguous plan-local KVCT images".into());
                }
                if let Some(uid) = image_uids.first() {
                    structure.associated_image_uid = (*uid).into();
                }
            }
        }
        let case = &selected_case;
        let patient = case.patient.clone().unwrap_or_default();
        let case_output_dir = output_root.join(sanitize_path_component(&case.folder_name));
        fs::create_dir_all(&case_output_dir).map_err(|error| {
            format!(
                "Failed to create TOMO case output {}: {}",
                case_output_dir.display(),
                error
            )
        })?;

        let mut case_summary = TomoCaseExportSummary {
            case_folder: case.folder_name.clone(),
            patient_id: tomo_patient_id(case, &patient),
            patient_name: tomo_patient_name(&patient),
            rtstruct_status: if want_rtstruct {
                "TOMO RTSTRUCT export requested".to_string()
            } else {
                "TOMO RTSTRUCT export was not requested".to_string()
            },
            rtplan_status: if want_rtplan {
                "TOMO RTPLAN export requested".to_string()
            } else {
                "TOMO RTPLAN export was not requested".to_string()
            },
            rtdose_status: if want_rtdose {
                "TOMO RTDOSE export requested".to_string()
            } else {
                "TOMO RTDOSE export was not requested".to_string()
            },
            ..Default::default()
        };

        let mut slice_contexts = BTreeMap::<String, Vec<TomoExportedSlice>>::new();
        for warning in &case.parse_warnings {
            record_issue(
                &mut case_summary.blockers,
                &mut case_summary.object_issues,
                "source",
                IssueCategory::ConversionError,
                warning.clone(),
            );
        }
        let mut selected_structure_set_uids = case
            .patient
            .as_ref()
            .map(|patient| {
                select_tomo_structure_set_uids(
                    patient,
                    include_all_structure_sets,
                    require_plan_dose_link,
                )
            })
            .unwrap_or_default();
        if let Some(patient) = case.patient.as_ref() {
            selected_structure_set_uids.retain(|structure_set_uid| {
                tomo_structure_set_has_exportable_geometry(case, patient, structure_set_uid)
            });
            let required_image_uids =
                select_tomo_image_uids(patient, &selected_structure_set_uids, include_all_images);
            for image in patient
                .images
                .iter()
                .filter(|image| required_image_uids.contains(image.database_uid.trim()))
            {
                if !case
                    .file_names
                    .iter()
                    .any(|name| name.eq_ignore_ascii_case(&image.binary_file_name))
                {
                    record_issue(
                        &mut case_summary.blockers,
                        &mut case_summary.object_issues,
                        "CT",
                        IssueCategory::SourceMissing,
                        format!("source image payload {} is absent", image.binary_file_name),
                    );
                    continue;
                }
                let slices = match build_tomo_source_ct(
                    archive_path,
                    &case_output_dir,
                    case,
                    patient,
                    image,
                    want_ct,
                    progress,
                ) {
                    Ok(slices) => slices,
                    Err(error) => {
                        record_export_error(
                            &mut case_summary.blockers,
                            &mut case_summary.object_issues,
                            "CT",
                            &image.database_uid,
                            error,
                        );
                        continue;
                    }
                };
                if want_ct {
                    case_summary.ct_files += slices.len();
                }
                if !slices.is_empty() {
                    case_summary.source_image_to_sops.insert(
                        image.database_uid.clone(),
                        slices.iter().map(|s| s.sop_instance_uid.clone()).collect(),
                    );
                    slice_contexts.insert(image.database_uid.clone(), slices);
                }
            }
        } else {
            record_issue(
                &mut case_summary.blockers,
                &mut case_summary.object_issues,
                "patient",
                IssueCategory::SourceMissing,
                "missing TOMO patient XML",
            );
        }

        let mut exported_struct_uids = BTreeMap::<String, String>::new();
        if want_rtstruct && patient.structure_sets.is_empty() {
            record_issue(
                &mut case_summary.blockers,
                &mut case_summary.object_issues,
                "RTSTRUCT",
                IssueCategory::SourceMissing,
                "no TOMO structure set records",
            );
        } else if want_rtstruct {
            match export_tomo_rtstructs(
                &case_output_dir,
                case,
                &patient,
                &slice_contexts,
                &selected_structure_set_uids,
                progress,
            ) {
                Ok(struct_uids) => {
                    case_summary.rtstruct_files += struct_uids.len();
                    case_summary.source_structure_to_sop = struct_uids.clone();
                    exported_struct_uids = struct_uids;
                    case_summary.rtstruct_status = format!(
                        "TOMO RTSTRUCT export completed using shared RTSTRUCT writer; files={}",
                        case_summary.rtstruct_files
                    );
                }
                Err(error) => {
                    case_summary.rtstruct_status =
                        format!("TOMO RTSTRUCT export skipped: {}", error);
                    case_summary
                        .blockers
                        .push(case_summary.rtstruct_status.clone());
                }
            }
        }

        let mut exported_plan_uids = BTreeMap::<String, String>::new();
        if want_rtplan && patient.plans.is_empty() {
            record_issue(
                &mut case_summary.blockers,
                &mut case_summary.object_issues,
                "RTPLAN",
                IssueCategory::SourceMissing,
                "no TOMO plan records",
            );
        } else if want_rtplan {
            match export_tomo_rtplans(
                archive_path,
                &case_output_dir,
                case,
                &patient,
                &slice_contexts,
                &exported_struct_uids,
                require_plan_dose_link,
                progress,
            ) {
                Ok((plan_uids, plan_errors)) => {
                    case_summary.rtplan_files += plan_uids.len();
                    case_summary.source_plan_to_sop = plan_uids.clone();
                    exported_plan_uids = plan_uids;
                    for (plan_label, error) in plan_errors {
                        record_export_error(
                            &mut case_summary.blockers,
                            &mut case_summary.object_issues,
                            "RTPLAN",
                            &format!("TOMO plan {plan_label} export blocked"),
                            error,
                        );
                    }
                    case_summary.rtplan_status = if case_summary
                        .object_issues
                        .iter()
                        .any(|issue| issue.object == "RTPLAN")
                    {
                        format!(
                            "TOMO RTPLAN export incomplete using shared RTPLAN writer; files={}",
                            case_summary.rtplan_files
                        )
                    } else {
                        format!(
                            "TOMO source-faithful helical RTPLAN export completed using shared RTPLAN writer; files={}",
                            case_summary.rtplan_files
                        )
                    };
                }
                Err(error) => {
                    case_summary.rtplan_status = format!("TOMO RTPLAN export skipped: {}", error);
                    case_summary
                        .blockers
                        .push(case_summary.rtplan_status.clone());
                }
            }
        }

        if want_rtdose && patient.dose_volumes.is_empty() {
            record_issue(
                &mut case_summary.blockers,
                &mut case_summary.object_issues,
                "RTDOSE",
                IssueCategory::SourceMissing,
                "no TOMO dose volume records",
            );
        } else if want_rtdose {
            match export_tomo_rtdoses(
                archive_path,
                &case_output_dir,
                case,
                &patient,
                &exported_plan_uids,
                &exported_struct_uids,
                progress,
            ) {
                Ok(doses) => {
                    let count = doses.len();
                    case_summary.rtdose_files += count;
                    case_summary.source_dose_to_sop = doses;
                    case_summary.rtdose_status = format!(
                        "TOMO RTDOSE export completed using shared RTDOSE writer; files={}",
                        count
                    );
                }
                Err(error) => {
                    case_summary.rtdose_status = format!("TOMO RTDOSE export skipped: {}", error);
                    case_summary
                        .blockers
                        .push(case_summary.rtdose_status.clone());
                }
            }
        }

        summary.exported_ct_files += case_summary.ct_files;
        summary.exported_rtstruct_files += case_summary.rtstruct_files;
        summary.exported_rtplan_files += case_summary.rtplan_files;
        summary.exported_rtdose_files += case_summary.rtdose_files;
        if case_summary.ct_files == 0
            && case_summary.rtstruct_files == 0
            && case_summary.rtplan_files == 0
            && case_summary.rtdose_files == 0
        {
            summary.skipped_cases.push(case.folder_name.clone());
        }
        for blocker in &case_summary.blockers {
            progress(&format!("TOMO {}: {blocker}", case.folder_name));
        }
        complete_issues(&case_summary.blockers, &mut case_summary.object_issues);
        use crate::conversion_outcome::check_object_output;
        check_object_output(
            "CT",
            want_ct,
            patient.images.len(),
            case_summary.ct_files,
            &[],
            &mut case_summary.object_issues,
        );
        check_object_output(
            "RTSTRUCT",
            want_rtstruct,
            patient.structure_sets.len(),
            case_summary.rtstruct_files,
            &["CT"],
            &mut case_summary.object_issues,
        );
        check_object_output(
            "RTPLAN",
            want_rtplan,
            patient.plans.len(),
            case_summary.rtplan_files,
            &["CT", "RTSTRUCT"],
            &mut case_summary.object_issues,
        );
        check_object_output(
            "RTDOSE",
            want_rtdose,
            patient.dose_volumes.len(),
            case_summary.rtdose_files,
            &["CT", "RTPLAN"],
            &mut case_summary.object_issues,
        );
        emit_conversion_result(
            &case_summary.patient_id,
            archive_path,
            &case_output_dir,
            case_summary.ct_files
                + case_summary.rtstruct_files
                + case_summary.rtplan_files
                + case_summary.rtdose_files,
            &case_summary.object_issues,
            progress,
        );
        summary.cases.push(case_summary);
    }

    let summary_path = output_root.join("tomo_export_summary.json");
    fs::write(
        &summary_path,
        serde_json::to_string_pretty(&summary)
            .map_err(|error| format!("Failed to encode TOMO export summary: {}", error))?,
    )
    .map_err(|error| {
        format!(
            "Failed to write TOMO export summary {}: {}",
            summary_path.display(),
            error
        )
    })?;

    if summary.exported_ct_files == 0
        && summary.exported_rtstruct_files == 0
        && summary.exported_rtplan_files == 0
        && summary.exported_rtdose_files == 0
    {
        progress(&format!(
            "TOMO source detected in {}, but no DICOM RT files were exported. Summary: {}",
            archive_path.display(),
            summary_path.display()
        ));
        return Ok(u8::from(
            summary
                .cases
                .iter()
                .any(|case| has_conversion_error(&case.object_issues)),
        ));
    }

    let has_blockers = summary
        .cases
        .iter()
        .any(|case| has_conversion_error(&case.object_issues));
    progress(&format!(
        "TOMO export {}: CT files={}, RTSTRUCT files={}, RTPLAN files={}, RTDOSE files={}. Output directory: {}. Summary: {}",
        if has_blockers { "incomplete" } else { "completed" },
        summary.exported_ct_files,
        summary.exported_rtstruct_files,
        summary.exported_rtplan_files,
        summary.exported_rtdose_files,
        output_root.display(),
        summary_path.display()
    ));
    Ok(u8::from(has_blockers))
}

fn select_tomo_structure_set_uids(
    patient: &TomoPatientSummary,
    include_all: bool,
    require_plan_dose_link: bool,
) -> BTreeSet<String> {
    if include_all {
        patient
            .structure_sets
            .iter()
            .map(|structure_set| structure_set.database_uid.clone())
            .filter(|value| !value.trim().is_empty())
            .collect()
    } else {
        patient
            .plans
            .iter()
            .filter(|plan| !require_plan_dose_link || tomo_plan_has_dose_volume(patient, plan))
            .map(|plan| plan.reference_structure_set_uid.clone())
            .filter(|value| !value.trim().is_empty())
            .collect()
    }
}

fn tomo_plan_has_dose_volume(patient: &TomoPatientSummary, plan: &TomoPlanSummary) -> bool {
    patient.dose_volumes.iter().any(|dose| {
        dose.data_type.eq_ignore_ascii_case("Float_Data")
            && (plan.full_dose_volume_uid == dose.database_uid
                || plan.final_dose_volume_uid == dose.database_uid)
    })
}

fn tomo_structure_set_has_exportable_geometry(
    case: &TomoCaseInventory,
    patient: &TomoPatientSummary,
    structure_set_uid: &str,
) -> bool {
    patient
        .structure_sets
        .iter()
        .find(|structure_set| structure_set.database_uid == structure_set_uid)
        .map(|structure_set| {
            structure_set.rois.iter().any(|roi| {
                case.roi_curve_files.iter().any(|file| {
                    (file.file_name.eq_ignore_ascii_case(&roi.curve_file_name)
                        || file.roi_uid.eq_ignore_ascii_case(&roi.database_uid))
                        && file.contours.iter().any(|contour| {
                            contour.orientation.eq_ignore_ascii_case("TRANSVERSE")
                                && contour.points_mm.len() >= 3
                        })
                })
            })
        })
        .unwrap_or(false)
}

fn select_tomo_image_uids(
    patient: &TomoPatientSummary,
    selected_structure_set_uids: &BTreeSet<String>,
    include_all: bool,
) -> BTreeSet<String> {
    if include_all {
        patient
            .images
            .iter()
            .map(|image| image.database_uid.clone())
            .filter(|value| !value.trim().is_empty())
            .collect()
    } else {
        patient
            .structure_sets
            .iter()
            .filter(|structure_set| {
                selected_structure_set_uids.contains(&structure_set.database_uid)
            })
            .map(|structure_set| structure_set.associated_image_uid.clone())
            .filter(|value| !value.trim().is_empty())
            .collect()
    }
}

fn build_tomo_source_ct(
    archive_path: &Path,
    output_dir: &Path,
    case: &TomoCaseInventory,
    patient: &TomoPatientSummary,
    image: &TomoImageSummary,
    write_files: bool,
    progress: &dyn Fn(&str),
) -> Result<Vec<TomoExportedSlice>, String> {
    if image.dimensions.iter().any(|value| *value == 0) {
        return Ok(Vec::new());
    }
    if !patient_position(image, patient).eq_ignore_ascii_case("HFS")
        || image
            .element_size_mm
            .iter()
            .any(|v| !v.is_finite() || *v <= 0.0)
        || image.start_mm.iter().any(|v| !v.is_finite())
    {
        return Err("TOMO source CT currently requires HFS and positive finite spacing".into());
    }
    let rows = image.dimensions[0].max(image.dimensions[1]);
    if rows > u16::MAX as usize {
        return Err("TOMO padded CT dimensions exceed DICOM US rows/columns".into());
    }
    let columns = rows;
    let frames = image.dimensions[2].max(1);
    let pixel_data = if write_files {
        Some(read_tomo_short_data_pixels(
            archive_path,
            case,
            image,
            image.dimensions[1],
            image.dimensions[0],
            frames,
        )?)
    } else {
        None
    };
    let study_instance_uid = generate_deterministic_uid(
        UID_PREFIX,
        "71",
        &[case.folder_name.clone(), tomo_patient_id(case, patient)],
    );
    let series_instance_uid = first_non_empty(
        &image.dicom_series_uid,
        &generate_deterministic_uid(
            UID_PREFIX,
            "72",
            &[case.folder_name.clone(), image.database_uid.clone()],
        ),
    );
    let frame_of_reference_uid = first_non_empty(
        &image.frame_of_reference_uid,
        &generate_deterministic_uid(
            UID_PREFIX,
            "73",
            &[case.folder_name.clone(), image.database_uid.clone()],
        ),
    );
    let mut slices = Vec::<TomoExportedSlice>::with_capacity(frames);
    for frame_index in 0..frames {
        let z_mm = -(image.start_mm[2] + image.element_size_mm[2] * frame_index as f64);
        let pad_x = (columns - image.dimensions[0]) / 2;
        let pad_y = (rows - image.dimensions[1]) / 2;
        let image_position_patient = [
            image.start_mm[0] - pad_x as f64 * image.element_size_mm[0],
            -image.start_mm[1]
                - (image.dimensions[1] - 1 + pad_y) as f64 * image.element_size_mm[1],
            z_mm,
        ];
        let sop_instance_uid = generate_deterministic_uid(
            UID_PREFIX,
            "74",
            &[
                case.folder_name.clone(),
                image.database_uid.clone(),
                frame_index.to_string(),
            ],
        );
        let slice = TomoExportedSlice {
            sop_class_uid: CT_IMAGE_SOP_CLASS_UID.to_string(),
            sop_instance_uid: sop_instance_uid.clone(),
            study_instance_uid: study_instance_uid.clone(),
            series_instance_uid: series_instance_uid.clone(),
            frame_of_reference_uid: frame_of_reference_uid.clone(),
            z_mm,
            image_position_patient,
        };
        if write_files {
            let frame_bytes = image.dimensions[1] * image.dimensions[0] * 2;
            let frame_start = frame_index.saturating_mul(frame_bytes);
            let frame_end = frame_start.saturating_add(frame_bytes);
            let frame_pixels = pixel_data
                .as_ref()
                .and_then(|pixels| pixels.get(frame_start..frame_end))
                .ok_or_else(|| format!("TOMO CT frame {} pixel range is invalid", frame_index))?;
            let mut padded_pixels = vec![0u8; rows * columns * 2];
            for row in 0..image.dimensions[1] {
                let start = ((row + pad_y) * columns + pad_x) * 2;
                let source_start = row * image.dimensions[0] * 2;
                padded_pixels[start..start + image.dimensions[0] * 2].copy_from_slice(
                    &frame_pixels[source_start..source_start + image.dimensions[0] * 2],
                );
            }
            write_tomo_source_ct_slice(
                output_dir,
                case,
                patient,
                image,
                &slice,
                frame_index,
                rows,
                columns,
                frames,
                &padded_pixels,
            )?;
        }
        slices.push(slice);
    }
    if write_files && !slices.is_empty() {
        progress(&format!(
            "TOMO source CT {} slices={}",
            image.database_uid,
            slices.len()
        ));
    }
    Ok(slices)
}

#[allow(clippy::too_many_arguments)]
fn write_tomo_source_ct_slice(
    output_dir: &Path,
    case: &TomoCaseInventory,
    patient: &TomoPatientSummary,
    image: &TomoImageSummary,
    slice: &TomoExportedSlice,
    frame_index: usize,
    rows: usize,
    columns: usize,
    frames: usize,
    pixel_data: &[u8],
) -> Result<(), String> {
    let target_dir = output_dir.join("CT");
    fs::create_dir_all(&target_dir).map_err(|error| {
        format!(
            "Failed to create TOMO CT output directory {}: {}",
            target_dir.display(),
            error
        )
    })?;
    let mut object = InMemDicomObject::new_empty();
    let (study_date, study_time) = tomo_study_datetime(patient);
    put_string_inmem(
        &mut object,
        tags::SPECIFIC_CHARACTER_SET,
        VR::CS,
        "ISO_IR 192".to_string(),
    );
    put_string_inmem(
        &mut object,
        tags::IMAGE_TYPE,
        VR::CS,
        "DERIVED\\SECONDARY\\AXIAL".to_string(),
    );
    put_string_inmem(
        &mut object,
        tags::SERIES_DESCRIPTION,
        VR::LO,
        "PMS TOMO Source CT".to_string(),
    );
    put_string_inmem(
        &mut object,
        tags::DERIVATION_DESCRIPTION,
        VR::ST,
        "Source TOMO Short_Data decoded by PMS with DICOM row ordering".to_string(),
    );
    put_string_inmem(
        &mut object,
        tags::SOP_CLASS_UID,
        VR::UI,
        slice.sop_class_uid.clone(),
    );
    put_string_inmem(
        &mut object,
        tags::SOP_INSTANCE_UID,
        VR::UI,
        slice.sop_instance_uid.clone(),
    );
    put_string_inmem(&mut object, tags::STUDY_DATE, VR::DA, study_date.clone());
    put_string_inmem(&mut object, tags::SERIES_DATE, VR::DA, study_date.clone());
    put_string_inmem(&mut object, tags::ACQUISITION_DATE, VR::DA, study_date);
    put_string_inmem(&mut object, tags::ACQUISITION_TIME, VR::TM, study_time);
    put_string_inmem(&mut object, tags::MODALITY, VR::CS, "CT".to_string());
    put_string_inmem(
        &mut object,
        tags::MANUFACTURER,
        VR::LO,
        "CHTech".to_string(),
    );
    put_string_inmem(
        &mut object,
        tags::MANUFACTURER_MODEL_NAME,
        VR::LO,
        "PMS TOMO Decoder".to_string(),
    );
    put_string_inmem(
        &mut object,
        tags::PATIENT_NAME,
        VR::PN,
        tomo_patient_name(patient),
    );
    put_string_inmem(
        &mut object,
        tags::PATIENT_ID,
        VR::LO,
        tomo_patient_id(case, patient),
    );
    put_string_inmem(
        &mut object,
        tags::PATIENT_BIRTH_DATE,
        VR::DA,
        normalize_date(&patient.birth_date),
    );
    put_string_inmem(
        &mut object,
        tags::PATIENT_SEX,
        VR::CS,
        normalize_patient_sex(&patient.gender),
    );
    put_string_inmem(
        &mut object,
        tags::PATIENT_POSITION,
        VR::CS,
        patient_position(image, patient),
    );
    put_string_inmem(
        &mut object,
        tags::FRAME_OF_REFERENCE_UID,
        VR::UI,
        slice.frame_of_reference_uid.clone(),
    );
    put_string_inmem(
        &mut object,
        tags::STUDY_INSTANCE_UID,
        VR::UI,
        slice.study_instance_uid.clone(),
    );
    put_string_inmem(
        &mut object,
        tags::SERIES_INSTANCE_UID,
        VR::UI,
        slice.series_instance_uid.clone(),
    );
    put_string_inmem(
        &mut object,
        tags::INSTANCE_NUMBER,
        VR::IS,
        (frame_index + 1).to_string(),
    );
    put_string_inmem(
        &mut object,
        tags::IMAGE_POSITION_PATIENT,
        VR::DS,
        join_decimal_values(&slice.image_position_patient),
    );
    put_string_inmem(
        &mut object,
        tags::IMAGE_ORIENTATION_PATIENT,
        VR::DS,
        join_decimal_values(&[1.0, 0.0, 0.0, 0.0, 1.0, 0.0]),
    );
    put_string_inmem(
        &mut object,
        tags::SLICE_LOCATION,
        VR::DS,
        format_float(slice.z_mm),
    );
    put_string_inmem(
        &mut object,
        tags::SLICE_THICKNESS,
        VR::DS,
        format_float(image.element_size_mm[2]),
    );
    put_u16_inmem(&mut object, NUMBER_OF_SLICES_TAG, VR::US, frames as u16);
    put_u16_inmem(&mut object, tags::SAMPLES_PER_PIXEL, VR::US, 1);
    put_string_inmem(
        &mut object,
        tags::PHOTOMETRIC_INTERPRETATION,
        VR::CS,
        "MONOCHROME2".to_string(),
    );
    put_u16_inmem(&mut object, tags::ROWS, VR::US, rows as u16);
    put_u16_inmem(&mut object, tags::COLUMNS, VR::US, columns as u16);
    put_u16_inmem(&mut object, tags::BITS_ALLOCATED, VR::US, 16);
    put_u16_inmem(&mut object, tags::BITS_STORED, VR::US, 16);
    put_u16_inmem(&mut object, tags::HIGH_BIT, VR::US, 15);
    put_u16_inmem(&mut object, tags::PIXEL_REPRESENTATION, VR::US, 0);
    put_string_inmem(
        &mut object,
        tags::RESCALE_INTERCEPT,
        VR::DS,
        "-1024".to_string(),
    );
    put_string_inmem(&mut object, tags::RESCALE_SLOPE, VR::DS, "1".to_string());
    put_string_inmem(
        &mut object,
        tags::PIXEL_SPACING,
        VR::DS,
        join_decimal_values(&[image.element_size_mm[1], image.element_size_mm[0]]),
    );
    put_bytes_inmem(&mut object, tags::PIXEL_DATA, VR::OW, pixel_data.to_vec());
    let file_object = object
        .with_meta(
            FileMetaTableBuilder::new()
                .transfer_syntax(G_TRANSFER_SYNTAX_UID)
                .media_storage_sop_class_uid(&slice.sop_class_uid)
                .media_storage_sop_instance_uid(&slice.sop_instance_uid)
                .implementation_class_uid(G_IMPLEMENTATION_CLASS_UID),
        )
        .map_err(|error| format!("Failed to build TOMO CT file meta: {}", error))?;
    let output_name = format!(
        "CT.{:04}.{}.dcm",
        frame_index + 1,
        sanitize_uid(&slice.sop_instance_uid)
    );
    file_object
        .write_to_file(target_dir.join(output_name))
        .map_err(|error| format!("Failed to write TOMO CT slice: {}", error))
}

fn export_tomo_rtstructs(
    output_dir: &Path,
    case: &TomoCaseInventory,
    patient: &TomoPatientSummary,
    slice_contexts: &BTreeMap<String, Vec<TomoExportedSlice>>,
    selected_structure_set_uids: &BTreeSet<String>,
    progress: &dyn Fn(&str),
) -> Result<BTreeMap<String, String>, String> {
    let Some(source_patient) = case.patient.as_ref() else {
        return Err("missing TOMO patient XML".to_string());
    };
    let mut exported = BTreeMap::<String, String>::new();
    for structure_set in source_patient
        .structure_sets
        .iter()
        .filter(|structure_set| selected_structure_set_uids.contains(&structure_set.database_uid))
    {
        if exported.contains_key(&structure_set.database_uid) {
            continue;
        }
        let image_uid = structure_set.associated_image_uid.trim();
        let Some(slices) = slice_contexts.get(image_uid) else {
            continue;
        };
        if slices.is_empty() {
            continue;
        }
        let first_slice = &slices[0];
        let struct_instance_uid = first_non_empty(
            &structure_set.dicom_ref_struct_set_uid,
            &generate_deterministic_uid(
                UID_PREFIX,
                "75",
                &[case.folder_name.clone(), structure_set.database_uid.clone()],
            ),
        );
        let contour_images = slices
            .iter()
            .map(|slice| ContourImageRef {
                referenced_sop_class_uid: slice.sop_class_uid.clone(),
                referenced_sop_instance_uid: slice.sop_instance_uid.clone(),
            })
            .collect::<Vec<_>>();
        let mut structure_entries = Vec::<StructureEntry>::new();
        let mut used_roi_numbers = BTreeSet::new();
        let mut next_roi_number = structure_set
            .rois
            .iter()
            .map(|roi| roi.structure_number)
            .max()
            .unwrap_or(0);
        for roi in &structure_set.rois {
            let curve_file = case
                .roi_curve_files
                .iter()
                .find(|file| {
                    file.file_name.eq_ignore_ascii_case(&roi.curve_file_name)
                        || file.roi_uid.eq_ignore_ascii_case(&roi.database_uid)
                })
                .ok_or_else(|| format!("TOMO ROI {} is missing its source curve file", roi.name))?;
            if curve_file.point_parse_error_count != 0 {
                return Err(format!(
                    "TOMO ROI {} has malformed source contour points",
                    roi.name
                ));
            }
            if curve_file.contours.iter().any(|contour| {
                !contour.points_mm.is_empty()
                    && !contour.orientation.eq_ignore_ascii_case("TRANSVERSE")
            }) {
                return Err(format!(
                    "TOMO ROI {} has unsupported contour orientation",
                    roi.name
                ));
            }
            let contours = curve_file
                .contours
                .iter()
                .filter(|contour| contour.orientation.eq_ignore_ascii_case("TRANSVERSE"))
                .map(|contour| build_tomo_contour_entry(contour, slices))
                .collect::<Result<Vec<_>, _>>()?
                .into_iter()
                .flatten()
                .collect::<Vec<_>>();
            let roi_number =
                if roi.structure_number > 0 && used_roi_numbers.insert(roi.structure_number) {
                    roi.structure_number
                } else {
                    next_roi_number = next_roi_number
                        .checked_add(1)
                        .ok_or("TOMO ROI number overflow")?;
                    used_roi_numbers.insert(next_roi_number);
                    next_roi_number
                };
            structure_entries.push(StructureEntry {
                roi_number,
                roi_name: roi.name.clone(),
                roi_display_color: roi.color_rgb.map(|color| color.to_vec()),
                generation_algorithm: "SEMIAUTOMATIC".to_string(),
                referenced_frame_of_reference_uid: first_slice.frame_of_reference_uid.clone(),
                roi_volume: roi.physical_volume_cc.map(format_float),
                populate_observation_fields: false,
                observation_number: roi_number,
                interpreted_type: normalize_tomo_roi_type(&roi.interpreted_type),
                roi_interpreter: String::new(),
                contours,
            });
        }
        if structure_entries.is_empty() {
            continue;
        }
        let output_file = output_dir.join(format!("RS.{}.dcm", struct_instance_uid));
        let (study_date, study_time) = tomo_study_datetime(patient);
        let request = WriteRtStructRequest {
            structure_set_date: None,
            structure_set_time: None,
            output_file: output_file.to_string_lossy().to_string(),
            struct_instance_uid: struct_instance_uid.clone(),
            struct_series_instance_uid: generate_deterministic_uid(
                UID_PREFIX,
                "78",
                &[struct_instance_uid.clone()],
            ),
            instance_creation_date: current_date_yyyymmdd(),
            instance_creation_time: "000000".to_string(),
            study_date,
            study_time,
            patient_name: tomo_patient_name(patient),
            patient_id: tomo_patient_id(case, patient),
            patient_birth_date: normalize_date(&patient.birth_date),
            patient_sex: normalize_patient_sex(&patient.gender),
            referring_physician_name: String::new(),
            physicians_of_record: String::new(),
            study_description: structure_set.label.clone(),
            structure_set_label: structure_set.label.clone(),
            study_id: String::new(),
            manufacturer_model_name: "TOMO".to_string(),
            software_versions: Vec::new(),
            study_instance_uid: first_slice.study_instance_uid.clone(),
            referenced_study_instance_uid: first_slice.study_instance_uid.clone(),
            frame_of_reference_uid: first_slice.frame_of_reference_uid.clone(),
            referenced_series_instance_uid: first_slice.series_instance_uid.clone(),
            structure_set_name: "TomoContours".to_string(),
            series_number: "1".to_string(),
            contour_images,
            structure_entries,
        };
        write_rtstruct_file(&request)?;
        progress(&format!("TOMO RTSTRUCT: {}", output_file.display()));
        exported.insert(structure_set.database_uid.clone(), struct_instance_uid);
    }
    if exported.is_empty() {
        return Err("no TOMO structure set was exportable".to_string());
    }
    Ok(exported)
}

fn export_tomo_rtplans(
    archive_path: &Path,
    output_dir: &Path,
    case: &TomoCaseInventory,
    patient: &TomoPatientSummary,
    slice_contexts: &BTreeMap<String, Vec<TomoExportedSlice>>,
    exported_struct_uids: &BTreeMap<String, String>,
    require_dose_link: bool,
    progress: &dyn Fn(&str),
) -> Result<(BTreeMap<String, String>, Vec<(String, String)>), String> {
    let Some(source_patient) = case.patient.as_ref() else {
        return Err("missing TOMO patient XML".to_string());
    };
    if source_patient.plans.is_empty() {
        return Err("missing TOMO plan metadata".to_string());
    }
    let mut exported = BTreeMap::<String, String>::new();
    let mut errors = Vec::<(String, String)>::new();
    for (index, plan) in
        source_patient.plans.iter().enumerate().filter(|(_, plan)| {
            !require_dose_link || tomo_plan_has_dose_volume(source_patient, plan)
        })
    {
        let result = (|| -> Result<Option<String>, String> {
            let Some(struct_instance_uid) = exported_struct_uids
                .get(&plan.reference_structure_set_uid)
                .cloned()
            else {
                return Ok(None);
            };
            let slices = select_tomo_plan_slices(plan, source_patient, slice_contexts)
                .ok_or_else(|| format!("{} has no image context for RTPLAN", plan.plan_label))?;
            let first_slice = slices
                .first()
                .ok_or_else(|| format!("{} has empty image context for RTPLAN", plan.plan_label))?;
            let plan_instance_uid = generate_deterministic_uid(
                UID_PREFIX,
                "76",
                &[
                    case.folder_name.clone(),
                    plan.database_uid.clone(),
                    index.to_string(),
                ],
            );
            let Some(prescription) = plan
                .prescriptions
                .iter()
                .find(|prescription| prescription.planned_fraction_count > 0)
            else {
                return Ok(None);
            };
            let Some(dose_value) = tomo_prescription_total_cgy(Some(prescription)) else {
                return Ok(None);
            };
            let fractions = prescription.planned_fraction_count as f64;
            let label = if plan.plan_label.trim().is_empty() {
                format!("TOMO Plan {}", index + 1)
            } else {
                plan.plan_label.clone()
            };
            let delivery = select_tomo_realized_delivery(source_patient, plan)?;
            let (mut beam, leaf_pairs) =
                build_tomo_helical_beam(archive_path, case, delivery, plan, dose_value)?;
            beam.beam_dose_value = Some(
                prescription
                    .fraction_dose_gy
                    .filter(|value| value.is_finite() && *value > 0.0)
                    .ok_or("TOMO prescription has no valid source fractionDose")?,
            );
            let beam_iso_center = beam
                .control_points
                .first()
                .and_then(|control_point| control_point.isocenter_position.clone())
                .unwrap_or_else(|| vec![0.0, 0.0, 0.0]);
            let (study_date, study_time) = tomo_study_datetime(patient);
            let output_file = output_dir.join(format!("RP.{}.dcm", plan_instance_uid));
            let request = WriteRtPlanRequest {
                output_file: output_file.to_string_lossy().to_string(),
                plan_instance_uid: plan_instance_uid.clone(),
                struct_instance_uid,
                instance_creation_date: current_date_yyyymmdd(),
                study_date,
                study_time,
                rtplan_date: String::new(),
                rtplan_time: String::new(),
                operators_name: String::new(),
                approval_status: String::new(),
                rtplan_intent: String::new(),
                software_versions: vec!["TOMO".to_string()],
                physicians_of_record: String::new(),
                patient_name: tomo_patient_name(patient),
                patient_id: tomo_patient_id(case, patient),
                patient_birth_date: normalize_date(&patient.birth_date),
                patient_sex: normalize_patient_sex(&patient.gender),
                study_id: String::new(),
                study_instance_uid: first_slice.study_instance_uid.clone(),
                frame_of_reference_uid: first_slice.frame_of_reference_uid.clone(),
                rtplan_label: label.clone(),
                rtplan_name: label,
                rtplan_description: plan.plan_delivery_type.clone(),
                prepare_request: PrepareRtPlanRequest {
                    patient_position: patient_position_for_plan(plan, patient),
                    iso_center: beam_iso_center,
                    _machine_name: None,
                    _machine_version_timestamp: None,
                    machine_type: Some("Accuray TOMO".to_string()),
                    leaf_pairs,
                    photon_energies: vec![PhotonEnergy {
                        name: "6".to_string(),
                        dose_per_mu_at_calibration: 0.0,
                    }],
                    prescriptions: vec![Prescription {
                        name: "Rx".to_string(),
                        number_of_fractions: fractions,
                        dose_value: Some(dose_value),
                        dose_volume: prescription.dose_volume_percentage,
                        dose_absolute_volume: None,
                        prescription_type: Some(prescription.prescription_type.clone()),
                        relative_prescription_level: None,
                        referenced_roi_number: None,
                    }],
                    points: Vec::new(),
                    dose_reference_points: Vec::new(),
                    beams: vec![beam],
                },
            };
            let response = export_rtplan(&request)?;
            if response.beam_count == 0 {
                return Err(format!("{} prepared zero TOMO beams", plan.plan_label));
            }
            progress(&format!("TOMO RTPLAN: {}", output_file.display()));
            Ok(Some(plan_instance_uid))
        })();

        match result {
            Ok(Some(plan_instance_uid)) => {
                exported.insert(plan.database_uid.clone(), plan_instance_uid);
            }
            Ok(None) => {}
            Err(error) => errors.push((plan.plan_label.clone(), error)),
        }
    }
    if exported.is_empty() && errors.is_empty() {
        return Err("no TOMO plan referenced an RTSTRUCT that was written".to_string());
    }
    Ok((exported, errors))
}

fn build_tomo_helical_beam(
    archive_path: &Path,
    case: &TomoCaseInventory,
    delivery: &TomoDeliveryPlanSummary,
    plan: &TomoPlanSummary,
    dose_value: f64,
) -> Result<(BeamInput, Vec<LeafPair>), String> {
    let projections = delivery
        .number_of_projections
        .ok_or_else(|| "missing numberOfProjections".to_string())?;
    let leaves = delivery
        .number_of_leaves
        .ok_or_else(|| "missing numberOfLeaves".to_string())?;
    let realized = delivery.purpose.eq_ignore_ascii_case("Machine_Specific");
    if realized && delivery.binary_file_names.len() != 1 {
        return Err("TOMO realized delivery requires exactly one complete event payload".into());
    }
    if projections == 0 || leaves == 0 {
        return Err("delivery plan has zero projections or leaves".to_string());
    }
    let binary_file_name = delivery
        .binary_file_names
        .first()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| "missing fluence payload reference".to_string())?;

    let payload = read_tomo_case_file_bytes(archive_path, case, binary_file_name)?;
    let fractions = if realized {
        if delivery.leaf_events_per_projection != Some(2) {
            return Err("TOMO realized delivery requires exactly two events per leaf".into());
        }
        decode_tomo_realized_leaf_open_fractions(&payload, projections, leaves)?
    } else {
        decode_tomo_fluence_leaf_open_fractions(&payload, projections, leaves)?
    };
    let (first_projection, end_projection) = if realized {
        let first = fractions
            .chunks_exact(leaves)
            .position(|p| p.iter().any(|v| *v > 0.0))
            .ok_or("TOMO realized delivery has no radiation interval")?;
        let end = fractions
            .chunks_exact(leaves)
            .rposition(|p| p.iter().any(|v| *v > 0.0))
            .ok_or("TOMO realized delivery has no final radiation interval")?
            + 1;
        (first, end)
    } else {
        (0, projections - 1)
    };
    if realized
        && (delivery.scale.is_none_or(|v| !v.is_finite() || v <= 0.0)
            || delivery.gantry_start_angle_deg.is_none()
            || delivery.gantry_velocity_deg_per_projection.is_none()
            || delivery.isocenter_start_cm.is_none()
            || delivery.isocenter_velocity_cm_per_projection.is_none()
            || case.machine.as_ref().and_then(|m| m.number_of_leaves) != Some(64))
    {
        return Err(
            "TOMO realized delivery is missing authoritative trajectory/time/machine fields".into(),
        );
    }

    let gantry_start = delivery.gantry_start_angle_deg.unwrap_or(0.0);
    let gantry_velocity = delivery
        .gantry_velocity_deg_per_projection
        .unwrap_or_else(|| 360.0 / 51.0);
    let isocenter_start_cm = delivery.isocenter_start_cm.unwrap_or([0.0, 0.0, 0.0]);
    let isocenter_velocity_cm = delivery
        .isocenter_velocity_cm_per_projection
        .unwrap_or([0.0, 0.0, 0.0]);
    let leaf_width_cm = case
        .machine
        .as_ref()
        .and_then(|machine| machine.nominal_leaf_width_at_iso_cm)
        .filter(|value| value.is_finite() && *value > 0.0)
        .unwrap_or(0.625);
    let machine_leaf_count = case
        .machine
        .as_ref()
        .and_then(|machine| machine.number_of_leaves)
        .map(|count| count as f64)
        .unwrap_or(64.0);
    let lower_leaf_index = delivery.lower_leaf_index.unwrap_or(0).max(0) as usize;
    if realized
        && (delivery.lower_leaf_index.is_none_or(|value| value < 0)
            || lower_leaf_index
                .checked_add(leaves)
                .is_none_or(|end| end > machine_leaf_count as usize)
            || !gantry_start.is_finite()
            || !gantry_velocity.is_finite()
            || gantry_velocity <= 0.0
            || isocenter_start_cm
                .iter()
                .chain(&isocenter_velocity_cm)
                .any(|v| !v.is_finite())
            || plan
                .jaw_front_field_cm
                .is_none_or(|v| !v.is_finite() || v <= 0.0)
            || plan
                .jaw_back_field_cm
                .is_none_or(|v| !v.is_finite() || v >= 0.0))
    {
        return Err("TOMO realized delivery has invalid leaf bank, trajectory or jaws".into());
    }
    let lower_leaf_index_cm = lower_leaf_index as f64;
    let leaf_field_half_cm = (leaves as f64) * leaf_width_cm / 2.0;
    let jaw_front_cm = plan
        .jaw_front_field_cm
        .filter(|value| value.is_finite() && *value > 0.0)
        .unwrap_or(leaf_field_half_cm);
    let jaw_back_cm = plan
        .jaw_back_field_cm
        .filter(|value| value.is_finite() && *value < 0.0)
        .unwrap_or(-leaf_field_half_cm);
    let field_width_cm = jaw_front_cm - jaw_back_cm;

    let leaf_pairs = (0..leaves)
        .map(|leaf| {
            let machine_leaf = lower_leaf_index_cm + leaf as f64;
            let center = (machine_leaf - (machine_leaf_count - 1.0) / 2.0) * leaf_width_cm;
            LeafPair {
                center_position: center,
                width: leaf_width_cm,
            }
        })
        .collect::<Vec<_>>();

    let delivery_label = format!("TOMO_HA_{TOMO_HELICAL_BEAM_NUMBER:02}");
    let mut control_points = Vec::<ControlPointInput>::with_capacity(projections);
    // Omitted private leaf elements inherit; a present empty element denotes closed leaves.
    let mut previous_open_fractions: Option<Vec<f64>> =
        Some(vec![0.0_f64; machine_leaf_count as usize]);
    if realized {
        previous_open_fractions = None;
    }
    for projection in first_projection..=end_projection {
        let gantry = gantry_start + projection as f64 * gantry_velocity;
        let mut isocenter_mm = vec![
            (isocenter_start_cm[0] + projection as f64 * isocenter_velocity_cm[0]) * 10.0,
            (isocenter_start_cm[1] + projection as f64 * isocenter_velocity_cm[1]) * 10.0,
            (isocenter_start_cm[2] + projection as f64 * isocenter_velocity_cm[2]) * 10.0,
        ];
        if realized {
            isocenter_mm[1] = -isocenter_mm[1];
            isocenter_mm[2] = -isocenter_mm[2];
        }
        let mut open_fractions = vec![0.0_f64; machine_leaf_count as usize];
        for leaf in 0..leaves {
            if let Some(slot) = open_fractions.get_mut(lower_leaf_index + leaf) {
                if projection < projections {
                    *slot = fractions[projection * leaves + leaf];
                }
            }
        }
        // The helical export repeats a private element only when the leaf
        // pattern changes; a control point without it inherits the previous one.
        let mut private_tags = Vec::new();
        if !(realized && projection == end_projection)
            && previous_open_fractions.as_ref() != Some(&open_fractions)
        {
            private_tags.push(PrivateTag {
                group: 0x300D,
                element: 0x0010,
                vr: "LO".to_string(),
                value: delivery_label.clone(),
            });
            private_tags.push(PrivateTag {
                group: 0x300D,
                element: 0x10A7,
                vr: "UN".to_string(),
                value: open_fractions
                    .iter()
                    .map(|fraction| format!("{fraction}"))
                    .collect::<Vec<_>>()
                    .join("\\"),
            });
            previous_open_fractions = Some(open_fractions);
        }
        control_points.push(ControlPointInput {
            weight: if realized {
                (projection - first_projection) as f64 / (end_projection - first_projection) as f64
            } else {
                projection as f64
            },
            // The helical export keeps the X jaw fully open and encodes the
            // field width with the symmetric Y jaw.
            left_jaw_position: -TOMO_HELICAL_X_JAW_MM / 10.0,
            right_jaw_position: TOMO_HELICAL_X_JAW_MM / 10.0,
            top_jaw_position: jaw_front_cm,
            bottom_jaw_position: -jaw_back_cm,
            mlc_leaf_positions_raw: None,
            gantry: if realized {
                gantry.rem_euclid(360.0)
            } else {
                gantry
            },
            collimator: 0.0,
            couch: 0.0,
            isocenter_position: Some(isocenter_mm),
            wedge_name: None,
            wedge_angle: None,
            wedge_orientation: None,
            table_top_vertical_position: None,
            table_top_longitudinal_position: None,
            table_top_lateral_position: None,
            table_top_pitch_angle: None,
            table_top_roll_angle: None,
            private_tags,
        });
    }

    let isocenter_velocity_norm_cm = isocenter_velocity_cm
        .iter()
        .fold(0.0_f64, |acc, value| acc + value * value)
        .sqrt();
    let rotations = (end_projection - first_projection) as f64 * gantry_velocity / 360.0;
    let couch_travel_per_rotation_cm = if gantry_velocity.abs() > 0.0 {
        isocenter_velocity_norm_cm * 360.0 / gantry_velocity
    } else {
        0.0
    };
    let pitch = (field_width_cm > 0.0).then(|| couch_travel_per_rotation_cm / field_width_cm);
    // Realized scale is seconds per projection. The legacy Fluence branch is
    // retained for the format fixtures, not selected by the archive exporter.
    let delivery_seconds = if realized {
        delivery
            .scale
            .map(|scale| scale * (end_projection - first_projection) as f64)
    } else {
        delivery.total_tau
    }
    .filter(|value| value.is_finite() && *value > 0.0)
    .filter(|value| rotations > 0.0 && (1.0..=300.0).contains(&(value / rotations)));
    let gantry_period_s = delivery_seconds.map(|seconds| seconds / rotations);
    if realized && delivery_seconds.is_none() {
        return Err("TOMO realized delivery has invalid duration or gantry period".into());
    }
    let couch_speed_mm_per_s = pitch
        .zip(gantry_period_s)
        .filter(|(_, period)| *period > 0.0)
        .map(|(pitch, period)| pitch * field_width_cm * 10.0 / period);

    let mut private_tags = vec![
        PrivateTag {
            group: 0x300D,
            element: 0x0010,
            vr: "LO".to_string(),
            value: delivery_label.clone(),
        },
        PrivateTag {
            group: 0x300D,
            element: 0x1010,
            vr: "UN".to_string(),
            value: delivery_label.clone(),
        },
    ];
    if let Some(period) = gantry_period_s {
        private_tags.push(PrivateTag {
            group: 0x300D,
            element: 0x1040,
            vr: "UN".to_string(),
            value: period.to_string(),
        });
    }
    if let Some(pitch) = pitch {
        private_tags.push(PrivateTag {
            group: 0x300D,
            element: 0x1060,
            vr: "UN".to_string(),
            value: pitch.to_string(),
        });
    }
    if let Some(speed) = couch_speed_mm_per_s {
        private_tags.push(PrivateTag {
            group: 0x300D,
            element: 0x1080,
            vr: "UN".to_string(),
            value: speed.to_string(),
        });
    }

    Ok((
        BeamInput {
            name: tomo_helical_beam_name(plan),
            field_id: None,
            beam_number: Some(TOMO_HELICAL_BEAM_NUMBER as i64),
            beam_dose_value: None,
            modality: "Photons".to_string(),
            set_beam_type: "DYNAMIC".to_string(),
            treatment_delivery_type: "TREATMENT".to_string(),
            machine_name_and_version: tomo_machine_name(case),
            machine_energy_name: "6".to_string(),
            source_axis_distance_mm: case
                .machine
                .as_ref()
                .and_then(|machine| machine.source_axis_distance_cm)
                .map(|value| value * 10.0),
            ssd: if realized { 0.0 } else { 85.0 },
            dose_rate: None,
            x_jaws: None,
            primary_dosimeter_unit: Some("MINUTE".to_string()),
            beam_description: Some(tomo_helical_beam_description(pitch, field_width_cm)),
            device_types: Some(vec!["X".to_string(), "ASYMY".to_string()]),
            private_tags,
            prescription_point_name: None,
            prescription_name: "Rx".to_string(),
            prescription_dose: dose_value,
            normalized_dose: 0.0,
            // PrimaryDosimeterUnit is MINUTE, so the beam meterset is the total
            // delivery time in minutes.
            monitor_units: delivery_seconds.map(|seconds| seconds / 60.0),
            // Helical delivery advances the gantry angle numerically, which the
            // reference export records as clockwise.
            gantry_is_ccw: None,
            gantry_is_cw: Some(1),
            control_points,
        },
        leaf_pairs,
    ))
}

fn tomo_helical_beam_name(plan: &TomoPlanSummary) -> String {
    let label = plan.plan_label.trim();
    if label.is_empty() {
        "Tomo Beam 1".to_string()
    } else {
        format!("{label} HELICAL")
    }
}

fn format_tomo_pitch(pitch: Option<f64>) -> String {
    match pitch {
        Some(value) => format!("{:.3}", value).trim_end_matches('0').to_string(),
        None => String::new(),
    }
}

fn tomo_helical_beam_description(pitch: Option<f64>, field_width_cm: f64) -> String {
    let field_width_mm = format_float(field_width_cm * 10.0);
    match pitch {
        Some(pitch) => format!(
            "Pitch={} and field width={}",
            format_tomo_pitch(Some(pitch)),
            field_width_mm
        ),
        None => format!("Field width={field_width_mm}"),
    }
}

fn export_tomo_rtdoses(
    archive_path: &Path,
    output_dir: &Path,
    case: &TomoCaseInventory,
    patient: &TomoPatientSummary,
    exported_plan_uids: &BTreeMap<String, String>,
    exported_struct_uids: &BTreeMap<String, String>,
    progress: &dyn Fn(&str),
) -> Result<BTreeMap<String, String>, String> {
    let Some(source_patient) = case.patient.as_ref() else {
        return Err("missing TOMO patient XML".to_string());
    };
    let mut exported = BTreeMap::new();
    for (index, dose) in source_patient.dose_volumes.iter().enumerate() {
        if !dose.data_type.eq_ignore_ascii_case("Float_Data") {
            continue;
        }
        let Some(plan) = source_patient.plans.iter().find(|plan| {
            plan.full_dose_volume_uid == dose.database_uid
                || plan.final_dose_volume_uid == dose.database_uid
        }) else {
            continue;
        };
        let Some(referenced_plan_uid) = exported_plan_uids.get(&plan.database_uid).cloned() else {
            continue;
        };
        if !patient_position(dose, patient).eq_ignore_ascii_case("HFS")
            || dose.dimensions.contains(&0)
            || dose
                .element_size_mm
                .iter()
                .any(|v| !v.is_finite() || *v <= 0.0)
            || dose.start_mm.iter().any(|v| !v.is_finite())
        {
            return Err(
                "TOMO dose requires HFS and finite positive grid dimensions/spacing".into(),
            );
        }
        let values = read_tomo_dose_payload_values(archive_path, case, dose)?;
        if values.is_empty()
            || values
                .iter()
                .any(|value| !value.is_finite() || *value < 0.0)
        {
            return Err(format!(
                "TOMO dose {} has empty, negative or nonfinite Gy values",
                dose.database_uid
            ));
        }
        let dose_instance_uid = generate_deterministic_uid(
            UID_PREFIX,
            "77",
            &[
                case.folder_name.clone(),
                dose.database_uid.clone(),
                index.to_string(),
            ],
        );
        let (study_date, study_time) = tomo_study_datetime(patient);
        let pixel_temp_path =
            output_dir.join(format!(".RD.{}.pixels", sanitize_uid(&dose_instance_uid)));
        let request = WriteRtDoseRequest {
            output_file: output_dir
                .join(format!("RD.{}.dcm", dose_instance_uid))
                .to_string_lossy()
                .to_string(),
            dose_instance_uid: dose_instance_uid.clone(),
            instance_creation_date: current_date_yyyymmdd(),
            study_date,
            study_time,
            manufacturer_model_name: "TOMO".to_string(),
            software_versions: Vec::new(),
            physicians_of_record: String::new(),
            patient_name: tomo_patient_name(patient),
            patient_birth_date: normalize_date(&patient.birth_date),
            patient_id: tomo_patient_id(case, patient),
            patient_sex: normalize_patient_sex(&patient.gender),
            slice_thickness: dose.element_size_mm[2],
            study_instance_uid: generate_deterministic_uid(
                UID_PREFIX,
                "71",
                &[case.folder_name.clone(), tomo_patient_id(case, patient)],
            ),
            frame_of_reference_uid: first_non_empty(
                &dose.frame_of_reference_uid,
                &generate_deterministic_uid(
                    UID_PREFIX,
                    "73",
                    &[case.folder_name.clone(), dose.database_uid.clone()],
                ),
            ),
            study_id: String::new(),
            image_position_patient: tomo_dicom_grid_origin(dose).to_vec(),
            image_orientation_patient: vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0],
            prepare_request: PrepareRtDoseRequest {
                patient_position: patient_position(dose, patient),
                internal_anchor_mode: false,
                image_orientation_patient_override: Some(vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0]),
                referenced_rtplan_sop_instance_uid: referenced_plan_uid,
                referenced_struct_sop_instance_uid: exported_struct_uids
                    .get(&plan.reference_structure_set_uid)
                    .cloned(),
                dose_summation_type: "PLAN".to_string(),
                // The TomoTherapy export omits TissueHeterogeneityCorrection.
                tissue_heterogeneity_correction: String::new(),
                fraction_group_number: None,
                dimensions: dose.dimensions,
                spacing_mm: [
                    dose.element_size_mm[0],
                    dose.element_size_mm[1],
                    -dose.element_size_mm[2],
                ],
                image_position_patient: tomo_dicom_grid_origin(dose),
                dose_grid_origin_cm: dose.start_cm,
                dose_grid_spacing_cm: dose.element_size_cm,
                pixel_data_output_path: pixel_temp_path.to_string_lossy().to_string(),
                trial_prescription_dose: None,
                trial_prescription_percent: None,
                beams: Vec::new(),
            },
        };
        let response = export_preordered_rtdose_f64(&request, &values)?;
        if response.has_output {
            progress(&format!("TOMO RTDOSE: {}", request.output_file));
            exported.insert(dose.database_uid.clone(), dose_instance_uid);
        }
        fs::remove_file(pixel_temp_path)
            .map_err(|error| format!("Cannot remove TOMO dose staging pixels: {error}"))?;
    }
    if exported.is_empty() {
        return Err("no TOMO Float_Data dose payload was exportable".to_string());
    }
    Ok(exported)
}

fn build_tomo_contour_entry(
    contour: &TomoRoiContourSummary,
    slices: &[TomoExportedSlice],
) -> Result<Option<ContourEntry>, String> {
    if contour.points_mm.is_empty() {
        return Ok(None);
    }
    let target_z = -contour
        .slice_value_mm
        .or_else(|| contour.points_mm.first().map(|point| point[2]))
        .ok_or("TOMO contour has no plane")?;
    let matched_slice = slices
        .iter()
        .min_by(|left, right| {
            (left.z_mm - target_z)
                .abs()
                .total_cmp(&(right.z_mm - target_z).abs())
        })
        .ok_or("TOMO contour has no referenced CT slices")?;
    if !target_z.is_finite()
        || (matched_slice.z_mm - target_z).abs() > 0.001
        || contour.points_mm.iter().flatten().any(|v| !v.is_finite())
        || contour
            .points_mm
            .iter()
            .any(|p| (-p[2] - target_z).abs() > 0.001)
    {
        return Err(format!(
            "TOMO contour plane {target_z} does not match its source CT plane"
        ));
    }
    let mut contour_data = Vec::<String>::with_capacity(contour.points_mm.len() * 3);
    for point in &contour.points_mm {
        let projected = project_tomo_point_to_dicom(*point);
        contour_data.push(format_float(projected[0]));
        contour_data.push(format_float(projected[1]));
        contour_data.push(format_float(matched_slice.z_mm));
    }
    Ok(Some(ContourEntry {
        geometric_type: if contour.points_mm.len() == 1 {
            "POINT"
        } else {
            "CLOSED_PLANAR"
        }
        .to_string(),
        number_of_points: contour.points_mm.len(),
        contour_data,
        referenced_sop_class_uid: matched_slice.sop_class_uid.clone(),
        referenced_sop_instance_uid: Some(matched_slice.sop_instance_uid.clone()),
    }))
}

fn project_tomo_point_to_dicom(point_mm: [f64; 3]) -> [f64; 3] {
    [point_mm[0], -point_mm[1], -point_mm[2]]
}

fn tomo_dicom_grid_origin(image: &TomoImageSummary) -> [f64; 3] {
    [
        image.start_mm[0],
        -image.start_mm[1] - (image.dimensions[1] - 1) as f64 * image.element_size_mm[1],
        -image.start_mm[2],
    ]
}

fn select_tomo_realized_delivery<'a>(
    patient: &'a TomoPatientSummary,
    plan: &TomoPlanSummary,
) -> Result<&'a TomoDeliveryPlanSummary, String> {
    let linked_delivery_uids = if !plan.realized_delivery_plan_uids.is_empty() {
        &plan.realized_delivery_plan_uids
    } else if plan.scheduled_procedure_count == 0 {
        &plan.approved_trial_delivery_plan_uids
    } else {
        return Err(format!(
            "TOMO plan {} has scheduled procedures but none links its approved trial to a realized delivery",
            plan.plan_label
        ));
    };
    let deliveries = patient
        .delivery_plans
        .iter()
        .filter(|delivery| {
            delivery.parent_uid == plan.database_uid
                && delivery.purpose.eq_ignore_ascii_case("Machine_Specific")
                && linked_delivery_uids.contains(&delivery.database_uid)
        })
        .collect::<Vec<_>>();
    if deliveries.len() != 1 {
        return Err(format!(
            "TOMO plan {} requires one source-linked Machine_Specific delivery from its approved trial or scheduled treatment; found {}",
            plan.plan_label,
            deliveries.len()
        ));
    }
    Ok(deliveries[0])
}

fn select_tomo_plan_slices<'a>(
    plan: &TomoPlanSummary,
    patient: &TomoPatientSummary,
    slice_contexts: &'a BTreeMap<String, Vec<TomoExportedSlice>>,
) -> Option<&'a Vec<TomoExportedSlice>> {
    if !plan.reference_structure_set_uid.trim().is_empty() {
        if let Some(structure_set) = patient
            .structure_sets
            .iter()
            .find(|set| set.database_uid == plan.reference_structure_set_uid)
        {
            if let Some(slices) = slice_contexts.get(&structure_set.associated_image_uid) {
                return Some(slices);
            }
        }
    }
    None
}

fn tomo_patient_id(case: &TomoCaseInventory, patient: &TomoPatientSummary) -> String {
    if patient.patient_id.trim().is_empty() {
        case.folder_name.clone()
    } else {
        patient.patient_id.clone()
    }
}

fn tomo_machine_name(case: &TomoCaseInventory) -> String {
    case.machine
        .as_ref()
        .map(|machine| first_non_empty(&machine.machine_name, "TOMO"))
        .unwrap_or_else(|| "TOMO".to_string())
}

fn tomo_study_datetime(patient: &TomoPatientSummary) -> (String, String) {
    let date = normalize_date(&patient.last_archive_date);
    let time = normalize_time(&patient.last_archive_time);
    (
        if date.len() == 8 {
            date
        } else {
            current_date_yyyymmdd()
        },
        if time.len() == 6 {
            time
        } else {
            "000000".to_string()
        },
    )
}

fn current_date_yyyymmdd() -> String {
    let offset = UtcOffset::current_local_offset().unwrap_or(UtcOffset::UTC);
    let now = OffsetDateTime::now_utc().to_offset(offset);
    format!(
        "{:04}{:02}{:02}",
        now.year(),
        u8::from(now.month()),
        now.day()
    )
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

#[cfg(test)]
mod tests {
    use super::*;
    use pms_dicom::rtplan::PointEntry;
    use pms_tomo::inventory::{TomoPrescriptionSummary, TomoStructureSetSummary};
    use pms_tomo::pixels::decode_tomo_short_data_pixels;
    use pms_tomo::TomoMachineSummary;
    use std::fs::File;
    use std::io::Write;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    fn tomo_reference_delivery_payload(projections: usize, leaves: usize) -> Vec<u8> {
        let mut payload = Vec::with_capacity(projections * leaves * 16);
        for projection in 0..projections {
            for leaf in 0..leaves {
                let open_fraction = if projection == 0 {
                    0.0
                } else if leaf == 26 {
                    projection as f64 / 8.0
                } else {
                    0.0
                };
                payload.extend_from_slice(&0.0_f64.to_be_bytes());
                payload.extend_from_slice(&open_fraction.to_be_bytes());
            }
        }
        payload.resize(projections * leaves * 17, 0);
        payload
    }

    fn tomo_reference_case(fluence_path: &Path) -> TomoCaseInventory {
        let mut case = TomoCaseInventory {
            folder_name: "case-a".to_string(),
            machine: Some(TomoMachineSummary {
                machine_name: "4010208_850MU".to_string(),
                number_of_leaves: Some(64),
                nominal_leaf_width_at_iso_cm: Some(0.625),
                source_axis_distance_cm: Some(85.0),
                ..Default::default()
            }),
            ..Default::default()
        };
        case.file_paths
            .insert("fluence.bin".to_string(), fluence_path.to_path_buf());
        case
    }

    fn tomo_reference_delivery() -> TomoDeliveryPlanSummary {
        TomoDeliveryPlanSummary {
            purpose: "Fluence".to_string(),
            number_of_projections: Some(6),
            number_of_leaves: Some(64),
            lower_leaf_index: Some(0),
            binary_file_names: vec!["fluence.bin".to_string()],
            gantry_start_angle_deg: Some(45.88),
            gantry_velocity_deg_per_projection: Some(7.06),
            isocenter_start_cm: Some([0.0, -16.65, -40.846025]),
            isocenter_velocity_cm_per_projection: Some([0.0, 0.0, -0.014114]),
            // 5 intervals x 7.06 deg = 0.098 rotations over a 20.8 s gantry period.
            total_tau: Some(20.8 * 5.0 * 7.06 / 360.0),
            ..Default::default()
        }
    }

    fn tomo_reference_plan() -> TomoPlanSummary {
        TomoPlanSummary {
            plan_label: "H02".to_string(),
            jaw_front_field_cm: Some(1.254),
            jaw_back_field_cm: Some(-1.254),
            ..Default::default()
        }
    }

    #[test]
    fn tomo_helical_beam_carries_reference_export_geometry() {
        let directory = unique_temp_dir_path("pms-tomo-helical-beam");
        fs::create_dir_all(&directory).unwrap();
        let fluence_path = directory.join("fluence.bin");
        fs::write(&fluence_path, tomo_reference_delivery_payload(6, 64)).unwrap();
        let case = tomo_reference_case(&fluence_path);

        let (beam, leaf_pairs) = build_tomo_helical_beam(
            &directory,
            &case,
            &tomo_reference_delivery(),
            &tomo_reference_plan(),
            6000.0,
        )
        .unwrap();

        assert_eq!(
            beam.device_types,
            Some(vec!["X".to_string(), "ASYMY".to_string()])
        );
        assert_eq!(beam.primary_dosimeter_unit.as_deref(), Some("MINUTE"));
        assert_eq!(beam.name, "H02 HELICAL");
        assert_eq!(
            beam.beam_description.as_deref(),
            Some("Pitch=0.287 and field width=25.08")
        );
        // 5 intervals at 7.06 deg over a 20.8 s gantry period is 0.098 rotations.
        assert!((beam.monitor_units.unwrap() - 2.039_555_555_555_555_6 / 60.0).abs() < 1e-12);
        let gantry_period = beam
            .private_tags
            .iter()
            .find(|tag| tag.element == 0x1040)
            .expect("gantry period");
        assert!((gantry_period.value.parse::<f64>().unwrap() - 20.8).abs() < 1e-12);
        let pitch_tag = beam
            .private_tags
            .iter()
            .find(|tag| tag.element == 0x1060)
            .expect("pitch");
        assert!(
            (pitch_tag.value.parse::<f64>().unwrap() - 0.014114 * 360.0 / 7.06 / 2.508).abs()
                < 1e-12
        );
        assert_eq!(leaf_pairs.len(), 64);

        // The X jaw stays fully open and the field width is carried by ASYMY.
        let first = &beam.control_points[0];
        assert!((first.left_jaw_position + 20.0).abs() < 1e-9);
        assert!((first.right_jaw_position - 20.0).abs() < 1e-9);
        assert!((first.top_jaw_position - 1.254).abs() < 1e-9);
        assert!((first.bottom_jaw_position - 1.254).abs() < 1e-9);
        assert!(first.mlc_leaf_positions_raw.is_none());

        // Leaf-open fractions are emitted only when they change.
        assert_eq!(beam.control_points.len(), 6);
        assert!(beam.control_points[0].private_tags.is_empty());
        for control_point in &beam.control_points[1..] {
            assert_eq!(control_point.private_tags.len(), 2);
            let fractions = control_point
                .private_tags
                .iter()
                .find(|tag| tag.element == 0x10A7)
                .expect("leaf open fractions");
            assert_eq!(fractions.value.split('\\').count(), 64);
            assert!(fractions.value.split('\\').nth(26).unwrap() != "0");
        }

        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn tomo_helical_beam_drops_time_values_when_total_tau_is_implausible() {
        let directory = unique_temp_dir_path("pms-tomo-helical-time-guard");
        fs::create_dir_all(&directory).unwrap();
        let fluence_path = directory.join("fluence.bin");
        fs::write(&fluence_path, tomo_reference_delivery_payload(6, 64)).unwrap();
        let case = tomo_reference_case(&fluence_path);
        let mut delivery = tomo_reference_delivery();
        // 489 s over 0.098 rotations would be a 4987 s gantry period.
        delivery.total_tau = Some(489.0);

        let (beam, _) =
            build_tomo_helical_beam(&directory, &case, &delivery, &tomo_reference_plan(), 6000.0)
                .unwrap();

        assert!(beam.monitor_units.is_none());
        assert!(beam
            .private_tags
            .iter()
            .all(|tag| tag.element != 0x1040 && tag.element != 0x1080));
        // The pitch only depends on geometry and stays available.
        assert!(beam.private_tags.iter().any(|tag| tag.element == 0x1060));

        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn tomo_helical_beam_writes_reference_dicomrt_attributes() {
        let directory = unique_temp_dir_path("pms-tomo-helical-dicom");
        fs::create_dir_all(&directory).unwrap();
        let fluence_path = directory.join("fluence.bin");
        fs::write(&fluence_path, tomo_reference_delivery_payload(6, 64)).unwrap();
        let case = tomo_reference_case(&fluence_path);
        let (beam, leaf_pairs) = build_tomo_helical_beam(
            &directory,
            &case,
            &tomo_reference_delivery(),
            &tomo_reference_plan(),
            6000.0,
        )
        .unwrap();
        let output_file = directory.join("RP.tomo.dcm");
        let request = WriteRtPlanRequest {
            output_file: output_file.to_string_lossy().to_string(),
            plan_instance_uid: "1.2.3.4.5".to_string(),
            struct_instance_uid: "1.2.3.4.6".to_string(),
            instance_creation_date: "20260101".to_string(),
            study_date: "20260101".to_string(),
            study_time: "000000".to_string(),
            rtplan_date: String::new(),
            rtplan_time: String::new(),
            operators_name: String::new(),
            approval_status: String::new(),
            rtplan_intent: String::new(),
            software_versions: vec!["TOMO".to_string()],
            physicians_of_record: String::new(),
            patient_name: "TOMO^TEST".to_string(),
            patient_id: "TOMO-1".to_string(),
            patient_birth_date: String::new(),
            patient_sex: String::new(),
            study_id: "case-a".to_string(),
            study_instance_uid: "1.2.3.4.7".to_string(),
            frame_of_reference_uid: "1.2.3.4.8".to_string(),
            rtplan_label: "H02".to_string(),
            rtplan_name: "H02".to_string(),
            rtplan_description: "Helical".to_string(),
            prepare_request: PrepareRtPlanRequest {
                patient_position: "HFS".to_string(),
                iso_center: vec![0.0, -166.5, -408.46],
                _machine_name: None,
                _machine_version_timestamp: None,
                machine_type: Some("Accuray TOMO".to_string()),
                leaf_pairs,
                photon_energies: vec![PhotonEnergy {
                    name: "6".to_string(),
                    dose_per_mu_at_calibration: 0.0,
                }],
                prescriptions: vec![Prescription {
                    name: "Rx".to_string(),
                    number_of_fractions: 30.0,
                    dose_value: Some(6000.0),
                    dose_volume: None,
                    dose_absolute_volume: None,
                    prescription_type: Some("Target".to_string()),
                    relative_prescription_level: None,
                    referenced_roi_number: None,
                }],
                points: vec![PointEntry {
                    name: "ISO".to_string(),
                    refpoint: vec![0.0, 0.0, 0.0],
                }],
                dose_reference_points: Vec::new(),
                beams: vec![beam],
            },
        };
        export_rtplan(&request).unwrap();

        let written = dicom_object::open_file(&output_file).unwrap();
        let beam_item = written
            .element(tags::BEAM_SEQUENCE)
            .unwrap()
            .items()
            .unwrap()
            .first()
            .unwrap()
            .clone();

        assert_eq!(
            beam_item
                .element_by_name("PrimaryDosimeterUnit")
                .unwrap()
                .to_str()
                .unwrap(),
            "MINUTE"
        );
        assert_eq!(
            beam_item
                .element_by_name("BeamName")
                .unwrap()
                .to_str()
                .unwrap(),
            "H02 HELICAL"
        );
        assert_eq!(
            beam_item
                .element(tags::BEAM_DESCRIPTION)
                .unwrap()
                .to_str()
                .unwrap(),
            "Pitch=0.287 and field width=25.08"
        );
        let devices = beam_item
            .element(tags::BEAM_LIMITING_DEVICE_SEQUENCE)
            .unwrap()
            .items()
            .unwrap()
            .iter()
            .map(|device| {
                device
                    .element_by_name("RTBeamLimitingDeviceType")
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .to_string()
            })
            .collect::<Vec<_>>();
        assert_eq!(devices, vec!["X".to_string(), "ASYMY".to_string()]);

        let referenced_beam = written
            .element(tags::FRACTION_GROUP_SEQUENCE)
            .unwrap()
            .items()
            .unwrap()
            .first()
            .unwrap()
            .element_by_name("ReferencedBeamSequence")
            .unwrap()
            .items()
            .unwrap()
            .first()
            .unwrap()
            .clone();
        let meterset = referenced_beam
            .element_by_name("BeamMeterset")
            .unwrap()
            .to_float64()
            .unwrap();
        assert!((meterset - 2.039_555_555_555_555_6 / 60.0).abs() < 1e-12);

        let control_points = beam_item
            .element(tags::CONTROL_POINT_SEQUENCE)
            .unwrap()
            .items()
            .unwrap()
            .to_vec();
        assert_eq!(control_points.len(), 6);
        let jaw_positions = control_points[0]
            .element(tags::BEAM_LIMITING_DEVICE_POSITION_SEQUENCE)
            .unwrap()
            .items()
            .unwrap()
            .iter()
            .map(|item| {
                (
                    item.element_by_name("RTBeamLimitingDeviceType")
                        .unwrap()
                        .to_str()
                        .unwrap()
                        .to_string(),
                    item.element_by_name("LeafJawPositions")
                        .unwrap()
                        .to_multi_float64()
                        .unwrap(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(jaw_positions[0].0, "X");
        assert_eq!(jaw_positions[0].1, vec![-200.0, 200.0]);
        assert_eq!(jaw_positions[1].0, "ASYMY");
        assert_eq!(jaw_positions[1].1, vec![-12.54, 12.54]);

        let leaf_tag = Tag(0x300D, 0x10A7);
        assert!(control_points[0].element(leaf_tag).is_err());
        assert!(!control_points[1]
            .element(leaf_tag)
            .unwrap()
            .to_bytes()
            .unwrap()
            .is_empty());
        assert_eq!(
            control_points[0]
                .element(tags::GANTRY_ROTATION_DIRECTION)
                .unwrap()
                .to_str()
                .unwrap(),
            "CW"
        );
        assert!(beam_item.element(Tag(0x300D, 0x1060)).is_ok());

        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn read_tomo_dose_payload_values_decodes_big_endian_float_data() {
        let archive_path = unique_temp_zip_path("pms-tomo-dose-values");
        let file = File::create(&archive_path).unwrap();
        let mut writer = ZipWriter::new(file);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        writer.start_file("dose.img", options).unwrap();
        writer.write_all(&1.25f32.to_be_bytes()).unwrap();
        writer.write_all(&2.5f32.to_be_bytes()).unwrap();
        writer.finish().unwrap();

        let mut case = TomoCaseInventory {
            folder_name: "case-a".to_string(),
            ..Default::default()
        };
        case.file_indices.insert("dose.img".to_string(), 0);
        let dose = TomoImageSummary {
            database_uid: "dose-1".to_string(),
            binary_file_name: "dose.img".to_string(),
            data_type: "Float_Data".to_string(),
            dimensions: [2, 1, 1],
            ..Default::default()
        };

        let values = read_tomo_dose_payload_values(&archive_path, &case, &dose).unwrap();
        assert_eq!(values, vec![1.25, 2.5]);
        let _ = fs::remove_file(archive_path);
    }

    #[test]
    fn read_tomo_dose_payload_values_rejects_oversized_payload() {
        let archive_path = unique_temp_zip_path("pms-tomo-dose-oversized");
        let file = File::create(&archive_path).unwrap();
        let mut writer = ZipWriter::new(file);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        writer.start_file("dose.img", options).unwrap();
        writer.write_all(&1.25f32.to_be_bytes()).unwrap();
        writer.write_all(&2.5f32.to_be_bytes()).unwrap();
        writer.finish().unwrap();

        let mut case = TomoCaseInventory {
            folder_name: "case-a".to_string(),
            ..Default::default()
        };
        case.file_indices.insert("dose.img".to_string(), 0);
        let dose = TomoImageSummary {
            database_uid: "dose-1".to_string(),
            binary_file_name: "dose.img".to_string(),
            data_type: "Float_Data".to_string(),
            dimensions: [1, 1, 1],
            ..Default::default()
        };

        let error = read_tomo_dose_payload_values(&archive_path, &case, &dose).unwrap_err();
        assert!(error.contains("length does not match"));
        let _ = fs::remove_file(archive_path);
    }

    #[test]
    fn directory_inventory_reads_single_case_payload_without_claiming_probe_decode() {
        let root = unique_temp_dir_path("pms-tomo-directory-case");
        fs::create_dir_all(&root).unwrap();
        fs::write(
            root.join("case_patient.xml"),
            r#"
                <patient>
                    <patientName>CASE^ONE</patientName>
                    <patientID>CASE-1</patientID>
                    <doseVolumeList>
                        <dbInfo><databaseUID>dose-1</databaseUID></dbInfo>
                        <imageType>Optimized_Dose</imageType>
                        <arrayHeader>
                            <binaryFileName>dose.img</binaryFileName>
                            <dimensions><x>2</x><y>1</y><z>1</z></dimensions>
                            <dataType>Float_Data</dataType>
                        </arrayHeader>
                    </doseVolumeList>
                </patient>
            "#,
        )
        .unwrap();
        let mut payload = Vec::new();
        payload.extend_from_slice(&1.25f32.to_be_bytes());
        payload.extend_from_slice(&2.5f32.to_be_bytes());
        fs::write(root.join("dose.img"), payload).unwrap();

        let inventory = try_read_directory_inventory(&root).unwrap().unwrap();
        assert_eq!(inventory.case_count, 1);
        let case = &inventory.cases[0];
        assert_eq!(case.patient.as_ref().unwrap().patient_id, "CASE-1");
        assert!(case.file_paths.contains_key("dose.img"));
        assert!(case.dose_payloads[0].size_matches);
        assert!(!case.dose_payloads[0].content_inspected);
        assert_eq!(case.dose_payloads[0].decoded_value_count, 0);

        let dose = &case.patient.as_ref().unwrap().dose_volumes[0];
        assert_eq!(
            read_tomo_dose_payload_values(&root, case, dose).unwrap(),
            vec![1.25, 2.5]
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn directory_inventory_discovers_multiple_case_folders() {
        let root = unique_temp_dir_path("pms-tomo-directory-root");
        for (folder, patient_id) in [("case-a", "A"), ("case-b", "B")] {
            let case_root = root.join(folder);
            fs::create_dir_all(&case_root).unwrap();
            fs::write(
                case_root.join(format!("{}_patient.xml", folder)),
                format!("<patient><patientID>{}</patientID></patient>", patient_id),
            )
            .unwrap();
        }

        let inventory = try_read_directory_inventory(&root).unwrap().unwrap();
        assert_eq!(inventory.case_count, 2);
        assert_eq!(
            inventory
                .cases
                .iter()
                .map(|case| case.folder_name.as_str())
                .collect::<BTreeSet<_>>(),
            BTreeSet::from(["case-a", "case-b"])
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn structure_selection_distinguishes_explicit_request_from_plan_dependencies() {
        let patient = TomoPatientSummary {
            structure_sets: vec![
                TomoStructureSetSummary {
                    database_uid: "set-used".to_string(),
                    associated_image_uid: "image-used".to_string(),
                    ..Default::default()
                },
                TomoStructureSetSummary {
                    database_uid: "set-unused".to_string(),
                    associated_image_uid: "image-unused".to_string(),
                    ..Default::default()
                },
            ],
            images: vec![
                TomoImageSummary {
                    database_uid: "image-used".to_string(),
                    ..Default::default()
                },
                TomoImageSummary {
                    database_uid: "image-unused".to_string(),
                    ..Default::default()
                },
                TomoImageSummary {
                    database_uid: "image-unassociated".to_string(),
                    ..Default::default()
                },
            ],
            plans: vec![
                TomoPlanSummary {
                    reference_structure_set_uid: "set-used".to_string(),
                    full_dose_volume_uid: "dose-used".to_string(),
                    ..Default::default()
                },
                TomoPlanSummary {
                    reference_structure_set_uid: "set-unused".to_string(),
                    ..Default::default()
                },
            ],
            dose_volumes: vec![TomoImageSummary {
                database_uid: "dose-used".to_string(),
                data_type: "Float_Data".to_string(),
                ..Default::default()
            }],
            ..Default::default()
        };

        assert_eq!(
            select_tomo_structure_set_uids(&patient, false, true),
            BTreeSet::from(["set-used".to_string()])
        );
        assert_eq!(
            select_tomo_structure_set_uids(&patient, false, false),
            BTreeSet::from(["set-unused".to_string(), "set-used".to_string()])
        );
        assert_eq!(
            select_tomo_structure_set_uids(&patient, true, true),
            BTreeSet::from(["set-unused".to_string(), "set-used".to_string()])
        );
        let dose_structure_uids = select_tomo_structure_set_uids(&patient, false, true);
        assert_eq!(
            select_tomo_image_uids(&patient, &dose_structure_uids, false),
            BTreeSet::from(["image-used".to_string()])
        );
        assert_eq!(
            select_tomo_image_uids(&patient, &dose_structure_uids, true),
            BTreeSet::from([
                "image-unassociated".to_string(),
                "image-unused".to_string(),
                "image-used".to_string(),
            ])
        );
    }

    #[test]
    fn tomo_source_ct_preserves_decoded_pixels_and_provenance() {
        let root = std::env::temp_dir().join(format!(
            "pms-tomo-reference-ct-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let slice = TomoExportedSlice {
            sop_class_uid: CT_IMAGE_SOP_CLASS_UID.to_string(),
            sop_instance_uid: "1.2.3.4.5".to_string(),
            study_instance_uid: "1.2.3.4.6".to_string(),
            series_instance_uid: "1.2.3.4.7".to_string(),
            frame_of_reference_uid: "1.2.3.4.8".to_string(),
            z_mm: 0.0,
            image_position_patient: [0.0, 0.0, 0.0],
        };
        write_tomo_source_ct_slice(
            &root,
            &TomoCaseInventory::default(),
            &TomoPatientSummary::default(),
            &TomoImageSummary {
                element_size_mm: [1.0, 1.0, 1.0],
                ..Default::default()
            },
            &slice,
            0,
            2,
            2,
            1,
            &[1, 0, 2, 0, 3, 0, 4, 0],
        )
        .unwrap();

        let path = fs::read_dir(root.join("CT"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let object = dicom_object::open_file(path).unwrap();
        assert_eq!(
            object.element(tags::IMAGE_TYPE).unwrap().to_str().unwrap(),
            "DERIVED\\SECONDARY\\AXIAL"
        );
        assert!(object
            .element(tags::DERIVATION_DESCRIPTION)
            .unwrap()
            .to_str()
            .unwrap()
            .contains("Source TOMO Short_Data decoded"));
        assert_eq!(
            object
                .element(tags::PIXEL_REPRESENTATION)
                .unwrap()
                .to_int::<u16>()
                .unwrap(),
            0
        );
        assert_eq!(
            object
                .element(tags::PIXEL_DATA)
                .unwrap()
                .to_bytes()
                .unwrap()
                .as_ref(),
            &[1, 0, 2, 0, 3, 0, 4, 0]
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn tomo_short_data_decode_preserves_source_row_order() {
        assert_eq!(
            decode_tomo_short_data_pixels(&[0, 1, 0, 2, 0, 3, 0, 4]).unwrap(),
            vec![1, 0, 2, 0, 3, 0, 4, 0]
        );
    }

    #[test]
    fn tomo_roi_projection_negates_patient_y_and_z() {
        assert_eq!(
            project_tomo_point_to_dicom([12.5, -34.0, 56.5]),
            [12.5, 34.0, -56.5]
        );
    }

    #[test]
    fn tomo_realized_delivery_uses_exact_approved_trial_or_scheduled_link() {
        let plan = TomoPlanSummary {
            database_uid: "plan-a".into(),
            approved_trial_delivery_plan_uids: vec!["realized-a".into()],
            scheduled_delivery_plan_uids: vec!["realized-a".into()],
            realized_delivery_plan_uids: vec!["realized-a".into()],
            ..Default::default()
        };
        let delivery = TomoDeliveryPlanSummary {
            database_uid: "realized-a".into(),
            parent_uid: "plan-a".into(),
            purpose: "Machine_Specific".into(),
            ..Default::default()
        };
        let mut patient = TomoPatientSummary {
            delivery_plans: vec![
                TomoDeliveryPlanSummary {
                    database_uid: "other".into(),
                    purpose: "Fluence".into(),
                    ..Default::default()
                },
                delivery.clone(),
            ],
            ..Default::default()
        };
        assert_eq!(
            select_tomo_realized_delivery(&patient, &plan)
                .unwrap()
                .database_uid,
            "realized-a"
        );
        patient.delivery_plans[1].parent_uid = "other-plan".into();
        assert!(select_tomo_realized_delivery(&patient, &plan).is_err());
        patient.delivery_plans = vec![delivery.clone(), delivery];
        assert!(select_tomo_realized_delivery(&patient, &plan).is_err());
        patient.delivery_plans.clear();
        assert!(select_tomo_realized_delivery(&patient, &plan).is_err());

        patient.delivery_plans = vec![TomoDeliveryPlanSummary {
            database_uid: "realized-a".into(),
            parent_uid: "plan-a".into(),
            purpose: "Machine_Specific".into(),
            ..Default::default()
        }];
        let approved_trial_only = TomoPlanSummary {
            database_uid: "plan-a".into(),
            approved_trial_delivery_plan_uids: vec!["realized-a".into()],
            ..Default::default()
        };
        assert_eq!(
            select_tomo_realized_delivery(&patient, &approved_trial_only)
                .unwrap()
                .database_uid,
            "realized-a"
        );

        let unrelated_scheduled = TomoPlanSummary {
            scheduled_delivery_plan_uids: vec!["other-delivery".into()],
            scheduled_procedure_count: 1,
            ..approved_trial_only.clone()
        };
        assert!(select_tomo_realized_delivery(&patient, &unrelated_scheduled).is_err());
        let unresolved_scheduled = TomoPlanSummary {
            scheduled_procedure_count: 1,
            ..approved_trial_only
        };
        assert!(select_tomo_realized_delivery(&patient, &unresolved_scheduled).is_err());
    }

    #[test]
    fn tomo_failed_plan_preserves_other_plan_and_its_dose_in_either_order() {
        let root = unique_temp_dir_path("tomo-partial-plans");
        fs::create_dir_all(&root).unwrap();
        let payload_path = root.join("events.bin");
        let mut events = Vec::new();
        for projection in 0..6 {
            for _ in 0..2 {
                let open = projection as f64 + 0.25;
                events.extend_from_slice(&open.to_be_bytes());
                events.extend_from_slice(&(open + 0.5).to_be_bytes());
            }
        }
        fs::write(&payload_path, events).unwrap();
        let dose_path = root.join("dose.img");
        fs::write(&dose_path, 2.0_f32.to_be_bytes()).unwrap();
        let mut case = tomo_reference_case(&payload_path);
        case.file_paths.insert("dose.img".into(), dose_path);
        let good_plan = TomoPlanSummary {
            database_uid: "good-plan".into(),
            plan_label: "good".into(),
            reference_structure_set_uid: "structure".into(),
            approved_trial_delivery_plan_uids: vec!["delivery".into()],
            full_dose_volume_uid: "good-dose".into(),
            prescriptions: vec![TomoPrescriptionSummary {
                prescribed_dose_gy: Some(20.0),
                fraction_dose_gy: Some(2.0),
                planned_fraction_count: 10,
                ..Default::default()
            }],
            ..tomo_reference_plan()
        };
        let failed_plan = TomoPlanSummary {
            database_uid: "failed-plan".into(),
            plan_label: "failed".into(),
            full_dose_volume_uid: "failed-dose".into(),
            ..good_plan.clone()
        };
        let dose = TomoImageSummary {
            database_uid: "good-dose".into(),
            binary_file_name: "dose.img".into(),
            data_type: "Float_Data".into(),
            patient_position: "HFS".into(),
            dimensions: [1, 1, 1],
            element_size_mm: [1.0; 3],
            ..Default::default()
        };
        let mut patient = TomoPatientSummary {
            structure_sets: vec![TomoStructureSetSummary {
                database_uid: "structure".into(),
                associated_image_uid: "image".into(),
                ..Default::default()
            }],
            delivery_plans: vec![TomoDeliveryPlanSummary {
                database_uid: "delivery".into(),
                parent_uid: "good-plan".into(),
                purpose: "Machine_Specific".into(),
                number_of_leaves: Some(2),
                leaf_events_per_projection: Some(2),
                scale: Some(0.231),
                ..tomo_reference_delivery()
            }],
            dose_volumes: vec![
                dose.clone(),
                TomoImageSummary {
                    database_uid: "failed-dose".into(),
                    ..dose
                },
            ],
            ..Default::default()
        };
        let slices = BTreeMap::from([(
            "image".into(),
            vec![TomoExportedSlice {
                sop_class_uid: CT_IMAGE_SOP_CLASS_UID.into(),
                sop_instance_uid: "1.2.3".into(),
                study_instance_uid: "1.2.4".into(),
                series_instance_uid: "1.2.5".into(),
                frame_of_reference_uid: "1.2.6".into(),
                z_mm: 0.0,
                image_position_patient: [0.0; 3],
            }],
        )]);
        let structures = BTreeMap::from([("structure".into(), "1.2.7".into())]);
        for failed_first in [false, true] {
            patient.plans = if failed_first {
                vec![failed_plan.clone(), good_plan.clone()]
            } else {
                vec![good_plan.clone(), failed_plan.clone()]
            };
            case.patient = Some(patient.clone());
            let output = root.join(format!("failed-first-{failed_first}"));
            fs::create_dir(&output).unwrap();
            let (plans, errors) = export_tomo_rtplans(
                &root,
                &output,
                &case,
                &patient,
                &slices,
                &structures,
                true,
                &|_| {},
            )
            .unwrap();
            assert_eq!(plans.len(), 1);
            let good_uid = plans.get("good-plan").unwrap();
            assert!(output.join(format!("RP.{good_uid}.dcm")).is_file());
            assert_eq!(errors.len(), 1);
            assert_eq!(errors[0].0, "failed");
            assert!(errors[0].1.contains("Machine_Specific"));
            let doses = export_tomo_rtdoses(
                &root,
                &output,
                &case,
                &patient,
                &plans,
                &structures,
                &|_| {},
            )
            .unwrap();
            assert_eq!(doses.len(), 1);
            let dose_uid = doses.get("good-dose").unwrap();
            let object =
                dicom_object::open_file(output.join(format!("RD.{dose_uid}.dcm"))).unwrap();
            let references = object
                .element(tags::REFERENCED_RT_PLAN_SEQUENCE)
                .unwrap()
                .items()
                .unwrap();
            assert_eq!(
                references[0]
                    .element(tags::REFERENCED_SOP_INSTANCE_UID)
                    .unwrap()
                    .to_str()
                    .unwrap(),
                good_uid.as_str()
            );
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn tomo_realized_beam_trims_closed_lead_in_and_uses_scale_and_terminal_cp() {
        let payload_path = unique_temp_dir_path("tomo-realized-events");
        let mut payload = Vec::new();
        for projection in 0..6 {
            for leaf in 0..2 {
                let active = (projection == 2 && leaf == 0) || (projection == 3 && leaf == 1);
                let open = projection as f64 + 0.25;
                let close = open + if active { 0.5 } else { 0.0 };
                payload.extend_from_slice(&open.to_be_bytes());
                payload.extend_from_slice(&close.to_be_bytes());
            }
        }
        fs::write(&payload_path, payload).unwrap();
        let case = tomo_reference_case(&payload_path);
        let mut delivery = tomo_reference_delivery();
        delivery.purpose = "Machine_Specific".into();
        delivery.number_of_leaves = Some(2);
        delivery.lower_leaf_index = Some(26);
        delivery.leaf_events_per_projection = Some(2);
        delivery.scale = Some(0.231);
        delivery.total_tau = Some(999_999.0);
        let (beam, _) = build_tomo_helical_beam(
            Path::new("."),
            &case,
            &delivery,
            &tomo_reference_plan(),
            2000.0,
        )
        .unwrap();
        assert_eq!(beam.control_points.len(), 3);
        assert_eq!(beam.control_points[0].weight, 0.0);
        assert_eq!(beam.control_points[1].weight, 0.5);
        assert_eq!(beam.control_points[2].weight, 1.0);
        assert!(beam.control_points[2].private_tags.is_empty());
        assert!((beam.control_points[0].gantry - 60.0).abs() < 1e-9);
        assert!((beam.monitor_units.unwrap() - 0.462 / 60.0).abs() < 1e-12);
        assert_eq!(beam.ssd, 0.0);
        assert!(beam.prescription_point_name.is_none());
        delivery.lower_leaf_index = Some(63);
        assert!(build_tomo_helical_beam(
            Path::new("."),
            &case,
            &delivery,
            &tomo_reference_plan(),
            2000.0
        )
        .is_err());
        delivery.lower_leaf_index = Some(26);
        delivery.isocenter_velocity_cm_per_projection = Some([f64::NAN, 0.0, 0.0]);
        assert!(build_tomo_helical_beam(
            Path::new("."),
            &case,
            &delivery,
            &tomo_reference_plan(),
            2000.0
        )
        .is_err());
        fs::remove_file(payload_path).unwrap();
    }

    #[test]
    fn tomo_dose_origin_uses_storage_rows_and_negative_patient_z() {
        let image = TomoImageSummary {
            dimensions: [272, 256, 307],
            start_mm: [-264.64844, -78.523445, -145.5],
            element_size_mm: [1.953125, 1.953125, 3.0],
            ..Default::default()
        };
        let actual = tomo_dicom_grid_origin(&image);
        assert!((actual[1] + 419.52343).abs() < 1e-5);
        assert_eq!(actual[0], -264.64844);
        assert_eq!(actual[2], 145.5);
    }

    #[test]
    fn tomo_ct_square_padding_keeps_rows_pixels_and_submillimetre_spacing() {
        let root = unique_temp_dir_path("tomo-ct-padding");
        fs::create_dir_all(&root).unwrap();
        let payload_path = root.join("pixels.bin");
        let payload = (1u16..=8).flat_map(u16::to_be_bytes).collect::<Vec<_>>();
        fs::write(&payload_path, payload).unwrap();
        let case = tomo_reference_case(&payload_path);
        let image = TomoImageSummary {
            database_uid: "image-a".into(),
            binary_file_name: "fluence.bin".into(),
            dimensions: [4, 2, 1],
            start_mm: [10.0, 20.0, 30.0],
            element_size_mm: [0.5, 0.5, 3.0],
            patient_position: "HFS".into(),
            data_type: "Short_Data".into(),
            compression_type: "NONE".into(),
            ..Default::default()
        };
        let slices = build_tomo_source_ct(
            Path::new("."),
            &root,
            &case,
            &TomoPatientSummary::default(),
            &image,
            true,
            &|_| {},
        )
        .unwrap();
        assert_eq!(slices[0].image_position_patient, [10.0, -21.0, -30.0]);
        let file = fs::read_dir(root.join("CT"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let object = dicom_object::open_file(file).unwrap();
        assert_eq!(
            object.element(tags::ROWS).unwrap().to_int::<u16>().unwrap(),
            4
        );
        assert_eq!(
            object
                .element(tags::COLUMNS)
                .unwrap()
                .to_int::<u16>()
                .unwrap(),
            4
        );
        assert_eq!(
            object
                .element(tags::PIXEL_SPACING)
                .unwrap()
                .to_multi_float64()
                .unwrap(),
            vec![0.5, 0.5]
        );
        let bytes = object
            .element(tags::PIXEL_DATA)
            .unwrap()
            .to_bytes()
            .unwrap();
        let pixels = bytes
            .chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect::<Vec<_>>();
        assert_eq!(pixels, vec![0, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8, 0, 0, 0, 0]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn tomo_contours_keep_two_source_points_and_reject_wrong_planes() {
        let slice = TomoExportedSlice {
            sop_class_uid: CT_IMAGE_SOP_CLASS_UID.into(),
            sop_instance_uid: "1.2.3".into(),
            study_instance_uid: "1.2.4".into(),
            series_instance_uid: "1.2.5".into(),
            frame_of_reference_uid: "1.2.6".into(),
            z_mm: -3.0,
            image_position_patient: [0.0, 0.0, -3.0],
        };
        let mut contour = TomoRoiContourSummary {
            slice_value_mm: Some(3.0),
            points_mm: vec![[1.0, 2.0, 3.0], [4.0, 5.0, 3.0]],
            ..Default::default()
        };
        let slices = [slice];
        let entry = build_tomo_contour_entry(&contour, &slices)
            .unwrap()
            .unwrap();
        assert_eq!(entry.number_of_points, 2);
        assert_eq!(entry.contour_data.len(), 6);
        contour.slice_value_mm = Some(9.0);
        assert!(build_tomo_contour_entry(&contour, &slices).is_err());
        contour.points_mm.clear();
        assert!(build_tomo_contour_entry(&contour, &slices)
            .unwrap()
            .is_none());
    }

    fn unique_temp_zip_path(prefix: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("{}-{}.zip", prefix, stamp))
    }

    fn unique_temp_dir_path(prefix: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("{}-{}", prefix, stamp))
    }
}
