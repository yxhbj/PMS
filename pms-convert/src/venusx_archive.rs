use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use pms_dicom::{
    export_source_scaled_rtdose_u32, format_dicom_decimal, generate_dicom_series_uid,
    validate_dicom_uid, write_ct_slice, write_rtstruct_file, ContourEntry, ContourImageRef,
    CtSliceWriteRequest, PrepareRtDoseRequest, StructureEntry, WriteRtDoseRequest,
    WriteRtStructRequest, CT_IMAGE_SOP_CLASS_UID,
};
use pms_venusx::payload::{decode_ct_pixels, decode_dose_plane};
use pms_venusx::plan::{project_plan, RtPlanIssueCategory, OPTIONAL_MACHINE_POLICY};
use pms_venusx::source::{
    payload_path, Plan, Slice, Structure, Study, VenusxSnapshot, PLAN_DOSE_ID_BASE,
};
use pms_venusx::{load_snapshot, snapshot_paths};
use serde::Serialize;
use serde_json::{json, Value};

use crate::conversion_outcome::{
    emit_conversion_result, has_conversion_error, issue_from_error, ConversionIssue, IssueCategory,
    SOURCE_MISSING,
};
use crate::options::{CoordinateStrategy, ExportOptions, ImageExportStrategy, RtDoseExportMode};

#[derive(Debug, Serialize)]
pub struct VenusxArchiveProbe {
    pub is_candidate: bool,
    pub source_ready: bool,
    pub rtplan_supported: bool,
    pub reasons: Vec<String>,
    pub inventory: Value,
}

pub fn probe_archive(input: &Path) -> Result<VenusxArchiveProbe, String> {
    let paths = snapshot_paths(input)?;
    if paths.is_empty() {
        let backup = pms_venusx::probe_root(input)?;
        return Ok(VenusxArchiveProbe {
            is_candidate: backup.detection.is_candidate,
            source_ready: false,
            rtplan_supported: false,
            reasons: backup.detection.reasons,
            inventory: json!({ "backup_inventory": backup.inventory, "cases": [] }),
        });
    }
    let mut cases = Vec::new();
    let mut all_plans_supported = true;
    let mut plan_count = 0usize;
    for path in &paths {
        let snapshot = load_snapshot(path)?;
        let clinical_studies = snapshot
            .records
            .studies
            .iter()
            .filter(|study| study.image_type.eq_ignore_ascii_case("CT"))
            .map(|study| study.id)
            .collect::<HashSet<_>>();
        let clinical_structures = snapshot
            .records
            .structures
            .iter()
            .filter(|entry| clinical_studies.contains(&entry.study_id))
            .map(|entry| entry.id)
            .collect::<HashSet<_>>();
        let plans = snapshot
            .records
            .plans
            .iter()
            .filter(|entry| clinical_structures.contains(&entry.structure_id))
            .map(|plan| {
                let structure = snapshot
                    .records
                    .structures
                    .iter()
                    .find(|entry| entry.id == plan.structure_id)
                    .ok_or("Broken VenusX plan/structure association")?;
                let study = snapshot
                    .records
                    .studies
                    .iter()
                    .find(|study| study.id == structure.study_id)
                    .ok_or("Broken VenusX plan/study association")?;
                let projection = project_plan(&snapshot, plan, study)?;
                all_plans_supported &= projection.rtplan_supported;
                plan_count += 1;
                Ok(json!({
                    "id": plan.id.to_string(), "plan_label": plan.name,
                    "rtplan_supported": projection.rtplan_supported,
                    "rtplan_issue": projection.rtplan_issue,
                    "has_plan_dose": snapshot.records.doses.iter()
                        .any(|dose| dose.owner_id == PLAN_DOSE_ID_BASE + plan.id),
                }))
            })
            .collect::<Result<Vec<_>, String>>()?;
        cases.push(json!({
            "folder_name": case_label(path), "patient": snapshot.patient,
            "database_version": snapshot.source.database_version, "plans": plans,
            "ct_slice_count": snapshot.records.slices.iter()
                .filter(|slice| clinical_studies.contains(&slice.study_id)).count(),
            "file_count": snapshot.records.slices.len() + snapshot.records.doses.len() + 1,
            "optional_machine_metadata": OPTIONAL_MACHINE_POLICY,
        }));
    }
    Ok(VenusxArchiveProbe {
        is_candidate: true,
        source_ready: true,
        rtplan_supported: all_plans_supported && plan_count > 0,
        reasons: vec!["Backup-bound READ_ONLY VenusX DB10 SQL snapshot found".into()],
        inventory: json!({ "case_count": cases.len(), "cases": cases }),
    })
}

