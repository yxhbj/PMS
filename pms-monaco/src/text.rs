//! Monaco coordinate / orientation / projection text helpers.

use crate::parse::{parse_coordinate_values, parse_f64};

pub fn monaco_dose_orientation(patient_position: &str) -> Result<Vec<f64>, String> {
    match patient_position.trim().to_ascii_uppercase().as_str() {
        "HFS" => Ok(vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0]),
        "HFP" => Ok(vec![-1.0, 0.0, 0.0, 0.0, -1.0, 0.0]),
        "FFS" => Ok(vec![-1.0, 0.0, 0.0, 0.0, 1.0, 0.0]),
        "FFP" => Ok(vec![1.0, 0.0, 0.0, 0.0, -1.0, 0.0]),
        other => Err(format!(
            "unsupported Monaco RTDOSE patient position {}",
            other
        )),
    }
}

pub fn project_monaco_wc_point_to_dicom(point_mm: [f64; 2], wc_center_mm: [f64; 2]) -> [f64; 2] {
    [wc_center_mm[0] + point_mm[0], wc_center_mm[1] - point_mm[1]]
}

pub fn parse_monaco_info_image_center(lines: &[String]) -> Option<[f64; 2]> {
    let values = lines
        .get(59)
        .map(|line| parse_coordinate_values(std::slice::from_ref(line)))?;
    if values.len() == 2 {
        Some([values[0], values[1]])
    } else {
        None
    }
}

pub fn parse_multi_float(value: &str) -> Vec<f64> {
    value.split('\\').filter_map(parse_f64).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projects_legacy_monaco_wc_points_around_ct_image_center() {
        assert_eq!(
            project_monaco_wc_point_to_dicom([-50.0, -20.0], [-0.5, 100.5]),
            [-50.5, 120.5]
        );
        assert_eq!(
            project_monaco_wc_point_to_dicom([-50.0, -20.0], [0.0, 0.0]),
            [-50.0, 20.0]
        );
    }

    #[test]
    fn reads_legacy_monaco_image_center_from_info_fallback() {
        let mut lines = vec![String::new(); 60];
        lines[59] = "-0.585938,100.414063".to_string();
        assert_eq!(
            parse_monaco_info_image_center(&lines),
            Some([-0.585938, 100.414063])
        );
        lines[59] = "0".to_string();
        assert_eq!(parse_monaco_info_image_center(&lines), None);
    }

    #[test]
    fn rejects_unsupported_monaco_dose_patient_position() {
        assert!(monaco_dose_orientation("HFDL").is_err());
    }
}
