//! TOMO DICOM naming and patient identity normalization helpers.

use crate::inventory::{TomoImageSummary, TomoPatientSummary, TomoPlanSummary};

pub fn tomo_patient_name(patient: &TomoPatientSummary) -> String {
    let name = patient.patient_name.trim();
    if name.contains('^') {
        return name.to_string();
    }
    let mut parts = name.split_whitespace().collect::<Vec<_>>();
    if parts.is_empty() {
        return String::new();
    }
    let last = parts.pop().unwrap_or_default();
    if parts.is_empty() {
        last.to_string()
    } else {
        format!("{}^{}", last, parts.join("^"))
    }
}

pub fn patient_position(image: &TomoImageSummary, patient: &TomoPatientSummary) -> String {
    first_non_empty(
        &image.patient_position,
        &patient_position_from_patient(patient),
    )
}

pub fn patient_position_for_plan(plan: &TomoPlanSummary, patient: &TomoPatientSummary) -> String {
    first_non_empty(
        &plan.patient_position,
        &patient_position_from_patient(patient),
    )
}

pub fn patient_position_from_patient(_patient: &TomoPatientSummary) -> String {
    "HFS".to_string()
}

pub fn normalize_date(value: &str) -> String {
    value
        .chars()
        .filter(|character| character.is_ascii_digit())
        .take(8)
        .collect()
}

pub fn normalize_time(value: &str) -> String {
    value
        .chars()
        .filter(|character| character.is_ascii_digit())
        .take(6)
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

pub fn normalize_tomo_roi_type(value: &str) -> String {
    match value.trim().to_ascii_uppercase().as_str() {
        "ORGAN" | "EXTERNAL" | "PTV" | "CTV" | "GTV" | "TREATED_VOLUME" | "IRRAD_VOLUME"
        | "BOLUS" | "AVOIDANCE" | "MARKER" | "REGISTRATION" | "ISOCENTER" | "CONTRAST_AGENT"
        | "CAVITY" | "BRACHY_CHANNEL" | "BRACHY_ACCESSORY" | "BRACHY_SRC_APP" => {
            value.trim().to_ascii_uppercase()
        }
        _ => "ORGAN".to_string(),
    }
}

pub fn first_non_empty(value: &str, fallback: &str) -> String {
    if value.trim().is_empty() {
        fallback.to_string()
    } else {
        value.to_string()
    }
}

pub fn format_float(value: f64) -> String {
    if value.abs() < 0.0000005 {
        "0".to_string()
    } else {
        format!("{:.6}", value)
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string()
    }
}

pub fn join_decimal_values(values: &[f64]) -> String {
    values
        .iter()
        .map(|value| format_float(*value))
        .collect::<Vec<_>>()
        .join("\\")
}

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

pub fn sanitize_path_component(value: &str) -> String {
    let sanitized = value
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == '-' || character == '_' {
                character
            } else {
                '_'
            }
        })
        .collect::<String>();
    if sanitized.trim_matches('_').is_empty() {
        "tomo_case".to_string()
    } else {
        sanitized
    }
}