pub fn export_venusx_source(
    input: &Path,
    output_root: &Path,
    options: &ExportOptions,
    progress: &dyn Fn(&str),
) -> Result<u8, String> {
    validate_options(options)?;
    let paths = snapshot_paths(input)?;
    if paths.is_empty() {
        return Err("VenusX conversion requires venusx_sql_snapshot.json and its payloads, not a .bak container or official DICOM folder".into());
    }
    let sources = paths
        .into_iter()
        .map(|path| {
            let snapshot = load_snapshot(&path);
            (path, snapshot)
        })
        .collect::<Vec<_>>();
    let selected_count = sources
        .iter()
        .filter(|(path, snapshot)| {
            snapshot.as_ref().is_ok_and(|snapshot| {
                options.patient_is_selected(&snapshot.patient.patient_id, &case_label(path))
            })
        })
        .count();
    if options.unlicensed_require_patient_selection && selected_count > 1 {
        return Err(
            "Formal authorization is required to convert more than one VenusX patient in one run"
                .into(),
        );
    }
    let output_location = resolve_output_location(output_root)?;
    for (path, _) in &sources {
        let source = path
            .parent()
            .ok_or("VenusX snapshot has no parent")?
            .canonicalize()
            .map_err(|error| error.to_string())?;
        if output_location.starts_with(&source) || source.starts_with(&output_location) {
            return Err("VenusX output must be outside the snapshot directory".into());
        }
    }
    fs::create_dir_all(&output_location)
        .map_err(|error| format!("Cannot create VenusX output root: {error}"))?;
    let output_root = output_location
        .canonicalize()
        .map_err(|error| format!("Cannot resolve VenusX output root: {error}"))?;
    let mut failed = false;
    let mut selected = 0usize;
    for (path, loaded) in sources {
        let label = case_label(&path);
        let snapshot = match loaded {
            Ok(snapshot) => snapshot,
            Err(error) => {
                let issues = [ConversionIssue::new(
                    "source",
                    IssueCategory::ConversionError,
                    error,
                )];
                emit_conversion_result(&label, &path, &output_root, 0, &issues, progress);
                failed = true;
                continue;
            }
        };
        if !options.patient_is_selected(&snapshot.patient.patient_id, &label) {
            continue;
        }
        selected += 1;
        let root = path
            .parent()
            .ok_or("VenusX snapshot has no parent")?
            .canonicalize()
            .map_err(|error| format!("Cannot resolve VenusX snapshot directory: {error}"))?;
        if output_root.starts_with(&root) || root.starts_with(&output_root) {
            return Err("VenusX output must be outside the snapshot directory".into());
        }
        let destination = crate::output_dir::build_tps_conversion_output_dir(
            &output_root.to_string_lossy(),
            &input.to_string_lossy(),
            &label,
        );
        let attempt = export_case(&snapshot, &root, &destination, options, progress);
        match attempt {
            Ok(summary) => {
                failed |= has_conversion_error(&summary.object_issues);
                emit_conversion_result(
                    &label,
                    &path,
                    &destination,
                    summary.output_count,
                    &summary.object_issues,
                    progress,
                );
            }
            Err(error) => {
                let issues = [issue_from_error("export", error)];
                emit_conversion_result(&label, &path, &destination, 0, &issues, progress);
                failed |= has_conversion_error(&issues);
            }
        }
    }
    if selected == 0 && !failed {
        progress("[no-data] VenusX: no source patient matched the requested selection");
    }
    Ok(u8::from(failed))
}

#[derive(Debug, Serialize)]
struct ExportSummary {
    schema: &'static str,
    output_count: usize,
    object_issues: Vec<ConversionIssue>,
    warnings: Vec<String>,
    external_source_plan_uids: Vec<String>,
    ct_files: usize,
    rtstruct_files: usize,
    rtplan_files: usize,
    rtdose_files: usize,
    dose_quantization_steps_gy: Vec<f64>,
    technical_integrity: pms_validate::DicomRtOutputValidation,
}

fn export_case(
    snapshot: &VenusxSnapshot,
    source: &Path,
    destination: &Path,
    options: &ExportOptions,
    progress: &dyn Fn(&str),
) -> Result<ExportSummary, String> {
    if destination
        .try_exists()
        .map_err(|error| error.to_string())?
    {
        return Err("VenusX destination already exists; previous output is not overwritten".into());
    }
    let parent = destination
        .parent()
        .ok_or("VenusX destination has no parent")?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| format!("Cannot generate VenusX stage identity: {error}"))?
        .as_nanos();
    let stage = parent.join(format!(".venusx-stage-{}-{stamp}", std::process::id()));
    fs::create_dir(&stage).map_err(|error| format!("Cannot create VenusX stage: {error}"))?;
    let result = write_case(snapshot, source, &stage, options, progress).and_then(|summary| {
        fs::rename(&stage, destination)
            .map_err(|error| format!("Cannot publish VenusX output: {error}"))?;
        Ok(summary)
    });
    if let Err(error) = result {
        fs::remove_dir_all(&stage)
            .map_err(|cleanup| format!("{error}; cannot remove VenusX stage: {cleanup}"))?;
        return Err(error);
    }
    result
}

