use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

use pms_eclipse::geometry::{decode_transform, dicom_image_geometry, EclipseTransform};
use pms_eclipse::hnbl::decode_file_with_dimensions;
use pms_eclipse::segment_contours::extract_segment_slice_contours_with_ct_refinement;
use pms_eclipse::structure_payload::{
    read_structure_file, EclipseCurve, EclipseSegmentVolume, EclipseStructurePayload,
};
use pms_eclipse::{
    EclipseImageRecord, EclipsePatientRecord, EclipseSeriesRecord, EclipseSliceCtRecord,
    EclipseSliceRecord, EclipseStructureRecord, EclipseStructureSetRecord, EclipseStudyRecord,
};

use pms_dicom::rtstruct::{
    write_rtstruct_file_with_source_details, ContourEntry, ContourImageRef, RoiIdentificationCode,
    RoiSourceDetails, RtStructSourceDetails, StructureEntry, WriteRtStructRequest,
};
use pms_dicom::{validate_dicom_uid, CtSliceWriteRequest};
use pms_dicom::{write_ct_slice_with_acquisition, CtAcquisitionMetadata};

use crate::conversion_outcome::{
    complete_issues, emit_conversion_result, has_conversion_error, record_export_error,
    record_issue, ConversionIssue, IssueCategory,
};
use crate::eclipse_archive::{
    load_source, load_source_with_root, resolve_existing_file_data_path, EclipseSource,
};
use crate::eclipse_dose_export::export_eclipse_rtdose;
use crate::eclipse_plan_export::{
    export_eclipse_rtplan, EclipseCtPlanReference, ExportedEclipseRtPlan,
};
use crate::options::ExportOptions;

const SUMMARY_FILE_NAME: &str = "eclipse_export_summary.json";
const HNBL_FORMAT_1_0: &str = "VARIAN_VA_INTERNAL_HNBL_COMP_1.0";
const HNBL_FORMAT_1_1: &str = "VARIAN_VA_INTERNAL_HNBL_COMP_1.1";
const CT_IMAGE_SOP_CLASS_UID: &str = "1.2.840.10008.5.1.4.1.1.2";

#[derive(Clone, Debug, Default, Serialize)]
struct EclipseExportSummary {
    source: String,
    snapshot_path: String,
    file_data_root: String,
    selected_patient_count: usize,
    exported_ct_files: usize,
    exported_rtstruct_files: usize,
    exported_rtplan_files: usize,
    exported_rtdose_files: usize,
    requested_modality_failures: Vec<String>,
    patients: Vec<EclipsePatientExportSummary>,
}

#[derive(Clone, Debug, Default, Serialize)]
struct EclipsePatientExportSummary {
    patient_ser: i64,
    patient_id: String,
    output_directory: String,
    ct_files: usize,
    rtstruct_files: usize,
    rtplan_files: usize,
    rtdose_files: usize,
    blockers: Vec<String>,
    object_issues: Vec<ConversionIssue>,
}

#[derive(Serialize)]
struct EclipseFailureDiagnostics {
    selected_patient_count: usize,
    exported_ct_files: usize,
    exported_rtstruct_files: usize,
    exported_rtplan_files: usize,
    exported_rtdose_files: usize,
    requested_modality_failures: Vec<String>,
    patients: Vec<EclipsePatientFailureDiagnostics>,
}

#[derive(Serialize)]
struct EclipsePatientFailureDiagnostics {
    patient_ser: i64,
    ct_files: usize,
    rtstruct_files: usize,
    rtplan_files: usize,
    rtdose_files: usize,
    blocker_codes: Vec<&'static str>,
}

#[derive(Clone, Debug)]
struct ExportedCtImage {
    image_ser: i64,
    study_instance_uid: String,
    series_instance_uid: String,
    frame_of_reference_uid: String,
    columns: usize,
    rows: usize,
    resolution_x: f64,
    resolution_y: f64,
    /// Center of the voxel grid in the transform's first-voxel-center frame.
    volume_center: [f64; 3],
    /// Center used by Eclipse's official DICOM export, which anchors the
    /// volume on the pixel corner and on the DICOM slice plane.
    dicom_volume_center: [f64; 3],
    inverse_slice_order: Option<i32>,
    volume_transform: Option<EclipseTransform>,
    slices: Vec<ExportedCtSlice>,
}

#[derive(Clone, Debug)]
struct ExportedCtSlice {
    sop_instance_uid: String,
    /// Transform translation of the first voxel center.
    position: [f64; 3],
    row_axis: [f64; 3],
    column_axis: [f64; 3],
    normal: [f64; 3],
    thickness: f64,
    /// Distance along `normal` from the transform translation to the DICOM
    /// image plane (`ImagePositionPatient`). Eclipse 13.6 stacks store half a
    /// slice thickness here; Eclipse 16.1 stacks store a fixed 0.5 mm and the
    /// SQL `Slice.Position` is the DICOM plane itself.
    plane_offset: f64,
}

struct EclipseExportStage {
    path: PathBuf,
    published: bool,
}

pub fn export_eclipse_archive(
    input_path: &Path,
    output_root: &Path,
    options: &ExportOptions,
    progress: &dyn Fn(&str),
) -> Result<u8, String> {
    let source = load_source(input_path)?;
    export_eclipse_archive_impl(source, input_path, output_root, options, progress)
}

/// Like [`export_eclipse_archive`], but the FileData root is supplied by the
/// caller instead of being resolved from the snapshot's declared root.
pub fn export_eclipse_archive_with_root(
    input_path: &Path,
    file_data_root: &Path,
    output_root: &Path,
    options: &ExportOptions,
    progress: &dyn Fn(&str),
) -> Result<u8, String> {
    let source = load_source_with_root(input_path, file_data_root)?;
    export_eclipse_archive_impl(source, input_path, output_root, options, progress)
}

fn export_eclipse_archive_impl(
    source: EclipseSource,
    input_path: &Path,
    output_root: &Path,
    options: &ExportOptions,
    progress: &dyn Fn(&str),
) -> Result<u8, String> {
    if !source.file_data_root.is_dir() {
        return Err(format!(
            "Eclipse FileData root is missing or unreadable: {}",
            source.file_data_root.display()
        ));
    }
    ensure_output_outside_file_data(&source.file_data_root, output_root)?;
    fs::create_dir_all(output_root).map_err(|error| {
        format!(
            "Failed to create Eclipse output root {}: {}",
            output_root.display(),
            error
        )
    })?;
    ensure_output_outside_file_data(&source.file_data_root, output_root)?;
    let mut export_stage = EclipseExportStage::create(output_root)?;

    let records = &source.snapshot.records;
    let selected_patients = records
        .patient_records
        .iter()
        .filter(|patient| {
            options.patient_is_selected(&patient.patient_id, &patient.patient_ser.to_string())
        })
        .collect::<Vec<_>>();
    if selected_patients.is_empty() {
        return Err("No Eclipse patient matched the requested patient filter".to_string());
    }

    let requested_ct = options.modalities.is_empty()
        || options
            .modalities
            .iter()
            .any(|value| value.eq_ignore_ascii_case("CT"));
    let requested_rtstruct = options
        .modalities
        .iter()
        .any(|value| value.eq_ignore_ascii_case("RTSTRUCT"));
    let requested_rtplan = options
        .modalities
        .iter()
        .any(|value| value.eq_ignore_ascii_case("RTPLAN"));
    let requested_rtdose = options
        .modalities
        .iter()
        .any(|value| value.eq_ignore_ascii_case("RTDOSE"));
    let want_ct = requested_ct || requested_rtstruct || requested_rtplan || requested_rtdose;
    let want_rtstruct =
        options.modalities.is_empty() || requested_rtstruct || requested_rtplan || requested_rtdose;
    let want_rtplan = options.modalities.is_empty() || requested_rtplan || requested_rtdose;

    let studies = records
        .studies
        .iter()
        .map(|record| (record.study_ser, record))
        .collect::<HashMap<_, _>>();
    let series = records
        .series
        .iter()
        .map(|record| (record.series_ser, record))
        .collect::<HashMap<_, _>>();
    let slices = records
        .slices
        .iter()
        .map(|record| (record.slice_ser, record))
        .collect::<HashMap<_, _>>();
    let slice_ct = records
        .slice_ct
        .iter()
        .map(|record| (record.slice_ser, record))
        .collect::<HashMap<_, _>>();
    let course_patients = records
        .courses
        .iter()
        .map(|record| (record.course_ser, record.patient_ser))
        .collect::<HashMap<_, _>>();
    let plan_setups = records
        .plan_setups
        .iter()
        .map(|record| (record.plan_setup_ser, record))
        .collect::<HashMap<_, _>>();
    let mut image_slice_ids = HashMap::<i64, Vec<i64>>::new();
    for relation in &records.image_slices {
        image_slice_ids
            .entry(relation.image_ser)
            .or_default()
            .push(relation.slice_ser);
    }

    let mut summary = EclipseExportSummary {
        source: input_path.display().to_string(),
        snapshot_path: source.snapshot_path.display().to_string(),
        file_data_root: source.file_data_root.display().to_string(),
        selected_patient_count: selected_patients.len(),
        ..Default::default()
    };

    for patient in selected_patients {
        let patient_dir_name = patient_output_component(&patient.patient_id, patient.patient_ser);
        let patient_output = export_stage.path.join(&patient_dir_name);
        let final_patient_output = output_root.join(&patient_dir_name);
        fs::create_dir_all(&patient_output).map_err(|error| {
            format!(
                "Failed to create Eclipse patient output {}: {}",
                patient_output.display(),
                error
            )
        })?;
        let mut patient_summary = EclipsePatientExportSummary {
            patient_ser: patient.patient_ser,
            patient_id: patient.patient_id.clone(),
            output_directory: final_patient_output.display().to_string(),
            ..Default::default()
        };
        let mut exported_ct_images = HashMap::<i64, ExportedCtImage>::new();
        let mut exported_structure_sets = HashSet::<i64>::new();
        let mut exported_rt_plans = HashMap::<i64, ExportedEclipseRtPlan>::new();

        if want_ct {
            let patient_images = records
                .images
                .iter()
                .filter(|image| image.patient_ser == patient.patient_ser)
                .filter(|image| {
                    series
                        .get(&image.series_ser)
                        .and_then(|value| value.series_modality.as_deref())
                        .is_some_and(|value| value.eq_ignore_ascii_case("CT"))
                })
                .collect::<Vec<_>>();
            if patient_images.is_empty() {
                record_issue(
                    &mut patient_summary.blockers,
                    &mut patient_summary.object_issues,
                    "CT",
                    IssueCategory::SourceMissing,
                    "no CT image records were found in the SQL snapshot",
                );
            }
            let (selected_images, image_aliases, overlap_blockers) =
                select_non_overlapping_ct_images(patient_images, &image_slice_ids);
            patient_summary.blockers.extend(overlap_blockers);
            for image in selected_images.iter().copied() {
                match export_ct_image(
                    &source,
                    patient,
                    image,
                    &studies,
                    &series,
                    &slices,
                    &slice_ct,
                    &image_slice_ids,
                    &patient_output,
                ) {
                    Ok(exported) => {
                        let files = exported.slices.len();
                        patient_summary.ct_files += files;
                        summary.exported_ct_files += files;
                        exported_ct_images.insert(exported.image_ser, exported);
                    }
                    Err(error) => record_export_error(
                        &mut patient_summary.blockers,
                        &mut patient_summary.object_issues,
                        "CT",
                        &format!("ImageSer {} CT export blocked", image.image_ser),
                        error,
                    ),
                }
            }
            for (alias_image_ser, canonical_image_ser) in image_aliases {
                if let Some(mut exported) = exported_ct_images.get(&canonical_image_ser).cloned() {
                    exported.image_ser = alias_image_ser;
                    exported_ct_images.insert(alias_image_ser, exported);
                } else {
                    patient_summary.blockers.push(format!(
                        "ImageSer {} aliases ImageSer {}, but the canonical CT stack was not exported",
                        alias_image_ser, canonical_image_ser
                    ));
                }
            }
        }

        if want_rtstruct {
            let image_by_id = records
                .images
                .iter()
                .map(|record| (record.image_ser, record))
                .collect::<HashMap<_, _>>();
            let mut structures_by_set = HashMap::<i64, Vec<&EclipseStructureRecord>>::new();
            for structure in &records.structures {
                structures_by_set
                    .entry(structure.structure_set_ser)
                    .or_default()
                    .push(structure);
            }
            let mut patient_structure_count = 0;
            for structure_set in &records.structure_sets {
                let Some(referenced_image) = structure_set
                    .image_ser
                    .and_then(|image_ser| image_by_id.get(&image_ser).copied())
                    .filter(|image| image.patient_ser == patient.patient_ser)
                else {
                    let owned = structure_set
                        .series_ser
                        .and_then(|id| series.get(&id))
                        .and_then(|series| studies.get(&series.study_ser))
                        .is_some_and(|study| study.patient_ser == patient.patient_ser);
                    if owned {
                        patient_structure_count += 1;
                        record_issue(&mut patient_summary.blockers, &mut patient_summary.object_issues, "RTSTRUCT", IssueCategory::ConversionError,
                            "source structure set exists but its image association is missing or invalid");
                    }
                    continue;
                };
                patient_structure_count += 1;
                if exported_ct_images.is_empty() {
                    record_issue(
                        &mut patient_summary.blockers,
                        &mut patient_summary.object_issues,
                        "RTSTRUCT",
                        IssueCategory::DependencyMissing,
                        "RTSTRUCT dependency CT was not exported",
                    );
                    continue;
                }
                match export_rtstruct(
                    &source,
                    patient,
                    structure_set,
                    referenced_image,
                    structures_by_set
                        .get(&structure_set.structure_set_ser)
                        .map(Vec::as_slice)
                        .unwrap_or_default(),
                    &exported_ct_images,
                    &studies,
                    &series,
                    &patient_output,
                    progress,
                ) {
                    Ok(_path) => {
                        exported_structure_sets.insert(structure_set.structure_set_ser);
                        patient_summary.rtstruct_files += 1;
                        summary.exported_rtstruct_files += 1;
                        progress(&format!(
                            "Eclipse RTSTRUCT written for StructureSetSer {}",
                            structure_set.structure_set_ser
                        ));
                    }
                    Err(error) => record_export_error(
                        &mut patient_summary.blockers,
                        &mut patient_summary.object_issues,
                        "RTSTRUCT",
                        &format!(
                            "StructureSetSer {} RTSTRUCT export blocked",
                            structure_set.structure_set_ser
                        ),
                        error,
                    ),
                }
            }
            if patient_structure_count == 0 {
                record_issue(
                    &mut patient_summary.blockers,
                    &mut patient_summary.object_issues,
                    "RTSTRUCT",
                    IssueCategory::SourceMissing,
                    "no patient structure set records linked to an image",
                );
            }
        }
        if want_rtplan {
            let ct_references = exported_ct_images
                .iter()
                .map(|(image_ser, ct)| {
                    (
                        *image_ser,
                        EclipseCtPlanReference {
                            study_instance_uid: ct.study_instance_uid.clone(),
                            frame_of_reference_uid: ct.frame_of_reference_uid.clone(),
                            volume_center: ct.dicom_volume_center,
                        },
                    )
                })
                .collect::<HashMap<_, _>>();
            let mut patient_plan_count = 0usize;
            let patient_plans = records
                .rt_plans
                .iter()
                .filter(|rt_plan| {
                    plan_setups
                        .get(&rt_plan.plan_setup_ser)
                        .and_then(|plan_setup| course_patients.get(&plan_setup.course_ser))
                        .is_some_and(|patient_ser| *patient_ser == patient.patient_ser)
                })
                .collect::<Vec<_>>();
            // Unlicensed runs are bounded per plan for every TPS, not just Pinnacle.
            options.enforce_unlicensed_plan_limit(patient_plans.len())?;
            for rt_plan in patient_plans {
                patient_plan_count += 1;
                if exported_ct_images.is_empty() || exported_structure_sets.is_empty() {
                    record_issue(
                        &mut patient_summary.blockers,
                        &mut patient_summary.object_issues,
                        "RTPLAN",
                        IssueCategory::DependencyMissing,
                        "RTPLAN dependency CT or RTSTRUCT was not exported",
                    );
                    continue;
                }
                let Some(plan_setup) = plan_setups.get(&rt_plan.plan_setup_ser).copied() else {
                    patient_summary.blockers.push(format!(
                        "RTPLAN RTPlanSer {} export blocked: PlanSetupSer {} is missing",
                        rt_plan.rt_plan_ser, rt_plan.plan_setup_ser
                    ));
                    continue;
                };
                match export_eclipse_rtplan(
                    &source,
                    patient,
                    plan_setup,
                    rt_plan,
                    &ct_references,
                    &exported_structure_sets,
                    &patient_output,
                ) {
                    Ok(exported) => {
                        patient_summary.rtplan_files += 1;
                        summary.exported_rtplan_files += 1;
                        progress(&format!(
                            "Eclipse RTPLAN written for RTPlanSer {}",
                            exported.rt_plan_ser
                        ));
                        exported_rt_plans.insert(exported.rt_plan_ser, exported);
                    }
                    Err(error) => record_export_error(
                        &mut patient_summary.blockers,
                        &mut patient_summary.object_issues,
                        "RTPLAN",
                        &format!("RTPLAN RTPlanSer {} export blocked", rt_plan.rt_plan_ser),
                        error,
                    ),
                }
            }
            if patient_plan_count == 0 {
                record_issue(
                    &mut patient_summary.blockers,
                    &mut patient_summary.object_issues,
                    "RTPLAN",
                    IssueCategory::SourceMissing,
                    "RTPLAN export blocked: patient has no RTPlan rows",
                );
            }
        }
        if options.modalities.is_empty() || requested_rtdose {
            let patient_doses = records
                .dose_matrices
                .iter()
                .filter(|dose| dose.patient_ser == patient.patient_ser)
                .collect::<Vec<_>>();
            if patient_doses.is_empty() {
                record_issue(
                    &mut patient_summary.blockers,
                    &mut patient_summary.object_issues,
                    "RTDOSE",
                    IssueCategory::SourceMissing,
                    "RTDOSE export blocked: patient has no DoseMatrix rows",
                );
            }
            for dose in patient_doses {
                if exported_rt_plans.is_empty() {
                    record_issue(
                        &mut patient_summary.blockers,
                        &mut patient_summary.object_issues,
                        "RTDOSE",
                        IssueCategory::DependencyMissing,
                        "RTDOSE dependency RTPLAN was not exported",
                    );
                    continue;
                }
                match export_eclipse_rtdose(
                    &source,
                    patient,
                    dose,
                    &exported_rt_plans,
                    &patient_output,
                ) {
                    Ok(exported) => {
                        if !exported.output_file.is_file() {
                            return Err(format!(
                                "DoseMatrixSer {} RTDOSE writer returned without an output file",
                                exported.dose_matrix_ser
                            ));
                        }
                        patient_summary.rtdose_files += 1;
                        summary.exported_rtdose_files += 1;
                        progress(&format!(
                            "Eclipse RTDOSE written for DoseMatrixSer {}: units={}, scaling={}, maximum={}",
                            exported.dose_matrix_ser,
                            exported.dose_units,
                            exported.dose_grid_scaling,
                            exported.maximum_dose
                        ));
                    }
                    Err(error) => record_export_error(
                        &mut patient_summary.blockers,
                        &mut patient_summary.object_issues,
                        "RTDOSE",
                        &format!(
                            "RTDOSE DoseMatrixSer {} export blocked",
                            dose.dose_matrix_ser
                        ),
                        error,
                    ),
                }
            }
        }
        complete_issues(
            &patient_summary.blockers,
            &mut patient_summary.object_issues,
        );
        summary.patients.push(patient_summary);
    }

    summary.requested_modality_failures = requested_modality_failures(options, &summary.patients);
    ensure_no_eclipse_temporary_entries(&export_stage.path)?;
    let failed = summary
        .patients
        .iter()
        .any(|patient| has_conversion_error(&patient.object_issues));
    if failed {
        let diagnostics = redacted_failure_diagnostics(&summary);
        progress(&format!(
            "Eclipse export diagnostics: {}",
            serde_json::to_string(&diagnostics).map_err(|error| format!(
                "Failed to encode Eclipse failure diagnostics: {}",
                error
            ))?
        ));
    }

    let staged_summary_path = export_stage.path.join(SUMMARY_FILE_NAME);
    fs::write(
        &staged_summary_path,
        serde_json::to_vec_pretty(&summary)
            .map_err(|error| format!("Failed to encode Eclipse export summary: {}", error))?,
    )
    .map_err(|error| {
        format!(
            "Failed to write Eclipse export summary {}: {}",
            staged_summary_path.display(),
            error
        )
    })?;
    export_stage.publish(output_root)?;
    for patient in &summary.patients {
        emit_conversion_result(
            &patient.patient_id,
            input_path,
            Path::new(&patient.output_directory),
            patient.ct_files + patient.rtstruct_files + patient.rtplan_files + patient.rtdose_files,
            &patient.object_issues,
            progress,
        );
    }
    progress(&format!(
        "Eclipse export completed: CT files={}; RTSTRUCT files={}; RTPLAN files={}; RTDOSE files={}",
        summary.exported_ct_files,
        summary.exported_rtstruct_files,
        summary.exported_rtplan_files,
        summary.exported_rtdose_files
    ));

    Ok(u8::from(failed))
}

