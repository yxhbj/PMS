use std::fs;
use std::path::{Path, PathBuf};

use dicom_core::{DataElement, PrimitiveValue, VR};
use dicom_dictionary_std::tags;
use pms_monaco::beam::{build_monaco_beam_input, build_monaco_tel_leaf_pairs};
use pms_monaco::case::*;
use pms_monaco::dose::{decode_monaco_dense_payload, parse_monaco_dose_payload_bytes};
use pms_monaco::grid::MonacoDoseGridHeader;
use pms_monaco::inventory::{
    MonacoCaseInventory, MonacoCtSetSummary, MonacoPatientSummary, MonacoPlanSummary,
};
use pms_monaco::naming::{
    first_non_empty, monaco_patient_name, normalize_date, normalize_monaco_roi_type,
    normalize_patient_sex, sanitize_uid,
};
use pms_monaco::parse::{format_float, parse_coordinate_values};
use pms_monaco::tel::{
    parse_monaco_hyp_beam_definition_text, parse_monaco_tel_plan_geometry_lines,
    MonacoHypBeamDefinition, MonacoTelPlanGeometry,
};
use pms_monaco::text::{monaco_dose_orientation, project_monaco_wc_point_to_dicom};
use pms_monaco::wc::{z_from_dcm_path, MonacoContourGeometry, WcGeometrySummary};
use serde::Serialize;
use time::{OffsetDateTime, UtcOffset};

use crate::conversion_outcome::{
    complete_issues, emit_conversion_result, has_conversion_error, record_export_error,
    record_issue, ConversionIssue, IssueCategory,
};
use crate::dose::export_preordered_rtdose_f64;
use crate::options::ExportOptions;
use crate::uids::generate_deterministic_uid;
use pms_dicom::dicom_io::open_dicom_file_lossy;
use pms_dicom::rtdose::{PrepareRtDoseRequest, WriteRtDoseRequest};
use pms_dicom::rtplan::{
    export_rtplan, DoseReferencePoint, PhotonEnergy, PointEntry, PrepareRtPlanRequest,
    Prescription, WriteRtPlanRequest,
};
use pms_dicom::rtstruct::{
    write_rtstruct_file, ContourEntry, ContourImageRef, StructureEntry, WriteRtStructRequest,
};

const UID_PREFIX: &str = "1.2.826.0.1.3680043.10.202.";
const CT_IMAGE_SOP_CLASS_UID: &str = "1.2.840.10008.5.1.4.1.1.2";

#[derive(Clone, Debug)]
struct MonacoExportedSlice {
    source_path: PathBuf,
    study_date: String,
    study_time: String,
    study_id: String,
    sop_class_uid: String,
    sop_instance_uid: String,
    study_instance_uid: String,
    series_instance_uid: String,
    frame_of_reference_uid: String,
    z_mm: f64,
    instance_number: i64,
}

#[derive(Clone, Debug, Default, Serialize)]
struct MonacoExportSummary {
    source: String,
    case_count: usize,
    exported_ct_files: usize,
    exported_rtstruct_files: usize,
    exported_rtplan_files: usize,
    exported_rtdose_files: usize,
    skipped_cases: Vec<String>,
    cases: Vec<MonacoCaseExportSummary>,
}

#[derive(Clone, Debug, Default, Serialize)]
struct MonacoCaseExportSummary {
    case_folder: String,
    patient_id: String,
    patient_name: String,
    ct_files: usize,
    rtstruct_files: usize,
    rtplan_files: usize,
    rtdose_files: usize,
    blockers: Vec<String>,
    object_issues: Vec<ConversionIssue>,
    rtplan_status: String,
    rtdose_status: String,
    machine_evidence: MonacoMachineEvidenceSummary,
}

/// Machine-side jaw evidence recorded next to the converted objects.
///
/// Monaco's DICOM RTPLAN export defines the X direction with the MLC and omits
/// `ASYMX`; the commissioned `MlcGeometry.xml` still declares P (X) jaws. The
/// conversion keeps the vendor export behaviour and records the machine evidence
/// here so the difference is auditable instead of implicit.
#[derive(Clone, Debug, Default, Serialize)]
struct MonacoMachineEvidenceSummary {
    status: String,
    machine_name_in_plan: String,
    matched_machine_directory: String,
    matched_by: String,
    source_member: String,
    mlc_type: String,
    mlc_format_version: Option<u32>,
    p_jaw_plane_position_native: Option<f64>,
    t_jaw_plane_position_native: Option<f64>,
    p_jaw_transmission_native: Option<f64>,
    t_jaw_transmission_native: Option<f64>,
    nominal_energy_native: Option<f64>,
    x_jaws: String,
    x_jaw_evidence_basis: String,
    writer_decision: String,
}

struct MonacoMachineEntry {
    name: String,
    directory: PathBuf,
    evidence: pms_monaco::MonacoMachineEvidence,
}

/// Finds `<root>/tele/<machine>/` directories next to the patient folders.
fn discover_monaco_machines(root: &Path) -> Vec<MonacoMachineEntry> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut machines = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !name.eq_ignore_ascii_case("tele") || !entry.path().is_dir() {
            continue;
        }
        let Ok(machine_dirs) = fs::read_dir(entry.path()) else {
            continue;
        };
        for machine_dir in machine_dirs.flatten() {
            if !machine_dir.path().is_dir() {
                continue;
            }
            let Some(machine_name) = machine_dir.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if let Ok(evidence) = pms_monaco::probe_monaco_machine_evidence(&machine_dir.path()) {
                machines.push(MonacoMachineEntry {
                    name: machine_name,
                    directory: machine_dir.path(),
                    evidence,
                });
            }
        }
    }
    machines
}

/// TEL stores the machine as `<name>:<mode>` (for example `Axesse9472:Monaco`)
/// while the `tele/` directory is named just `Axesse9472`.
fn normalize_monaco_machine_name(value: &str) -> String {
    value.split(':').next().unwrap_or(value).trim().to_string()
}

fn resolve_machine_evidence(
    machines: &[MonacoMachineEntry],
    case_dir: &Path,
    plans: &[MonacoPlanSummary],
) -> MonacoMachineEvidenceSummary {
    let plan_machine = plans.iter().find_map(|plan| {
        let plan_dir = case_dir.join("plan").join(&plan.folder_name);
        let (machine_name, _energy) = parse_monaco_tel_machine(&plan_dir);
        (!machine_name.trim().is_empty()).then_some(machine_name)
    });
    let mut summary = MonacoMachineEvidenceSummary {
        status: "unavailable".to_string(),
        machine_name_in_plan: plan_machine.clone().unwrap_or_default(),
        writer_decision: "asymx-omitted-to-match-monaco-dicom-export".to_string(),
        x_jaws: "not-evaluated".to_string(),
        ..Default::default()
    };
    if machines.is_empty() {
        summary.x_jaw_evidence_basis =
            "no tele/<machine> directory was found beside the patient folders".to_string();
        return summary;
    }

    let matched = plan_machine
        .as_deref()
        .and_then(|name| {
            let normalized = normalize_monaco_machine_name(name);
            machines
                .iter()
                .find(|machine| machine.name.eq_ignore_ascii_case(name))
                .map(|machine| (machine, "machine-name"))
                .or_else(|| {
                    machines
                        .iter()
                        .find(|machine| {
                            normalize_monaco_machine_name(&machine.name)
                                .eq_ignore_ascii_case(&normalized)
                        })
                        .map(|machine| (machine, "machine-name"))
                })
        })
        .or_else(|| (machines.len() == 1).then(|| (&machines[0], "single-machine-fallback")));
    let Some((machine, matched_by)) = matched else {
        summary.x_jaw_evidence_basis = format!(
            "plan machine '{}' did not match any of {} tele directories",
            plan_machine.unwrap_or_default(),
            machines.len()
        );
        return summary;
    };

    let evidence = &machine.evidence;
    summary.status = "available".to_string();
    summary.matched_machine_directory = machine.directory.display().to_string();
    summary.matched_by = matched_by.to_string();
    summary.source_member = evidence
        .mlc_geometry
        .as_ref()
        .map(|geometry| geometry.member_path.clone())
        .unwrap_or_default();
    summary.mlc_type = evidence
        .mlc_geometry
        .as_ref()
        .map(|geometry| geometry.mlc_type.clone())
        .unwrap_or_default();
    summary.mlc_format_version = evidence
        .mlc_geometry
        .as_ref()
        .map(|geometry| geometry.format_version);
    summary.p_jaw_plane_position_native = evidence.p_jaw_plane_position_native;
    summary.t_jaw_plane_position_native = evidence.t_jaw_plane_position_native;
    summary.p_jaw_transmission_native = evidence.p_jaw_transmission_native;
    summary.t_jaw_transmission_native = evidence.t_jaw_transmission_native;
    summary.nominal_energy_native = evidence.nominal_energy_native;
    summary.x_jaws = evidence.x_jaw_evidence.clone();
    summary.x_jaw_evidence_basis = evidence.x_jaw_evidence_basis.clone();
    summary
}