fn write_case(
    snapshot: &VenusxSnapshot,
    source: &Path,
    stage: &Path,
    options: &ExportOptions,
    progress: &dyn Fn(&str),
) -> Result<ExportSummary, String> {
    let mut selection = options.selection();
    if options.modalities.is_empty() {
        selection.want_rtstruct = true;
        selection.want_rtplan = true;
        selection.want_rtdose = true;
    }
    let r = &snapshot.records;
    let mut issues = Vec::new();
    let mut warnings = Vec::new();
    let patient = patient_metadata(snapshot, &mut warnings);
    let clinical_studies = r
        .studies
        .iter()
        .filter(|study| study.image_type.eq_ignore_ascii_case("CT"))
        .collect::<Vec<_>>();
    if clinical_studies.len() != r.studies.len() {
        warnings.push(
            "Source QA/non-CT studies are excluded from the current clinical-CT scope".into(),
        );
    }
    let clinical_ids = clinical_studies
        .iter()
        .map(|study| study.id)
        .collect::<HashSet<_>>();
    let structures = r
        .structures
        .iter()
        .filter(|entry| clinical_ids.contains(&entry.study_id))
        .collect::<Vec<_>>();
    let structure_ids = structures
        .iter()
        .map(|entry| entry.id)
        .collect::<HashSet<_>>();
    for requested in &options.plan_ids {
        if !r.plans.iter().any(|plan| {
            plan.id.to_string() == *requested && structure_ids.contains(&plan.structure_id)
        }) {
            return Err(
                "Requested VenusX plan is absent or belongs to an excluded QA/non-CT study".into(),
            );
        }
    }
    let plans = r
        .plans
        .iter()
        .filter(|plan| {
            structure_ids.contains(&plan.structure_id)
                && options.plan_is_selected(&plan.id.to_string())
        })
        .collect::<Vec<_>>();
    options.enforce_unlicensed_plan_limit(plans.len())?;
    let mut ct_count = 0;
    let mut struct_count = 0;
    let mut plan_count = 0;
    let mut dose_count = 0;
    let mut written_slices = HashSet::new();
    let mut written_structures = HashSet::new();
    let mut written_plans = HashSet::new();
    let mut structure_issues = HashMap::<i64, IssueCategory>::new();
    let mut ct_dependency_issues = HashMap::<i64, Vec<IssueCategory>>::new();
    let need_ct = selection.want_image_export || selection.want_rtstruct || selection.want_rtdose;
    if need_ct && clinical_studies.is_empty() {
        issues.push(ConversionIssue::new(
            "CT",
            IssueCategory::SourceMissing,
            "No source clinical CT study",
        ));
    }
    for study in &clinical_studies {
        if !need_ct {
            continue;
        }
        if let Err(error) = study.validate_geometry() {
            issues.push(ConversionIssue::new(
                "CT",
                IssueCategory::Unsupported,
                error,
            ));
            ct_dependency_issues
                .entry(study.id)
                .or_default()
                .push(IssueCategory::Unsupported);
            continue;
        }
        let slices = r
            .slices
            .iter()
            .filter(|slice| slice.study_id == study.id)
            .collect::<Vec<_>>();
        if slices.is_empty() {
            issues.push(ConversionIssue::new(
                "CT",
                IssueCategory::SourceMissing,
                "Source CT study has no slices",
            ));
            ct_dependency_issues
                .entry(study.id)
                .or_default()
                .push(IssueCategory::SourceMissing);
        }
        for (index, slice) in slices.iter().enumerate() {
            let file = stage.join(format!("CT_{}.dcm", slice.id));
            match write_ct(source, study, slice, &patient, &file, index + 1) {
                Ok(()) => {
                    ct_count += 1;
                    written_slices.insert(slice.id);
                }
                Err(error) => {
                    remove_failed_file(&file)?;
                    let issue = issue_from_error("CT", error);
                    ct_dependency_issues
                        .entry(study.id)
                        .or_default()
                        .push(issue.category.clone());
                    issues.push(issue);
                }
            }
        }
    }
    if selection.want_rtstruct || selection.want_rtdose {
        if structures.is_empty() {
            issues.push(ConversionIssue::new(
                "RTSTRUCT",
                IssueCategory::SourceMissing,
                "No source structure set",
            ));
        }
        for structure in &structures {
            let study = clinical_studies
                .iter()
                .find(|study| study.id == structure.study_id)
                .ok_or("Broken VenusX structure/study association")?;
            if let Some(categories) = ct_dependency_issues.get(&study.id) {
                let category = if categories.contains(&IssueCategory::ConversionError) {
                    IssueCategory::ConversionError
                } else if categories.contains(&IssueCategory::Unsupported) {
                    IssueCategory::Unsupported
                } else {
                    IssueCategory::DependencyMissing
                };
                structure_issues.insert(structure.id, category.clone());
                issues.push(ConversionIssue::new("RTSTRUCT", category,
                    "RTSTRUCT cannot close its source CT references because a required CT dependency was absent, unsupported or failed"));
                continue;
            }
            let file = stage.join(format!("RS_{}.dcm", structure.id));
            match write_structure(snapshot, study, structure, &written_slices, &patient, &file) {
                Ok((empty, unknown_colors)) => {
                    struct_count += 1;
                    written_structures.insert(structure.id);
                    if empty > 0 {
                        warnings.push(format!("{empty} explicitly empty source contour records omitted; ROI definitions retained"));
                    }
                    if unknown_colors > 0 {
                        warnings.push(format!("{unknown_colors} unknown optional source ROI colors omitted (DICOM Type 3); no replacement palette used"));
                    }
                }
                Err(error) => {
                    remove_failed_file(&file)?;
                    let issue = issue_from_error("RTSTRUCT", error);
                    structure_issues.insert(structure.id, issue.category.clone());
                    issues.push(issue);
                }
            }
        }
    }
    let closed_subset = pms_validate::validate_dicomrt_output_with_profile(
        stage,
        pms_validate::DicomRtValidationProfile::SourceOutput,
    )?;
    if !closed_subset.pass {
        return Err(format!(
            "VenusX CT/RTSTRUCT output failed structural/reference validation: {:?}",
            closed_subset.errors
        ));
    }
    let mut projections = Vec::new();
    if selection.want_rtplan {
        if plans.is_empty() {
            issues.push(ConversionIssue::new(
                "RTPLAN",
                IssueCategory::SourceMissing,
                "No selected source plan",
            ));
        }
        for plan in &plans {
            let structure = structures
                .iter()
                .find(|entry| entry.id == plan.structure_id)
                .ok_or("Broken VenusX plan/structure association")?;
            let study = clinical_studies
                .iter()
                .find(|study| study.id == structure.study_id)
                .ok_or("Broken VenusX plan/study association")?;
            match project_plan(snapshot, plan, study) {
                Ok(projection) => {
                    if let Some(issue) = &projection.rtplan_issue {
                        let category = match issue.category {
                            RtPlanIssueCategory::Unsupported => IssueCategory::Unsupported,
                            RtPlanIssueCategory::ConversionError => IssueCategory::ConversionError,
                        };
                        issues.push(ConversionIssue::new("RTPLAN", category, &issue.reason));
                    } else if !written_structures.contains(&structure.id) {
                        let category = match structure_issues.get(&structure.id) {
                            Some(
                                IssueCategory::SourceMissing | IssueCategory::DependencyMissing,
                            ) => IssueCategory::DependencyMissing,
                            Some(category) => category.clone(),
                            None => IssueCategory::ConversionError,
                        };
                        issues.push(ConversionIssue::new(
                            "RTPLAN",
                            category,
                            "Source RTPLAN cannot close its required written RTSTRUCT dependency",
                        ));
                    } else {
                        let file = stage.join(format!("RP_{}.dcm", plan.id));
                        let model = projection
                            .rtplan
                            .as_ref()
                            .ok_or("VenusX supported RTPLAN has no source model")?;
                        match crate::venusx_plan_export::write_plan(
                            model, plan, study, structure, &patient, &file,
                        ) {
                            Ok(()) => {
                                written_plans.insert(plan.id);
                                plan_count += 1;
                            }
                            Err(error) => {
                                remove_failed_file(&file)?;
                                issues.push(issue_from_error("RTPLAN", error));
                            }
                        }
                    }
                    projections.push(projection);
                }
                Err(error) => issues.push(ConversionIssue::new(
                    "RTPLAN",
                    IssueCategory::ConversionError,
                    error,
                )),
            }
        }
        let projection_file = stage.join("venusx_source_plan_projection.json");
        fs::write(
            &projection_file,
            serde_json::to_vec_pretty(&json!({
                "schema": "pms.venusx.source-plan-projection",
                "optional_machine_metadata": OPTIONAL_MACHINE_POLICY,
                "plans": projections,
            }))
            .map_err(|error| error.to_string())?,
        )
        .map_err(|error| error.to_string())?;
        if plan_count > 0 {
            warnings.push(OPTIONAL_MACHINE_POLICY.into());
        }
    }
    let plan_subset = pms_validate::validate_dicomrt_output_with_profile(
        stage,
        pms_validate::DicomRtValidationProfile::SourceOutput,
    )?;
    if !plan_subset.pass {
        return Err(format!(
            "VenusX RTPLAN output failed structural/reference validation: {:?}",
            plan_subset.errors
        ));
    }
    let mut external_plans = Vec::new();
    let mut dose_steps = Vec::new();
    if selection.want_rtdose {
        for plan in &plans {
            let structure = structures
                .iter()
                .find(|entry| entry.id == plan.structure_id)
                .ok_or("Broken VenusX dose/structure association")?;
            let study = clinical_studies
                .iter()
                .find(|study| study.id == structure.study_id)
                .ok_or("Broken VenusX dose/study association")?;
            let file = stage.join(format!("RD_{}.dcm", plan.id));
            let struct_uid = written_structures
                .contains(&structure.id)
                .then(|| structure.instance_uid.clone());
            match write_dose(snapshot, source, study, plan, struct_uid, &patient, &file) {
                Ok(step) => {
                    dose_count += 1;
                    dose_steps.push(step);
                    if !written_plans.contains(&plan.id) {
                        external_plans.push(plan.instance_uid.clone());
                    }
                }
                Err(error) => {
                    remove_failed_file(&file)?;
                    issues.push(issue_from_error("RTDOSE", error));
                }
            }
        }
        if plans.is_empty() {
            issues.push(ConversionIssue::new(
                "RTDOSE",
                IssueCategory::SourceMissing,
                "No selected source plan dose",
            ));
        }
    }
    // Only known source plan UIDs may remain external in this explicitly partial export.
    let profile = if external_plans.is_empty() {
        pms_validate::DicomRtValidationProfile::SourceOutput
    } else {
        warnings.push("PLAN doses reference source RTPLAN UIDs outside this export; no replacement RTPLAN is fabricated".into());
        pms_validate::DicomRtValidationProfile::Standard
    };
    let report = pms_validate::validate_dicomrt_output_with_profile(stage, profile)?;
    if !report.pass {
        return Err(format!(
            "VenusX output failed structural validation: {:?}",
            report.errors
        ));
    }
    warnings.extend(report.warnings.iter().cloned());
    for warning in &warnings {
        progress(&format!("[warning] VenusX: {warning}"));
    }
    let summary = ExportSummary {
        schema: "pms.venusx.export",
        output_count: report.dicom_file_count,
        object_issues: issues,
        warnings,
        external_source_plan_uids: external_plans,
        ct_files: ct_count,
        rtstruct_files: struct_count,
        rtplan_files: plan_count,
        rtdose_files: dose_count,
        dose_quantization_steps_gy: dose_steps,
        technical_integrity: report,
    };
    fs::write(
        stage.join("venusx_export_summary.json"),
        serde_json::to_vec_pretty(&summary).map_err(|error| error.to_string())?,
    )
    .map_err(|error| format!("Cannot write VenusX export summary: {error}"))?;
    Ok(summary)
}