#[allow(clippy::too_many_arguments)]
fn export_ct_image(
    source: &EclipseSource,
    patient: &EclipsePatientRecord,
    image: &EclipseImageRecord,
    studies: &HashMap<i64, &EclipseStudyRecord>,
    series_by_id: &HashMap<i64, &EclipseSeriesRecord>,
    slices_by_id: &HashMap<i64, &EclipseSliceRecord>,
    slice_ct_by_id: &HashMap<i64, &EclipseSliceCtRecord>,
    image_slice_ids: &HashMap<i64, Vec<i64>>,
    patient_output: &Path,
) -> Result<ExportedCtImage, String> {
    let series = series_by_id
        .get(&image.series_ser)
        .copied()
        .ok_or_else(|| format!("SeriesSer {} is missing", image.series_ser))?;
    let study = studies
        .get(&series.study_ser)
        .copied()
        .ok_or_else(|| format!("StudySer {} is missing", series.study_ser))?;
    if study.patient_ser != patient.patient_ser {
        return Err(format!(
            "StudySer {} belongs to PatientSer {}, expected {}",
            study.study_ser, study.patient_ser, patient.patient_ser
        ));
    }
    let mut slices = image_slice_ids
        .get(&image.image_ser)
        .into_iter()
        .flatten()
        .map(|slice_ser| {
            slices_by_id
                .get(slice_ser)
                .copied()
                .ok_or_else(|| format!("SliceSer {} is missing", slice_ser))
        })
        .collect::<Result<Vec<_>, _>>()?;
    slices.sort_by_key(|slice| (slice.slice_number.unwrap_or(i32::MAX), slice.slice_ser));
    if slices.is_empty() {
        return Err("image has no ImageSlice rows".to_string());
    }
    // ImageSizeZ can be stale (a volumetric image may declare more slices than
    // the ImageSlice rows actually reference). Publish whatever slices exist
    // instead of blocking the CT stack on a mismatched count.

    let exported = build_exported_ct_image(
        image,
        study,
        series,
        &slices,
        &source.snapshot.source.eclipse_version,
    )?;
    let stage_dir = patient_output.join(format!(".eclipse_ct_stage_{}", image.image_ser));
    reset_directory(&stage_dir)?;
    let result = (|| {
        for slice in &slices {
            let slice_ct = slice_ct_by_id
                .get(&slice.slice_ser)
                .copied()
                .ok_or_else(|| format!("SliceCT row {} is missing", slice.slice_ser))?;
            write_eclipse_ct_slice(
                source, patient, image, study, series, slice, slice_ct, &stage_dir,
            )?;
        }
        commit_stage(&stage_dir, patient_output)
    })();
    if let Err(error) = result {
        if stage_dir.exists() {
            fs::remove_dir_all(&stage_dir).map_err(|cleanup_error| {
                format!(
                    "{}; failed to clean CT staging directory: {}",
                    error, cleanup_error
                )
            })?;
        }
        return Err(error);
    }
    Ok(exported)
}

fn build_exported_ct_image(
    image: &EclipseImageRecord,
    study: &EclipseStudyRecord,
    series: &EclipseSeriesRecord,
    slices: &[&EclipseSliceRecord],
    eclipse_version: &str,
) -> Result<ExportedCtImage, String> {
    let study_instance_uid = required_text(study.study_uid.as_deref(), "StudyUID")?.to_string();
    let series_instance_uid = required_text(series.series_uid.as_deref(), "SeriesUID")?.to_string();
    let frame_of_reference_uid = required_text(
        series.frame_of_reference_uid.as_deref(),
        "FrameOfReferenceUID",
    )?
    .to_string();
    let mut exported_slices = Vec::with_capacity(slices.len());
    let mut columns = None::<usize>;
    let mut rows = None::<usize>;
    let mut stack_resolution_x = None::<f64>;
    let mut stack_resolution_y = None::<f64>;
    for slice in slices {
        let size_x = positive_usize(required_i32(slice.size_x, "SizeX")?, "SizeX")?;
        let size_y = positive_usize(required_i32(slice.size_y, "SizeY")?, "SizeY")?;
        let resolution_x = required_f64(slice.resolution_x, "ResolutionX")?;
        let resolution_y = required_f64(slice.resolution_y, "ResolutionY")?;
        let transform = decode_transform(required_text(
            slice.transformation.as_deref(),
            "Transformation",
        )?)?;
        let (orientation, position) =
            dicom_image_geometry(&transform, size_x, size_y, resolution_x, resolution_y)?;
        let row_axis = [orientation[0], orientation[1], orientation[2]];
        let column_axis = [orientation[3], orientation[4], orientation[5]];
        let normal = normalize_vector(cross(row_axis, column_axis))?;
        if columns.replace(size_x).is_some_and(|value| value != size_x)
            || rows.replace(size_y).is_some_and(|value| value != size_y)
            || stack_resolution_x
                .replace(resolution_x)
                .is_some_and(|value| (value - resolution_x).abs() > 1e-6)
            || stack_resolution_y
                .replace(resolution_y)
                .is_some_and(|value| (value - resolution_y).abs() > 1e-6)
        {
            return Err("CT stack dimensions or in-plane resolution are not constant".to_string());
        }
        exported_slices.push(ExportedCtSlice {
            sop_instance_uid: required_text(slice.slice_uid.as_deref(), "SliceUID")?.to_string(),
            position,
            row_axis,
            column_axis,
            normal,
            thickness: resolved_slice_thickness(slice.thickness, image.image_res_z)?,
            plane_offset: resolve_plane_offset(
                slice.position,
                transform.translation[2],
                normal,
                resolved_slice_thickness(slice.thickness, image.image_res_z)?,
                eclipse_version,
            ),
        });
    }
    let columns = columns.unwrap_or_default();
    let rows = rows.unwrap_or_default();
    let resolution_x = stack_resolution_x.unwrap_or_default();
    let resolution_y = stack_resolution_y.unwrap_or_default();
    let first = exported_slices
        .first()
        .ok_or_else(|| "CT stack has no exported slices".to_string())?;
    let last = exported_slices
        .last()
        .ok_or_else(|| "CT stack has no exported slices".to_string())?;
    let first_center = ct_slice_center(columns, rows, resolution_x, resolution_y, first);
    let last_center = ct_slice_center(columns, rows, resolution_x, resolution_y, last);
    let volume_center = [
        (first_center[0] + last_center[0]) / 2.0,
        (first_center[1] + last_center[1]) / 2.0,
        (first_center[2] + last_center[2]) / 2.0,
    ];
    // Eclipse's official DICOM export anchors the volume on the pixel corner
    // and on the DICOM slice plane, i.e. half a pixel in-plane and
    // `plane_offset` out-of-plane away from the transform's first-voxel center.
    let dicom_volume_center = [
        volume_center[0]
            - first.row_axis[0] * resolution_x / 2.0
            - first.column_axis[0] * resolution_y / 2.0
            - first.normal[0] * first.plane_offset,
        volume_center[1]
            - first.row_axis[1] * resolution_x / 2.0
            - first.column_axis[1] * resolution_y / 2.0
            - first.normal[1] * first.plane_offset,
        volume_center[2]
            - first.row_axis[2] * resolution_x / 2.0
            - first.column_axis[2] * resolution_y / 2.0
            - first.normal[2] * first.plane_offset,
    ];
    Ok(ExportedCtImage {
        image_ser: image.image_ser,
        study_instance_uid,
        series_instance_uid,
        frame_of_reference_uid,
        columns,
        rows,
        resolution_x,
        resolution_y,
        volume_center,
        dicom_volume_center,
        inverse_slice_order: image.inverse_slice_order,
        volume_transform: image
            .volume_transformation
            .as_deref()
            .map(decode_transform)
            .transpose()?,
        slices: exported_slices,
    })
}