pub fn export_monaco_directory(
    input_dir: &Path,
    output_root: &Path,
    options: &ExportOptions,
    progress: &dyn Fn(&str),
) -> Result<u8, String> {
    if !input_dir.is_dir() {
        return Err(format!(
            "Monaco export input {} is not a directory.",
            input_dir.display()
        ));
    }

    let case_dirs = collect_case_dirs(input_dir)?;
    if case_dirs.is_empty() {
        return Err(format!(
            "No Monaco case directory found under {}.",
            input_dir.display()
        ));
    }

    let mut selected_cases = Vec::new();
    for case_dir in case_dirs {
        let case = parse_case(&case_dir)?;
        let patient_id = case
            .patient
            .as_ref()
            .map(|patient| patient.patient_id.as_str())
            .unwrap_or_default();
        if options.patient_is_selected(patient_id, &case.folder_name) {
            selected_cases.push((case_dir, case));
        }
    }
    if selected_cases.is_empty() {
        return Err(format!(
            "No Monaco case under {} matched the requested patient filter.",
            input_dir.display()
        ));
    }

    fs::create_dir_all(output_root).map_err(|error| {
        format!(
            "Failed to create Monaco output root {}: {}",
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
    let want_rtplan = requested_rtplan || want_rtdose;
    let want_rtstruct = requested_rtstruct || want_rtplan;
    let want_ct = explicitly_want_ct || want_rtstruct;

    let mut summary = MonacoExportSummary {
        source: input_dir.display().to_string(),
        case_count: selected_cases.len(),
        ..Default::default()
    };
    let machine_entries = discover_monaco_machines(input_dir);

    for (case_dir, case) in selected_cases {
        let patient = case.patient.clone().unwrap_or_default();
        // Unlicensed runs are bounded per plan for every TPS, not just Pinnacle.
        if want_rtplan {
            options.enforce_unlicensed_plan_limit(case.plans.len())?;
        }
        let case_output_dir = output_root.join(case.folder_name.clone());
        fs::create_dir_all(&case_output_dir).map_err(|error| {
            format!(
                "Failed to create Monaco case output {}: {}",
                case_output_dir.display(),
                error
            )
        })?;

        let mut case_summary = MonacoCaseExportSummary {
            case_folder: case.folder_name.clone(),
            patient_id: patient.patient_id.clone(),
            patient_name: patient.patient_name.clone(),
            rtplan_status: if want_rtplan {
                "Monaco RTPLAN export requested".to_string()
            } else {
                "Monaco RTPLAN export was not requested".to_string()
            },
            rtdose_status: if want_rtdose {
                "Monaco RTDOSE export requested from verified dense or LZW-compressed u32 dose payloads"
                    .to_string()
            } else {
                "Monaco RTDOSE export was not requested".to_string()
            },
            ..Default::default()
        };
        case_summary.machine_evidence =
            resolve_machine_evidence(&machine_entries, &case_dir, &case.plans);

        if case.ct_sets.is_empty() {
            record_issue(
                &mut case_summary.blockers,
                &mut case_summary.object_issues,
                "CT",
                IssueCategory::SourceMissing,
                "no CT set directory was found",
            );
        }

        let mut ct_contexts = Vec::<(MonacoCtSetSummary, Vec<MonacoExportedSlice>)>::new();
        let mut exported_rtstruct_ct_sets = Vec::<String>::new();
        let mut exported_rtplan_folders = Vec::<String>::new();

        for ct_set in &case.ct_sets {
            let ct_dir = case_dir.join(&ct_set.folder_name);
            let exported_slices = match export_monaco_ct_set(
                &ct_dir,
                &case_output_dir,
                &case,
                &patient,
                want_ct,
                progress,
            ) {
                Ok(slices) => slices,
                Err(error) => {
                    record_export_error(
                        &mut case_summary.blockers,
                        &mut case_summary.object_issues,
                        "CT",
                        &ct_set.folder_name,
                        error,
                    );
                    continue;
                }
            };
            if exported_slices.is_empty() {
                let category = if ct_set.dcm_file_count + ct_set.ct_file_count == 0 {
                    IssueCategory::SourceMissing
                } else {
                    IssueCategory::ConversionError
                };
                record_issue(
                    &mut case_summary.blockers,
                    &mut case_summary.object_issues,
                    "CT",
                    category,
                    format!("{} has no exported CT slices", ct_set.folder_name),
                );
            }
            if want_ct {
                case_summary.ct_files += exported_slices.len();
            }
            if !exported_slices.is_empty() {
                ct_contexts.push((ct_set.clone(), exported_slices.clone()));
            }

            if want_rtstruct {
                let geometry = match parse_wc_geometry(&ct_dir) {
                    Ok(geometry) => geometry,
                    Err(error) => {
                        record_export_error(
                            &mut case_summary.blockers,
                            &mut case_summary.object_issues,
                            "RTSTRUCT",
                            &ct_set.folder_name,
                            error,
                        );
                        continue;
                    }
                };
                if exported_slices.is_empty() {
                    record_issue(
                        &mut case_summary.blockers,
                        &mut case_summary.object_issues,
                        "RTSTRUCT",
                        IssueCategory::DependencyMissing,
                        format!(
                            "{} has no readable CT DICOM slices for RTSTRUCT reference",
                            ct_set.folder_name
                        ),
                    );
                } else if geometry.contours.is_empty() {
                    let category = if ct_set.wc_file_count == 0 {
                        IssueCategory::SourceMissing
                    } else {
                        IssueCategory::ConversionError
                    };
                    record_issue(
                        &mut case_summary.blockers,
                        &mut case_summary.object_issues,
                        "RTSTRUCT",
                        category,
                        format!("{} has no decoded WC contour geometry", ct_set.folder_name),
                    );
                } else {
                    let rtstruct_path = match export_monaco_rtstruct(
                        &case_output_dir,
                        &case,
                        &patient,
                        ct_set,
                        &geometry,
                        &exported_slices,
                    ) {
                        Ok(path) => path,
                        Err(error) => {
                            record_export_error(
                                &mut case_summary.blockers,
                                &mut case_summary.object_issues,
                                "RTSTRUCT",
                                &ct_set.folder_name,
                                error,
                            );
                            continue;
                        }
                    };
                    case_summary.rtstruct_files += 1;
                    exported_rtstruct_ct_sets.push(ct_set.folder_name.clone());
                    progress(&format!("Monaco RTSTRUCT: {}", rtstruct_path.display()));
                }
            }
        }

        if want_rtplan {
            if case.plans.is_empty() {
                record_issue(
                    &mut case_summary.blockers,
                    &mut case_summary.object_issues,
                    "RTPLAN",
                    IssueCategory::SourceMissing,
                    "no Monaco plan directory was found for RTPLAN export",
                );
            }
            for plan in &case.plans {
                if plan.hyp_file.is_none() || plan.tel_file_count == 0 {
                    record_issue(
                        &mut case_summary.blockers,
                        &mut case_summary.object_issues,
                        "RTPLAN",
                        IssueCategory::SourceMissing,
                        format!("{} has no HYP or TEL source payload", plan.folder_name),
                    );
                    continue;
                }
                let Some((ct_set, slices)) = select_monaco_plan_ct_context(plan, &ct_contexts)
                else {
                    let category = if ct_contexts.is_empty() {
                        IssueCategory::DependencyMissing
                    } else {
                        IssueCategory::ConversionError
                    };
                    record_issue(
                        &mut case_summary.blockers,
                        &mut case_summary.object_issues,
                        "RTPLAN",
                        category,
                        format!(
                            "{} has no readable CT context for RTPLAN export",
                            plan.folder_name
                        ),
                    );
                    continue;
                };
                if !exported_rtstruct_ct_sets.contains(&ct_set.folder_name) {
                    record_issue(
                        &mut case_summary.blockers,
                        &mut case_summary.object_issues,
                        "RTPLAN",
                        IssueCategory::DependencyMissing,
                        format!(
                            "{} RTPLAN export skipped: referenced RTSTRUCT was not written",
                            plan.folder_name
                        ),
                    );
                    continue;
                }
                let plan_dir = case_dir.join("plan").join(&plan.folder_name);
                match export_monaco_rtplan(
                    &case_output_dir,
                    &case,
                    &patient,
                    plan,
                    &plan_dir,
                    ct_set,
                    slices,
                ) {
                    Ok(path) => {
                        case_summary.rtplan_files += 1;
                        exported_rtplan_folders.push(plan.folder_name.clone());
                        progress(&format!("Monaco RTPLAN: {}", path.display()));
                    }
                    Err(error) => case_summary.blockers.push(format!(
                        "{} RTPLAN export skipped: {}",
                        plan.folder_name, error
                    )),
                }
            }
            case_summary.rtplan_status = if case_summary.rtplan_files > 0 {
                format!(
                    "Monaco RTPLAN geometry-only export completed using shared RTPLAN writer; files={}",
                    case_summary.rtplan_files
                )
            } else {
                "Monaco RTPLAN export requested, but no plan had enough beam-angle and CT reference data".to_string()
            };
        }

        if want_rtdose {
            for plan in &case.plans {
                if plan.dose_file_count == 0 {
                    record_issue(
                        &mut case_summary.blockers,
                        &mut case_summary.object_issues,
                        "RTDOSE",
                        IssueCategory::SourceMissing,
                        format!("{} has no source dose payload", plan.folder_name),
                    );
                    continue;
                }
                if !exported_rtplan_folders.contains(&plan.folder_name) {
                    record_issue(
                        &mut case_summary.blockers,
                        &mut case_summary.object_issues,
                        "RTDOSE",
                        IssueCategory::DependencyMissing,
                        format!(
                            "{} RTDOSE export skipped: referenced RTPLAN was not written",
                            plan.folder_name
                        ),
                    );
                    continue;
                }
                let Some((ct_set, slices)) = select_monaco_plan_ct_context(plan, &ct_contexts)
                else {
                    case_summary.blockers.push(format!(
                        "{} RTDOSE export skipped: no readable CT context",
                        plan.folder_name
                    ));
                    continue;
                };
                let plan_dir = case_dir.join("plan").join(&plan.folder_name);
                match export_monaco_rtdose(
                    &case_output_dir,
                    &case,
                    &patient,
                    plan,
                    &plan_dir,
                    ct_set,
                    slices,
                ) {
                    Ok(path) => {
                        case_summary.rtdose_files += 1;
                        progress(&format!("Monaco RTDOSE: {}", path.display()));
                    }
                    Err(error) => case_summary.blockers.push(format!(
                        "{} RTDOSE export skipped: {}",
                        plan.folder_name, error
                    )),
                }
            }
            case_summary.rtdose_status = if case_summary.rtdose_files > 0 {
                format!(
                    "Monaco RTDOSE export completed from decoded u32 dose payload; files={}",
                    case_summary.rtdose_files
                )
            } else {
                "Monaco RTDOSE export requested, but no dense dose payload was exportable"
                    .to_string()
            };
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
        complete_issues(&case_summary.blockers, &mut case_summary.object_issues);
        use crate::conversion_outcome::check_object_output;
        check_object_output(
            "CT",
            want_ct,
            case.ct_sets
                .iter()
                .map(|ct| ct.dcm_file_count + ct.ct_file_count)
                .sum(),
            case_summary.ct_files,
            &[],
            &mut case_summary.object_issues,
        );
        check_object_output(
            "RTSTRUCT",
            want_rtstruct,
            case.ct_sets.iter().map(|ct| ct.contour_count).sum(),
            case_summary.rtstruct_files,
            &["CT"],
            &mut case_summary.object_issues,
        );
        check_object_output(
            "RTPLAN",
            want_rtplan,
            case.plans.len(),
            case_summary.rtplan_files,
            &["CT", "RTSTRUCT"],
            &mut case_summary.object_issues,
        );
        check_object_output(
            "RTDOSE",
            want_rtdose,
            case.plans.iter().map(|plan| plan.dose_file_count).sum(),
            case_summary.rtdose_files,
            &["CT", "RTPLAN"],
            &mut case_summary.object_issues,
        );
        emit_conversion_result(
            &case_summary.patient_id,
            input_dir,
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

    let summary_path = output_root.join("monaco_export_summary.json");
    fs::write(
        &summary_path,
        serde_json::to_string_pretty(&summary)
            .map_err(|error| format!("Failed to encode Monaco export summary: {}", error))?,
    )
    .map_err(|error| {
        format!(
            "Failed to write Monaco export summary {}: {}",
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
            "Monaco source detected in {}, but no DICOM RT files were exported. Summary: {}",
            input_dir.display(),
            summary_path.display()
        ));
        return Ok(u8::from(
            summary
                .cases
                .iter()
                .any(|case| has_conversion_error(&case.object_issues)),
        ));
    }

    progress(&format!(
        "Monaco export completed: CT files={}, RTSTRUCT files={}, RTPLAN files={}, RTDOSE files={}. Output directory: {}. Summary: {}",
        summary.exported_ct_files,
        summary.exported_rtstruct_files,
        summary.exported_rtplan_files,
        summary.exported_rtdose_files,
        output_root.display(),
        summary_path.display()
    ));
    Ok(u8::from(
        summary
            .cases
            .iter()
            .any(|case| has_conversion_error(&case.object_issues)),
    ))
}

fn export_monaco_ct_set(
    ct_dir: &Path,
    output_dir: &Path,
    case: &MonacoCaseInventory,
    patient: &MonacoPatientSummary,
    write_files: bool,
    progress: &dyn Fn(&str),
) -> Result<Vec<MonacoExportedSlice>, String> {
    let dicom_dir = ct_dir.join("DCMData");
    let mut files = files_with_extension(&dicom_dir, "dcm")?;
    files.sort();
    let patient_id = monaco_patient_id(case, patient);
    let ct_set_name = file_name_string(ct_dir);
    let study_instance_uid = generate_deterministic_uid(
        UID_PREFIX,
        "41",
        &[
            patient_id.clone(),
            case.folder_name.clone(),
            ct_set_name.clone(),
        ],
    );
    let series_instance_uid = generate_deterministic_uid(
        UID_PREFIX,
        "42",
        &[
            patient_id.clone(),
            case.folder_name.clone(),
            ct_set_name.clone(),
        ],
    );
    let frame_of_reference_uid = generate_deterministic_uid(
        UID_PREFIX,
        "43",
        &[
            patient_id.clone(),
            case.folder_name.clone(),
            ct_set_name.clone(),
        ],
    );

    let mut slices = Vec::<MonacoExportedSlice>::new();
    for path in files {
        let object = match open_dicom_file_lossy(&path) {
            Ok(object) => object,
            Err(_) => continue,
        };
        let source_sop_instance_uid = read_required_dicom_string(&object, tags::SOP_INSTANCE_UID)?;
        let sop_instance_uid = generate_deterministic_uid(
            UID_PREFIX,
            "40",
            &[
                patient_id.clone(),
                case.folder_name.clone(),
                ct_set_name.clone(),
                source_sop_instance_uid,
                file_name_string(&path),
            ],
        );
        let sop_class_uid = read_optional_dicom_string(&object, tags::SOP_CLASS_UID)
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| CT_IMAGE_SOP_CLASS_UID.to_string());
        let z_mm = read_slice_z_mm(&object)
            .or_else(|| z_from_dcm_path(&path))
            .unwrap_or(0.0);
        let instance_number = read_optional_dicom_string(&object, tags::INSTANCE_NUMBER)
            .and_then(|value| value.trim().parse::<i64>().ok())
            .unwrap_or(0);
        slices.push(MonacoExportedSlice {
            source_path: path,
            study_date: read_optional_dicom_string(&object, tags::STUDY_DATE).unwrap_or_default(),
            study_time: read_optional_dicom_string(&object, tags::STUDY_TIME).unwrap_or_default(),
            study_id: read_optional_dicom_string(&object, tags::STUDY_ID).unwrap_or_default(),
            sop_class_uid,
            sop_instance_uid,
            study_instance_uid: study_instance_uid.clone(),
            series_instance_uid: series_instance_uid.clone(),
            frame_of_reference_uid: frame_of_reference_uid.clone(),
            z_mm,
            instance_number,
        });
    }

    slices.sort_by(|left, right| {
        left.z_mm
            .total_cmp(&right.z_mm)
            .then_with(|| left.instance_number.cmp(&right.instance_number))
            .then_with(|| left.source_path.cmp(&right.source_path))
    });

    if write_files && !slices.is_empty() {
        let target_dir = output_dir.join("CT");
        fs::create_dir_all(&target_dir).map_err(|error| {
            format!(
                "Failed to create Monaco CT output directory {}: {}",
                target_dir.display(),
                error
            )
        })?;
        for (index, slice) in slices.iter().enumerate() {
            let mut object = open_dicom_file_lossy(&slice.source_path).map_err(|error| {
                format!(
                    "Failed to reopen Monaco CT slice {}: {}",
                    slice.source_path.display(),
                    error
                )
            })?;
            object.put(DataElement::new(
                tags::SOP_INSTANCE_UID,
                VR::UI,
                PrimitiveValue::from(slice.sop_instance_uid.clone()),
            ));
            object.put(DataElement::new(
                tags::STUDY_INSTANCE_UID,
                VR::UI,
                PrimitiveValue::from(slice.study_instance_uid.clone()),
            ));
            object.put(DataElement::new(
                tags::SERIES_INSTANCE_UID,
                VR::UI,
                PrimitiveValue::from(slice.series_instance_uid.clone()),
            ));
            object.put(DataElement::new(
                tags::FRAME_OF_REFERENCE_UID,
                VR::UI,
                PrimitiveValue::from(slice.frame_of_reference_uid.clone()),
            ));
            object.put(DataElement::new(
                tags::PATIENT_NAME,
                VR::PN,
                PrimitiveValue::from(monaco_patient_name(patient)),
            ));
            object.put(DataElement::new(
                tags::PATIENT_ID,
                VR::LO,
                PrimitiveValue::from(patient_id.clone()),
            ));
            object.put(DataElement::new(
                tags::PATIENT_BIRTH_DATE,
                VR::DA,
                PrimitiveValue::from(normalize_date(&patient.birth_date)),
            ));
            object.put(DataElement::new(
                tags::PATIENT_SEX,
                VR::CS,
                PrimitiveValue::from(normalize_patient_sex(&patient.sex)),
            ));
            object.update_meta(|meta| {
                meta.media_storage_sop_instance_uid = slice.sop_instance_uid.clone();
            });
            let output_name = format!(
                "CT.{:04}.{}.dcm",
                index + 1,
                sanitize_uid(&slice.sop_instance_uid)
            );
            object
                .write_to_file(target_dir.join(output_name))
                .map_err(|error| {
                    format!(
                        "Failed to write normalized Monaco CT slice {}: {}",
                        slice.source_path.display(),
                        error
                    )
                })?;
        }
        progress(&format!(
            "Monaco CT set {} slices={}",
            case.folder_name,
            slices.len()
        ));
    } else if slices.is_empty() {
        progress(&format!(
            "Monaco CT set {} has no readable DICOM slices for patient {}",
            ct_dir.display(),
            patient.patient_id
        ));
    }

    Ok(slices)
}

fn export_monaco_rtstruct(
    output_dir: &Path,
    case: &MonacoCaseInventory,
    patient: &MonacoPatientSummary,
    ct_set: &MonacoCtSetSummary,
    geometry: &WcGeometrySummary,
    slices: &[MonacoExportedSlice],
) -> Result<PathBuf, String> {
    let first_slice = slices
        .first()
        .ok_or_else(|| "Monaco RTSTRUCT export requires at least one CT slice".to_string())?;
    let patient_id = if patient.patient_id.trim().is_empty() {
        case.folder_name.clone()
    } else {
        patient.patient_id.clone()
    };
    let study_instance_uid = first_non_empty(
        &first_slice.study_instance_uid,
        &generate_deterministic_uid(
            UID_PREFIX,
            "41",
            &[
                patient_id.clone(),
                case.folder_name.clone(),
                ct_set.folder_name.clone(),
            ],
        ),
    );
    let series_instance_uid = first_non_empty(
        &first_slice.series_instance_uid,
        &generate_deterministic_uid(
            UID_PREFIX,
            "42",
            &[
                patient_id.clone(),
                case.folder_name.clone(),
                ct_set.folder_name.clone(),
            ],
        ),
    );
    let frame_of_reference_uid = first_non_empty(
        &first_slice.frame_of_reference_uid,
        &generate_deterministic_uid(
            UID_PREFIX,
            "43",
            &[
                patient_id.clone(),
                case.folder_name.clone(),
                ct_set.folder_name.clone(),
            ],
        ),
    );
    let struct_instance_uid = generate_deterministic_uid(
        UID_PREFIX,
        "44",
        &[
            patient_id.clone(),
            case.folder_name.clone(),
            ct_set.folder_name.clone(),
        ],
    );

    let contour_images = slices
        .iter()
        .map(|slice| ContourImageRef {
            referenced_sop_class_uid: if slice.sop_class_uid.trim().is_empty() {
                CT_IMAGE_SOP_CLASS_UID.to_string()
            } else {
                slice.sop_class_uid.clone()
            },
            referenced_sop_instance_uid: slice.sop_instance_uid.clone(),
        })
        .collect::<Vec<_>>();

    let wc_center_mm = if geometry.has_explicit_dicom_geometry {
        [0.0, 0.0]
    } else {
        ct_set.image_center_patient_mm.ok_or_else(|| {
            format!(
                "Monaco CT set {} uses legacy WC coordinates but has no readable CT image center",
                ct_set.folder_name
            )
        })?
    };

    let structure_entries = ct_set
        .structures
        .iter()
        .filter_map(|structure| {
            let contours = geometry
                .contours
                .iter()
                .filter(|contour| contour.structure_number == structure.number)
                .filter_map(|contour| build_monaco_contour_entry(contour, slices, wc_center_mm))
                .collect::<Vec<_>>();
            if contours.is_empty() {
                return None;
            }
            Some(StructureEntry {
                roi_number: usize::try_from(structure.number.max(1)).unwrap_or(1),
                roi_name: structure.name.clone(),
                roi_display_color: structure.color_rgb.map(|color| color.to_vec()),
                generation_algorithm: "SEMIAUTOMATIC".to_string(),
                referenced_frame_of_reference_uid: frame_of_reference_uid.clone(),
                roi_volume: structure.volume_hint.map(|value| format_float(value)),
                populate_observation_fields: false,
                observation_number: usize::try_from(structure.number.max(1)).unwrap_or(1),
                interpreted_type: normalize_monaco_roi_type(&structure.interpreted_type),
                roi_interpreter: String::new(),
                contours,
            })
        })
        .collect::<Vec<_>>();

    if structure_entries.is_empty() {
        return Err(format!(
            "Monaco CT set {} produced no RTSTRUCT structures with contours",
            ct_set.folder_name
        ));
    }

    let output_file = output_dir.join(format!("RS.{}.dcm", struct_instance_uid));
    let (study_date, study_time) = monaco_slice_study_datetime(first_slice, patient);
    let request = WriteRtStructRequest {
        structure_set_date: None,
        structure_set_time: None,
        output_file: output_file.to_string_lossy().to_string(),
        struct_instance_uid: struct_instance_uid.clone(),
        struct_series_instance_uid: struct_instance_uid,
        instance_creation_date: current_date_yyyymmdd(),
        instance_creation_time: "000000".to_string(),
        study_date,
        study_time,
        patient_name: monaco_patient_name(patient),
        patient_id,
        patient_birth_date: normalize_date(&patient.birth_date),
        patient_sex: normalize_patient_sex(&patient.sex),
        referring_physician_name: String::new(),
        physicians_of_record: String::new(),
        study_description: ct_set.description.clone(),
        structure_set_label: ct_set.folder_name.clone(),
        study_id: monaco_study_id(first_slice, case),
        manufacturer_model_name: "Monaco".to_string(),
        software_versions: Vec::new(),
        study_instance_uid: study_instance_uid.clone(),
        referenced_study_instance_uid: study_instance_uid,
        frame_of_reference_uid,
        referenced_series_instance_uid: series_instance_uid,
        structure_set_name: "MonacoContours".to_string(),
        series_number: "1".to_string(),
        contour_images,
        structure_entries,
    };
    write_rtstruct_file(&request)?;
    Ok(output_file)
}

fn select_monaco_plan_ct_context<'a>(
    plan: &MonacoPlanSummary,
    contexts: &'a [(MonacoCtSetSummary, Vec<MonacoExportedSlice>)],
) -> Option<(&'a MonacoCtSetSummary, &'a [MonacoExportedSlice])> {
    let target = plan.ct_set_label.trim().to_ascii_lowercase();
    if !target.is_empty() {
        if let Some((ct_set, slices)) = contexts.iter().find(|(ct_set, _)| {
            let name = ct_set.folder_name.trim().to_ascii_lowercase();
            name == target || name.ends_with(&target) || name.replace('~', "") == target
        }) {
            return Some((ct_set, slices.as_slice()));
        }
    }
    contexts
        .first()
        .map(|(ct_set, slices)| (ct_set, slices.as_slice()))
}

/// A decoded Monaco dose grid with its final DICOM patient-frame geometry.
struct MonacoDecodedDoseGrid {
    values: Vec<f64>,
    dimensions: [usize; 3],
    spacing_mm: [f64; 3],
    image_position_patient: [f64; 3],
    image_orientation_patient: Vec<f64>,
    dose_grid_origin_mm: [f64; 3],
    software_version: String,
}

fn decode_monaco_dose_grid(
    dose_path: &Path,
    ct_set: &MonacoCtSetSummary,
) -> Result<MonacoDecodedDoseGrid, String> {
    let bytes = fs::read(dose_path).map_err(|error| {
        format!(
            "Failed to read Monaco dose payload {}: {}",
            dose_path.display(),
            error
        )
    })?;
    let parsed = parse_monaco_dose_payload_bytes(&bytes);
    let dense_encoding = parsed.dense_encoding.as_deref().ok_or_else(|| {
        format!(
            "dose payload {} is not a supported Monaco dense dose format",
            dose_path.display()
        )
    })?;
    let grid = parsed
        .grid
        .as_ref()
        .ok_or_else(|| "Monaco dose payload has no grid header".to_string())?;
    let scale = parsed
        .dose_scale
        .ok_or_else(|| "Monaco dose payload has no dose scale".to_string())?;
    let dense_payload = decode_monaco_dense_payload(&bytes, &parsed)?;
    let mut values = dense_payload
        .chunks_exact(4)
        .map(|chunk| u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) as f64 * scale)
        .collect::<Vec<_>>();
    if values.len() != grid.voxel_count {
        return Err(format!(
            "Monaco dense dose voxel count mismatch: expected {} but decoded {}",
            grid.voxel_count,
            values.len()
        ));
    }
    let spacing_mm = grid.spacing_mm_from_extent;
    let dimensions = grid.dimensions;
    let patient_position = first_non_empty(&ct_set.patient_position, "HFS");
    let image_orientation_patient = monaco_dose_orientation(&patient_position)?;
    let monaco6 = dense_encoding == "monaco6_lzw_u32_be_scaled";
    let mut image_position_patient =
        build_monaco_dose_first_center_mm(grid, dense_encoding == "u32_be_scaled");
    let mut dose_grid_origin_mm = grid.origin_candidate_raw;
    let dose_coordinate_center_mm = if monaco6 {
        [0.0, 0.0]
    } else {
        ct_set.image_center_patient_mm.ok_or_else(|| {
            format!(
                "Monaco 5 dose for CT set {} has no readable CT image center",
                ct_set.folder_name
            )
        })?
    };
    image_position_patient = normalize_monaco_dose_grid(
        &mut values,
        dimensions,
        spacing_mm,
        image_position_patient,
        &image_orientation_patient,
        dose_coordinate_center_mm,
    )?;
    dose_grid_origin_mm[0] += dose_coordinate_center_mm[0];
    dose_grid_origin_mm[1] = dose_coordinate_center_mm[1] - dose_grid_origin_mm[1];
    Ok(MonacoDecodedDoseGrid {
        values,
        dimensions,
        spacing_mm,
        image_position_patient,
        image_orientation_patient,
        dose_grid_origin_mm,
        software_version: if monaco6 {
            "Monaco 6 LZW dose export".to_string()
        } else {
            "Monaco 5 dense dose export".to_string()
        },
    })
}

/// Sample a decoded dose grid at a patient-frame point in mm.
///
/// Returns `None` when the point is outside the grid or does not land on a
/// voxel center, so callers never publish an interpolated value.
fn sample_monaco_dose_grid(grid: &MonacoDecodedDoseGrid, point_mm: [f64; 3]) -> Option<f64> {
    let orientation = &grid.image_orientation_patient;
    if orientation.len() < 6 {
        return None;
    }
    let row_direction = [orientation[0], orientation[1], orientation[2]];
    let column_direction = [orientation[3], orientation[4], orientation[5]];
    let normal = [
        row_direction[1] * column_direction[2] - row_direction[2] * column_direction[1],
        row_direction[2] * column_direction[0] - row_direction[0] * column_direction[2],
        row_direction[0] * column_direction[1] - row_direction[1] * column_direction[0],
    ];
    let delta = [
        point_mm[0] - grid.image_position_patient[0],
        point_mm[1] - grid.image_position_patient[1],
        point_mm[2] - grid.image_position_patient[2],
    ];
    let dot = |left: [f64; 3], right: [f64; 3]| {
        left[0] * right[0] + left[1] * right[1] + left[2] * right[2]
    };
    let coordinate_index = dot(delta, row_direction) / grid.spacing_mm[0];
    let row_index = dot(delta, column_direction) / grid.spacing_mm[1];
    let frame_index = dot(delta, normal) / grid.spacing_mm[2];
    let to_index = |value: f64, limit: usize| {
        let rounded = value.round();
        if (value - rounded).abs() > 0.01 || rounded < 0.0 || rounded > (limit as f64) - 1.0 {
            None
        } else {
            Some(rounded as usize)
        }
    };
    let [dim_x, dim_y, dim_z] = grid.dimensions;
    let column = to_index(coordinate_index, dim_x)?;
    let row = to_index(row_index, dim_y)?;
    let frame = to_index(frame_index, dim_z)?;
    grid.values
        .get((frame * dim_y + row) * dim_x + column)
        .copied()
}

fn export_monaco_rtdose(
    output_dir: &Path,
    case: &MonacoCaseInventory,
    patient: &MonacoPatientSummary,
    plan: &MonacoPlanSummary,
    plan_dir: &Path,
    ct_set: &MonacoCtSetSummary,
    slices: &[MonacoExportedSlice],
) -> Result<PathBuf, String> {
    let first_slice = slices
        .first()
        .ok_or_else(|| "Monaco RTDOSE export requires at least one CT slice".to_string())?;
    let dose_path = find_monaco_dense_dose_file(plan_dir)?;
    let grid = decode_monaco_dose_grid(&dose_path, ct_set)?;
    let dimensions = grid.dimensions;
    let spacing_mm = grid.spacing_mm;
    let image_position_patient = grid.image_position_patient;
    let image_orientation_patient = grid.image_orientation_patient.clone();
    let dose_grid_origin_mm = grid.dose_grid_origin_mm;
    let software_version = grid.software_version.clone();

    let patient_id = monaco_patient_id(case, patient);
    let struct_instance_uid = monaco_struct_instance_uid(&patient_id, case, ct_set);
    let plan_instance_uid = if plan.mapped_dicom_uid.trim().is_empty() {
        generate_deterministic_uid(
            UID_PREFIX,
            "45",
            &[
                patient_id.clone(),
                case.folder_name.clone(),
                plan.folder_name.clone(),
                plan.plan_label.clone(),
            ],
        )
    } else {
        plan.mapped_dicom_uid.clone()
    };
    let study_instance_uid = first_non_empty(
        &first_slice.study_instance_uid,
        &generate_deterministic_uid(
            UID_PREFIX,
            "41",
            &[
                patient_id.clone(),
                case.folder_name.clone(),
                ct_set.folder_name.clone(),
            ],
        ),
    );
    let frame_of_reference_uid = first_non_empty(
        &first_slice.frame_of_reference_uid,
        &generate_deterministic_uid(
            UID_PREFIX,
            "43",
            &[
                patient_id.clone(),
                case.folder_name.clone(),
                ct_set.folder_name.clone(),
            ],
        ),
    );
    let dose_instance_uid = generate_deterministic_uid(
        UID_PREFIX,
        "46",
        &[
            patient_id.clone(),
            case.folder_name.clone(),
            plan.folder_name.clone(),
            dose_path.display().to_string(),
        ],
    );

    let patient_position = first_non_empty(&ct_set.patient_position, "HFS");
    let image_orientation_patient_override = Some(image_orientation_patient.clone());
    let output_file = output_dir.join(format!("RD.{}.dcm", dose_instance_uid));
    let pixel_data_output_path = output_dir.join(format!(".monaco-dose-{}.bin", dose_instance_uid));
    let request = WriteRtDoseRequest {
        output_file: output_file.to_string_lossy().to_string(),
        dose_instance_uid,
        instance_creation_date: current_date_yyyymmdd(),
        study_date: monaco_slice_study_datetime(first_slice, patient).0,
        study_time: monaco_slice_study_datetime(first_slice, patient).1,
        manufacturer_model_name: "Monaco".to_string(),
        software_versions: vec![software_version],
        physicians_of_record: String::new(),
        patient_name: monaco_patient_name(patient),
        patient_birth_date: normalize_date(&patient.birth_date),
        patient_id,
        patient_sex: normalize_patient_sex(&patient.sex),
        slice_thickness: spacing_mm[2],
        study_instance_uid,
        frame_of_reference_uid,
        study_id: monaco_study_id(first_slice, case),
        image_position_patient: image_position_patient.to_vec(),
        image_orientation_patient,
        prepare_request: PrepareRtDoseRequest {
            patient_position,
            internal_anchor_mode: false,
            image_orientation_patient_override,
            referenced_rtplan_sop_instance_uid: plan_instance_uid,
            referenced_struct_sop_instance_uid: Some(struct_instance_uid),
            dose_summation_type: "PLAN".to_string(),
            // Monaco's own export declares ROI density overrides.
            tissue_heterogeneity_correction: "ROI_OVERRIDE".to_string(),
            fraction_group_number: Some(1),
            dimensions,
            spacing_mm,
            image_position_patient,
            dose_grid_origin_cm: [
                dose_grid_origin_mm[0] / 10.0,
                dose_grid_origin_mm[1] / 10.0,
                dose_grid_origin_mm[2] / 10.0,
            ],
            dose_grid_spacing_cm: [
                spacing_mm[0] / 10.0,
                spacing_mm[1] / 10.0,
                spacing_mm[2] / 10.0,
            ],
            pixel_data_output_path: pixel_data_output_path.to_string_lossy().to_string(),
            trial_prescription_dose: plan.dose_norm_ref_value,
            trial_prescription_percent: plan.dose_norm_ref_percent,
            beams: Vec::new(),
        },
    };
    export_preordered_rtdose_f64(&request, &grid.values)?;
    let _ = fs::remove_file(pixel_data_output_path);
    Ok(output_file)
}

/// The source CT Study ID, so every generated RT object matches the study the
/// slices keep. Falls back to the case folder when the source has none.
fn monaco_study_id(slice: &MonacoExportedSlice, case: &MonacoCaseInventory) -> String {
    let study_id = slice.study_id.trim();
    if study_id.is_empty() {
        case.folder_name.clone()
    } else {
        study_id.to_string()
    }
}

/// Per-fraction dose at the beam dose reference point.
///
/// Monaco stores beam-specific dose grids as `tel.<plan>.dose.<beam>`; the
/// reference dose is the grid value at the isocenter divided by the planned
/// fraction count, which reproduces the native export's `BeamDose`.
fn beam_reference_dose_gy(
    plan_dir: &Path,
    ct_set: &MonacoCtSetSummary,
    beam_number: usize,
    point_mm: Option<&[f64]>,
    number_of_fractions: f64,
) -> Option<f64> {
    let point = point_mm?;
    if point.len() < 3 || !number_of_fractions.is_finite() || number_of_fractions <= 0.0 {
        return None;
    }
    let path = find_monaco_beam_dose_file(plan_dir, beam_number)?;
    let grid = decode_monaco_dose_grid(&path, ct_set).ok()?;
    let total_dose = sample_monaco_dose_grid(&grid, [point[0], point[1], point[2]])?;
    let beam_dose = total_dose / number_of_fractions;
    (beam_dose.is_finite() && beam_dose > 0.0).then_some(beam_dose)
}

fn find_monaco_beam_dose_file(plan_dir: &Path, beam_number: usize) -> Option<PathBuf> {
    let suffix = format!(".dose.{beam_number}");
    let mut matches = fs::read_dir(plan_dir)
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .map(|name| {
                        let lower = name.to_ascii_lowercase();
                        lower.starts_with("tel.") && lower.ends_with(&suffix)
                    })
                    .unwrap_or(false)
        })
        .collect::<Vec<_>>();
    matches.sort();
    matches.into_iter().next()
}

fn find_monaco_dense_dose_file(plan_dir: &Path) -> Result<PathBuf, String> {
    let mut candidates = fs::read_dir(plan_dir)
        .map_err(|error| {
            format!(
                "Failed to read Monaco plan directory {}: {}",
                plan_dir.display(),
                error
            )
        })?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .map(|name| name.eq_ignore_ascii_case("dose.1"))
                    .unwrap_or(false)
        })
        .collect::<Vec<_>>();
    candidates.sort();
    candidates
        .into_iter()
        .next()
        .ok_or_else(|| format!("no dose.1 payload found in {}", plan_dir.display()))
}

