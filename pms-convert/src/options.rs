use std::collections::HashSet;
use std::ffi::OsString;

pub const USAGE: &str = "Usage:\n  pms-cli <input-path> <output-dir> [--modalities=CT,MR,...] [--patient-mrn=MRN] [--patient-path=Institution_2/Mount_0/Patient_1516]... [--patient-path-file=PATH] [--plan-ids=0,2] [--trial-names=Trial_1,VMAT] [--rtdose-exports=auto|plan,beam,fraction] [--image-export=auto|prefer-original|prefer-synthetic|synthetic-only] [--coordinate-space=auto|dicom|internal] [--write-geometry-diagnostics] [--anonymize] [--license-key=JSON|--license-file=PATH|--license-db=PATH]\n";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RtDoseExportMode {
    Plan,
    Beam,
    Fraction,
}

impl RtDoseExportMode {
    fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "plan" => Some(Self::Plan),
            "beam" => Some(Self::Beam),
            "fraction" => Some(Self::Fraction),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ImageExportStrategy {
    #[default]
    Auto,
    PreferOriginal,
    PreferSynthetic,
    SyntheticOnly,
}

impl ImageExportStrategy {
    fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "auto" => Some(Self::Auto),
            "prefer-original" => Some(Self::PreferOriginal),
            "prefer-synthetic" => Some(Self::PreferSynthetic),
            "synthetic-only" => Some(Self::SyntheticOnly),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CoordinateStrategy {
    #[default]
    Auto,
    Dicom,
    Internal,
}

impl CoordinateStrategy {
    fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "auto" => Some(Self::Auto),
            "dicom" => Some(Self::Dicom),
            "internal" => Some(Self::Internal),
            _ => None,
        }
    }