/// Resolves the out-of-plane distance from the transform's first-voxel center
/// to the DICOM image plane.
///
/// Eclipse 13.6 stacks store half a slice thickness. Eclipse 16.1 stacks store
/// a fixed 0.5 mm for every thickness while the SQL `Slice.Position` already is
/// the DICOM plane, so the SQL position is preferred when it agrees with either
/// convention. Stacks whose geometry is not axial keep the historical
/// half-thickness rule.
fn resolve_plane_offset(
    sql_position: Option<f64>,
    transform_translation_z: f64,
    normal: [f64; 3],
    thickness: f64,
    eclipse_version: &str,
) -> f64 {
    let half = thickness / 2.0;
    if !thickness.is_finite() || thickness <= 0.0 {
        return 0.0;
    }
    if eclipse_version.split('.').take(2).collect::<Vec<_>>() != ["16", "1"] {
        return half;
    }
    if normal[2].abs() < 0.999 {
        return half;
    }
    let Some(position) = sql_position.filter(|value| value.is_finite()) else {
        // Eclipse 16.1 omits `Slice.Position` for some auxiliary stacks (for
        // example kV CBCT) while its official export still uses the fixed
        // 0.5 mm plane offset.
        return 0.5;
    };
    let delta = (transform_translation_z - position).abs();
    if delta > 0.05 && delta <= thickness + 0.05 {
        return delta;
    }
    half
}

fn ct_slice_center(
    columns: usize,
    rows: usize,
    resolution_x: f64,
    resolution_y: f64,
    slice: &ExportedCtSlice,
) -> [f64; 3] {
    let column_offset = (columns.saturating_sub(1) as f64) * resolution_x / 2.0;
    let row_offset = (rows.saturating_sub(1) as f64) * resolution_y / 2.0;
    [
        slice.position[0] + slice.row_axis[0] * column_offset + slice.column_axis[0] * row_offset,
        slice.position[1] + slice.row_axis[1] * column_offset + slice.column_axis[1] * row_offset,
        slice.position[2] + slice.row_axis[2] * column_offset + slice.column_axis[2] * row_offset,
    ]
}

#[allow(clippy::too_many_arguments)]
fn export_rtstruct(
    source: &EclipseSource,
    patient: &EclipsePatientRecord,
    structure_set: &EclipseStructureSetRecord,
    referenced_image: &EclipseImageRecord,
    structures: &[&EclipseStructureRecord],
    exported_ct_images: &HashMap<i64, ExportedCtImage>,
    studies: &HashMap<i64, &EclipseStudyRecord>,
    series_by_id: &HashMap<i64, &EclipseSeriesRecord>,
    patient_output: &Path,
    progress: &dyn Fn(&str),
) -> Result<PathBuf, String> {
    if structures.is_empty() {
        return Err(format!(
            "{}structure set has no Structure rows",
            crate::conversion_outcome::SOURCE_MISSING
        ));
    }
    let image_ser = structure_set
        .image_ser
        .ok_or_else(|| "StructureSet ImageSer is missing".to_string())?;
    let ct = exported_ct_images.get(&image_ser).ok_or_else(|| {
        format!(
            "referenced ImageSer {} was not written as a complete CT stack",
            image_ser
        )
    })?;
    let struct_series_ser = structure_set
        .series_ser
        .ok_or_else(|| "StructureSet SeriesSer is missing".to_string())?;
    let struct_series = series_by_id
        .get(&struct_series_ser)
        .copied()
        .ok_or_else(|| format!("RTSTRUCT SeriesSer {} is missing", struct_series_ser))?;
    let struct_series_uid =
        required_text(struct_series.series_uid.as_deref(), "RTSTRUCT SeriesUID")?;
    validate_dicom_uid(struct_series_uid, "RTSTRUCT SeriesUID")?;
    let struct_uid = required_text(
        structure_set.structure_set_uid.as_deref(),
        "StructureSetUID",
    )?;
    validate_dicom_uid(struct_uid, "StructureSetUID")?;
    let study = studies
        .get(&struct_series.study_ser)
        .copied()
        .ok_or_else(|| format!("RTSTRUCT StudySer {} is missing", struct_series.study_ser))?;
    if study.patient_ser != patient.patient_ser {
        return Err(format!(
            "RTSTRUCT StudySer {} belongs to PatientSer {}, expected {}",
            study.study_ser, study.patient_ser, patient.patient_ser
        ));
    }
    let struct_study_uid = required_text(study.study_uid.as_deref(), "RTSTRUCT StudyUID")?;
    validate_dicom_uid(struct_study_uid, "RTSTRUCT StudyUID")?;

    let mut entries = Vec::with_capacity(structures.len());
    let mut source_details = RtStructSourceDetails {
        description: structure_set.comment.clone(),
        ..Default::default()
    };
    let mut roi_numbers = HashSet::<usize>::new();
    // Numbers explicitly present in the source are reserved up front so a
    // generated number can never collide with a later structure.
    let reserved_roi_numbers: HashSet<usize> = structures
        .iter()
        .filter_map(|structure| {
            structure
                .roi_number
                .and_then(|value| usize::try_from(value).ok())
                .filter(|value| *value > 0)
        })
        .collect();
    let mut next_generated_roi_number = 1usize;
    let mut observation_numbers = HashSet::<usize>::new();
    for structure in structures {
        let file_name = required_text(structure.file_name.as_deref(), "Structure FileName")?;
        let path = resolve_existing_file_data_path(&source.file_data_root, file_name)?;
        let payload = read_structure_file(&path, Some(structure.structure_ser))?;
        let curves = match payload {
            EclipseStructurePayload::Contours(mut contour_file) => {
                if source.snapshot.source.eclipse_version.starts_with("16.1")
                    && contour_file.file_format == "13.0.1"
                {
                    place_contour_curves_in_dicom_frame(
                        &mut contour_file.curves,
                        ct.dicom_volume_center,
                    )?;
                }
                contour_file.curves
            }
            EclipseStructurePayload::Segment(volume) => segment_volume_curves(
                &volume,
                ct,
                referenced_image,
                &source.snapshot.source.eclipse_version,
                progress,
            )?,
        };
        // Eclipse 16.1 can leave ROINumber empty for a few structures (for
        // example dose-derived ROIs created by an import); assign the next free
        // positive number deterministically so the ROI and its observation stay
        // consistent instead of blocking the whole structure set.
        let roi_number = match structure
            .roi_number
            .and_then(|value| usize::try_from(value).ok())
            .filter(|value| *value > 0)
        {
            Some(value) => value,
            None => {
                while reserved_roi_numbers.contains(&next_generated_roi_number)
                    || roi_numbers.contains(&next_generated_roi_number)
                {
                    next_generated_roi_number += 1;
                }
                let value = next_generated_roi_number;
                next_generated_roi_number += 1;
                value
            }
        };
        if !roi_numbers.insert(roi_number) {
            return Err(format!("duplicate ROINumber {}", roi_number));
        }
        let source_observation_number = structure
            .roi_observation_number
            .and_then(|value| usize::try_from(value).ok())
            .filter(|value| *value > 0)
            .filter(|value| !observation_numbers.contains(value));
        let observation_number = source_observation_number.unwrap_or_else(|| {
            (1..)
                .find(|value| !observation_numbers.contains(value))
                .expect("positive observation number")
        });
        observation_numbers.insert(observation_number);
        source_details.rois.insert(
            roi_number,
            RoiSourceDetails {
                description: structure.comment.clone(),
                generation_description: structure.gen_algo_comment.clone(),
                material_id: structure.roi_material_id.clone(),
                observation_label: structure.roi_observation_id.clone(),
                observation_description: structure.structure_name.clone(),
                physical_properties: source_physical_properties(source, structure, ct.image_ser)?,
                identification_code: source_identification_code(
                    &source.snapshot.records,
                    structure,
                    &source.snapshot.source.eclipse_version,
                )?,
            },
        );
        let contours = curves
            .iter()
            .map(|curve| build_contour_entry(curve, ct))
            .collect::<Result<Vec<_>, _>>()?;
        // Empty ROIs (no contour at the source crossing value) are published as
        // ROI/observation entries without contour items.
        entries.push(StructureEntry {
            roi_number,
            roi_name: structure
                .structure_id
                .as_deref()
                .filter(|value| !value.trim().is_empty())
                .or(structure.structure_name.as_deref())
                .unwrap_or("Structure")
                .to_string(),
            roi_display_color: decode_color(structure.dvh_line_color)
                .or_else(|| Some(fallback_roi_color(roi_number))),
            generation_algorithm: normalize_generation_algorithm(
                structure.generation_algorithm.as_deref(),
            ),
            referenced_frame_of_reference_uid: ct.frame_of_reference_uid.clone(),
            roi_volume: None,
            populate_observation_fields: true,
            observation_number,
            interpreted_type: interpreted_type(structure),
            roi_interpreter: structure.interpreter.clone().unwrap_or_default(),
            contours,
        });
    }

    let (study_date, study_time) = dicom_date_time(study.creation_date.as_deref());
    let (creation_date, creation_time) =
        dicom_date_time(structure_set.modified_date_time.as_deref());
    let output_file = patient_output.join(format!("RS.{}.dcm", structure_set.structure_set_ser));
    let request = WriteRtStructRequest {
        structure_set_date: Some(creation_date.clone()),
        structure_set_time: Some(creation_time.clone()),
        output_file: output_file.display().to_string(),
        struct_instance_uid: struct_uid.to_string(),
        struct_series_instance_uid: struct_series_uid.to_string(),
        instance_creation_date: creation_date.clone(),
        instance_creation_time: creation_time.clone(),
        study_date: if study_date.is_empty() {
            creation_date
        } else {
            study_date
        },
        study_time: if study_time.is_empty() {
            creation_time
        } else {
            study_time
        },
        patient_name: dicom_person_name(patient),
        patient_id: patient.patient_id.clone(),
        patient_birth_date: dicom_date(patient.date_of_birth.as_deref()),
        patient_sex: dicom_sex(patient.sex.as_deref()),
        referring_physician_name: study.referring_physician_name.clone().unwrap_or_default(),
        physicians_of_record: String::new(),
        study_description: study.study_name.clone().unwrap_or_default(),
        structure_set_label: structure_set
            .structure_set_id
            .clone()
            .unwrap_or_else(|| format!("SS{}", structure_set.structure_set_ser)),
        study_id: study.study_id.clone().unwrap_or_default(),
        manufacturer_model_name: "Eclipse".to_string(),
        software_versions: vec![source.snapshot.source.eclipse_version.clone()],
        study_instance_uid: struct_study_uid.to_string(),
        referenced_study_instance_uid: ct.study_instance_uid.clone(),
        frame_of_reference_uid: ct.frame_of_reference_uid.clone(),
        referenced_series_instance_uid: ct.series_instance_uid.clone(),
        structure_set_name: structure_set
            .structure_set_name
            .clone()
            .or_else(|| structure_set.structure_set_id.clone())
            .unwrap_or_default(),
        series_number: struct_series.series_number.unwrap_or(1).to_string(),
        contour_images: ct
            .slices
            .iter()
            .map(|slice| ContourImageRef {
                referenced_sop_class_uid: CT_IMAGE_SOP_CLASS_UID.to_string(),
                referenced_sop_instance_uid: slice.sop_instance_uid.clone(),
            })
            .collect(),
        structure_entries: entries,
    };
    let study_metadata = pms_dicom::dicom_io::SourceStudyMetadata {
        study_date: request.study_date.clone(),
        study_time: request.study_time.clone(),
        study_id: study.study_id.clone().unwrap_or_default(),
        accession_number: study.accession_number.clone().unwrap_or_default(),
        referring_physician_name: study.referring_physician_name.clone().unwrap_or_default(),
    };
    if let Err(error) = write_rtstruct_file_with_source_details(
        &request,
        Some(&study_metadata),
        None,
        &source_details,
    ) {
        let _ = fs::remove_file(&output_file);
        return Err(error);
    }
    Ok(output_file)
}

fn source_physical_properties(
    source: &EclipseSource,
    structure: &EclipseStructureRecord,
    image_ser: i64,
) -> Result<Vec<(String, f64)>, String> {
    let mut properties = structure.physical_properties()?;
    if properties
        .iter()
        .any(|(name, _)| name == "REL_ELEC_DENSITY")
    {
        return Ok(properties);
    }
    let Some(ct_value) = structure.material_ct_value else {
        return Ok(properties);
    };
    let records = &source.snapshot.records;
    let slice_ids = records
        .image_slices
        .iter()
        .filter(|link| link.image_ser == image_ser)
        .map(|link| link.slice_ser)
        .collect::<HashSet<_>>();
    if slice_ids.is_empty() {
        return Err("Material CT value has no referenced image slices".to_string());
    }
    let mut resources = HashSet::new();
    for slice_ser in slice_ids {
        let slice = records
            .slices
            .iter()
            .find(|slice| slice.slice_ser == slice_ser)
            .ok_or("Missing source slice for material CT value")?;
        resources.insert(
            slice
                .resource_ser
                .ok_or("Missing CT scanner binding for material CT value")?,
        );
    }
    if resources.len() != 1 {
        return Err("Ambiguous CT scanner binding for material CT value".to_string());
    }
    let resource = resources.into_iter().next().unwrap();
    let mut scanners = records
        .ct_scanners
        .iter()
        .filter(|scanner| scanner.resource_ser == resource);
    let scanner = scanners
        .next()
        .ok_or("CT calibration definition is missing; regenerate the Eclipse SQL snapshot")?;
    if scanners.next().is_some() {
        return Err("Duplicate source CT scanner calibration".to_string());
    }
    let file = scanner
        .calibration_file
        .as_deref()
        .filter(|value| !value.trim().is_empty())
        .ok_or("Source CT scanner calibration path is missing")?;
    let path = resolve_existing_file_data_path(&source.file_data_root, file)?;
    if fs::metadata(&path)
        .map_err(|error| error.to_string())?
        .len()
        > 1_048_576
    {
        return Err("CT calibration file exceeds safety limit".to_string());
    }
    let calibration = fs::read_to_string(&path)
        .map_err(|error| format!("Failed to read CT calibration: {}", error))?;
    let density = pms_eclipse::geometry::relative_electron_density(&calibration, ct_value)?;
    properties.push(("REL_ELEC_DENSITY".to_string(), density));
    Ok(properties)
}