fn build_monaco_dose_first_center_mm(
    grid: &MonacoDoseGridHeader,
    extent_includes_cell_width: bool,
) -> [f64; 3] {
    let spacing = grid.spacing_mm_from_extent;
    let half_voxel = if extent_includes_cell_width { 0.5 } else { 0.0 };
    [
        grid.origin_candidate_raw[0] - grid.extent_mm[0] / 2.0 + spacing[0] * half_voxel,
        grid.origin_candidate_raw[1] - grid.extent_mm[1] / 2.0 + spacing[1] * half_voxel,
        grid.origin_candidate_raw[2] - grid.extent_mm[2] / 2.0 + spacing[2] * half_voxel,
    ]
}

fn normalize_monaco_dose_grid(
    values: &mut [f64],
    dimensions: [usize; 3],
    spacing_mm: [f64; 3],
    monaco_first_center_mm: [f64; 3],
    image_orientation_patient: &[f64],
    coordinate_center_mm: [f64; 2],
) -> Result<[f64; 3], String> {
    let [dim_x, dim_y, dim_z] = dimensions;
    let expected_count = dim_x
        .checked_mul(dim_y)
        .and_then(|value| value.checked_mul(dim_z))
        .ok_or_else(|| "Monaco 6 dose dimensions overflow usize".to_string())?;
    if values.len() != expected_count {
        return Err(format!(
            "Monaco dose grid size mismatch: expected {} values but found {}",
            expected_count,
            values.len()
        ));
    }
    let target_x_sign = image_orientation_patient
        .first()
        .copied()
        .unwrap_or_default();
    let target_y_sign = image_orientation_patient
        .get(4)
        .copied()
        .unwrap_or_default();
    if target_x_sign.abs() != 1.0 || target_y_sign.abs() != 1.0 {
        return Err(format!(
            "unsupported Monaco dose orientation {:?}",
            image_orientation_patient
        ));
    }

    let reverse_x = target_x_sign < 0.0;
    let reverse_y = target_y_sign > 0.0;
    let reverse_z = target_x_sign * target_y_sign < 0.0;
    if reverse_x {
        for row in values.chunks_exact_mut(dim_x) {
            row.reverse();
        }
    }
    if reverse_y {
        let plane_size = dim_x * dim_y;
        for z in 0..dim_z {
            let plane_start = z * plane_size;
            for y in 0..(dim_y / 2) {
                let opposite_y = dim_y - 1 - y;
                for x in 0..dim_x {
                    values.swap(
                        plane_start + y * dim_x + x,
                        plane_start + opposite_y * dim_x + x,
                    );
                }
            }
        }
    }
    if reverse_z {
        let plane_size = dim_x * dim_y;
        for z in 0..(dim_z / 2) {
            let opposite_z = dim_z - 1 - z;
            for offset in 0..plane_size {
                values.swap(z * plane_size + offset, opposite_z * plane_size + offset);
            }
        }
    }

    let monaco_last_center_mm = [
        monaco_first_center_mm[0] + spacing_mm[0] * dim_x.saturating_sub(1) as f64,
        monaco_first_center_mm[1] + spacing_mm[1] * dim_y.saturating_sub(1) as f64,
        monaco_first_center_mm[2] + spacing_mm[2] * dim_z.saturating_sub(1) as f64,
    ];
    Ok([
        coordinate_center_mm[0]
            + if reverse_x {
                monaco_last_center_mm[0]
            } else {
                monaco_first_center_mm[0]
            },
        coordinate_center_mm[1]
            + if reverse_y {
                -monaco_last_center_mm[1]
            } else {
                -monaco_first_center_mm[1]
            },
        if reverse_z {
            monaco_last_center_mm[2]
        } else {
            monaco_first_center_mm[2]
        },
    ])
}