pub(super) struct PatientMetadata {
    pub(super) name: String,
    pub(super) id: String,
    pub(super) birth_date: String,
    pub(super) sex: String,
}

fn patient_metadata(snapshot: &VenusxSnapshot, warnings: &mut Vec<String>) -> PatientMetadata {
    let patient = &snapshot.patient;
    let birth_date = normalize_date(&patient.birth_date).unwrap_or_else(|| {
        if !patient.birth_date.is_empty() {
            warnings.push("Unrecognized optional source birth date omitted (DICOM Type 2)".into());
        }
        String::new()
    });
    let sex = match patient.sex.trim().to_ascii_lowercase().as_str() {
        "male" | "m" => "M",
        "female" | "f" => "F",
        "other" | "o" => "O",
        "" => "",
        _ => {
            warnings.push("Unknown optional source sex omitted (DICOM Type 2)".into());
            ""
        }
    };
    PatientMetadata {
        name: patient.name.clone(),
        id: patient.patient_id.clone(),
        birth_date,
        sex: sex.into(),
    }
}

fn normalize_date(value: &str) -> Option<String> {
    let normalized = value
        .replace('\u{5e74}', "-")
        .replace('\u{6708}', "-")
        .replace('\u{65e5}', "")
        .replace('/', "-");
    let date = normalized.split(['T', ' ']).next()?.trim();
    let parts = if date.len() == 8 && date.bytes().all(|byte| byte.is_ascii_digit()) {
        vec![&date[..4], &date[4..6], &date[6..]]
    } else {
        date.split('-').collect::<Vec<_>>()
    };
    if parts.len() != 3 {
        return None;
    }
    let year = parts[0].parse::<i32>().ok()?;
    if !(1..=9999).contains(&year) {
        return None;
    }
    let month = time::Month::try_from(parts[1].parse::<u8>().ok()?).ok()?;
    let day = parts[2].parse::<u8>().ok()?;
    let date = time::Date::from_calendar_date(year, month, day).ok()?;
    Some(format!(
        "{:04}{:02}{:02}",
        date.year(),
        u8::from(date.month()),
        date.day()
    ))
}