fn source_identification_code(
    records: &pms_eclipse::EclipseSnapshotRecords,
    structure: &EclipseStructureRecord,
    eclipse_version: &str,
) -> Result<Option<RoiIdentificationCode>, String> {
    let legacy = [
        structure.volume_code_designator.as_deref(),
        structure.volume_code_version.as_deref(),
        structure.volume_code_value.as_deref(),
        structure.volume_code_meaning.as_deref(),
    ]
    .iter()
    .flatten()
    .any(|value| !value.trim().is_empty())
    .then(|| RoiIdentificationCode {
        scheme: structure.volume_code_designator.clone().unwrap_or_default(),
        version: structure.volume_code_version.clone(),
        value: structure.volume_code_value.clone().unwrap_or_default(),
        meaning: structure.volume_code_meaning.clone().unwrap_or_default(),
        enhanced_context: None,
    });
    let mut codes = records
        .structure_codes
        .iter()
        .filter(|code| code.structure_ser == structure.structure_ser);
    let Some(code) = codes.next() else {
        return Ok(legacy);
    };
    if codes.next().is_some() {
        return Err(
            "Multiple source structure codes require explicit sequence support".to_string(),
        );
    }
    if [
        &code.coding_scheme_designator,
        &code.code_value,
        &code.code_meaning,
    ]
    .iter()
    .any(|value| value.trim().is_empty())
    {
        return Err("Source structure code association is incomplete".to_string());
    }
    if legacy.as_ref().is_some_and(|legacy| {
        legacy.scheme != code.coding_scheme_designator
            || legacy.value != code.code_value
            || legacy.meaning != code.code_meaning
            || legacy.version != code.coding_scheme_version
    }) {
        return Err("Conflicting direct and associated source structure codes".to_string());
    }
    Ok(Some(RoiIdentificationCode {
        scheme: code.coding_scheme_designator.clone(),
        version: code.coding_scheme_version.clone(),
        value: code.code_value.clone(),
        meaning: code.code_meaning.clone(),
        enhanced_context: (code.purpose_code_value.as_deref() == Some("VMSExpertSys")
            && (eclipse_version == "16.1" || eclipse_version.starts_with("16.1.")))
        .then(|| pms_dicom::rtstruct::EnhancedCodeContext {
            mapping_resource: "99VMS".to_string(),
            context_group_version: "20161209".to_string(),
            context_identifier: "VMS011".to_string(),
            context_uid: "1.2.246.352.7.2.11".to_string(),
            mapping_resource_uid: "1.2.246.352.7.1.1".to_string(),
            mapping_resource_name: "Varian Medical Systems".to_string(),
        }),
    }))
}

fn segment_xy_refinement_eligible(
    volume: &EclipseSegmentVolume,
    ct: &ExportedCtImage,
    eclipse_version: &str,
) -> bool {
    let supported_version = eclipse_version == "16.1" || eclipse_version.starts_with("16.1.");
    if !supported_version
        || volume.crossing_value != 128
        || ct.inverse_slice_order != Some(0)
        || ct.volume_transform.is_none()
        || !ct
            .columns
            .checked_mul(ct.rows)
            .is_some_and(|samples| samples <= 4_194_304)
        || volume.dimensions[0].checked_mul(2) != Some(ct.columns)
        || volume.dimensions[1].checked_mul(2) != Some(ct.rows)
        || volume.dimensions[2] != ct.slices.len()
        || !volume
            .resolution_mm
            .iter()
            .all(|value| value.is_finite() && *value > 0.0)
        || !ct.resolution_x.is_finite()
        || !ct.resolution_y.is_finite()
        || (volume.resolution_mm[0] - 2.0 * ct.resolution_x).abs() > 1e-6
        || (volume.resolution_mm[1] - 2.0 * ct.resolution_y).abs() > 1e-6
    {
        return false;
    }
    let mut positions = ct
        .slices
        .iter()
        .map(|slice| dot(slice.position, slice.normal))
        .collect::<Vec<_>>();
    positions.sort_by(f64::total_cmp);
    positions.len() > 1
        && positions
            .windows(2)
            .all(|pair| (pair[1] - pair[0] - volume.resolution_mm[2]).abs() <= 1e-6)
}

fn segment_volume_curves(
    volume: &EclipseSegmentVolume,
    ct: &ExportedCtImage,
    referenced_image: &EclipseImageRecord,
    eclipse_version: &str,
    progress: &dyn Fn(&str),
) -> Result<Vec<EclipseCurve>, String> {
    // SEGMENT may be stored on a denser z grid than the referenced CT (the
    // volumetric image can declare more slices than ImageSlice rows). Extract
    // per-slice contours and reject only indices that fall outside the CT stack
    // below, instead of blocking on a mismatched SizeZ up front.
    let segment_extent_x = volume.dimensions[0] as f64 * volume.resolution_mm[0];
    let segment_extent_y = volume.dimensions[1] as f64 * volume.resolution_mm[1];
    validate_segment_extent(
        "X",
        segment_extent_x,
        ct.columns as f64 * ct.resolution_x,
        referenced_image.image_size_x,
        referenced_image.image_res_x,
    )?;
    validate_segment_extent(
        "Y",
        segment_extent_y,
        ct.rows as f64 * ct.resolution_y,
        referenced_image.image_size_y,
        referenced_image.image_res_y,
    )?;

    let first = ct
        .slices
        .first()
        .ok_or_else(|| "referenced CT stack has no slices".to_string())?;
    validate_segment_alignment(ct, first, volume.resolution_mm[2])?;
    let mut sorted_slices = ct.slices.iter().collect::<Vec<_>>();
    for slice in &sorted_slices {
        if dot(slice.normal, first.normal) < 1.0 - 1e-6
            || dot(slice.row_axis, first.row_axis) < 1.0 - 1e-6
            || dot(slice.column_axis, first.column_axis) < 1.0 - 1e-6
        {
            return Err("referenced CT stack orientation is not constant".to_string());
        }
    }
    sorted_slices.sort_by(|left, right| {
        dot(left.position, first.normal).total_cmp(&dot(right.position, first.normal))
    });
    // Do not require every adjacent CT slice to share the SEGMENT ResZ: Eclipse
    // stacks can carry a scout/localizer slice with a much larger gap, which the
    // official export also preserves. Per-slice z-index lookup below still maps
    // each contour to the nearest CT slice.
    let refinement_allowed = segment_xy_refinement_eligible(volume, ct, eclipse_version);
    let slice_contours =
        extract_segment_slice_contours_with_ct_refinement(volume, refinement_allowed)?;
    let refined_layers = slice_contours
        .iter()
        .filter(|slice| slice.xy_refined)
        .count();
    progress(&format!("Eclipse SEGMENT XY refinement: eligible={}; refined_layers={}; unchanged_nonempty_layers={}; source_grid={}x{}; CT_grid={}x{}; threshold={} unchanged",
        refinement_allowed, refined_layers, slice_contours.len() - refined_layers, volume.dimensions[0], volume.dimensions[1], ct.columns, ct.rows, volume.crossing_value));
    let closed_planar_xor = slice_contours
        .iter()
        .any(|slice_contour| slice_contour.contains_holes);
    let mut curves = Vec::new();
    for slice_contour in slice_contours {
        // A SEGMENT can span more z layers than the referenced CT stack (the
        // volumetric image declares a larger SizeZ). Skip layers outside the CT
        // instead of blocking the whole structure set.
        let Some(slice) = sorted_slices.get(slice_contour.z_index) else {
            continue;
        };
        let plane_origin = segment_plane_origin(slice, ct, segment_extent_x, segment_extent_y);
        for ring in slice_contour.rings {
            let mut points = Vec::with_capacity(ring.len());
            for [x, y] in ring {
                if x < -1e-6
                    || y < -1e-6
                    || x > volume.dimensions[0] as f64 + 1e-6
                    || y > volume.dimensions[1] as f64 + 1e-6
                {
                    return Err(format!(
                        "marching-squares coordinate [{:.6}, {:.6}] is outside SEGMENT grid",
                        x, y
                    ));
                }
                let x_mm = x * volume.resolution_mm[0];
                let y_mm = y * volume.resolution_mm[1];
                points.push([
                    plane_origin[0] + slice.row_axis[0] * x_mm + slice.column_axis[0] * y_mm,
                    plane_origin[1] + slice.row_axis[1] * x_mm + slice.column_axis[1] * y_mm,
                    plane_origin[2] + slice.row_axis[2] * x_mm + slice.column_axis[2] * y_mm,
                ]);
            }
            let curve = EclipseCurve {
                editing_transform: None,
                closed: true,
                closed_planar_xor,
                points,
            };
            let matched = match_curve_to_slice(&curve, &ct.slices)?;
            if matched.sop_instance_uid != slice.sop_instance_uid {
                return Err(format!(
                    "SEGMENT Z index {} maps to a different nearest CT slice",
                    slice_contour.z_index
                ));
            }
            curves.push(curve);
        }
    }
    // An ROI that has no voxel at the crossing value is an empty ROI, not a
    // broken structure set: keep the ROI (and its observation) and emit no
    // contours for it instead of blocking every other ROI in the set.
    Ok(curves)
}

fn validate_segment_extent(
    axis: &str,
    segment_mm: f64,
    ct_mm: f64,
    referenced_image_size: Option<i32>,
    referenced_image_resolution: Option<f64>,
) -> Result<(), String> {
    if segment_mm.is_finite() && ct_mm.is_finite() && (segment_mm - ct_mm).abs() <= 0.05 {
        return Ok(());
    }
    let referenced_image_mm = positive_usize(
        required_i32(referenced_image_size, &format!("ImageSize{}", axis))?,
        &format!("ImageSize{}", axis),
    )? as f64
        * required_positive_f64(referenced_image_resolution, &format!("ImageRes{}", axis))?;
    if !segment_mm.is_finite()
        || !referenced_image_mm.is_finite()
        || (segment_mm - referenced_image_mm).abs() > 0.05
    {
        return Err(format!(
            "SEGMENT {} extent {:.6} mm matches neither CT pixel extent {:.6} mm nor referenced Eclipse 13.6 Image extent {:.6} mm",
            axis, segment_mm, ct_mm, referenced_image_mm
        ));
    }
    Ok(())
}

fn ct_plane_position(slice: &ExportedCtSlice) -> [f64; 3] {
    [
        slice.position[0] - slice.normal[0] * slice.plane_offset,
        slice.position[1] - slice.normal[1] * slice.plane_offset,
        slice.position[2] - slice.normal[2] * slice.plane_offset,
    ]
}

fn segment_plane_origin(
    slice: &ExportedCtSlice,
    ct: &ExportedCtImage,
    segment_extent_x: f64,
    segment_extent_y: f64,
) -> [f64; 3] {
    let x_offset = (ct.columns.saturating_sub(1) as f64) * ct.resolution_x / 2.0
        - segment_extent_x / 2.0
        - ct.resolution_x / 2.0;
    let y_offset = (ct.rows.saturating_sub(1) as f64) * ct.resolution_y / 2.0
        - segment_extent_y / 2.0
        - ct.resolution_y / 2.0;
    let plane = ct_plane_position(slice);
    [
        plane[0] + slice.row_axis[0] * x_offset + slice.column_axis[0] * y_offset,
        plane[1] + slice.row_axis[1] * x_offset + slice.column_axis[1] * y_offset,
        plane[2] + slice.row_axis[2] * x_offset + slice.column_axis[2] * y_offset,
    ]
}

fn validate_segment_alignment(
    ct: &ExportedCtImage,
    first: &ExportedCtSlice,
    slice_spacing: f64,
) -> Result<(), String> {
    if !slice_spacing.is_finite() || slice_spacing <= 0.0 {
        return Err(format!(
            "SEGMENT slice spacing must be finite and positive, got {}",
            slice_spacing
        ));
    }
    if ct.inverse_slice_order != Some(0) {
        return Err(format!(
            "SEGMENT mapping requires source InverseSliceOrder=0, got {:?}",
            ct.inverse_slice_order
        ));
    }
    let transform = ct
        .volume_transform
        .as_ref()
        .ok_or_else(|| "SEGMENT mapping requires source VolumeTransformation".to_string())?;
    for (label, source_axis, ct_axis) in [
        ("X", transform.axis_x, first.row_axis),
        ("Y", transform.axis_y, first.column_axis),
        ("Z", transform.axis_z, first.normal),
    ] {
        if dot(source_axis, ct_axis) < 1.0 - 1e-6 {
            return Err(format!(
                "SEGMENT volume {} axis does not align with the referenced CT stack",
                label
            ));
        }
    }
    let delta = [
        transform.translation[0] - ct.volume_center[0],
        transform.translation[1] - ct.volume_center[1],
        transform.translation[2] - ct.volume_center[2],
    ];
    if dot(delta, first.row_axis).abs() > 0.05
        || dot(delta, first.column_axis).abs() > 0.05
        || dot(delta, first.normal).abs() > slice_spacing / 2.0 + 0.05
    {
        return Err(
            "SEGMENT VolumeTransformation center does not align with the referenced CT stack"
                .to_string(),
        );
    }
    Ok(())
}

fn place_contour_curves_in_dicom_frame(
    curves: &mut [EclipseCurve],
    volume_center: [f64; 3],
) -> Result<(), String> {
    for curve in curves {
        let Some(transform) = curve.editing_transform else {
            continue;
        };
        if transform
            .iter()
            .flatten()
            .chain(volume_center.iter())
            .any(|value| !value.is_finite())
        {
            return Err("Non-finite Eclipse contour frame".to_string());
        }
        for point in &mut curve.points {
            let source = *point;
            for axis in 0..3 {
                point[axis] = volume_center[axis]
                    + transform[3][axis]
                    + transform[0][axis] * source[0]
                    + transform[1][axis] * source[1]
                    + transform[2][axis] * source[2];
            }
        }
    }
    Ok(())
}

fn build_contour_entry(curve: &EclipseCurve, ct: &ExportedCtImage) -> Result<ContourEntry, String> {
    if curve.points.is_empty() {
        return Err("contour curve has no points".to_string());
    }
    if curve
        .points
        .iter()
        .flatten()
        .any(|value| !value.is_finite())
    {
        return Err("contour contains a non-finite coordinate".to_string());
    }
    if curve.points.len() == 1 {
        return Ok(ContourEntry {
            geometric_type: "POINT".to_string(),
            number_of_points: 1,
            contour_data: curve.points[0]
                .iter()
                .map(|value| dicom_decimal(*value))
                .collect(),
            referenced_sop_class_uid: CT_IMAGE_SOP_CLASS_UID.to_string(),
            referenced_sop_instance_uid: match_curve_to_slice(curve, &ct.slices)
                .ok()
                .map(|slice| slice.sop_instance_uid.clone()),
        });
    }
    let matched_slice = match_curve_to_slice(curve, &ct.slices)?;
    let geometric_type = contour_geometric_type(curve, matched_slice)?;
    let contour_data = curve
        .points
        .iter()
        .flat_map(|point| point.iter())
        .map(|value| dicom_decimal(*value))
        .collect();
    Ok(ContourEntry {
        geometric_type: geometric_type.to_string(),
        number_of_points: curve.points.len(),
        contour_data,
        referenced_sop_class_uid: CT_IMAGE_SOP_CLASS_UID.to_string(),
        referenced_sop_instance_uid: Some(matched_slice.sop_instance_uid.clone()),
    })
}