fn export_monaco_rtplan(
    output_dir: &Path,
    case: &MonacoCaseInventory,
    patient: &MonacoPatientSummary,
    plan: &MonacoPlanSummary,
    plan_dir: &Path,
    ct_set: &MonacoCtSetSummary,
    slices: &[MonacoExportedSlice],
) -> Result<PathBuf, String> {
    let first_slice = slices
        .first()
        .ok_or_else(|| "Monaco RTPLAN export requires at least one CT slice".to_string())?;
    let patient_id = monaco_patient_id(case, patient);
    let plan_instance_uid = if plan.mapped_dicom_uid.trim().is_empty() {
        generate_deterministic_uid(
            UID_PREFIX,
            "45",
            &[
                patient_id.clone(),
                case.folder_name.clone(),
                plan.folder_name.clone(),
                plan.plan_label.clone(),
            ],
        )
    } else {
        plan.mapped_dicom_uid.clone()
    };
    let struct_instance_uid = monaco_struct_instance_uid(&patient_id, case, ct_set);
    let study_instance_uid = first_non_empty(
        &first_slice.study_instance_uid,
        &generate_deterministic_uid(
            UID_PREFIX,
            "41",
            &[
                patient_id.clone(),
                case.folder_name.clone(),
                ct_set.folder_name.clone(),
            ],
        ),
    );
    let frame_of_reference_uid = first_non_empty(
        &first_slice.frame_of_reference_uid,
        &generate_deterministic_uid(
            UID_PREFIX,
            "43",
            &[
                patient_id.clone(),
                case.folder_name.clone(),
                ct_set.folder_name.clone(),
            ],
        ),
    );
    let output_file = output_dir.join(format!("RP.{}.dcm", plan_instance_uid));
    let (study_date, study_time) = monaco_slice_study_datetime(first_slice, patient);
    let patient_position = first_non_empty(&ct_set.patient_position, "HFS");
    let iso_center =
        parse_monaco_tel_iso_center(plan_dir, ct_set).unwrap_or_else(|| vec![0.0, 0.0, 0.0]);
    let beam_definitions = parse_monaco_hyp_beam_definitions(plan_dir)?;
    if beam_definitions.is_empty() {
        return Err("no Monaco BEAMDEF entries were decoded from the HYP file".to_string());
    }
    let tel_geometry = parse_monaco_tel_plan_geometry(plan_dir, &beam_definitions)?;
    let leaf_pairs = build_monaco_tel_leaf_pairs(&tel_geometry.leaf_boundaries_mm)?;
    let (machine_name, energy_name) = parse_monaco_tel_machine(plan_dir);
    let prescription_name = "Rx".to_string();
    let prescription_dose = plan
        .hyp_prescription_dose_gy
        .map(|dose_gy| dose_gy * 100.0)
        .or(plan.dose_norm_ref_value)
        .unwrap_or(0.0);
    let number_of_fractions =
        plan.hyp_fraction_count
            .filter(|value| *value > 0)
            .ok_or_else(|| "Monaco HYP has no valid !FRACTIONS value".to_string())? as f64;
    let dose_reference_point = (iso_center.len() >= 3).then(|| iso_center[..3].to_vec());
    let beams = beam_definitions
        .iter()
        .zip(tel_geometry.beams.iter())
        .enumerate()
        .map(|(index, (definition, tel_beam))| {
            let beam_dose_gy = beam_reference_dose_gy(
                plan_dir,
                ct_set,
                index + 1,
                dose_reference_point.as_deref(),
                number_of_fractions,
            );
            build_monaco_beam_input(
                index,
                definition,
                tel_beam,
                &machine_name,
                &energy_name,
                &prescription_name,
                prescription_dose,
                beam_dose_gy,
            )
        })
        .collect::<Result<Vec<_>, _>>()?;

    let label = if plan.plan_label.trim().is_empty() {
        plan.folder_name.clone()
    } else {
        plan.plan_label.clone()
    };
    let request = WriteRtPlanRequest {
        output_file: output_file.to_string_lossy().to_string(),
        plan_instance_uid,
        struct_instance_uid,
        instance_creation_date: current_date_yyyymmdd(),
        study_date,
        study_time,
        rtplan_date: plan.plan_saved_date.clone(),
        rtplan_time: plan.plan_saved_time.clone(),
        operators_name: String::new(),
        approval_status: String::new(),
        rtplan_intent: String::new(),
        software_versions: vec!["Monaco".to_string()],
        physicians_of_record: String::new(),
        patient_name: monaco_patient_name(patient),
        patient_id,
        patient_birth_date: normalize_date(&patient.birth_date),
        patient_sex: normalize_patient_sex(&patient.sex),
        study_id: monaco_study_id(first_slice, case),
        study_instance_uid,
        frame_of_reference_uid,
        rtplan_label: label.clone(),
        rtplan_name: label,
        rtplan_description: plan.anatomy.clone(),
        prepare_request: PrepareRtPlanRequest {
            patient_position,
            iso_center: iso_center.clone(),
            _machine_name: None,
            _machine_version_timestamp: None,
            machine_type: Some("Elekta Monaco".to_string()),
            leaf_pairs,
            photon_energies: vec![PhotonEnergy {
                name: energy_name,
                dose_per_mu_at_calibration: 0.0,
            }],
            prescriptions: vec![Prescription {
                name: prescription_name,
                number_of_fractions,
                dose_value: if prescription_dose > 0.0 {
                    Some(prescription_dose)
                } else {
                    None
                },
                dose_volume: None,
                dose_absolute_volume: None,
                prescription_type: None,
                relative_prescription_level: plan.dose_norm_ref_percent,
                referenced_roi_number: None,
            }],
            points: vec![PointEntry {
                name: "ISO".to_string(),
                refpoint: iso_center,
            }],
            dose_reference_points: dose_reference_point
                .map(|coordinates_mm| {
                    vec![DoseReferencePoint {
                        reference_type: "TARGET".to_string(),
                        coordinates_mm,
                    }]
                })
                .unwrap_or_default(),
            beams,
        },
    };
    let response = export_rtplan(&request)?;
    if response.beam_count == 0 {
        return Err("shared RTPLAN writer prepared zero Monaco beams".to_string());
    }
    Ok(output_file)
}