pub(super) fn source_date_time(value: Option<&str>) -> Result<(String, String), String> {
    let Some(value) = value else {
        return Ok((String::new(), String::new()));
    };
    let date = normalize_date(value).ok_or("Invalid VenusX source date")?;
    let Some(clock) = value.split('T').nth(1) else {
        return Ok((date, String::new()));
    };
    let (whole, fraction) = clock.split_once('.').unwrap_or((clock, ""));
    let time = whole.replace(':', "");
    if time.len() != 6
        || !time.bytes().all(|byte| byte.is_ascii_digit())
        || !fraction.bytes().all(|byte| byte.is_ascii_digit())
        || fraction
            .get(6..)
            .is_some_and(|tail| tail.bytes().any(|byte| byte != b'0'))
    {
        return Err("Invalid or unrepresentable VenusX source time".into());
    }
    let hours = time[..2].parse::<u8>().map_err(|error| error.to_string())?;
    let minutes = time[2..4]
        .parse::<u8>()
        .map_err(|error| error.to_string())?;
    let seconds = time[4..6]
        .parse::<u8>()
        .map_err(|error| error.to_string())?;
    time::Time::from_hms(hours, minutes, seconds).map_err(|error| error.to_string())?;
    let fraction = fraction
        .get(..fraction.len().min(6))
        .ok_or("Invalid source time fraction")?
        .trim_end_matches('0');
    Ok((
        date,
        if fraction.is_empty() {
            time
        } else {
            format!("{time}.{fraction}")
        },
    ))
}

fn read_payload(source: &Path, file: Option<&str>, object: &str) -> Result<Vec<u8>, String> {
    let file = file.ok_or_else(|| format!("{SOURCE_MISSING}Source {object} payload is NULL"))?;
    let path = payload_path(source, file)?;
    let resolved = path.canonicalize().map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            format!("{SOURCE_MISSING}Referenced {object} payload does not exist")
        } else {
            format!("Cannot access VenusX {object} payload: {error}")
        }
    })?;
    if !resolved.starts_with(source) {
        return Err("VenusX payload resolves outside the source snapshot".into());
    }
    fs::read(resolved).map_err(|error| format!("Cannot read VenusX {object} payload: {error}"))
}

fn write_ct(
    source: &Path,
    study: &Study,
    slice: &Slice,
    patient: &PatientMetadata,
    file: &Path,
    number: usize,
) -> Result<(), String> {
    let thickness = slice
        .spacing_mm
        .or(study.slice_spacing_mm)
        .filter(|value| value.is_finite() && *value > 0.0)
        .ok_or("Source VenusX slice thickness is unavailable")?;
    if !slice.position_mm.is_finite() {
        return Err("Invalid VenusX source slice position".into());
    }
    let pixels = decode_ct_pixels(
        &read_payload(source, slice.ct_file.as_deref(), "CT")?,
        study.size,
    )?;
    let (study_date, study_time) = source_date_time(study.created_at.as_deref())?;
    let (acquisition_date, acquisition_time) = source_date_time(slice.registered_at.as_deref())?;
    let size = u16::try_from(study.size).map_err(|_| "Invalid VenusX CT dimensions")?;
    let request = CtSliceWriteRequest {
        output_file: file.into(),
        sop_instance_uid: slice.instance_uid.clone(),
        study_instance_uid: study.study_uid.clone(),
        series_instance_uid: study.series_uid.clone(),
        frame_of_reference_uid: study.frame_uid.clone(),
        patient_name: patient.name.clone(),
        patient_id: patient.id.clone(),
        patient_birth_date: patient.birth_date.clone(),
        patient_sex: patient.sex.clone(),
        patient_position: Some("HFS".into()),
        position_reference_indicator: String::new(),
        acquisition_number: None,
        kvp: None,
        study_date,
        study_time,
        series_date: None,
        acquisition_date,
        acquisition_time,
        study_id: String::new(),
        accession_number: String::new(),
        referring_physician_name: String::new(),
        study_description: String::new(),
        series_description: "VenusX source CT".into(),
        derivation_description: "VenusX DB10 uncompressed CTValue; signed HU, no resampling".into(),
        series_number: 1,
        instance_number: i32::try_from(number).map_err(|_| "Too many VenusX CT slices")?,
        image_position_patient: study.slice_position(slice.position_mm),
        image_orientation_patient: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0],
        pixel_spacing: [study.pixel_spacing_mm; 2],
        slice_thickness: thickness,
        slice_location: Some(-slice.position_mm),
        rows: size,
        columns: size,
        bits_allocated: 16,
        bits_stored: 16,
        high_bit: 15,
        pixel_representation: 1,
        rescale_intercept: 0.0,
        rescale_slope: 1.0,
        window_center: study.window_center,
        window_width: study.window_width,
        pixel_data: pixels,
    };
    write_ct_slice(&request).map(|_| ())
}