fn contour_geometric_type(
    curve: &EclipseCurve,
    matched_slice: &ExportedCtSlice,
) -> Result<&'static str, String> {
    if curve.points.len() == 1 {
        return Ok("POINT");
    }
    if curve.closed_planar_xor {
        return Ok("CLOSEDPLANAR_XOR");
    }
    if curve.closed {
        return Ok("CLOSED_PLANAR");
    }
    if curve_is_planar(
        curve,
        matched_slice.normal,
        ct_plane_position(matched_slice),
    ) {
        return Ok("OPEN_PLANAR");
    }
    Err("open nonplanar Eclipse contour cannot be bound to one CT image reference".to_string())
}

fn match_curve_to_slice<'a>(
    curve: &EclipseCurve,
    slices: &'a [ExportedCtSlice],
) -> Result<&'a ExportedCtSlice, String> {
    let centroid = curve.points.iter().fold([0.0; 3], |mut total, point| {
        for axis in 0..3 {
            total[axis] += point[axis];
        }
        total
    });
    let centroid = [
        centroid[0] / curve.points.len() as f64,
        centroid[1] / curve.points.len() as f64,
        centroid[2] / curve.points.len() as f64,
    ];
    let (slice, distance) = slices
        .iter()
        .map(|slice| {
            let plane = ct_plane_position(slice);
            let distance = dot(
                slice.normal,
                [
                    centroid[0] - plane[0],
                    centroid[1] - plane[1],
                    centroid[2] - plane[2],
                ],
            )
            .abs();
            (slice, distance)
        })
        .min_by(|left, right| left.1.total_cmp(&right.1))
        .ok_or_else(|| "referenced CT stack has no slices".to_string())?;
    let tolerance = slice.thickness / 2.0 + 0.1;
    if distance > tolerance {
        let plane = dot(slice.normal, centroid);
        let nearest = dot(slice.normal, ct_plane_position(slice));
        let (min_slice, max_slice) = slices
            .iter()
            .map(|slice| dot(slice.normal, ct_plane_position(slice)))
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(min, max), value| {
                (min.min(value), max.max(value))
            });
        return Err(format!(
            "contour plane is {:.6} mm from nearest CT slice (tolerance {:.6} mm; contour at {:.6}, slices {:.6}..{:.6}, nearest {:.6})",
            distance, tolerance, plane, min_slice, max_slice, nearest
        ));
    }
    if curve.points.len() > 1 && !curve_is_planar(curve, slice.normal, ct_plane_position(slice)) {
        if curve.closed {
            return Err("closed contour is not planar on its matched CT slice".to_string());
        }
    }
    Ok(slice)
}

fn curve_is_planar(curve: &EclipseCurve, normal: [f64; 3], position: [f64; 3]) -> bool {
    curve.points.iter().all(|point| {
        dot(
            normal,
            [
                point[0] - position[0],
                point[1] - position[1],
                point[2] - position[2],
            ],
        )
        .abs()
            <= 0.1
    })
}

fn decode_color(value: Option<i32>) -> Option<Vec<i32>> {
    let value = value? as u32;
    let color = vec![
        ((value >> 16) & 0xff) as i32,
        ((value >> 8) & 0xff) as i32,
        (value & 0xff) as i32,
    ];
    if color.iter().all(|channel| *channel == 0) {
        None
    } else {
        Some(color)
    }
}

fn fallback_roi_color(roi_number: usize) -> Vec<i32> {
    const COLORS: [[i32; 3]; 10] = [
        [255, 64, 64],
        [64, 192, 255],
        [255, 192, 64],
        [96, 224, 128],
        [224, 128, 255],
        [255, 128, 192],
        [128, 224, 224],
        [224, 224, 96],
        [160, 128, 255],
        [255, 160, 96],
    ];
    COLORS[roi_number % COLORS.len()].to_vec()
}

fn normalize_generation_algorithm(raw: Option<&str>) -> String {
    match raw.unwrap_or_default().trim().to_ascii_uppercase().as_str() {
        "AUTOMATIC" => "AUTOMATIC".to_string(),
        "SEMIAUTOMATIC" | "SEMI-AUTOMATIC" => "SEMIAUTOMATIC".to_string(),
        _ => "MANUAL".to_string(),
    }
}

fn interpreted_type(structure: &EclipseStructureRecord) -> String {
    let source = structure
        .dicom_type
        .as_deref()
        .unwrap_or_default()
        .trim()
        .to_ascii_uppercase();
    if source.contains("ISO") {
        "ISOCENTER".to_string()
    } else if source == "PATIENTVOLUME" {
        "ORGAN".to_string()
    } else if [
        "EXTERNAL",
        "PTV",
        "CTV",
        "GTV",
        "TREATED_VOLUME",
        "IRRAD_VOLUME",
        "BOLUS",
        "AVOIDANCE",
        "ORGAN",
        "MARKER",
        "REGISTRATION",
        "CONTRAST_AGENT",
        "CAVITY",
        "BRACHY_CHANNEL",
    ]
    .contains(&source.as_str())
    {
        source
    } else {
        String::new()
    }
}

fn normalize_vector(vector: [f64; 3]) -> Result<[f64; 3], String> {
    let length = dot(vector, vector).sqrt();
    if !length.is_finite() || length <= 1e-12 {
        return Err("CT slice normal has zero length".to_string());
    }
    Ok([vector[0] / length, vector[1] / length, vector[2] / length])
}

fn cross(left: [f64; 3], right: [f64; 3]) -> [f64; 3] {
    [
        left[1] * right[2] - left[2] * right[1],
        left[2] * right[0] - left[0] * right[2],
        left[0] * right[1] - left[1] * right[0],
    ]
}

fn dot(left: [f64; 3], right: [f64; 3]) -> f64 {
    left[0] * right[0] + left[1] * right[1] + left[2] * right[2]
}

fn dicom_decimal(value: f64) -> String {
    let text = format!("{:.10}", value);
    let trimmed = text.trim_end_matches('0').trim_end_matches('.');
    if trimmed == "-0" {
        "0".to_string()
    } else {
        trimmed.to_string()
    }
}

#[allow(clippy::too_many_arguments)]
fn write_eclipse_ct_slice(
    source: &EclipseSource,
    patient: &EclipsePatientRecord,
    image: &EclipseImageRecord,
    study: &EclipseStudyRecord,
    series: &EclipseSeriesRecord,
    slice: &EclipseSliceRecord,
    slice_ct: &EclipseSliceCtRecord,
    stage_dir: &Path,
) -> Result<PathBuf, String> {
    if slice.series_ser != series.series_ser {
        return Err(format!(
            "SliceSer {} references SeriesSer {}, expected {}",
            slice.slice_ser, slice.series_ser, series.series_ser
        ));
    }
    let slice_format = required_text(slice.slice_format.as_deref(), "SliceFormat")?;
    if ![HNBL_FORMAT_1_0, HNBL_FORMAT_1_1].contains(&slice_format) {
        return Err(format!("unsupported SliceFormat {:?}", slice_format));
    }
    if slice.header_size != Some(512) {
        return Err(format!(
            "HeaderSize {:?} is not the required 512 bytes",
            slice.header_size
        ));
    }
    let file_name = required_text(slice.file_name.as_deref(), "FileName")?;
    let source_path = resolve_existing_file_data_path(&source.file_data_root, file_name)?;
    let size_x = positive_usize(required_i32(slice.size_x, "SizeX")?, "SizeX")?;
    let size_y = positive_usize(required_i32(slice.size_y, "SizeY")?, "SizeY")?;
    let decoded =
        decode_file_with_dimensions(&source_path, Some(slice.slice_ser), Some((size_x, size_y)))?;
    if decoded.file_format != slice_format {
        return Err(format!(
            "file format {:?} does not match SQL SliceFormat {:?}",
            decoded.file_format, slice_format
        ));
    }
    if decoded.error_bound != 0 {
        return Err(format!(
            "HNBL error bound {} is not lossless",
            decoded.error_bound
        ));
    }
    let bits_allocated = required_i32(slice.bits_allocated, "BitsAllocated")?;
    let bits_stored = required_i32(slice.bits_stored, "BitsStored")?;
    let high_bit = required_i32(slice.high_bit, "HighBit")?;
    let pixel_representation = required_i32(slice.pixel_representation, "PixelRepresentation")?;
    // Eclipse stores HNBL pixels as unsigned bit patterns even when SQL marks
    // PixelRepresentation=1; its DICOM export writes PixelRepresentation=0 with
    // RescaleIntercept=-1000. Accept both source marks and emit unsigned below.
    if bits_allocated != 16
        || !(1..=16).contains(&bits_stored)
        || high_bit != bits_stored - 1
        || !matches!(pixel_representation, 0 | 1)
    {
        return Err(format!(
            "unsupported CT pixel format allocated={} stored={} high_bit={} representation={}",
            bits_allocated, bits_stored, high_bit, pixel_representation
        ));
    }

    let transform = decode_transform(required_text(
        slice.transformation.as_deref(),
        "Transformation",
    )?)?;
    let resolution_x = required_f64(slice.resolution_x, "ResolutionX")?;
    let resolution_y = required_f64(slice.resolution_y, "ResolutionY")?;
    let (orientation, position) =
        dicom_image_geometry(&transform, size_x, size_y, resolution_x, resolution_y)?;
    // Eclipse anchors ImagePositionPatient at the first voxel's upper-left
    // corner, while the decoded transform translation refers to the first voxel
    // center. Shift back by half a pixel in-plane and half the slice thickness
    // out-of-plane to match the official DICOM export. The volumetric CT image's
    // ImageResZ is the slice spacing, so when Slice.Thickness is absent the true
    // slice thickness is read from the per-slice ImageCT record.
    let slice_thickness = resolved_slice_thickness(slice.thickness, image.image_res_z)?;
    let corner_thickness = match slice.thickness {
        Some(value) => value,
        None => source
            .snapshot
            .records
            .images
            .iter()
            .filter(|record| {
                record
                    .image_type
                    .as_deref()
                    .is_some_and(|value| value.eq_ignore_ascii_case("ImageCT"))
            })
            .filter(|record| {
                source.snapshot.records.image_slices.iter().any(|link| {
                    link.image_ser == record.image_ser && link.slice_ser == slice.slice_ser
                })
            })
            .find_map(|record| record.image_res_z)
            .unwrap_or(slice_thickness),
    };
    let mut position = position;
    let plane_offset = resolve_plane_offset(
        slice.position,
        transform.translation[2],
        transform.axis_z,
        corner_thickness,
        &source.snapshot.source.eclipse_version,
    );
    for axis in 0..3 {
        position[axis] -= transform.axis_x[axis] * (resolution_x / 2.0)
            + transform.axis_y[axis] * (resolution_y / 2.0)
            + transform.axis_z[axis] * plane_offset;
    }
    let mut pixel_data = Vec::with_capacity(decoded.pixels.len() * 2);
    for pixel in decoded.pixels {
        pixel_data.extend_from_slice(&pixel.to_le_bytes());
    }
    let rescale_slope = slice_ct.rescale_slope.or(slice.pixel_slope).unwrap_or(1.0);
    let rescale_intercept = slice_ct
        .rescale_intercept
        .or_else(|| slice.pixel_offset.map(f64::from))
        .unwrap_or(0.0);
    if !rescale_slope.is_finite() || rescale_slope == 0.0 || !rescale_intercept.is_finite() {
        return Err("CT rescale slope/intercept is invalid".to_string());
    }
    let (study_date, study_time) = dicom_date_time(study.creation_date.as_deref());
    let (acquisition_date, acquisition_time) =
        dicom_date_time(slice.acquisition_date_time.as_deref());
    let rows = u16::try_from(size_y).map_err(|_| "SizeY exceeds DICOM US".to_string())?;
    let columns = u16::try_from(size_x).map_err(|_| "SizeX exceeds DICOM US".to_string())?;
    let slice_uid = required_text(slice.slice_uid.as_deref(), "SliceUID")?;
    let study_uid = required_text(study.study_uid.as_deref(), "StudyUID")?;
    let series_uid = required_text(series.series_uid.as_deref(), "SeriesUID")?;
    let frame_uid = required_text(
        series.frame_of_reference_uid.as_deref(),
        "FrameOfReferenceUID",
    )?;
    validate_dicom_uid(slice_uid, "SliceUID")?;
    validate_dicom_uid(study_uid, "StudyUID")?;
    validate_dicom_uid(series_uid, "SeriesUID")?;
    validate_dicom_uid(frame_uid, "FrameOfReferenceUID")?;
    let output_file = stage_dir.join(format!("CT.{}.dcm", slice.slice_ser));
    write_ct_slice_with_acquisition(
        &CtSliceWriteRequest {
            series_date: None,
            derivation_description: "Lossless decoding from Eclipse HNBL source pixels".to_string(),
            output_file,
            sop_instance_uid: slice_uid.to_string(),
            study_instance_uid: study_uid.to_string(),
            series_instance_uid: series_uid.to_string(),
            frame_of_reference_uid: frame_uid.to_string(),
            patient_name: dicom_person_name(patient),
            patient_id: patient.patient_id.clone(),
            patient_birth_date: dicom_date(patient.date_of_birth.as_deref()),
            patient_sex: dicom_sex(patient.sex.as_deref()),
            patient_position: normalized_patient_position(
                image
                    .patient_orientation
                    .as_deref()
                    .or(series.patient_orientation.as_deref()),
            ),
            position_reference_indicator: series
                .position_reference_indicator
                .clone()
                .unwrap_or_default(),
            acquisition_number: slice_ct.acquisition_number,
            kvp: slice_ct.kvp,
            study_date,
            study_time,
            acquisition_date,
            acquisition_time,
            study_id: study.study_id.clone().unwrap_or_default(),
            accession_number: study.accession_number.clone().unwrap_or_default(),
            referring_physician_name: study.referring_physician_name.clone().unwrap_or_default(),
            study_description: study.study_name.clone().unwrap_or_default(),
            series_description: series.series_name.clone().unwrap_or_default(),
            series_number: series.series_number.unwrap_or(1),
            instance_number: slice.slice_number.unwrap_or(1),
            image_position_patient: position,
            image_orientation_patient: orientation,
            pixel_spacing: [resolution_y, resolution_x],
            slice_thickness,
            slice_location: slice.position,
            rows,
            columns,
            bits_allocated: bits_allocated as u16,
            bits_stored: bits_stored as u16,
            high_bit: high_bit as u16,
            pixel_representation: 0,
            rescale_intercept,
            rescale_slope,
            window_center: slice
                .acq_level
                .map(|value| f64::from(value) * rescale_slope + rescale_intercept),
            window_width: slice
                .acq_window
                .map(|value| f64::from(value) * rescale_slope.abs()),
            pixel_data,
        },
        &CtAcquisitionMetadata {
            body_part_examined: series.body_part_examined.clone(),
            scan_options: slice_ct.scan_options.clone(),
            data_collection_diameter: slice_ct.data_collection_diameter,
            reconstruction_diameter: slice_ct.reconstruction_diameter,
            source_detector_distance: slice_ct.source_detector_dist,
            source_patient_distance: slice_ct.source_patient_dist,
            gantry_tilt: slice_ct.gantry_tilt,
            rotation_direction: slice_ct.rotation_direction.clone(),
            exposure_time: slice_ct.exposure_time,
            x_ray_tube_current: slice_ct.x_ray_tube_current,
            exposure: slice_ct.exposure,
            filter_type: slice_ct.filter_type.clone(),
            generator_power: slice_ct.generator_power,
            focal_spot: slice_ct.focal_spot,
            convolution_kernel: slice_ct.convolution_kernel.clone(),
        },
    )
}