fn build_monaco_contour_entry(
    contour: &MonacoContourGeometry,
    slices: &[MonacoExportedSlice],
    wc_center_mm: [f64; 2],
) -> Option<ContourEntry> {
    if contour.points_mm.len() < 3 {
        return None;
    }
    let matched_slice = slices.iter().min_by(|left, right| {
        (left.z_mm - contour.z_mm)
            .abs()
            .total_cmp(&(right.z_mm - contour.z_mm).abs())
    })?;
    let mut contour_data = Vec::<String>::with_capacity(contour.points_mm.len() * 3);
    for point in &contour.points_mm {
        let projected = project_monaco_wc_point_to_dicom(*point, wc_center_mm);
        contour_data.push(format_float(projected[0]));
        contour_data.push(format_float(projected[1]));
        contour_data.push(format_float(matched_slice.z_mm));
    }
    Some(ContourEntry {
        geometric_type: "CLOSED_PLANAR".to_string(),
        number_of_points: contour.points_mm.len(),
        contour_data,
        referenced_sop_class_uid: if matched_slice.sop_class_uid.trim().is_empty() {
            CT_IMAGE_SOP_CLASS_UID.to_string()
        } else {
            matched_slice.sop_class_uid.clone()
        },
        referenced_sop_instance_uid: Some(matched_slice.sop_instance_uid.clone()),
    })
}