fn write_structure(
    snapshot: &VenusxSnapshot,
    study: &Study,
    structure: &Structure,
    written_slices: &HashSet<i64>,
    patient: &PatientMetadata,
    file: &Path,
) -> Result<(usize, usize), String> {
    study.validate_geometry()?;
    validate_dicom_uid(&structure.instance_uid, "VenusX structure UID")?;
    let slices = snapshot
        .records
        .slices
        .iter()
        .filter(|slice| slice.study_id == study.id)
        .map(|slice| (slice.id, slice))
        .collect::<HashMap<_, _>>();
    if slices.is_empty() || slices.keys().any(|id| !written_slices.contains(id)) {
        return Err(
            "VenusX RTSTRUCT requires all referenced source CT slices to be successfully written"
                .into(),
        );
    }
    let mut entries = Vec::new();
    let mut empty_contours = 0usize;
    let mut unknown_colors = 0usize;
    for roi in snapshot
        .records
        .rois
        .iter()
        .filter(|roi| roi.structure_id == structure.id)
    {
        let mut contours = Vec::new();
        for curve in snapshot
            .records
            .contours
            .iter()
            .filter(|curve| curve.roi_id == roi.id)
        {
            let slice = slices.get(&curve.slice_id).ok_or(
                "Broken VenusX contour association: referenced slice belongs to another study",
            )?;
            if !curve.position_mm.is_finite()
                || (curve.position_mm - slice.position_mm).abs() > 0.0001
            {
                return Err(
                    "VenusX contour position disagrees with its explicitly referenced source slice"
                        .into(),
                );
            }
            let points = study.contour_points(
                curve
                    .points
                    .as_deref()
                    .ok_or_else(|| format!("{SOURCE_MISSING}Source contour points are NULL"))?,
                curve.position_mm,
            )?;
            let geometric_type = match points.len() {
                0 => {
                    empty_contours += 1;
                    continue;
                }
                1 => "POINT",
                2 => {
                    return Err(
                        "Two-point VenusX contours have no supported source geometric type".into(),
                    )
                }
                _ => "CLOSED_PLANAR",
            };
            let data = points
                .iter()
                .flat_map(|point| point.map(format_dicom_decimal))
                .collect();
            contours.push(ContourEntry {
                geometric_type: geometric_type.into(),
                number_of_points: points.len(),
                contour_data: data,
                referenced_sop_class_uid: CT_IMAGE_SOP_CLASS_UID.into(),
                referenced_sop_instance_uid: Some(slice.instance_uid.clone()),
            });
        }
        let attribute = roi.attribute.as_deref().unwrap_or("").to_ascii_uppercase();
        let interpreted = match attribute.as_str() {
            "ORGAN" => "ORGAN",
            "EXTERNAL" => "EXTERNAL",
            _ => "",
        };
        let number = usize::try_from(roi.id).map_err(|_| "Invalid source ROI number")?;
        let display_color = match roi
            .color
            .as_deref()
            .filter(|color| !color.trim().is_empty())
        {
            Some(color) => {
                let parsed = parse_color(color)?;
                if parsed.is_none() {
                    unknown_colors += 1;
                }
                parsed
            }
            None => None,
        };
        entries.push(StructureEntry {
            roi_number: number,
            roi_name: roi.name.clone(),
            roi_display_color: display_color,
            generation_algorithm: String::new(),
            referenced_frame_of_reference_uid: study.frame_uid.clone(),
            roi_volume: roi.volume_cm3.map(format_dicom_decimal),
            populate_observation_fields: true,
            observation_number: number,
            interpreted_type: interpreted.into(),
            roi_interpreter: String::new(),
            contours,
        });
    }
    let (study_date, study_time) = source_date_time(study.created_at.as_deref())?;
    let (date, time) = source_date_time(structure.created_at.as_deref())?;
    let request = WriteRtStructRequest {
        output_file: file.to_string_lossy().into(),
        struct_instance_uid: structure.instance_uid.clone(),
        struct_series_instance_uid: generate_dicom_series_uid("RTSTRUCT", &structure.instance_uid),
        instance_creation_date: date.clone(),
        instance_creation_time: time.clone(),
        study_date,
        study_time,
        structure_set_date: Some(date),
        structure_set_time: Some(time),
        patient_name: patient.name.clone(),
        patient_id: patient.id.clone(),
        patient_birth_date: patient.birth_date.clone(),
        patient_sex: patient.sex.clone(),
        referring_physician_name: String::new(),
        physicians_of_record: String::new(),
        study_description: String::new(),
        structure_set_label: format!("VX_{}", structure.id),
        study_id: String::new(),
        manufacturer_model_name: "PMS VenusX source converter".into(),
        software_versions: vec![env!("CARGO_PKG_VERSION").into()],
        study_instance_uid: study.study_uid.clone(),
        referenced_study_instance_uid: study.study_uid.clone(),
        frame_of_reference_uid: study.frame_uid.clone(),
        referenced_series_instance_uid: study.series_uid.clone(),
        structure_set_name: structure.name.clone(),
        series_number: "1".into(),
        contour_images: slices
            .values()
            .map(|slice| ContourImageRef {
                referenced_sop_class_uid: CT_IMAGE_SOP_CLASS_UID.into(),
                referenced_sop_instance_uid: slice.instance_uid.clone(),
            })
            .collect(),
        structure_entries: entries,
    };
    write_rtstruct_file(&request).map(|_| (empty_contours, unknown_colors))
}