impl EclipseExportStage {
    fn create(output_root: &Path) -> Result<Self, String> {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|error| format!("System clock is before UNIX epoch: {}", error))?
            .as_nanos();
        let path = output_root.join(format!(
            ".eclipse_export_stage_{}_{}",
            std::process::id(),
            nonce
        ));
        fs::create_dir(&path).map_err(|error| {
            format!(
                "Failed to create Eclipse export staging directory {}: {}",
                path.display(),
                error
            )
        })?;
        Ok(Self {
            path,
            published: false,
        })
    }

    fn publish(&mut self, output_root: &Path) -> Result<(), String> {
        let mut entries = fs::read_dir(&self.path)
            .map_err(|error| format!("Failed to read {}: {}", self.path.display(), error))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| format!("Failed to inspect Eclipse export stage: {}", error))?;
        entries.sort_by_key(|entry| entry.file_name() == SUMMARY_FILE_NAME);
        let moves = entries
            .into_iter()
            .map(|entry| {
                let source = entry.path();
                let destination = output_root.join(entry.file_name());
                (source, destination)
            })
            .collect::<Vec<_>>();
        for (_, destination) in &moves {
            if destination.exists() {
                return Err(format!(
                    "Refusing to replace existing Eclipse output {}",
                    destination.display()
                ));
            }
        }

        let mut published = Vec::<(PathBuf, PathBuf)>::new();
        for (source, destination) in moves {
            if let Err(error) = fs::rename(&source, &destination) {
                let mut rollback_errors = Vec::new();
                for (moved_source, moved_destination) in published.iter().rev() {
                    if let Err(rollback_error) = fs::rename(moved_destination, moved_source) {
                        rollback_errors.push(format!(
                            "{} -> {}: {}",
                            moved_destination.display(),
                            moved_source.display(),
                            rollback_error
                        ));
                    }
                }
                let rollback_detail = if rollback_errors.is_empty() {
                    String::new()
                } else {
                    format!("; rollback failures: {}", rollback_errors.join("; "))
                };
                return Err(format!(
                    "Failed to publish Eclipse output {} to {}: {}{}",
                    source.display(),
                    destination.display(),
                    error,
                    rollback_detail
                ));
            }
            published.push((source, destination));
        }
        let _ = fs::remove_dir(&self.path);
        self.published = true;
        Ok(())
    }
}

impl Drop for EclipseExportStage {
    fn drop(&mut self) {
        if !self.published {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

fn ensure_output_outside_file_data(
    file_data_root: &Path,
    output_root: &Path,
) -> Result<(), String> {
    let source = fs::canonicalize(file_data_root).map_err(|error| {
        format!(
            "Failed to resolve Eclipse FileData root {}: {}",
            file_data_root.display(),
            error
        )
    })?;
    let mut existing_output_ancestor = output_root;
    while !existing_output_ancestor.exists() {
        existing_output_ancestor = existing_output_ancestor.parent().ok_or_else(|| {
            format!(
                "Eclipse output root {} has no existing ancestor",
                output_root.display()
            )
        })?;
    }
    let output = fs::canonicalize(existing_output_ancestor).map_err(|error| {
        format!(
            "Failed to resolve Eclipse output ancestor {}: {}",
            existing_output_ancestor.display(),
            error
        )
    })?;
    if output.starts_with(&source) {
        return Err(format!(
            "Eclipse output root {} must not be inside read-only FileData {}",
            output.display(),
            source.display()
        ));
    }
    Ok(())
}

fn reset_directory(path: &Path) -> Result<(), String> {
    if path.exists() {
        fs::remove_dir_all(path)
            .map_err(|error| format!("Failed to reset {}: {}", path.display(), error))?;
    }
    fs::create_dir_all(path)
        .map_err(|error| format!("Failed to create {}: {}", path.display(), error))
}

fn commit_stage(stage_dir: &Path, output_dir: &Path) -> Result<(), String> {
    let moves = fs::read_dir(stage_dir)
        .map_err(|error| format!("Failed to read {}: {}", stage_dir.display(), error))?
        .map(|entry| {
            let entry = entry.map_err(|error| format!("Failed to access staged CT: {}", error))?;
            Ok((entry.path(), output_dir.join(entry.file_name())))
        })
        .collect::<Result<Vec<_>, String>>()?;
    for (_, destination) in &moves {
        if destination.exists() {
            return Err(format!(
                "Refusing to replace existing CT output {}",
                destination.display()
            ));
        }
    }
    let mut published = Vec::<(PathBuf, PathBuf)>::new();
    for (source, destination) in moves {
        if let Err(error) = fs::rename(&source, &destination) {
            let rollback_errors = rollback_moves(&published);
            let rollback_detail = if rollback_errors.is_empty() {
                String::new()
            } else {
                format!("; rollback failures: {}", rollback_errors.join("; "))
            };
            return Err(format!(
                "Failed to publish staged CT {} to {}: {}{}",
                source.display(),
                destination.display(),
                error,
                rollback_detail
            ));
        }
        published.push((source, destination));
    }
    if let Err(error) = fs::remove_dir_all(stage_dir) {
        let rollback_errors = rollback_moves(&published);
        let rollback_detail = if rollback_errors.is_empty() {
            String::new()
        } else {
            format!("; rollback failures: {}", rollback_errors.join("; "))
        };
        return Err(format!(
            "Failed to remove CT staging directory: {}{}",
            error, rollback_detail
        ));
    }
    Ok(())
}

fn rollback_moves(published: &[(PathBuf, PathBuf)]) -> Vec<String> {
    let mut errors = Vec::new();
    for (source, destination) in published.iter().rev() {
        if let Err(error) = fs::rename(destination, source) {
            errors.push(format!("rollback failed: {}", error));
        }
    }
    errors
}

fn ensure_no_eclipse_temporary_entries(export_stage: &Path) -> Result<(), String> {
    for patient_entry in fs::read_dir(export_stage)
        .map_err(|error| format!("Failed to inspect Eclipse export stage: {}", error))?
    {
        let patient_entry = patient_entry
            .map_err(|error| format!("Failed to inspect Eclipse patient stage: {}", error))?;
        if !patient_entry
            .file_type()
            .map_err(|error| format!("Failed to inspect Eclipse stage entry: {}", error))?
            .is_dir()
        {
            continue;
        }
        for entry in fs::read_dir(patient_entry.path())
            .map_err(|error| format!("Failed to inspect Eclipse patient stage: {}", error))?
        {
            let entry = entry
                .map_err(|error| format!("Failed to inspect Eclipse temporary entry: {}", error))?;
            if entry.file_name().to_string_lossy().starts_with(".eclipse_") {
                return Err(format!(
                    "Eclipse temporary cleanup is incomplete for {}; refusing publication",
                    entry.file_name().to_string_lossy()
                ));
            }
        }
    }
    Ok(())
}

fn positive_usize(value: i32, label: &str) -> Result<usize, String> {
    usize::try_from(value)
        .ok()
        .filter(|value| *value > 0)
        .ok_or_else(|| format!("{} must be positive, got {}", label, value))
}

fn patient_output_component(patient_id: &str, patient_ser: i64) -> String {
    let value = patient_id
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.') {
                character
            } else {
                '_'
            }
        })
        .collect::<String>()
        .trim_matches(['.', '_'])
        .to_string();
    if value.is_empty() {
        format!("eclipse_patient_{}", patient_ser)
    } else {
        format!("{}_{}", value, patient_ser)
    }
}

fn requested_modality_failures(
    options: &ExportOptions,
    patients: &[EclipsePatientExportSummary],
) -> Vec<String> {
    if options.modalities.is_empty() {
        return Vec::new();
    }
    let mut failures = Vec::new();
    for patient in patients {
        for modality in &options.modalities {
            let produced = match modality.as_str() {
                "CT" => patient.ct_files,
                "RTSTRUCT" => patient.rtstruct_files,
                "RTPLAN" => patient.rtplan_files,
                "RTDOSE" => patient.rtdose_files,
                _ => 0,
            };
            if produced == 0 {
                failures.push(format!(
                    "PatientSer {} produced no requested {} objects",
                    patient.patient_ser, modality
                ));
            }
        }
    }
    failures
}

fn redacted_failure_diagnostics(summary: &EclipseExportSummary) -> EclipseFailureDiagnostics {
    EclipseFailureDiagnostics {
        selected_patient_count: summary.selected_patient_count,
        exported_ct_files: summary.exported_ct_files,
        exported_rtstruct_files: summary.exported_rtstruct_files,
        exported_rtplan_files: summary.exported_rtplan_files,
        exported_rtdose_files: summary.exported_rtdose_files,
        requested_modality_failures: summary.requested_modality_failures.clone(),
        patients: summary
            .patients
            .iter()
            .map(|patient| {
                let mut blocker_codes = patient
                    .blockers
                    .iter()
                    .map(|blocker| blocker_code(blocker))
                    .collect::<Vec<_>>();
                blocker_codes.sort_unstable();
                blocker_codes.dedup();
                EclipsePatientFailureDiagnostics {
                    patient_ser: patient.patient_ser,
                    ct_files: patient.ct_files,
                    rtstruct_files: patient.rtstruct_files,
                    rtplan_files: patient.rtplan_files,
                    rtdose_files: patient.rtdose_files,
                    blocker_codes,
                }
            })
            .collect(),
    }
}

fn blocker_code(blocker: &str) -> &'static str {
    if blocker.starts_with("ImageSer ") {
        "CT_EXPORT_BLOCKED"
    } else if blocker.starts_with("StructureSetSer ") {
        "RTSTRUCT_EXPORT_BLOCKED"
    } else if blocker.starts_with("RTPLAN ") {
        "RTPLAN_PUBLICATION_BLOCKED"
    } else if blocker.starts_with("RTDOSE ") || blocker.starts_with("DOSE_COMP_1.1 ") {
        "RTDOSE_PUBLICATION_BLOCKED"
    } else if blocker.starts_with("no CT image records") {
        "CT_SOURCE_MISSING"
    } else if blocker.contains("overlap") || blocker.contains("aliases ImageSer") {
        "CT_ALIAS_OR_OVERLAP_BLOCKED"
    } else if blocker == "CT export was not requested" {
        "CT_NOT_REQUESTED"
    } else {
        "SOURCE_OBJECT_BLOCKED"
    }
}

fn dicom_person_name(patient: &EclipsePatientRecord) -> String {
    [
        patient.last_name.as_deref().unwrap_or_default().trim(),
        patient.first_name.as_deref().unwrap_or_default().trim(),
        patient.middle_name.as_deref().unwrap_or_default().trim(),
    ]
    .join("^")
    .trim_end_matches('^')
    .to_string()
}

fn dicom_sex(raw: Option<&str>) -> String {
    match raw.unwrap_or_default().trim().to_ascii_lowercase().as_str() {
        "m" | "male" => "M".to_string(),
        "f" | "female" => "F".to_string(),
        "o" | "other" => "O".to_string(),
        _ => String::new(),
    }
}

fn normalized_patient_position(raw: Option<&str>) -> Option<String> {
    let value = raw.unwrap_or_default().trim().to_ascii_uppercase();
    [
        "HFP", "HFS", "HFDR", "HFDL", "FFP", "FFS", "FFDR", "FFDL", "LFP", "LFS", "RFP", "RFS",
        "AFDR", "AFDL", "PFDR", "PFDL",
    ]
    .contains(&value.as_str())
    .then_some(value)
}

fn dicom_date(raw: Option<&str>) -> String {
    raw.unwrap_or_default()
        .chars()
        .take_while(|character| *character != 'T' && *character != ' ')
        .filter(|character| character.is_ascii_digit())
        .take(8)
        .collect()
}

fn dicom_date_time(raw: Option<&str>) -> (String, String) {
    let raw = raw.unwrap_or_default();
    let date = dicom_date(Some(raw));
    let time_source = raw
        .split_once('T')
        .or_else(|| raw.split_once(' '))
        .map(|(_, value)| value)
        .unwrap_or_default();
    let mut time = String::new();
    let mut decimal_seen = false;
    for character in time_source.chars() {
        if character.is_ascii_digit() {
            time.push(character);
        } else if character == '.' && !decimal_seen {
            time.push(character);
            decimal_seen = true;
        }
    }
    if let Some(index) = time.find('.') {
        time.truncate((index + 7).min(time.len()));
        while time.ends_with('0') {
            time.pop();
        }
        if time.ends_with('.') {
            time.pop();
        }
    } else {
        time.truncate(6.min(time.len()));
    }
    (date, time)
}

#[cfg(test)]
#[allow(clippy::items_after_test_module)]
mod tests {
    #[test]
    fn fixed_plane_fallback_is_scoped_to_eclipse_16_1() {
        let normal = [0.0, 0.0, 1.0];
        assert_eq!(
            super::resolve_plane_offset(None, 10.0, normal, 2.5, "13.6.46"),
            1.25
        );
        assert_eq!(
            super::resolve_plane_offset(None, 10.0, normal, 2.5, "16.1.5.49"),
            0.5
        );
        assert_eq!(
            super::resolve_plane_offset(Some(9.5), 10.0, normal, 2.5, "16.1.5.49"),
            0.5
        );
    }

    use super::*;