fn monaco_patient_id(case: &MonacoCaseInventory, patient: &MonacoPatientSummary) -> String {
    if patient.patient_id.trim().is_empty() {
        case.folder_name.clone()
    } else {
        patient.patient_id.clone()
    }
}

fn monaco_struct_instance_uid(
    patient_id: &str,
    case: &MonacoCaseInventory,
    ct_set: &MonacoCtSetSummary,
) -> String {
    generate_deterministic_uid(
        UID_PREFIX,
        "44",
        &[
            patient_id.to_string(),
            case.folder_name.clone(),
            ct_set.folder_name.clone(),
        ],
    )
}

fn parse_monaco_hyp_beam_definitions(
    plan_dir: &Path,
) -> Result<Vec<MonacoHypBeamDefinition>, String> {
    let mut hyp_files = files_with_extension(plan_dir, "hyp")?;
    hyp_files.sort();
    let path = hyp_files
        .first()
        .ok_or_else(|| format!("no Monaco HYP file found in {}", plan_dir.display()))?;
    let text = fs::read_to_string(path)
        .map_err(|error| format!("Failed to read {}: {}", path.display(), error))?;
    Ok(parse_monaco_hyp_beam_definition_text(&text))
}

fn parse_monaco_tel_plan_geometry(
    plan_dir: &Path,
    definitions: &[MonacoHypBeamDefinition],
) -> Result<MonacoTelPlanGeometry, String> {
    let lines = read_first_monaco_tel_lines(plan_dir)?;
    parse_monaco_tel_plan_geometry_lines(&lines, definitions)
}

fn parse_monaco_tel_iso_center(plan_dir: &Path, ct_set: &MonacoCtSetSummary) -> Option<Vec<f64>> {
    let lines = read_first_monaco_tel_lines(plan_dir).ok()?;
    for (index, line) in lines.iter().enumerate() {
        if line.trim() != "DRP" {
            continue;
        }
        for candidate in lines.iter().skip(index + 1).take(12) {
            let values = parse_coordinate_values(std::slice::from_ref(candidate));
            if values.len() >= 4 && values[0].abs() <= 0.000001 {
                return project_monaco_iso_center([values[1], values[2], values[3]], ct_set);
            }
        }
    }
    None
}

fn project_monaco_iso_center(source: [f64; 3], ct_set: &MonacoCtSetSummary) -> Option<Vec<f64>> {
    if ct_set.wc_has_explicit_dicom_geometry {
        // Monaco patient coordinates (x, y, z) map to DICOM LPS as (x, -z, y).
        // Verified against the vendor export: HYP (53.4, 137.1, -54.1) is
        // exported as IsocenterPosition (53.4, 54.1, 137.1).
        return Some(vec![source[0], -source[2], source[1]]);
    }
    let center = ct_set.image_center_patient_mm?;
    Some(vec![
        center[0] + source[0],
        center[1] - source[2],
        source[1],
    ])
}

fn parse_monaco_tel_machine(plan_dir: &Path) -> (String, String) {
    let lines = read_first_monaco_tel_lines(plan_dir).unwrap_or_default();
    for (index, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        let Some(x_index) = trimmed.find('X') else {
            continue;
        };
        let energy = trimmed[x_index + 1..]
            .chars()
            .take_while(|character| character.is_ascii_digit() || *character == '.')
            .collect::<String>();
        if energy.is_empty() {
            continue;
        }
        let machine = lines
            .iter()
            .skip(index + 1)
            .find(|candidate| !candidate.trim().is_empty())
            .map(|candidate| candidate.trim().to_string())
            .unwrap_or_else(|| "Monaco".to_string());
        return (format!("{}:Monaco", machine), energy);
    }
    ("Monaco".to_string(), "6".to_string())
}

fn read_first_monaco_tel_lines(plan_dir: &Path) -> Result<Vec<String>, String> {
    let mut paths = files_with_name_prefix(plan_dir, "tel.")?
        .into_iter()
        .filter(|path| {
            path.file_name()
                .and_then(|value| value.to_str())
                .map(|name| !name.to_ascii_lowercase().contains(".dose."))
                .unwrap_or(false)
        })
        .collect::<Vec<_>>();
    paths.sort();
    let path = paths
        .first()
        .ok_or_else(|| format!("no Monaco TEL file found in {}", plan_dir.display()))?;
    read_trimmed_lines(path)
}

fn files_with_name_prefix(root: &Path, prefix: &str) -> Result<Vec<PathBuf>, String> {
    if !root.is_dir() {
        return Ok(Vec::new());
    }
    let prefix = prefix.to_ascii_lowercase();
    let mut files = Vec::<PathBuf>::new();
    for entry in fs::read_dir(root)
        .map_err(|error| format!("Failed to read directory {}: {}", root.display(), error))?
    {
        let entry = entry.map_err(|error| {
            format!(
                "Failed to enumerate directory {}: {}",
                root.display(),
                error
            )
        })?;
        let path = entry.path();
        let name = path
            .file_name()
            .and_then(|value| value.to_str())
            .map(|value| value.to_ascii_lowercase())
            .unwrap_or_default();
        if path.is_file() && name.starts_with(&prefix) {
            files.push(path);
        }
    }
    Ok(files)
}

