use serde::Serialize;

pub const SOURCE_MISSING: &str = "[source-missing] ";

pub fn issue_from_error(object: &str, error: String) -> ConversionIssue {
    match error.strip_prefix(SOURCE_MISSING) {
        Some(reason) => ConversionIssue::new(object, IssueCategory::SourceMissing, reason),
        None => ConversionIssue::new(object, IssueCategory::ConversionError, error),
    }
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum IssueCategory {
    SourceMissing,
    DependencyMissing,
    Unsupported,
    ConversionError,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversionIssue {
    pub object: String,
    pub category: IssueCategory,
    pub reason: String,
}

impl ConversionIssue {
    pub fn new(object: &str, category: IssueCategory, reason: impl Into<String>) -> Self {
        Self {
            object: object.into(),
            category,
            reason: reason.into(),
        }
    }
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ConversionStatus {
    Success,
    PartialSuccess,
    NoData,
    Failed,
}

pub fn conversion_status(output_count: usize, issues: &[ConversionIssue]) -> ConversionStatus {
    if issues.iter().any(|issue| {
        matches!(
            issue.category,
            IssueCategory::Unsupported | IssueCategory::ConversionError
        )
    }) {
        ConversionStatus::Failed
    } else if output_count == 0 {
        ConversionStatus::NoData
    } else if issues.is_empty() {
        ConversionStatus::Success
    } else {
        ConversionStatus::PartialSuccess
    }
}

pub fn has_conversion_error(issues: &[ConversionIssue]) -> bool {
    issues.iter().any(|issue| {
        matches!(
            issue.category,
            IssueCategory::Unsupported | IssueCategory::ConversionError
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_source_keeps_usable_output_and_empty_source_is_not_failure() {
        let issues = [ConversionIssue::new(
            "RTDOSE",
            IssueCategory::SourceMissing,
            "no dose records",
        )];
        assert_eq!(
            conversion_status(1, &issues),
            ConversionStatus::PartialSuccess
        );
        assert_eq!(conversion_status(0, &issues), ConversionStatus::NoData);
        assert!(!has_conversion_error(&issues));
    }

    #[test]
    fn existing_but_unconvertible_data_is_never_no_data() {
        for category in [IssueCategory::Unsupported, IssueCategory::ConversionError] {
            let issues = [ConversionIssue::new(
                "RTPLAN",
                category,
                "missing required mapped control point",
            )];
            assert_eq!(conversion_status(0, &issues), ConversionStatus::Failed);
            assert_eq!(conversion_status(1, &issues), ConversionStatus::Failed);
            assert!(has_conversion_error(&issues));
        }
    }

    #[test]
    fn only_explicit_source_checks_can_downgrade_export_errors() {
        assert_eq!(
            issue_from_error("CT", "missing required metadata".into()).category,
            IssueCategory::ConversionError
        );
        assert_eq!(
            issue_from_error("CT", format!("{}absent file", SOURCE_MISSING)).category,
            IssueCategory::SourceMissing
        );
        let mut blockers = Vec::new();
        let mut issues = Vec::new();
        record_issue(
            &mut blockers,
            &mut issues,
            "RTDOSE",
            IssueCategory::SourceMissing,
            "no source dose",
        );
        blockers.push("decoder failed".into());
        complete_issues(&blockers, &mut issues);
        assert!(has_conversion_error(&issues));
    }

    #[test]
    fn silent_skip_of_existing_source_is_a_conversion_error() {
        let mut issues = Vec::new();
        check_object_output("RTPLAN", true, 1, 0, &["CT"], &mut issues);
        assert!(has_conversion_error(&issues));
        let mut issues = Vec::new();
        check_object_output("CT", true, 0, 0, &[], &mut issues);
        check_object_output("RTPLAN", true, 1, 0, &["CT"], &mut issues);
        assert!(!has_conversion_error(&issues));
        assert_eq!(issues[1].category, IssueCategory::DependencyMissing);
    }
}

pub fn record_issue(
    blockers: &mut Vec<String>,
    issues: &mut Vec<ConversionIssue>,
    object: &str,
    category: IssueCategory,
    reason: impl Into<String>,
) {
    let reason = reason.into();
    blockers.push(reason.clone());
    issues.push(ConversionIssue::new(object, category, reason));
}

pub fn complete_issues(blockers: &[String], issues: &mut Vec<ConversionIssue>) {
    for reason in blockers {
        if !issues.iter().any(|issue| &issue.reason == reason) {
            issues.push(ConversionIssue::new(
                "export",
                IssueCategory::ConversionError,
                reason.clone(),
            ));
        }
    }
}

pub fn emit_conversion_result(
    label: &str,
    source: &std::path::Path,
    output: &std::path::Path,
    output_count: usize,
    issues: &[ConversionIssue],
    progress: &dyn Fn(&str),
) {
    let result = serde_json::json!({"label": label, "archivePath": source.to_string_lossy(),
        "outputDirectory": output.to_string_lossy(), "outputCount": output_count,
        "status": conversion_status(output_count, issues), "objectIssues": issues});
    progress(&format!("[conversion-result] {}", result));
}

pub fn record_export_error(
    blockers: &mut Vec<String>,
    issues: &mut Vec<ConversionIssue>,
    object: &str,
    context: &str,
    error: String,
) {
    let issue = issue_from_error(object, error);
    record_issue(
        blockers,
        issues,
        object,
        issue.category,
        format!("{}: {}", context, issue.reason),
    );
}

pub fn check_object_output(
    object: &str,
    requested: bool,
    source_count: usize,
    output_count: usize,
    dependencies: &[&str],
    issues: &mut Vec<ConversionIssue>,
) {
    if !requested || output_count > 0 || issues.iter().any(|issue| issue.object == object) {
        return;
    }
    if source_count == 0 {
        issues.push(ConversionIssue::new(
            object,
            IssueCategory::SourceMissing,
            "no source objects",
        ));
    } else if issues.iter().any(|issue| {
        dependencies.contains(&issue.object.as_str())
            && matches!(
                issue.category,
                IssueCategory::SourceMissing | IssueCategory::DependencyMissing
            )
    }) {
        issues.push(ConversionIssue::new(
            object,
            IssueCategory::DependencyMissing,
            "required source dependency is absent",
        ));
    } else {
        issues.push(ConversionIssue::new(
            object,
            IssueCategory::ConversionError,
            "source objects exist but no output was generated",
        ));
    }
}
