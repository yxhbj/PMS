//! Monaco DICOM naming and patient identity normalization helpers.

use crate::inventory::MonacoPatientSummary;

pub fn sanitize_uid(value: &str) -> String {
    value
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character
            } else {
                '_'
            }
        })
        .collect()
}

pub fn first_non_empty(value: &str, fallback: &str) -> String {
    if value.trim().is_empty() {
        fallback.to_string()
    } else {
        value.to_string()
    }
}

pub fn monaco_patient_name(patient: &MonacoPatientSummary) -> String {
    let name = patient.patient_name.trim();
    if name.contains('^') {
        return name.to_string();
    }
    let mut parts = name.split_whitespace().collect::<Vec<_>>();
    if parts.is_empty() {
        return String::new();
    }
    let last = parts.remove(0);
    if parts.is_empty() {
        last.to_string()
    } else {
        format!("{}^{}", last, parts.join("^"))
    }
}

pub fn normalize_date(value: &str) -> String {
    value
        .chars()
        .filter(|character| character.is_ascii_digit())
        .take(8)
        .collect()
}

pub fn normalize_patient_sex(value: &str) -> String {
    match value.trim().to_ascii_uppercase().as_str() {
        "M" | "MALE" => "M".to_string(),
        "F" | "FEMALE" => "F".to_string(),
        "O" | "OTHER" => "O".to_string(),
        _ => String::new(),
    }
}

pub fn normalize_monaco_roi_type(value: &str) -> String {
    match value.trim().to_ascii_uppercase().as_str() {
        "ORGAN" | "EXTERNAL" | "PTV" | "CTV" | "GTV" | "TREATED_VOLUME" | "IRRAD_VOLUME"
        | "BOLUS" | "AVOIDANCE" | "MARKER" | "REGISTRATION" | "ISOCENTER" | "CONTRAST_AGENT"
        | "CAVITY" | "BRACHY_CHANNEL" | "BRACHY_ACCESSORY" | "BRACHY_SRC_APP" => {
            value.trim().to_ascii_uppercase()
        }
        _ => "ORGAN".to_string(),
    }
}

pub fn parse_bool(value: &str) -> Option<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "true" | "1" => Some(true),
        "false" | "0" => Some(false),
        _ => None,
    }
}