fn monaco_study_datetime(patient: &MonacoPatientSummary) -> (String, String) {
    let digits = patient
        .archive_date_time
        .chars()
        .filter(|character| character.is_ascii_digit())
        .collect::<String>();
    let date = digits.get(0..8).unwrap_or("").to_string();
    let time = digits.get(8..14).unwrap_or("").to_string();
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

fn monaco_slice_study_datetime(
    slice: &MonacoExportedSlice,
    patient: &MonacoPatientSummary,
) -> (String, String) {
    let date = normalize_date(&slice.study_date);
    let time = slice
        .study_time
        .chars()
        .filter(|character| character.is_ascii_digit())
        .take(6)
        .collect::<String>();
    if date.len() == 8 {
        return (
            date,
            if time.len() == 6 {
                time
            } else {
                "000000".to_string()
            },
        );
    }
    monaco_study_datetime(patient)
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

#[cfg(test)]
mod tests {
    use super::*;
    use dicom_dictionary_std::uids;
    use dicom_object::{FileMetaTableBuilder, InMemDicomObject};
    use pms_monaco::tel::parse_monaco_hyp_prescription_text;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_dir_path(prefix: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("{}-{}", prefix, stamp))
    }

    #[test]
    fn recognizes_image_only_monaco_patient_directory() {
        let root = unique_temp_dir_path("pms-monaco-image-only");
        fs::create_dir_all(root.join("1~CT1")).unwrap();
        fs::write(root.join("demographic.0001"), "Patient ID := 0001").unwrap();

        assert!(looks_like_monaco_case_dir(&root));
        assert_eq!(collect_case_dirs(&root).unwrap(), vec![root.clone()]);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn empty_monaco_patient_is_no_data_not_a_conversion_failure() {
        let root = unique_temp_dir_path("pms-monaco-no-data");
        fs::create_dir_all(root.join("1~CT1")).unwrap();
        fs::write(
            root.join("demographic.0001"),
            "line0\nline1\nFixture\nSYNTHETIC\n",
        )
        .unwrap();
        let output = unique_temp_dir_path("pms-monaco-no-data-output");
        let lines = std::sync::Mutex::new(Vec::new());
        assert_eq!(
            export_monaco_directory(&root, &output, &ExportOptions::default(), &|line| lines
                .lock()
                .unwrap()
                .push(line.to_string()))
            .unwrap(),
            0
        );
        assert!(lines
            .lock()
            .unwrap()
            .iter()
            .any(|line| line.starts_with("[conversion-result] ")
                && line.contains("\"status\":\"no_data\"")));
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(output).unwrap();
    }

    #[test]
    fn excludes_monaco_support_directory_without_demographic() {
        let root = unique_temp_dir_path("pms-monaco-support-only");
        fs::create_dir_all(root.join("plan")).unwrap();
        fs::create_dir_all(root.join("1~CT1")).unwrap();

        assert!(!looks_like_monaco_case_dir(&root));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn normalizes_modern_monaco_dose_grid_for_standard_patient_positions() {
        let cases = [
            (
                "HFS",
                vec![4.0, 5.0, 2.0, 3.0, 0.0, 1.0, 10.0, 11.0, 8.0, 9.0, 6.0, 7.0],
                [10.0, 16.0, 30.0],
            ),
            (
                "HFP",
                vec![1.0, 0.0, 3.0, 2.0, 5.0, 4.0, 7.0, 6.0, 9.0, 8.0, 11.0, 10.0],
                [11.0, 20.0, 30.0],
            ),
            (
                "FFS",
                vec![11.0, 10.0, 9.0, 8.0, 7.0, 6.0, 5.0, 4.0, 3.0, 2.0, 1.0, 0.0],
                [11.0, 16.0, 33.0],
            ),
            (
                "FFP",
                vec![6.0, 7.0, 8.0, 9.0, 10.0, 11.0, 0.0, 1.0, 2.0, 3.0, 4.0, 5.0],
                [10.0, 20.0, 33.0],
            ),
        ];

        for (patient_position, expected_values, expected_origin) in cases {
            let mut values = (0..12).map(|value| value as f64).collect::<Vec<_>>();
            let origin = normalize_monaco_dose_grid(
                &mut values,
                [2, 3, 2],
                [1.0, 2.0, 3.0],
                [10.0, -20.0, 30.0],
                &monaco_dose_orientation(patient_position).unwrap(),
                [0.0, 0.0],
            )
            .unwrap();

            assert_eq!(values, expected_values, "{} values", patient_position);
            assert_eq!(origin, expected_origin, "{} origin", patient_position);
        }
    }

    #[test]
    fn normalizes_legacy_monaco_dose_grid_around_ct_image_center() {
        let mut values = (0..12).map(|value| value as f64).collect::<Vec<_>>();
        let origin = normalize_monaco_dose_grid(
            &mut values,
            [2, 3, 2],
            [1.0, 2.0, 3.0],
            [10.0, -20.0, 30.0],
            &monaco_dose_orientation("HFS").unwrap(),
            [-0.5, 100.5],
        )
        .unwrap();

        assert_eq!(
            values,
            vec![4.0, 5.0, 2.0, 3.0, 0.0, 1.0, 10.0, 11.0, 8.0, 9.0, 6.0, 7.0]
        );
        assert_eq!(origin, [9.5, 116.5, 30.0]);
    }

    #[test]
    fn rejects_mixed_legacy_and_explicit_wc_geometry() {
        let root = unique_temp_dir_path("pms-monaco-mixed-wc");
        fs::create_dir_all(&root).unwrap();
        fs::write(
            root.join("T.0.WC"),
            "00091013\n\n0\n0,0,0\n-1,-1,1,1\n-10,-10,0\n1,0,0,0,1,0\n3\n1\n0,0,1,0,0,1\n",
        )
        .unwrap();
        fs::write(
            root.join("T.1.WC"),
            "00061013\n\n0\n0,0,0\n-1,-1,1,1\n3\n1\n0,0,1,0,0,1\n0\n",
        )
        .unwrap();

        let error = parse_wc_geometry(&root).unwrap_err();
        assert!(error.contains("mixes legacy and explicit-DICOM WC geometry"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn parses_hyp_beam_count_order_and_arc_geometry() {
        let definitions = parse_monaco_hyp_beam_definition_text(
            "!BEAMS\n\
             !BEAMDEF\n\
             dynamiccollimators=1\n\
             arc=240\n\
             arcincrement=30\n\
             gantry=290\n\
             couch=0\n\
             collimator=0\n\
             !END\n\
             !BEAMDEF\n\
             dynamiccollimators=1\n\
             arc=0\n\
             gantry=205\n\
             couch=0\n\
             collimator=15\n\
             !END\n\
             !END\n",
        );

        assert_eq!(definitions.len(), 2);
        assert_eq!(definitions[0].gantry, 290.0);
        assert_eq!(definitions[0].arc, 240.0);
        assert_eq!(definitions[0].arc_increment, 30.0);
        assert!(definitions[0].dynamic_collimators);
        assert_eq!(definitions[1].gantry, 205.0);
        assert_eq!(definitions[1].collimator, 15.0);
    }

    #[test]
    fn parses_hyp_prescription_and_fraction_count() {
        let prescription = parse_monaco_hyp_prescription_text(
            "!BEAMS\n!END\n!FRACTIONS    25\n!PRESCRIPTION    60\n",
        );

        assert_eq!(prescription.fraction_count, Some(25));
        assert_eq!(prescription.total_dose_gy, Some(60.0));
        assert_eq!(
            prescription.total_dose_gy.map(|dose_gy| dose_gy * 100.0),
            Some(6000.0)
        );

        let missing_fractions = parse_monaco_hyp_prescription_text("!PRESCRIPTION 60\n");
        assert_eq!(missing_fractions.total_dose_gy, Some(60.0));
        assert_eq!(missing_fractions.fraction_count, None);
    }

    #[test]
    fn parses_tel_sad_mlc_jaws_and_control_points() {
        let mut lines = vec!["0".to_string(); 86];
        lines[0] = "1,1,0,0,900,4,-1,0,900,1000,5".to_string();
        lines[1] = "DRP".to_string();
        lines[41] = "00d31050".to_string();
        lines[42] = "37,0,2,1,1,1,10".to_string();
        lines[43] = "1000,0,0,430,200".to_string();
        lines[44] = "-5,0,0,0,0".to_string();
        lines[45] = "0,0,0,0,0".to_string();
        lines[46] = "5".to_string();
        lines[65] = "2".to_string();

        for (start, gantry, meterset, leaves) in [
            (66usize, 10.0, 0.0, "-1,1,-2,2"),
            (76usize, 30.0, 5.0, "-3,3,-4,4"),
        ] {
            lines[start] = "0".to_string();
            lines[start + 1] = "0".to_string();
            lines[start + 2] = "0".to_string();
            lines[start + 3] = leaves.to_string();
            lines[start + 4] = "1,1".to_string();
            lines[start + 5] = format!("0,{}", gantry);
            lines[start + 6] = "15,0,0.5".to_string();
            lines[start + 7] = "1000,0,900,100".to_string();
            lines[start + 8] = format!("{},0,0,0", meterset);
            lines[start + 9] = "20,40,0,0".to_string();
        }
        let definitions = vec![MonacoHypBeamDefinition {
            description: String::new(),
            gantry: 10.0,
            couch: 0.0,
            collimator: 15.0,
            arc: 20.0,
            arc_increment: 10.0,
            dynamic_collimators: true,
        }];

        let parsed = parse_monaco_tel_plan_geometry_lines(&lines, &definitions).unwrap();

        assert_eq!(parsed.leaf_boundaries_mm, vec![-5.0, 0.0, 5.0]);
        assert_eq!(parsed.beams.len(), 1);
        assert_eq!(parsed.beams[0].source_axis_distance_mm, 1000.0);
        assert_eq!(parsed.beams[0].source_surface_distance_mm, Some(900.0));
        assert_eq!(parsed.beams[0].control_points.len(), 2);
        assert_eq!(parsed.beams[0].control_points[0].gantry, 10.0);
        assert_eq!(parsed.beams[0].control_points[1].gantry, 30.0);
        assert_eq!(parsed.beams[0].control_points[1].incremental_meterset, 5.0);
        assert_eq!(
            parsed.beams[0].control_points[0].jaw_bounds_mm,
            [-10.0, 10.0, -20.0, 20.0]
        );
        assert_eq!(
            parsed.beams[0].control_points[1].leaf_positions_mm,
            vec![-3.0, 3.0, -4.0, 4.0]
        );
    }

    #[test]
    fn projects_monaco_isocenters_by_source_coordinate_generation() {
        let legacy = MonacoCtSetSummary {
            image_center_patient_mm: Some([-0.585938, 100.414063]),
            ..Default::default()
        };
        assert_eq!(
            project_monaco_iso_center([-37.5, -583.0, -0.4], &legacy),
            Some(vec![-38.085938, 100.814063, -583.0])
        );

        let modern = MonacoCtSetSummary {
            wc_has_explicit_dicom_geometry: true,
            ..Default::default()
        };
        // Same (x, -z, y) convention as the relative branch. Verified against
        // the vendor export: HYP (53.4, 137.1, -54.1) is exported as
        // IsocenterPosition (53.4, 54.1, 137.1).
        assert_eq!(
            project_monaco_iso_center([-70.4, 0.0, 36.2], &modern),
            Some(vec![-70.4, -36.2, 0.0])
        );
        assert_eq!(
            project_monaco_iso_center([53.4, 137.1, -54.1], &modern),
            Some(vec![53.4, 54.1, 137.1])
        );
    }

    #[test]
    fn inventories_complete_monaco_root_and_shared_resources() {
        let root = unique_temp_dir_path("pms-monaco-complete-root");
        let case_dir = root.join("1~CaseA");
        fs::create_dir_all(case_dir.join("1~CT1")).unwrap();
        let demographic = "line0\nline1\nPatient Alpha\nPATIENT-A\n";
        fs::write(case_dir.join("demographic.0001"), demographic).unwrap();
        fs::write(case_dir.join("1~CT1").join("image.bin"), [1_u8, 2]).unwrap();
        fs::create_dir_all(root.join("tele")).unwrap();
        fs::write(root.join("tele").join("machine.xml"), [3_u8, 4, 5]).unwrap();
        fs::write(root.join("root-note.txt"), [6_u8]).unwrap();

        let probe = probe_directory(&root).unwrap();
        let inventory = probe.inventory.unwrap();

        assert_eq!(inventory.case_count, 1);
        assert_eq!(inventory.total_files, 4);
        assert_eq!(inventory.total_bytes, 6 + demographic.len() as u64);
        assert_eq!(inventory.patient_files, 2);
        assert_eq!(inventory.patient_bytes, 2 + demographic.len() as u64);
        assert_eq!(inventory.shared_resource_files, 1);
        assert_eq!(inventory.shared_resource_bytes, 3);
        assert_eq!(inventory.shared_resource_roots, vec!["tele"]);

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn remaps_copied_monaco_ct_identity_per_case() {
        let root = unique_temp_dir_path("pms-monaco-ct-identity");
        let ct_dir = root.join("source").join("1~CT1");
        let dicom_dir = ct_dir.join("DCMData");
        fs::create_dir_all(&dicom_dir).unwrap();

        let mut source = InMemDicomObject::new_empty();
        for (tag, vr, value) in [
            (tags::SOP_CLASS_UID, VR::UI, uids::CT_IMAGE_STORAGE),
            (tags::SOP_INSTANCE_UID, VR::UI, "1.2.3.4.5"),
            (tags::STUDY_INSTANCE_UID, VR::UI, "1.2.3.1"),
            (tags::SERIES_INSTANCE_UID, VR::UI, "1.2.3.2"),
            (tags::FRAME_OF_REFERENCE_UID, VR::UI, "1.2.3.3"),
            (tags::PATIENT_NAME, VR::PN, "Source^Patient"),
            (tags::PATIENT_ID, VR::LO, "SOURCE"),
            (tags::INSTANCE_NUMBER, VR::IS, "1"),
            (tags::IMAGE_POSITION_PATIENT, VR::DS, "0\\0\\1"),
        ] {
            source.put(DataElement::new(
                tag,
                vr,
                PrimitiveValue::from(value.to_string()),
            ));
        }
        let source = source
            .with_meta(
                FileMetaTableBuilder::new()
                    .media_storage_sop_class_uid(uids::CT_IMAGE_STORAGE)
                    .media_storage_sop_instance_uid("1.2.3.4.5")
                    .transfer_syntax(uids::EXPLICIT_VR_LITTLE_ENDIAN)
                    .implementation_class_uid("1.2.826.0.1.3680043.10.202.99"),
            )
            .unwrap();
        source.write_to_file(dicom_dir.join("slice.dcm")).unwrap();

        let first_case = MonacoCaseInventory {
            folder_name: "1~CaseA".to_string(),
            ..Default::default()
        };
        let first_patient = MonacoPatientSummary {
            patient_name: "Alpha Patient".to_string(),
            patient_id: "PATIENT-A".to_string(),
            birth_date: "1970-01-02".to_string(),
            sex: "Female".to_string(),
            ..Default::default()
        };
        let second_case = MonacoCaseInventory {
            folder_name: "1~CaseB".to_string(),
            ..Default::default()
        };
        let second_patient = MonacoPatientSummary {
            patient_name: "Beta Patient".to_string(),
            patient_id: "PATIENT-B".to_string(),
            ..Default::default()
        };

        let first_slices = export_monaco_ct_set(
            &ct_dir,
            &root.join("first"),
            &first_case,
            &first_patient,
            true,
            &|_line| {},
        )
        .unwrap();
        let repeated_slices = export_monaco_ct_set(
            &ct_dir,
            &root.join("repeated"),
            &first_case,
            &first_patient,
            true,
            &|_line| {},
        )
        .unwrap();
        let second_slices = export_monaco_ct_set(
            &ct_dir,
            &root.join("second"),
            &second_case,
            &second_patient,
            true,
            &|_line| {},
        )
        .unwrap();

        assert_eq!(
            first_slices[0].sop_instance_uid,
            repeated_slices[0].sop_instance_uid
        );
        assert_eq!(
            first_slices[0].study_instance_uid,
            repeated_slices[0].study_instance_uid
        );
        assert_eq!(
            first_slices[0].series_instance_uid,
            repeated_slices[0].series_instance_uid
        );
        assert_eq!(
            first_slices[0].frame_of_reference_uid,
            repeated_slices[0].frame_of_reference_uid
        );
        assert_ne!(
            first_slices[0].sop_instance_uid,
            second_slices[0].sop_instance_uid
        );
        assert_ne!(
            first_slices[0].study_instance_uid,
            second_slices[0].study_instance_uid
        );
        assert_ne!(
            first_slices[0].series_instance_uid,
            second_slices[0].series_instance_uid
        );
        assert_ne!(
            first_slices[0].frame_of_reference_uid,
            second_slices[0].frame_of_reference_uid
        );

        let first_output = root.join("first").join("CT").join(format!(
            "CT.0001.{}.dcm",
            sanitize_uid(&first_slices[0].sop_instance_uid)
        ));
        let first_object = open_dicom_file_lossy(&first_output).unwrap();
        assert_eq!(
            read_required_dicom_string(&first_object, tags::SOP_INSTANCE_UID).unwrap(),
            first_object.meta().media_storage_sop_instance_uid
        );
        assert_eq!(
            read_required_dicom_string(&first_object, tags::PATIENT_ID).unwrap(),
            "PATIENT-A"
        );
        assert_eq!(
            read_required_dicom_string(&first_object, tags::PATIENT_NAME).unwrap(),
            "Alpha^Patient"
        );
        assert_eq!(
            read_required_dicom_string(&first_object, tags::PATIENT_BIRTH_DATE).unwrap(),
            "19700102"
        );
        assert_eq!(
            read_required_dicom_string(&first_object, tags::PATIENT_SEX).unwrap(),
            "F"
        );

        let _ = fs::remove_dir_all(root);
    }

    fn reference_dose_grid() -> MonacoDecodedDoseGrid {
        MonacoDecodedDoseGrid {
            values: vec![
                1.0, 2.0, 3.0, //
                4.0, 5.0, 6.0,
            ],
            dimensions: [3, 2, 1],
            spacing_mm: [2.0, 3.0, 4.0],
            image_position_patient: [-10.0, -20.0, -30.0],
            image_orientation_patient: vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0],
            dose_grid_origin_mm: [0.0, 0.0, 0.0],
            software_version: String::new(),
        }
    }

    #[test]
    fn samples_dose_grid_on_a_voxel_center() {
        let grid = reference_dose_grid();
        // column +2, row +1, single frame
        assert_eq!(
            sample_monaco_dose_grid(&grid, [-6.0, -17.0, -30.0]),
            Some(6.0)
        );
        assert_eq!(
            sample_monaco_dose_grid(&grid, [-10.0, -20.0, -30.0]),
            Some(1.0)
        );
    }

    #[test]
    fn refuses_to_interpolate_between_voxels() {
        let grid = reference_dose_grid();
        assert_eq!(sample_monaco_dose_grid(&grid, [-9.0, -20.0, -30.0]), None);
        assert_eq!(sample_monaco_dose_grid(&grid, [-10.0, -20.0, -28.0]), None);
    }

    #[test]
    fn refuses_points_outside_the_dose_grid() {
        let grid = reference_dose_grid();
        assert_eq!(sample_monaco_dose_grid(&grid, [-30.0, -20.0, -30.0]), None);
        assert_eq!(sample_monaco_dose_grid(&grid, [-10.0, -20.0, 10.0]), None);
    }

    #[test]
    fn monaco_rt_objects_prefer_source_ct_study_datetime() {
        let slice = MonacoExportedSlice {
            source_path: PathBuf::new(),
            study_date: "20140203".to_string(),
            study_time: "102030.123".to_string(),
            study_id: String::new(),
            sop_class_uid: String::new(),
            sop_instance_uid: String::new(),
            study_instance_uid: String::new(),
            series_instance_uid: String::new(),
            frame_of_reference_uid: String::new(),
            z_mm: 0.0,
            instance_number: 1,
        };
        let patient = MonacoPatientSummary {
            archive_date_time: "20200102030405".to_string(),
            ..Default::default()
        };

        assert_eq!(
            monaco_slice_study_datetime(&slice, &patient),
            ("20140203".to_string(), "102030".to_string())
        );
    }

    #[test]
    fn parse_monaco_dose_payload_bytes_reads_grid_and_declared_payload() {
        let mut bytes = Vec::<u8>::new();
        for index in 0..45 {
            let line = match index {
                9 => "0,693,369,483,-5.9,-22.3,7.5,232,124,162".to_string(),
                43 => "16".to_string(),
                _ => "0".to_string(),
            };
            bytes.extend_from_slice(line.as_bytes());
            bytes.push(b'\n');
        }
        bytes.extend_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16]);

        let parsed = parse_monaco_dose_payload_bytes(&bytes);

        assert_eq!(parsed.declared_payload_bytes, Some(16));
        assert_eq!(parsed.actual_payload_bytes, Some(16));
        assert_eq!(parsed.payload_length_delta, Some(0));
        assert_eq!(parsed.payload_start_offset, Some(bytes.len() - 16));
        let grid = parsed.grid.expect("grid header");
        assert_eq!(grid.dimensions, [232, 124, 162]);
        assert_eq!(grid.voxel_count, 4_660_416);
        assert_eq!(grid.spacing_mm_from_extent, [3.0, 3.0, 3.0]);
    }

    #[test]
    fn parse_monaco_v6_payload_decodes_lzw_u32_body() {
        let bytes = monaco_test_v6_payload();

        let parsed = parse_monaco_dose_payload_bytes(&bytes);

        assert_eq!(parsed.grid.as_ref().expect("grid header").voxel_count, 1);
        assert_eq!(parsed.expected_dense_payload_bytes, Some(4));
        assert_eq!(
            parsed.dense_encoding.as_deref(),
            Some("monaco6_lzw_u32_be_scaled")
        );
        assert!((parsed.dose_scale.expect("dose scale") - 1e-7).abs() < 1e-20);
        assert_eq!(
            decode_monaco_dense_payload(&bytes, &parsed).expect("decoded payload"),
            [0, 0, 0, 2]
        );
    }

    #[test]
    fn parse_monaco_v6_payload_rejects_invalid_stream_boundaries() {
        let mut invalid_prefix = monaco_test_v6_payload();
        let parsed = parse_monaco_dose_payload_bytes(&invalid_prefix);
        let stream_start = parsed.payload_start_offset.expect("payload offset") - 2;
        invalid_prefix[stream_start] = 1;
        assert_eq!(
            parse_monaco_dose_payload_bytes(&invalid_prefix).dense_encoding,
            None
        );

        let mut invalid_footer = monaco_test_v6_payload();
        *invalid_footer.last_mut().expect("footer") = b'.';
        assert_eq!(
            parse_monaco_dose_payload_bytes(&invalid_footer).dense_encoding,
            None
        );
    }

    fn monaco_test_v6_payload() -> Vec<u8> {
        let mut bytes = Vec::<u8>::new();
        for index in 0..45 {
            let line: &[u8] = match index {
                0 => b"00d3301e",
                5 => b"1e-005,1.0",
                9 => b"0,0,0,0,0,0,0,1,1,1",
                39 => b"4",
                43 => b"\x00\x02\x02\x004",
                44 => b"\0\x02",
                _ => b"0",
            };
            bytes.extend_from_slice(line);
            bytes.push(b'\n');
        }
        bytes.push(0);
        bytes.extend_from_slice(b"0,");
        bytes
    }
}