fn parse_color(value: &str) -> Result<Option<Vec<i32>>, String> {
    let value = value.trim();
    let color = if let Some(hex) = value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
    {
        if hex.len() != 8 {
            return Err("Invalid source VenusX ARGB color length".into());
        }
        u32::from_str_radix(hex, 16)
            .map_err(|error| format!("Invalid source ROI color: {error}"))?
    } else {
        // DB10 also retains legacy VCL symbolic colors, not just ARGB literals.
        match value.to_ascii_lowercase().as_str() {
            "clblack" => 0x000000,
            "clmaroon" => 0x800000,
            "clgreen" => 0x008000,
            "clolive" => 0x808000,
            "clnavy" => 0x000080,
            "clpurple" => 0x800080,
            "clteal" => 0x008080,
            "clgray" => 0x808080,
            "clsilver" => 0xc0c0c0,
            "clred" => 0xff0000,
            "cllime" => 0x00ff00,
            "clyellow" => 0xffff00,
            "clblue" => 0x0000ff,
            "clfuchsia" => 0xff00ff,
            "claqua" => 0x00ffff,
            "clwhite" => 0xffffff,
            _ => return Ok(None),
        }
    };
    Ok(Some(vec![
        ((color >> 16) & 255) as i32,
        ((color >> 8) & 255) as i32,
        (color & 255) as i32,
    ]))
}

fn write_dose(
    snapshot: &VenusxSnapshot,
    source: &Path,
    study: &Study,
    plan: &Plan,
    struct_uid: Option<String>,
    patient: &PatientMetadata,
    file: &Path,
) -> Result<f64, String> {
    study.validate_geometry()?;
    validate_dicom_uid(&plan.instance_uid, "VenusX source RTPLAN UID")?;
    let prescriptions = snapshot
        .records
        .prescriptions
        .iter()
        .filter(|rx| rx.plan_id == plan.id)
        .collect::<Vec<_>>();
    if prescriptions.is_empty() || prescriptions.iter().any(|rx| rx.dose_type != Some(3006)) {
        return Err(
            "VenusX dose physical-cGy semantics require source DB10 RxDoseType=3006".into(),
        );
    }
    let columns = plan
        .columns
        .filter(|count| *count > 0)
        .ok_or("Missing VenusX dose columns")?;
    let rows = plan
        .rows
        .filter(|count| *count > 0)
        .ok_or("Missing VenusX dose rows")?;
    let spacing_cm = positive(plan.spacing_cm, "dose spacing")?;
    let w0 = finite(plan.origin_w_cm, "dose W origin")?;
    let l0 = finite(plan.origin_l_cm, "dose L origin")?;
    let h0 = finite(plan.origin_h_cm, "dose H origin")?;
    let height = nonnegative(plan.height_cm, "dose height")?;
    let width = nonnegative(plan.width_cm, "dose width")?;
    let length = nonnegative(plan.length_cm, "dose length")?;
    if (height - (rows - 1) as f64 * spacing_cm).abs() > 0.0001
        || (width - (columns - 1) as f64 * spacing_cm).abs() > 0.0001
    {
        return Err("VenusX source dose dimensions disagree with calculation bounds".into());
    }
    let slices = snapshot
        .records
        .slices
        .iter()
        .map(|slice| (slice.id, slice))
        .collect::<HashMap<_, _>>();
    let mut planes = snapshot
        .records
        .doses
        .iter()
        .filter(|dose| dose.owner_id == PLAN_DOSE_ID_BASE + plan.id)
        .collect::<Vec<_>>();
    if planes.is_empty() {
        return Err(format!("{SOURCE_MISSING}No source PLAN-dose planes"));
    }
    if planes.iter().any(|plane| {
        slices
            .get(&plane.slice_id)
            .is_none_or(|slice| slice.study_id != study.id)
    }) {
        return Err("Broken VenusX PLAN-dose/study association".into());
    }
    planes.sort_by(|left, right| {
        slices[&right.slice_id]
            .position_mm
            .total_cmp(&slices[&left.slice_id].position_mm)
    });
    let mut seen = HashSet::new();
    let mut values = Vec::new();
    let first_position = slices[&planes[0].slice_id].position_mm;
    for (index, plane) in planes.iter().enumerate() {
        let position = slices[&plane.slice_id].position_mm;
        if !seen.insert(plane.slice_id)
            || !position.is_finite()
            || (first_position - position - index as f64 * spacing_cm * 10.0).abs() > 0.001
        {
            return Err(
                "VenusX PLAN-dose slice grid is duplicate, incomplete or nonuniform".into(),
            );
        }
        values.extend(decode_dose_plane(
            &read_payload(source, plane.dose_file.as_deref(), "RTDOSE")?,
            columns,
            rows,
        )?);
    }
    let last_position = slices[&planes.last().ok_or("No source dose planes")?.slice_id].position_mm;
    // SliceID positions define Z; calculation-region edges can fall between CT planes.
    if (last_position - l0 * 10.0).abs() > spacing_cm * 10.0 / 2.0
        || (length - (planes.len() - 1) as f64 * spacing_cm).abs() > 0.0001
    {
        return Err(
            "VenusX PLAN-dose slice coverage disagrees with source calculation bounds".into(),
        );
    }
    let maximum = values.iter().copied().fold(0.0, f64::max);
    // A power-of-ten quantum has an exact, short DS representation and never uses reference-dose fitting.
    let step = if maximum == 0.0 {
        1.0
    } else {
        10f64.powf((maximum / f64::from(u32::MAX)).log10().ceil())
    };
    let pixels = values
        .iter()
        .map(|value| {
            let encoded = (value / step).round();
            if !encoded.is_finite() || encoded < 0.0 || encoded > f64::from(u32::MAX) {
                return Err("VenusX dose quantization overflows".to_string());
            }
            Ok(encoded as u32)
        })
        .collect::<Result<Vec<_>, String>>()?;
    let position = [
        (w0 - study.origin_w_cm) * 10.0,
        study.size as f64 * study.pixel_spacing_mm - (study.origin_h_cm + h0 + height) * 10.0,
        -first_position,
    ];
    let pixel_file = file.with_extension("pixels.tmp");
    let (study_date, study_time) = source_date_time(study.created_at.as_deref())?;
    let (date, _) = source_date_time(plan.created_at.as_deref())?;
    let request = WriteRtDoseRequest {
        output_file: file.to_string_lossy().into(),
        dose_instance_uid: generate_dicom_series_uid("VENUSX-PLAN-DOSE", &plan.instance_uid),
        instance_creation_date: date,
        study_date,
        study_time,
        manufacturer_model_name: "PMS VenusX source converter".into(),
        software_versions: vec![env!("CARGO_PKG_VERSION").into()],
        physicians_of_record: String::new(),
        patient_name: patient.name.clone(),
        patient_birth_date: patient.birth_date.clone(),
        patient_id: patient.id.clone(),
        patient_sex: patient.sex.clone(),
        slice_thickness: spacing_cm * 10.0,
        study_instance_uid: study.study_uid.clone(),
        frame_of_reference_uid: study.frame_uid.clone(),
        study_id: String::new(),
        image_position_patient: position.to_vec(),
        image_orientation_patient: vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0],
        prepare_request: PrepareRtDoseRequest {
            patient_position: "HFS".into(),
            internal_anchor_mode: false,
            image_orientation_patient_override: Some(vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0]),
            referenced_rtplan_sop_instance_uid: plan.instance_uid.clone(),
            referenced_struct_sop_instance_uid: struct_uid,
            dose_summation_type: "PLAN".into(),
            tissue_heterogeneity_correction: String::new(),
            fraction_group_number: None,
            dimensions: [columns, rows, planes.len()],
            spacing_mm: [spacing_cm * 10.0; 3],
            image_position_patient: position,
            dose_grid_origin_cm: [w0, l0, h0],
            dose_grid_spacing_cm: [spacing_cm; 3],
            pixel_data_output_path: pixel_file.to_string_lossy().into(),
            trial_prescription_dose: None,
            trial_prescription_percent: None,
            beams: Vec::new(),
        },
    };
    let result = export_source_scaled_rtdose_u32(&request, &pixels, "GY", step);
    remove_failed_file(&pixel_file)?;
    result.map(|_| step)
}