    pub fn applies_dicom_bridge(self) -> bool {
        !matches!(self, Self::Internal)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExportOptions {
    pub modalities: Vec<String>,
    pub patient_mrn: Option<String>,
    /// Explicitly selected patient archive paths. May be empty, meaning all
    /// patients that match the other filters are converted. Multiple values can
    /// be supplied by repeating `--patient-path=...` or via `--patient-path-file`.
    pub patient_path: Vec<String>,
    pub plan_ids: Vec<String>,
    pub trial_names: Vec<String>,
    pub rtdose_export_modes: Vec<RtDoseExportMode>,
    pub image_export_strategy: ImageExportStrategy,
    pub coordinate_strategy: CoordinateStrategy,
    pub write_geometry_diagnostics: bool,
    pub anonymize: bool,
    pub unlicensed_plan_limit: Option<usize>,
    pub unlicensed_require_patient_selection: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExportSelection {
    pub rtimg_all: bool,
    pub want_reg: bool,
    pub want_rtstruct: bool,
    pub want_rtplan: bool,
    pub want_rtdose: bool,
    pub need_plan_export: bool,
    pub want_image_export: bool,
    pub image_filters: Vec<String>,
}

impl ExportOptions {
    /// Unlicensed runs may convert at most `unlicensed_plan_limit` plans. The
    /// limit is injected by the native bridge (5) and must apply to every TPS.
    pub fn enforce_unlicensed_plan_limit(&self, selected_plan_count: usize) -> Result<(), String> {
        let Some(limit) = self.unlicensed_plan_limit else {
            return Ok(());
        };
        if selected_plan_count > limit {
            return Err(format!(
                "Formal authorization is required for {} selected plan(s) (limit {})",
                selected_plan_count, limit
            ));
        }
        Ok(())
    }

    pub fn selection(&self) -> ExportSelection {
        selection_from_modalities(&self.modalities)
    }

    pub fn plan_is_selected(&self, plan_id: &str) -> bool {
        self.plan_ids.is_empty() || self.plan_ids.iter().any(|value| value == plan_id)
    }

    pub fn trial_is_selected(&self, trial_name: &str) -> bool {
        self.trial_names.is_empty() || self.trial_names.iter().any(|value| value == trial_name)
    }

    pub fn patient_is_selected(&self, mrn: &str, patient_path: &str) -> bool {
        let mrn_matches = self.patient_mrn.as_deref().map_or(true, |expected| {
            expected.trim().eq_ignore_ascii_case(mrn.trim())
        });
        let path_matches = self.patient_path.is_empty()
            || self.patient_path.iter().any(|candidate| {
                let expected = normalize_patient_filter_path(candidate);
                let actual = normalize_patient_filter_path(patient_path);
                expected.eq_ignore_ascii_case(&actual)
                    || actual.strip_suffix(&format!("/{}", expected)).is_some()
                    || expected.strip_suffix(&format!("/{}", actual)).is_some()
            });
        mrn_matches && path_matches
    }

    pub fn rtdose_export_modes(&self) -> Vec<RtDoseExportMode> {
        if self.rtdose_export_modes.is_empty() {
            return Vec::new();
        }
        self.rtdose_export_modes.clone()
    }
}

pub fn has_help_flag(args: &[OsString]) -> bool {
    args.iter()
        .any(|value| matches!(value.to_str(), Some("-h") | Some("--help") | Some("help")))
}

pub fn parse_export_options(extra_args: &[OsString]) -> Result<ExportOptions, String> {
    let mut options = ExportOptions::default();
    for value in extra_args {
        let Some(text) = value.to_str() else {
            return Err(
                "Arguments must be valid UTF-8 when exporting an extracted patient directory"
                    .to_string(),
            );
        };

        if let Some(raw) = text.strip_prefix("--modalities=") {
            options.modalities = normalize_modalities(raw);
        } else if let Some(raw) = text.strip_prefix("--patient-mrn=") {
            if !raw.trim().is_empty() {
                options.patient_mrn = Some(raw.trim().to_string());
            }
        } else if let Some(raw) = text.strip_prefix("--patient-path=") {
            let cleaned = normalize_patient_filter_path(raw);
            if !cleaned.is_empty() && !options.patient_path.iter().any(|p| p == &cleaned) {
                options.patient_path.push(cleaned);
            }
        } else if let Some(raw) = text.strip_prefix("--patient-path-file=") {
            let file = raw.trim();
            if !file.is_empty() {
                let contents = std::fs::read_to_string(file).map_err(|error| {
                    format!("Failed to read patient path file {}: {}", file, error)
                })?;
                for line in contents.lines() {
                    let line = line.split('#').next().unwrap_or("");
                    let cleaned = normalize_patient_filter_path(line);
                    if !cleaned.is_empty() && !options.patient_path.iter().any(|p| p == &cleaned) {
                        options.patient_path.push(cleaned);
                    }
                }
            }
        } else if let Some(raw) = text.strip_prefix("--plan-ids=") {
            options.plan_ids = parse_csv_values(raw);
        } else if let Some(raw) = text.strip_prefix("--trial-names=") {
            options.trial_names = parse_csv_values(raw);
        } else if let Some(raw) = text.strip_prefix("--rtdose-exports=") {
            if raw.trim().eq_ignore_ascii_case("auto") || raw.trim().is_empty() {
                options.rtdose_export_modes.clear();
            } else {
                let mut modes = Vec::new();
                for value in raw.split(',') {
                    let mode = RtDoseExportMode::parse(value).ok_or_else(|| {
                        format!("Unsupported RTDOSE export mode: {}", value.trim())
                    })?;
                    if !modes.contains(&mode) {
                        modes.push(mode);
                    }
                }
                if modes.is_empty() {
                    return Err("RTDOSE export mode list cannot be empty".to_string());
                }
                options.rtdose_export_modes = modes;
            }
        } else if let Some(raw) = text.strip_prefix("--image-export=") {
            options.image_export_strategy = ImageExportStrategy::parse(raw)
                .ok_or_else(|| format!("Unsupported image export strategy: {}", raw))?;
        } else if let Some(raw) = text.strip_prefix("--coordinate-space=") {
            options.coordinate_strategy = CoordinateStrategy::parse(raw)
                .ok_or_else(|| format!("Unsupported coordinate strategy: {}", raw))?;
        } else if text == "--write-geometry-diagnostics" {
            options.write_geometry_diagnostics = true;
        } else if text == "--anonymize" {
            options.anonymize = true;
        } else if let Some(raw) = text.strip_prefix("--unlicensed-plan-limit=") {
            let limit = raw
                .trim()
                .parse::<usize>()
                .ok()
                .filter(|value| *value > 0)
                .ok_or_else(|| "Invalid unlicensed plan limit".to_string())?;
            options.unlicensed_plan_limit = Some(limit);
        } else if text == "--unlicensed-require-patient-selection" {
            options.unlicensed_require_patient_selection = true;
        } else {
            return Err(format!(
                "Unsupported option for extracted patient directory input: {}",
                text
            ));
        }
    }
    Ok(options)
}

fn normalize_modalities(raw: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    parse_csv_values(raw)
        .into_iter()
        .map(|value| value.to_ascii_uppercase())
        .filter(|value| seen.insert(value.clone()))
        .collect()
}

fn parse_csv_values(raw: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut normalized = Vec::new();

    for entry in raw.split(',') {
        let cleaned = entry.trim().to_string();
        if cleaned.is_empty() {
            continue;
        }
        if seen.insert(cleaned.clone()) {
            normalized.push(cleaned);
        }
    }

    normalized
}

fn normalize_patient_filter_path(value: &str) -> String {
    value
        .replace('\\', "/")
        .trim_matches('/')
        .trim()
        .to_string()
}

fn selection_from_modalities(modalities: &[String]) -> ExportSelection {
    let modal_set = modalities.iter().cloned().collect::<HashSet<_>>();
    let rtimg_all = modal_set.contains("RTIMG");
    let requested_rtstruct = modal_set.contains("RTSTRUCT");
    let requested_rtplan = modal_set.contains("RTPLAN");
    let want_rtdose = modal_set.contains("RTDOSE");
    let want_reg = modal_set.contains("REG");
    let want_rtplan = requested_rtplan || want_rtdose;
    let want_rtstruct = requested_rtstruct || want_rtplan;
    let need_plan_export = modal_set.is_empty() || want_rtstruct || want_rtplan || want_rtdose;
    let image_filters = modalities
        .iter()
        .filter(|value| !value.starts_with("RT") && value.as_str() != "REG")
        .cloned()
        .collect::<Vec<_>>();
    let want_image_export =
        modal_set.is_empty() || rtimg_all || !image_filters.is_empty() || want_rtstruct || want_reg;

    ExportSelection {
        rtimg_all,
        want_reg,
        want_rtstruct,
        want_rtplan,
        want_rtdose,
        need_plan_export,
        want_image_export,
        image_filters,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_help_flags() {
        assert!(has_help_flag(&[OsString::from("--help")]));
        assert!(has_help_flag(&[OsString::from("help")]));
        assert!(!has_help_flag(&[OsString::from("--modalities=CT")]));
    }

    #[test]
    fn parses_export_options() {
        let options = parse_export_options(&[
            OsString::from("--modalities=ct,RTSTRUCT,ct, mr "),
            OsString::from("--patient-mrn=123"),
            OsString::from("--patient-path=Institution_1/Mount_0/Patient_49"),
            OsString::from("--image-export=prefer-synthetic"),
            OsString::from("--coordinate-space=internal"),
            OsString::from("--rtdose-exports=plan,beam,fraction,beam"),
            OsString::from("--write-geometry-diagnostics"),
        ])
        .unwrap();

        assert_eq!(
            options.modalities,
            vec!["CT".to_string(), "RTSTRUCT".to_string(), "MR".to_string()]
        );
        assert_eq!(options.patient_mrn.as_deref(), Some("123"));
        assert_eq!(
            options.patient_path,
            vec!["Institution_1/Mount_0/Patient_49".to_string()]
        );
        assert_eq!(
            options.image_export_strategy,
            ImageExportStrategy::PreferSynthetic
        );
        assert_eq!(options.coordinate_strategy, CoordinateStrategy::Internal);
        assert_eq!(
            options.rtdose_export_modes,
            vec![
                RtDoseExportMode::Plan,
                RtDoseExportMode::Beam,
                RtDoseExportMode::Fraction
            ]
        );
        assert!(options.write_geometry_diagnostics);
    }

    #[test]
    fn normalizes_modalities() {
        assert_eq!(
            normalize_modalities(" ct , rtplan,RTPLAN,,mr "),
            vec!["CT".to_string(), "RTPLAN".to_string(), "MR".to_string()]
        );
    }

    #[test]
    fn derives_export_selection() {
        let options = ExportOptions {
            modalities: vec!["CT".to_string(), "RTPLAN".to_string(), "MR".to_string()],
            patient_mrn: None,
            patient_path: Vec::new(),
            plan_ids: Vec::new(),
            trial_names: Vec::new(),
            rtdose_export_modes: Vec::new(),
            image_export_strategy: ImageExportStrategy::Auto,
            coordinate_strategy: CoordinateStrategy::Auto,
            write_geometry_diagnostics: false,
            anonymize: false,
            unlicensed_plan_limit: None,
            unlicensed_require_patient_selection: false,
        };

        assert_eq!(
            options.selection(),
            ExportSelection {
                rtimg_all: false,
                want_reg: false,
                want_rtstruct: true,
                want_rtplan: true,
                want_rtdose: false,
                need_plan_export: true,
                want_image_export: true,
                image_filters: vec!["CT".to_string(), "MR".to_string()],
            }
        );
    }

    #[test]
    fn derives_rtstruct_selection_with_image_dependency() {
        let options = ExportOptions {
            modalities: vec!["RTSTRUCT".to_string()],
            patient_mrn: None,
            patient_path: Vec::new(),
            plan_ids: Vec::new(),
            trial_names: Vec::new(),
            rtdose_export_modes: Vec::new(),
            image_export_strategy: ImageExportStrategy::Auto,
            coordinate_strategy: CoordinateStrategy::Auto,
            write_geometry_diagnostics: false,
            anonymize: false,
            unlicensed_plan_limit: None,
            unlicensed_require_patient_selection: false,
        };

        assert_eq!(
            options.selection(),
            ExportSelection {
                rtimg_all: false,
                want_reg: false,
                want_rtstruct: true,
                want_rtplan: false,
                want_rtdose: false,
                need_plan_export: true,
                want_image_export: true,
                image_filters: Vec::new(),
            }
        );
    }

    #[test]
    fn derives_rtdose_selection_with_full_reference_closure() {
        let options = ExportOptions {
            modalities: vec!["RTDOSE".to_string()],
            patient_mrn: None,
            patient_path: Vec::new(),
            plan_ids: Vec::new(),
            trial_names: Vec::new(),
            rtdose_export_modes: Vec::new(),
            image_export_strategy: ImageExportStrategy::Auto,
            coordinate_strategy: CoordinateStrategy::Auto,
            write_geometry_diagnostics: false,
            anonymize: false,
            unlicensed_plan_limit: None,
            unlicensed_require_patient_selection: false,
        };

        let selection = options.selection();
        assert!(selection.want_image_export);
        assert!(selection.want_rtstruct);
        assert!(selection.want_rtplan);
        assert!(selection.want_rtdose);
    }

    #[test]
    fn derives_reg_selection_with_image_dependency_only() {
        let options = ExportOptions {
            modalities: vec!["REG".to_string()],
            ..Default::default()
        };

        assert_eq!(
            options.selection(),
            ExportSelection {
                rtimg_all: false,
                want_reg: true,
                want_rtstruct: false,
                want_rtplan: false,
                want_rtdose: false,
                need_plan_export: false,
                want_image_export: true,
                image_filters: Vec::new(),
            }
        );
    }

    #[test]
    fn parses_unlicensed_conversion_policy_options() {
        let options = parse_export_options(&[
            OsString::from("--unlicensed-plan-limit=5"),
            OsString::from("--unlicensed-require-patient-selection"),
        ])
        .unwrap();

        assert_eq!(options.unlicensed_plan_limit, Some(5));
        assert!(options.unlicensed_require_patient_selection);
    }

    #[test]
    fn unlicensed_plan_limit_applies_to_every_tps() {
        let licensed = ExportOptions::default();
        assert!(
            licensed.enforce_unlicensed_plan_limit(50).is_ok(),
            "licensed runs are unbounded"
        );
        let unlicensed = ExportOptions {
            unlicensed_plan_limit: Some(5),
            ..Default::default()
        };
        assert!(unlicensed.enforce_unlicensed_plan_limit(5).is_ok());
        assert!(
            unlicensed.enforce_unlicensed_plan_limit(6).is_err(),
            "the sixth plan needs authorization"
        );
        let zero = ExportOptions {
            unlicensed_plan_limit: Some(0),
            ..Default::default()
        };
        assert!(
            zero.enforce_unlicensed_plan_limit(1).is_err(),
            "limit 0 blocks every plan"
        );
    }

    #[test]
    fn matches_patient_filters_by_mrn_and_case_path() {
        let options = ExportOptions {
            patient_mrn: Some("MRN-1".to_string()),
            patient_path: vec!["root/case-a".to_string()],
            ..Default::default()
        };

        assert!(options.patient_is_selected("mrn-1", "case-a"));
        assert!(options.patient_is_selected("MRN-1", "root\\case-a"));
        assert!(!options.patient_is_selected("MRN-2", "case-a"));
        assert!(!options.patient_is_selected("MRN-1", "case-b"));
    }

    #[test]
    fn parses_multiple_patient_path_flags() {
        let options = parse_export_options(&[
            OsString::from("--patient-path=Institution_1/Mount_0/Patient_49"),
            OsString::from("--patient-path=Institution_1/Mount_0/Patient_52"),
            OsString::from("--patient-path=Institution_1/Mount_0/Patient_49"),
            OsString::from("--patient-path=Institution_1\\Mount_0\\Patient_60/"),
        ])
        .unwrap();

        // Deduplicated and path-normalized to slashes with trailing slash trimmed.
        assert_eq!(
            options.patient_path,
            vec![
                "Institution_1/Mount_0/Patient_49".to_string(),
                "Institution_1/Mount_0/Patient_52".to_string(),
                "Institution_1/Mount_0/Patient_60".to_string(),
            ]
        );

        assert!(options.patient_is_selected("MRN-X", "Institution_1/Mount_0/Patient_49"));
        assert!(options.patient_is_selected("MRN-X", "Institution_1/Mount_0/Patient_52"));
        assert!(!options.patient_is_selected("MRN-X", "Institution_1/Mount_0/Patient_70"));
    }

    #[test]
    fn parses_patient_paths_from_file_ignoring_comments() {
        let root = std::env::temp_dir().join("pms-options-patient-path-file-test");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("patients.txt");
        std::fs::write(
            &file,
            [
                "# selected patients",
                "Institution_1/Mount_0/Patient_49",
                "  Institution_1/Mount_0/Patient_52  # trailing comment",
                "",
                "Institution_1/Mount_0/Patient_60/",
            ]
            .join("\n"),
        )
        .unwrap();

        let options = parse_export_options(&[OsString::from(format!(
            "--patient-path-file={}",
            file.display()
        ))])
        .unwrap();

        assert_eq!(
            options.patient_path,
            vec![
                "Institution_1/Mount_0/Patient_49".to_string(),
                "Institution_1/Mount_0/Patient_52".to_string(),
                "Institution_1/Mount_0/Patient_60".to_string(),
            ]
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