    fn test_root(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "pms-eclipse-export-{}-{}",
            label,
            std::process::id()
        ))
    }

    fn test_image_record(image_ser: i64, volume_transformation: &str) -> EclipseImageRecord {
        EclipseImageRecord {
            image_ser,
            series_ser: 10,
            patient_ser: 1,
            image_id: None,
            image_name: None,
            creation_date: None,
            image_type: None,
            status: None,
            volumetric_pixel_offset: None,
            image_size_x: Some(2),
            image_size_y: Some(2),
            image_size_z: Some(2),
            image_res_x: Some(1.0),
            image_res_y: Some(1.0),
            image_res_z: Some(2.0),
            inverse_slice_order: Some(0),
            patient_orientation: Some("HFS".to_string()),
            usage_type: None,
            volumetric_pixel_slope: None,
            pixel_unit: None,
            transformation: None,
            volume_transformation: Some(volume_transformation.to_string()),
            user_origin: None,
        }
    }

    #[test]
    fn normalizes_source_demographics_and_datetime() {
        let patient = EclipsePatientRecord {
            patient_ser: 1,
            patient_id: "ECL 1".to_string(),
            patient_id2: None,
            patient_uid: None,
            first_name: Some("First".to_string()),
            middle_name: Some("Middle".to_string()),
            last_name: Some("Last".to_string()),
            date_of_birth: None,
            sex: Some("Other   ".to_string()),
            patient_id_issuer: None,
            file_data_site_id: None,
        };
        assert_eq!(dicom_person_name(&patient), "Last^First^Middle");
        assert_eq!(dicom_sex(patient.sex.as_deref()), "O");
        assert_eq!(
            normalized_patient_position(Some("hfs")),
            Some("HFS".to_string())
        );
        assert_eq!(normalized_patient_position(Some("unknown")), None);
        assert_eq!(patient_output_component(&patient.patient_id, 1), "ECL_1_1");
        assert_eq!(
            dicom_date_time(Some("2012-03-28T09:11:26.2470000")),
            ("20120328".to_string(), "091126.247".to_string())
        );
    }

    #[test]
    fn explicit_modalities_require_per_patient_outputs() {
        let options = ExportOptions {
            modalities: vec!["RTSTRUCT".to_string()],
            ..Default::default()
        };
        let patients = vec![EclipsePatientExportSummary {
            patient_ser: 7,
            patient_id: "ECL-7".to_string(),
            ct_files: 2,
            ..Default::default()
        }];
        assert_eq!(requested_modality_failures(&options, &patients).len(), 1);
        assert!(requested_modality_failures(&ExportOptions::default(), &patients).is_empty());
    }

    #[test]
    fn failure_diagnostics_exclude_patient_ids_and_paths() {
        let summary = EclipseExportSummary {
            source: r"C:\private\eclipse_sql_snapshot.json".to_string(),
            snapshot_path: r"C:\private\eclipse_sql_snapshot.json".to_string(),
            file_data_root: r"D:\private\FileData".to_string(),
            selected_patient_count: 1,
            requested_modality_failures: vec![
                "PatientSer 7 produced no requested RTSTRUCT objects".to_string(),
            ],
            patients: vec![EclipsePatientExportSummary {
                patient_ser: 7,
                patient_id: "REAL-PATIENT-ID".to_string(),
                output_directory: r"C:\private\REAL-PATIENT-ID".to_string(),
                blockers: vec![
                    r"StructureSetSer 3 RTSTRUCT export blocked: C:\private\payload".to_string(),
                ],
                ..Default::default()
            }],
            ..Default::default()
        };
        let encoded = serde_json::to_string(&redacted_failure_diagnostics(&summary)).unwrap();
        assert!(!encoded.contains("REAL-PATIENT-ID"));
        assert!(!encoded.contains("private"));
        assert!(encoded.contains("RTSTRUCT_EXPORT_BLOCKED"));
        assert!(encoded.contains("PatientSer 7"));
    }

    #[test]
    fn publishes_complete_stage_without_replacing_existing_output() {
        let root = test_root("stage-publish");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let mut stage = EclipseExportStage::create(&root).unwrap();
        fs::create_dir(stage.path.join("patient_1")).unwrap();
        fs::write(stage.path.join("patient_1").join("CT.1.dcm"), b"fixture").unwrap();
        fs::write(stage.path.join(SUMMARY_FILE_NAME), b"{}").unwrap();
        stage.publish(&root).unwrap();
        assert!(root.join("patient_1").join("CT.1.dcm").is_file());
        assert!(root.join(SUMMARY_FILE_NAME).is_file());

        let mut collision_stage = EclipseExportStage::create(&root).unwrap();
        fs::create_dir(collision_stage.path.join("patient_1")).unwrap();
        assert!(collision_stage
            .publish(&root)
            .unwrap_err()
            .contains("Refusing"));
        let collision_path = collision_stage.path.clone();
        drop(collision_stage);
        assert!(!collision_path.exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn ct_stage_preflights_all_destinations_before_moving() {
        let root = test_root("ct-stage-preflight");
        let _ = fs::remove_dir_all(&root);
        let stage = root.join("stage");
        let output = root.join("output");
        fs::create_dir_all(&stage).unwrap();
        fs::create_dir_all(&output).unwrap();
        fs::write(stage.join("CT.1.dcm"), b"one").unwrap();
        fs::write(stage.join("CT.2.dcm"), b"two").unwrap();
        fs::write(output.join("CT.2.dcm"), b"existing").unwrap();

        assert!(commit_stage(&stage, &output)
            .unwrap_err()
            .contains("Refusing"));
        assert!(stage.join("CT.1.dcm").is_file());
        assert!(stage.join("CT.2.dcm").is_file());
        assert!(!output.join("CT.1.dcm").exists());
        assert_eq!(fs::read(output.join("CT.2.dcm")).unwrap(), b"existing");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn refuses_publication_with_orphan_eclipse_temporary_entries() {
        let root = test_root("orphan-ct-stage");
        let patient = root.join("patient");
        fs::create_dir_all(patient.join(".eclipse_ct_stage_1")).unwrap();
        assert!(ensure_no_eclipse_temporary_entries(&root)
            .unwrap_err()
            .contains("cleanup is incomplete"));
        fs::remove_dir_all(patient.join(".eclipse_ct_stage_1")).unwrap();
        fs::write(patient.join(".eclipse_dose_1.pixels"), b"partial").unwrap();
        assert!(ensure_no_eclipse_temporary_entries(&root)
            .unwrap_err()
            .contains("cleanup is incomplete"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn rejects_output_inside_file_data() {
        let root = test_root("source-boundary");
        let _ = fs::remove_dir_all(&root);
        let file_data = root.join("FileData");
        let nested_output = file_data.join("output");
        let sibling_output = root.join("output");
        fs::create_dir_all(&nested_output).unwrap();
        fs::create_dir_all(&sibling_output).unwrap();
        assert!(ensure_output_outside_file_data(&file_data, &nested_output).is_err());
        ensure_output_outside_file_data(&file_data, &sibling_output).unwrap();

        let missing_nested_output = file_data.join("missing").join("output");
        assert!(ensure_output_outside_file_data(&file_data, &missing_nested_output).is_err());
        assert!(!missing_nested_output.exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn preserves_known_interpreted_types_without_inventing_unknown_types() {
        let structure = |dicom_type: &str| {
            serde_json::from_value::<EclipseStructureRecord>(serde_json::json!({
                "StructureSer": 1,
                "StructureSetSer": 2,
                "DicomType": dicom_type
            }))
            .unwrap()
        };
        assert_eq!(interpreted_type(&structure("PatientVolume")), "ORGAN");
        assert_eq!(interpreted_type(&structure("PTV")), "PTV");
        assert_eq!(interpreted_type(&structure("INITLASERISO")), "ISOCENTER");
        assert_eq!(interpreted_type(&structure("PRIVATE_TYPE")), "");
        assert_eq!(required_positive_f64(Some(2.5), "Thickness").unwrap(), 2.5);
        assert!(required_positive_f64(None, "Thickness").is_err());
        assert!(required_positive_f64(Some(0.0), "Thickness").is_err());
        assert!(required_positive_f64(Some(-1.0), "Thickness").is_err());
    }

    #[test]
    fn material_density_uses_only_the_referenced_images_scanner() {
        let root =
            std::env::temp_dir().join(format!("pms-density-binding-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("calibration.txt"), "VARIAN_VA_INTERNAL_CT_CURVE_1.2\nElectron_Density,Approved synthetic\n-1000,0\n0,1\n1000,1.5\n").unwrap();
        let mut snapshot: crate::eclipse_archive::EclipseSqlSnapshot = serde_json::from_str(
            include_str!("../../test/fixtures/eclipse/eclipse_sql_snapshot.json"),
        )
        .unwrap();
        snapshot.records = serde_json::from_value(serde_json::json!({
            "structures": [{"StructureSer": 1, "StructureSetSer": 2, "MaterialCTValue": -500.0}],
            "image_slices": [{"ImageSer": 3, "SliceSer": 4}],
            "slices": [{"SliceSer": 4, "SeriesSer": 5, "ResourceSer": 6}],
            "ct_scanners": [
                {"ResourceSer": 6, "CalibrationFile": "calibration.txt"},
                {"ResourceSer": 7, "CalibrationFile": "not-the-bound-scanner.txt"}
            ]
        }))
        .unwrap();
        let mut source = EclipseSource {
            snapshot_path: root.join("eclipse_sql_snapshot.json"),
            file_data_root: root.clone(),
            snapshot,
        };
        let structure = source.snapshot.records.structures[0].clone();
        assert_eq!(
            source_physical_properties(&source, &structure, 3).unwrap(),
            vec![("REL_ELEC_DENSITY".to_string(), 0.5)]
        );
        source.snapshot.records.slices[0].resource_ser = None;
        assert!(source_physical_properties(&source, &structure, 3).is_err());
        source.snapshot.records.slices[0].resource_ser = Some(8);
        assert!(source_physical_properties(&source, &structure, 3)
            .unwrap_err()
            .contains("regenerate"));
        source.snapshot.records.slices[0].resource_ser = Some(6);
        source
            .snapshot
            .records
            .ct_scanners
            .push(source.snapshot.records.ct_scanners[0].clone());
        assert!(source_physical_properties(&source, &structure, 3).is_err());
        let mut explicit = structure;
        explicit.roi_physical_property = Some("REL_ELEC_DENSITY".to_string());
        explicit.roi_physical_property_value = Some("1.2".to_string());
        assert_eq!(
            source_physical_properties(&source, &explicit, 3).unwrap(),
            vec![("REL_ELEC_DENSITY".to_string(), 1.2)]
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn resolves_explicit_structure_code_association_without_name_inference() {
        let mut records: pms_eclipse::EclipseSnapshotRecords = serde_json::from_value(serde_json::json!({
            "structures": [{"StructureSer": 1, "StructureSetSer": 2, "StructureId": "UnrelatedName"}],
            "structure_codes": [{"StructureSer": 1, "CodingSchemeDesignator": "SOURCE", "CodingSchemeVersion": "1", "CodeValue": "C1", "CodeMeaning": "Source meaning"}]
        })).unwrap();
        let code = source_identification_code(&records, &records.structures[0], "16.1.5")
            .unwrap()
            .unwrap();
        assert_eq!(code.scheme, "SOURCE");
        assert_eq!(code.value, "C1");
        assert_eq!(code.meaning, "Source meaning");
        assert!(code.enhanced_context.is_none());
        records.structure_codes[0].purpose_code_value = Some("VMSExpertSys".to_string());
        let code = source_identification_code(&records, &records.structures[0], "16.1.5")
            .unwrap()
            .unwrap();
        let context = code.enhanced_context.unwrap();
        assert_eq!(context.context_identifier, "VMS011");
        assert_eq!(context.context_uid, "1.2.246.352.7.2.11");
        assert_eq!(context.context_group_version, "20161209");
        assert_eq!(context.mapping_resource, "99VMS");
        assert_eq!(context.mapping_resource_uid, "1.2.246.352.7.1.1");
        assert_eq!(context.mapping_resource_name, "Varian Medical Systems");
        for version in ["13.6", "16.0", "16.10", "17.0"] {
            assert!(
                source_identification_code(&records, &records.structures[0], version)
                    .unwrap()
                    .unwrap()
                    .enhanced_context
                    .is_none()
            );
        }
        records
            .structure_codes
            .push(records.structure_codes[0].clone());
        assert!(source_identification_code(&records, &records.structures[0], "16.1.5").is_err());
        records.structure_codes.pop();
        records.structure_codes[0].code_meaning.clear();
        assert!(source_identification_code(&records, &records.structures[0], "16.1.5").is_err());
        records.structure_codes.clear();
        assert!(
            source_identification_code(&records, &records.structures[0], "16.1.5")
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn composes_contour_editing_frame_with_dicom_volume_center() {
        let identity = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [0.0; 3]];
        let mut curve = EclipseCurve {
            editing_transform: Some(identity),
            closed: false,
            closed_planar_xor: false,
            points: vec![[1.0, 2.0, 3.0]],
        };
        place_contour_curves_in_dicom_frame(std::slice::from_mut(&mut curve), [10.0, 20.0, 30.0])
            .unwrap();
        assert_eq!(curve.points, vec![[11.0, 22.0, 33.0]]);
        let mut native = identity;
        native[3] = [-10.0, -20.0, -30.0];
        curve.editing_transform = Some(native);
        curve.points = vec![[1.0, 2.0, 3.0]];
        place_contour_curves_in_dicom_frame(std::slice::from_mut(&mut curve), [10.0, 20.0, 30.0])
            .unwrap();
        assert_eq!(curve.points, vec![[1.0, 2.0, 3.0]]);
        let mut rotated = identity;
        rotated[0] = [0.0, 1.0, 0.0];
        rotated[1] = [-1.0, 0.0, 0.0];
        curve.editing_transform = Some(rotated);
        place_contour_curves_in_dicom_frame(std::slice::from_mut(&mut curve), [10.0, 20.0, 30.0])
            .unwrap();
        assert_eq!(curve.points, vec![[8.0, 21.0, 33.0]]);
        assert!(place_contour_curves_in_dicom_frame(
            std::slice::from_mut(&mut curve),
            [f64::NAN; 3]
        )
        .is_err());
    }

    #[test]
    fn blocks_open_nonplanar_contours_and_marks_xor_rings() {
        let slice = ExportedCtSlice {
            sop_instance_uid: "1.2.3".to_string(),
            position: [0.0, 0.0, 0.0],
            row_axis: [1.0, 0.0, 0.0],
            column_axis: [0.0, 1.0, 0.0],
            normal: [0.0, 0.0, 1.0],
            thickness: 1.0,
            plane_offset: 0.5,
        };
        let nonplanar = EclipseCurve {
            editing_transform: None,
            closed: false,
            closed_planar_xor: false,
            points: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 1.0]],
        };
        assert!(contour_geometric_type(&nonplanar, &slice).is_err());

        let xor = EclipseCurve {
            editing_transform: None,
            closed: true,
            closed_planar_xor: true,
            points: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
        };
        assert_eq!(
            contour_geometric_type(&xor, &slice).unwrap(),
            "CLOSEDPLANAR_XOR"
        );
        let ct = ExportedCtImage {
            image_ser: 1,
            study_instance_uid: "1.2.3".to_string(),
            series_instance_uid: "1.2.4".to_string(),
            frame_of_reference_uid: "1.2.5".to_string(),
            columns: 2,
            rows: 2,
            resolution_x: 1.0,
            resolution_y: 1.0,
            volume_center: [0.5, 0.5, 0.0],
            dicom_volume_center: [0.0, 0.0, -0.5],
            inverse_slice_order: Some(0),
            volume_transform: None,
            slices: vec![slice.clone()],
        };
        assert!(validate_segment_alignment(&ct, &slice, f64::NAN)
            .unwrap_err()
            .contains("finite and positive"));

        let point = EclipseCurve {
            editing_transform: None,
            closed: false,
            closed_planar_xor: false,
            points: vec![[12.345, -86.305, 345.498]],
        };
        let entry = build_contour_entry(&point, &ct).unwrap();
        assert_eq!(entry.geometric_type, "POINT");
        assert_eq!(entry.number_of_points, 1);
        assert_eq!(entry.referenced_sop_instance_uid, None);
        let coordinates: Vec<f64> = entry
            .contour_data
            .iter()
            .map(|value| value.parse::<f64>().unwrap())
            .collect();
        assert_eq!(coordinates, point.points[0]);
    }

    #[test]
    fn segment_xy_refinement_uses_source_and_ct_without_official_reference() {
        let first = ExportedCtSlice {
            sop_instance_uid: "1.2.3".into(),
            position: [-3.5, -3.5, 0.0],
            row_axis: [1.0, 0.0, 0.0],
            column_axis: [0.0, 1.0, 0.0],
            normal: [0.0, 0.0, 1.0],
            thickness: 1.0,
            plane_offset: 0.5,
        };
        let mut second = first.clone();
        second.sop_instance_uid = "1.2.4".into();
        second.position[2] = 1.0;
        let ct = ExportedCtImage {
            image_ser: 1,
            study_instance_uid: "1.2.5".into(),
            series_instance_uid: "1.2.6".into(),
            frame_of_reference_uid: "1.2.7".into(),
            columns: 8,
            rows: 8,
            resolution_x: 1.0,
            resolution_y: 1.0,
            volume_center: [0.0, 0.0, 0.5],
            dicom_volume_center: [-0.5, -0.5, 0.0],
            inverse_slice_order: Some(0),
            volume_transform: Some(EclipseTransform {
                axis_x: [1.0, 0.0, 0.0],
                axis_y: [0.0, 1.0, 0.0],
                axis_z: [0.0, 0.0, 1.0],
                translation: [0.0, 0.0, 0.5],
            }),
            slices: vec![first, second],
        };
        let volume = EclipseSegmentVolume {
            dimensions: [4, 4, 2],
            resolution_mm: [2.0, 2.0, 1.0],
            crossing_value: 128,
            voxels: vec![0; 32],
        };
        assert!(segment_xy_refinement_eligible(&volume, &ct, "16.1.5"));
        for version in ["13.6", "16.10", "16.2", ""] {
            assert!(!segment_xy_refinement_eligible(&volume, &ct, version));
        }
        let mut changed_volume = volume.clone();
        changed_volume.crossing_value = 127;
        assert!(!segment_xy_refinement_eligible(
            &changed_volume,
            &ct,
            "16.1.5"
        ));
        changed_volume = volume.clone();
        changed_volume.resolution_mm[1] = 1.0;
        assert!(!segment_xy_refinement_eligible(
            &changed_volume,
            &ct,
            "16.1.5"
        ));
        changed_volume = volume.clone();
        changed_volume.dimensions[2] = 3;
        assert!(!segment_xy_refinement_eligible(
            &changed_volume,
            &ct,
            "16.1.5"
        ));
        let mut changed_ct = ct.clone();
        changed_ct.volume_transform = None;
        assert!(!segment_xy_refinement_eligible(
            &volume,
            &changed_ct,
            "16.1.5"
        ));
        changed_ct = ct.clone();
        changed_ct.columns = 4;
        changed_ct.rows = 4;
        changed_ct.resolution_x = 2.0;
        changed_ct.resolution_y = 2.0;
        assert!(!segment_xy_refinement_eligible(
            &volume,
            &changed_ct,
            "16.1.5"
        ));
        changed_ct = ct;
        changed_ct.slices[1].position[2] = 2.0;
        assert!(!segment_xy_refinement_eligible(
            &volume,
            &changed_ct,
            "16.1.5"
        ));
    }

    #[test]
    fn maps_centered_segment_grid_larger_than_ct_pixel_grid() {
        let slice = ExportedCtSlice {
            sop_instance_uid: "1.2.3".to_string(),
            position: [-0.5, -0.5, 0.0],
            row_axis: [1.0, 0.0, 0.0],
            column_axis: [0.0, 1.0, 0.0],
            normal: [0.0, 0.0, 1.0],
            thickness: 1.0,
            plane_offset: 0.5,
        };
        let ct = ExportedCtImage {
            image_ser: 1,
            study_instance_uid: "1.2.3".to_string(),
            series_instance_uid: "1.2.4".to_string(),
            frame_of_reference_uid: "1.2.5".to_string(),
            columns: 2,
            rows: 2,
            resolution_x: 1.0,
            resolution_y: 1.0,
            volume_center: [0.0, 0.0, 0.0],
            dicom_volume_center: [-0.5, -0.5, -0.5],
            inverse_slice_order: Some(0),
            volume_transform: Some(EclipseTransform {
                axis_x: [1.0, 0.0, 0.0],
                axis_y: [0.0, 1.0, 0.0],
                axis_z: [0.0, 0.0, 1.0],
                translation: [0.0, 0.0, 0.0],
            }),
            slices: vec![slice],
        };
        let mut referenced_image = test_image_record(1, "unused");
        referenced_image.image_size_x = Some(4);
        referenced_image.image_size_y = Some(4);
        referenced_image.image_size_z = Some(1);
        let mut voxels = vec![0; 4 * 4];
        for y in 1..=2 {
            for x in 1..=2 {
                voxels[y * 4 + x] = 255;
            }
        }
        let volume = EclipseSegmentVolume {
            dimensions: [4, 4, 1],
            resolution_mm: [1.0, 1.0, 1.0],
            crossing_value: 128,
            voxels,
        };

        let curves =
            segment_volume_curves(&volume, &ct, &referenced_image, "16.1.5", &|_| {}).unwrap();
        assert!(!curves.is_empty());
        assert_eq!(
            segment_plane_origin(&ct.slices[0], &ct, 4.0, 4.0),
            [-2.5, -2.5, -0.5]
        );

        referenced_image.image_size_x = Some(5);
        assert!(
            segment_volume_curves(&volume, &ct, &referenced_image, "16.1.5", &|_| {})
                .unwrap_err()
                .contains("matches neither CT pixel extent")
        );
    }

    #[test]
    fn maps_only_geometry_equivalent_full_stack_aliases() {
        let canonical = test_image_record(1, "same-transform");
        let alias = test_image_record(2, "same-transform");
        let mismatch = test_image_record(3, "different-transform");
        let slice_ids = HashMap::from([(1, vec![10, 11]), (2, vec![11, 10]), (3, vec![10, 11])]);
        let (selected, aliases, blockers) =
            select_non_overlapping_ct_images(vec![&canonical, &alias, &mismatch], &slice_ids);
        assert_eq!(selected.len(), 1);
        assert_eq!(aliases.get(&2), Some(&1));
        assert!(!aliases.contains_key(&3));
        assert!(blockers
            .iter()
            .any(|blocker| blocker.contains("ImageSer 3")));
    }

    #[test]
    fn silently_deduplicates_covered_single_slice_image_components() {
        let canonical = test_image_record(1, "volume-transform");
        let mut component = test_image_record(2, "slice-transform");
        component.image_size_z = Some(1);
        let slice_ids = HashMap::from([(1, vec![10, 11]), (2, vec![10])]);

        let (selected, aliases, blockers) =
            select_non_overlapping_ct_images(vec![&component, &canonical], &slice_ids);

        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].image_ser, 1);
        assert!(aliases.is_empty());
        assert!(blockers.is_empty());
    }

    #[test]
    fn uses_image_resolution_z_when_slice_thickness_is_missing() {
        assert_eq!(resolved_slice_thickness(None, Some(3.0)).unwrap(), 3.0);
        assert_eq!(resolved_slice_thickness(Some(2.5), Some(3.0)).unwrap(), 2.5);
        assert!(resolved_slice_thickness(None, None).is_err());
    }
}

fn required_text<'a>(value: Option<&'a str>, label: &str) -> Result<&'a str, String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("{} is missing", label))
}

fn required_i32(value: Option<i32>, label: &str) -> Result<i32, String> {
    value.ok_or_else(|| format!("{} is missing", label))
}

fn required_f64(value: Option<f64>, label: &str) -> Result<f64, String> {
    value
        .filter(|value| value.is_finite())
        .ok_or_else(|| format!("{} is missing or non-finite", label))
}

fn required_positive_f64(value: Option<f64>, label: &str) -> Result<f64, String> {
    required_f64(value, label).and_then(|value| {
        if value > 0.0 {
            Ok(value)
        } else {
            Err(format!("{} must be positive, got {}", label, value))
        }
    })
}

fn resolved_slice_thickness(
    slice_thickness: Option<f64>,
    image_resolution_z: Option<f64>,
) -> Result<f64, String> {
    required_positive_f64(
        slice_thickness.or(image_resolution_z),
        "Slice.Thickness/Image.ImageResZ",
    )
}

fn select_non_overlapping_ct_images<'a>(
    mut images: Vec<&'a EclipseImageRecord>,
    image_slice_ids: &HashMap<i64, Vec<i64>>,
) -> (Vec<&'a EclipseImageRecord>, HashMap<i64, i64>, Vec<String>) {
    images.sort_by_key(|image| {
        (
            Reverse(
                image_slice_ids
                    .get(&image.image_ser)
                    .map(Vec::len)
                    .unwrap_or_default(),
            ),
            image.image_ser,
        )
    });
    let mut selected = Vec::new();
    let mut aliases = HashMap::new();
    let mut covered = HashSet::<i64>::new();
    let mut blockers = Vec::new();
    for image in images {
        let slice_ids = image_slice_ids
            .get(&image.image_ser)
            .map(Vec::as_slice)
            .unwrap_or_default();
        if slice_ids.is_empty() {
            selected.push(image);
            continue;
        }
        let uncovered_count = slice_ids
            .iter()
            .filter(|slice_ser| !covered.contains(slice_ser))
            .count();
        if uncovered_count == 0 {
            if let Some(canonical) = selected
                .iter()
                .copied()
                .find(|candidate| image_aliases_stack(image, candidate, image_slice_ids))
            {
                aliases.insert(image.image_ser, canonical.image_ser);
            } else if selected
                .iter()
                .copied()
                .any(|candidate| image_is_covered_component(image, candidate, image_slice_ids))
            {
                continue;
            } else {
                blockers.push(format!(
                    "ImageSer {} is fully covered but does not exactly match one selected CT stack",
                    image.image_ser
                ));
            }
            continue;
        }
        if uncovered_count != slice_ids.len() {
            blockers.push(format!(
                "ImageSer {} partially overlaps an already selected CT stack ({}/{} new slices)",
                image.image_ser,
                uncovered_count,
                slice_ids.len()
            ));
            continue;
        }
        covered.extend(slice_ids.iter().copied());
        selected.push(image);
    }
    (selected, aliases, blockers)
}

fn image_is_covered_component(
    component: &EclipseImageRecord,
    canonical: &EclipseImageRecord,
    image_slice_ids: &HashMap<i64, Vec<i64>>,
) -> bool {
    let component_slices = image_slice_ids
        .get(&component.image_ser)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let canonical_slices = image_slice_ids
        .get(&canonical.image_ser)
        .map(Vec::as_slice)
        .unwrap_or_default();
    if component_slices.is_empty() || component_slices.len() >= canonical_slices.len() {
        return false;
    }
    let canonical_slice_set = canonical_slices.iter().copied().collect::<HashSet<_>>();
    component_slices
        .iter()
        .all(|slice_ser| canonical_slice_set.contains(slice_ser))
        && component.patient_ser == canonical.patient_ser
        && component.series_ser == canonical.series_ser
        && component.image_size_x == canonical.image_size_x
        && component.image_size_y == canonical.image_size_y
        && component.image_size_z == i32::try_from(component_slices.len()).ok()
        && optional_float_eq(component.image_res_x, canonical.image_res_x)
        && optional_float_eq(component.image_res_y, canonical.image_res_y)
}

fn image_aliases_stack(
    alias: &EclipseImageRecord,
    canonical: &EclipseImageRecord,
    image_slice_ids: &HashMap<i64, Vec<i64>>,
) -> bool {
    let alias_slices = image_slice_ids
        .get(&alias.image_ser)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let canonical_slices = image_slice_ids
        .get(&canonical.image_ser)
        .map(Vec::as_slice)
        .unwrap_or_default();
    if alias_slices.len() != canonical_slices.len() {
        return false;
    }
    let canonical_slice_set = canonical_slices.iter().copied().collect::<HashSet<_>>();
    alias_slices
        .iter()
        .all(|slice_ser| canonical_slice_set.contains(slice_ser))
        && alias.patient_ser == canonical.patient_ser
        && alias.image_size_x == canonical.image_size_x
        && alias.image_size_y == canonical.image_size_y
        && alias.image_size_z == canonical.image_size_z
        && optional_float_eq(alias.image_res_x, canonical.image_res_x)
        && optional_float_eq(alias.image_res_y, canonical.image_res_y)
        && optional_float_eq(alias.image_res_z, canonical.image_res_z)
        && alias.inverse_slice_order == canonical.inverse_slice_order
        && alias.volume_transformation == canonical.volume_transformation
}

fn optional_float_eq(left: Option<f64>, right: Option<f64>) -> bool {
    match (left, right) {
        (Some(left), Some(right)) => (left - right).abs() <= 1e-9,
        (None, None) => true,
        _ => false,
    }
}
