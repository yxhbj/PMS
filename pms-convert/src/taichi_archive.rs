//! Normal conversion entry for a complete, explicitly selected TaiChi model.

use std::collections::HashSet;
use std::path::Path;

use crate::options::{CoordinateStrategy, ExportOptions, ImageExportStrategy, RtDoseExportMode};
use crate::taichi_model_export::{export_taichi_best_effort, TaichiConversionAttempt};
use crate::taichi_model_export::{export_taichi_plan, TaichiResearchManifest};

pub fn export_taichi_directory_best_effort(
    input: &Path,
    destination: &Path,
    options: &ExportOptions,
) -> Result<TaichiConversionAttempt, String> {
    validate_options(options)?;
    let mut warnings = Vec::new();
    let header = pms_taichi::inventory::read_patient_header(input, &mut warnings);
    if !warnings.is_empty() {
        return Err(format!(
            "Cannot select TaiChi patient: {}",
            warnings.join("; ")
        ));
    }
    if !options.patient_is_selected(&header.patient_id, &input.to_string_lossy()) {
        return Err("TaiChi source patient does not match the explicit patient selection".into());
    }
    export_taichi_best_effort(
        input,
        &options.plan_ids[0],
        destination,
        &options.modalities,
    )
}

pub fn export_taichi_directory(
    input: &Path,
    destination: &Path,
    options: &ExportOptions,
) -> Result<TaichiResearchManifest, String> {
    validate_options(options)?;
    let mut warnings = Vec::new();
    let header = pms_taichi::inventory::read_patient_header(input, &mut warnings);
    if !warnings.is_empty() {
        return Err(format!(
            "Cannot select TaiChi patient: {}",
            warnings.join("; ")
        ));
    }
    if !options.patient_is_selected(&header.patient_id, &input.to_string_lossy()) {
        return Err("TaiChi source patient does not match the explicit patient selection".into());
    }
    export_taichi_plan(input, &options.plan_ids[0], destination)
}

fn validate_options(options: &ExportOptions) -> Result<(), String> {
    if options.plan_ids.len() != 1 || options.plan_ids[0].is_empty() {
        return Err("TaiChi requires --plan-ids=<one source model UID>; use __taichi_probe_archive --patient-data to list models. Clinical/QA models are never auto-selected.".into());
    }
    let allowed = ["CT", "RTSTRUCT", "RTPLAN", "RTDOSE"]
        .into_iter()
        .collect::<HashSet<_>>();
    let selected = options
        .modalities
        .iter()
        .map(String::as_str)
        .collect::<HashSet<_>>();
    if !selected.is_subset(&allowed) {
        return Err("TaiChi supports CT,RTSTRUCT,RTPLAN,RTDOSE only".into());
    }
    if options.anonymize
        || !options.trial_names.is_empty()
        || options.coordinate_strategy == CoordinateStrategy::Internal
        || options.image_export_strategy != ImageExportStrategy::Auto
        || options.write_geometry_diagnostics
        || options
            .rtdose_export_modes
            .iter()
            .any(|mode| *mode != RtDoseExportMode::Plan)
    {
        return Err("Unsupported TaiChi option: anonymization, trial filtering, internal coordinates, image strategy, geometry diagnostics or non-PLAN dose; no option is silently ignored".into());
    }
    if options.unlicensed_plan_limit.is_some() {
        // One TaiChi model/plan is exported per run; route it through the shared
        // limit so every TPS enforces the same licensing rule.
        options.enforce_unlicensed_plan_limit(1)?;
    }
    if options.unlicensed_require_patient_selection
        && options.patient_mrn.is_none()
        && options.patient_path.is_empty()
    {
        return Err("TaiChi unlicensed conversion requires --patient-mrn or --patient-path".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_explicit_model_and_accepts_only_supported_complete_options() {
        let mut options = ExportOptions::default();
        assert!(validate_options(&options).is_err());
        options.plan_ids = vec!["1.2.3".into()];
        validate_options(&options).unwrap();
        options.modalities = vec!["CT".into()];
        assert!(validate_options(&options).is_ok());
        options.modalities = vec![
            "CT".into(),
            "RTSTRUCT".into(),
            "RTPLAN".into(),
            "RTDOSE".into(),
        ];
        validate_options(&options).unwrap();
        options.rtdose_export_modes = vec![RtDoseExportMode::Beam];
        assert!(validate_options(&options).is_err());
        options.rtdose_export_modes.clear();
        options.anonymize = true;
        assert!(validate_options(&options).is_err());
        options.anonymize = false;
        options.plan_ids.push("1.2.4".into());
        assert!(validate_options(&options).is_err());
    }

    #[test]
    fn preserves_license_selection_and_limit_checks() {
        let mut options = ExportOptions {
            plan_ids: vec!["1.2.3".into()],
            unlicensed_require_patient_selection: true,
            unlicensed_plan_limit: Some(5),
            ..Default::default()
        };
        assert!(validate_options(&options).is_err());
        options.patient_mrn = Some("P001".into());
        validate_options(&options).unwrap();
        options.unlicensed_plan_limit = Some(0);
        assert!(validate_options(&options).is_err());
    }
}