fn finite(value: Option<f64>, label: &str) -> Result<f64, String> {
    value
        .filter(|value| value.is_finite() && value.abs() < 1e37)
        .ok_or_else(|| format!("Required VenusX {label} is absent, unset or invalid"))
}

fn positive(value: Option<f64>, label: &str) -> Result<f64, String> {
    let value = finite(value, label)?;
    if value <= 0.0 {
        return Err(format!("Required VenusX {label} must be positive"));
    }
    Ok(value)
}

fn nonnegative(value: Option<f64>, label: &str) -> Result<f64, String> {
    let value = finite(value, label)?;
    if value < 0.0 {
        return Err(format!("Required VenusX {label} must be nonnegative"));
    }
    Ok(value)
}

fn resolve_output_location(output: &Path) -> Result<PathBuf, String> {
    let mut ancestor = if output.is_absolute() {
        output.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|error| error.to_string())?
            .join(output)
    };
    let mut suffix = Vec::new();
    while !ancestor.try_exists().map_err(|error| error.to_string())? {
        suffix.push(
            ancestor
                .file_name()
                .ok_or("Invalid VenusX output path")?
                .to_os_string(),
        );
        if !ancestor.pop() {
            return Err("VenusX output has no existing ancestor".into());
        }
    }
    let mut resolved = ancestor.canonicalize().map_err(|error| error.to_string())?;
    for component in suffix.into_iter().rev() {
        resolved.push(component);
    }
    Ok(resolved)
}
fn remove_failed_file(file: &Path) -> Result<(), String> {
    match fs::remove_file(file) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!(
            "Cannot remove partial VenusX object {}: {error}",
            file.display()
        )),
    }
}

fn case_label(path: &Path) -> String {
    path.parent()
        .and_then(Path::file_name)
        .unwrap_or_default()
        .to_string_lossy()
        .into()
}

fn validate_options(options: &ExportOptions) -> Result<(), String> {
    if options
        .modalities
        .iter()
        .any(|modality| !["CT", "RTSTRUCT", "RTPLAN", "RTDOSE"].contains(&modality.as_str()))
        || options
            .rtdose_export_modes
            .iter()
            .any(|mode| *mode != RtDoseExportMode::Plan)
        || options.anonymize
        || !options.trial_names.is_empty()
        || options.coordinate_strategy == CoordinateStrategy::Internal
        || options.image_export_strategy != ImageExportStrategy::Auto
        || options.write_geometry_diagnostics
    {
        return Err("Unsupported VenusX option: only source CT/RTSTRUCT and PLAN-dose with automatic DICOM coordinates are available; no option is silently ignored".into());
    }
    Ok(())
}
