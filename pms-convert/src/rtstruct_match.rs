use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize)]
pub struct CurveMatchRequest {
    pub jobs: Vec<CurveJob>,
    pub slice_z_values: Vec<f64>,
    pub slice_instance_uids: Vec<String>,
    pub slice_table_positions: Vec<Option<f64>>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct CurveJob {
    pub roi_index: usize,
    pub curvenum: usize,
    pub points: Vec<f64>,
    pub contour_z_raw: Option<f64>,
    pub contour_z_converted: Option<f64>,
    pub target_z: Option<f64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct CurveMatchResult {
    pub roi_index: usize,
    pub curvenum: usize,
    pub contour_data: Vec<f64>,
    pub num_points: usize,
    pub matched_index: Option<usize>,
    pub matched_uid: Option<String>,
    pub matched_table_position: Option<f64>,
    pub contour_z_raw: Option<f64>,
    pub contour_z_converted: Option<f64>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct PointMatchRequest {
    pub points: Vec<PointJob>,
    pub use_internal_lookup: bool,
    pub internal_frame_signs: Option<[f64; 3]>,
    pub dicom_signs: Option<[f64; 3]>,
    pub geom_translation_mm: Option<[f64; 3]>,
    pub slice_z_values: Vec<f64>,
    pub slice_instance_uids: Vec<String>,
    pub slice_table_positions: Vec<Option<f64>>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct PointJob {
    pub roi_number: usize,
    pub name: String,
    pub color: Option<String>,
    pub x_coord: f64,
    pub y_coord: f64,
    pub z_coord: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct PointMatchResult {
    pub roi_number: usize,
    pub name: String,
    pub color: Option<String>,
    pub contour_data: Vec<f64>,
    pub matched_index: Option<usize>,
    pub matched_uid: Option<String>,
    pub matched_table_position: Option<f64>,
    pub point_z_raw: Option<f64>,
    pub point_z_converted: Option<f64>,
}

pub fn match_curve_job(job: &CurveJob, request: &CurveMatchRequest) -> CurveMatchResult {
    let matched_index = match job.target_z {
        Some(target_z) => find_best_slice_index(&request.slice_z_values, target_z),
        None => None,
    };
    let matched_uid = matched_index
        .and_then(|index| request.slice_instance_uids.get(index))
        .cloned()
        .filter(|value| !value.is_empty());
    let matched_table_position = matched_index
        .and_then(|index| request.slice_table_positions.get(index))
        .copied()
        .flatten();

    CurveMatchResult {
        roi_index: job.roi_index,
        curvenum: job.curvenum,
        contour_data: job.points.clone(),
        num_points: job.points.len() / 3,
        matched_index,
        matched_uid,
        matched_table_position,
        contour_z_raw: job.contour_z_raw,
        contour_z_converted: job.contour_z_converted,
    }
}

pub fn match_point_job(point: &PointJob, request: &PointMatchRequest) -> PointMatchResult {
    let contour_data = convert_xyz(point.x_coord, point.y_coord, point.z_coord, request);
    let point_z_raw = if request.use_internal_lookup {
        Some(point.z_coord)
    } else {
        contour_data.get(2).copied()
    };
    let point_z_converted = contour_data.get(2).copied();
    let matched_index =
        point_z_raw.and_then(|target_z| find_best_slice_index(&request.slice_z_values, target_z));
    let matched_uid = matched_index
        .and_then(|index| request.slice_instance_uids.get(index))
        .cloned()
        .filter(|value| !value.is_empty());
    let matched_table_position = matched_index
        .and_then(|index| request.slice_table_positions.get(index))
        .copied()
        .flatten();

    PointMatchResult {
        roi_number: point.roi_number,
        name: point.name.clone(),
        color: point.color.clone(),
        contour_data,
        matched_index,
        matched_uid,
        matched_table_position,
        point_z_raw,
        point_z_converted,
    }
}

fn convert_xyz(x_coord: f64, y_coord: f64, z_coord: f64, request: &PointMatchRequest) -> Vec<f64> {
    let mut refpoint = [x_coord * 10.0, y_coord * 10.0, z_coord * 10.0];

    if request.use_internal_lookup {
        if let Some(signs) = request.internal_frame_signs {
            refpoint[0] *= signs[0];
            refpoint[1] *= signs[1];
            refpoint[2] *= signs[2];
        } else {
            let signs = request.dicom_signs.unwrap_or([1.0, 1.0, 1.0]);
            refpoint[0] *= signs[0];
            refpoint[1] *= signs[1];
            refpoint[2] *= signs[2];
        }
    } else {
        let signs = request.dicom_signs.unwrap_or([1.0, 1.0, 1.0]);
        refpoint[0] *= signs[0];
        refpoint[1] *= signs[1];
        refpoint[2] *= signs[2];
    }

    if let Some(translation) = request.geom_translation_mm {
        refpoint[0] += translation[0];
        refpoint[1] += translation[1];
        refpoint[2] += translation[2];
    }

    vec![
        round5(refpoint[0]),
        round5(refpoint[1]),
        round5(refpoint[2]),
    ]
}

fn round5(value: f64) -> f64 {
    (value * 100_000.0).round() / 100_000.0
}

fn find_best_slice_index(slice_z_values: &[f64], target_z: f64) -> Option<usize> {
    if slice_z_values.is_empty() {
        return None;
    }

    let insertion = match slice_z_values.binary_search_by(|value| value.total_cmp(&target_z)) {
        Ok(index) => index,
        Err(index) => index,
    };

    let mut candidates = Vec::with_capacity(2);
    if insertion < slice_z_values.len() {
        candidates.push(insertion);
    }
    if insertion > 0 {
        candidates.push(insertion - 1);
    }

    candidates.into_iter().min_by(|left, right| {
        let left_diff = (slice_z_values[*left] - target_z).abs();
        let right_diff = (slice_z_values[*right] - target_z).abs();
        left_diff
            .total_cmp(&right_diff)
            .then_with(|| left.cmp(right))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_nearest_slice_index() {
        let slice_z_values = vec![-20.0, -10.0, 0.0, 10.0];
        assert_eq!(find_best_slice_index(&slice_z_values, -8.0), Some(1));
        assert_eq!(find_best_slice_index(&slice_z_values, 7.0), Some(3));
        assert_eq!(find_best_slice_index(&slice_z_values, -30.0), Some(0));
    }

    #[test]
    fn matches_curve_job_and_preserves_payload() {
        let request = CurveMatchRequest {
            jobs: vec![],
            slice_z_values: vec![-20.0, -10.0, 0.0],
            slice_instance_uids: vec!["a".to_string(), "b".to_string(), "c".to_string()],
            slice_table_positions: vec![Some(-2.0), Some(-1.0), Some(0.0)],
        };
        let job = CurveJob {
            roi_index: 4,
            curvenum: 7,
            points: vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0],
            contour_z_raw: Some(-1.0),
            contour_z_converted: Some(-10.0),
            target_z: Some(-9.2),
        };

        let result = match_curve_job(&job, &request);
        assert_eq!(result.roi_index, 4);
        assert_eq!(result.curvenum, 7);
        assert_eq!(result.num_points, 2);
        assert_eq!(result.matched_index, Some(1));
        assert_eq!(result.matched_uid.as_deref(), Some("b"));
        assert_eq!(result.matched_table_position, Some(-1.0));
        assert_eq!(result.contour_data, job.points);
    }

    #[test]
    fn matches_point_job_and_preserves_payload() {
        let request = PointMatchRequest {
            points: vec![],
            use_internal_lookup: false,
            internal_frame_signs: None,
            dicom_signs: Some([1.0, -1.0, -1.0]),
            geom_translation_mm: None,
            slice_z_values: vec![-20.0, -10.0, 0.0],
            slice_instance_uids: vec!["a".to_string(), "b".to_string(), "c".to_string()],
            slice_table_positions: vec![Some(-2.0), Some(-1.0), Some(0.0)],
        };
        let point = PointJob {
            roi_number: 2,
            name: "ISO".to_string(),
            color: Some("red".to_string()),
            x_coord: 1.0,
            y_coord: 2.0,
            z_coord: 1.0,
        };

        let result = match_point_job(&point, &request);
        assert_eq!(result.roi_number, 2);
        assert_eq!(result.name, "ISO");
        assert_eq!(result.color.as_deref(), Some("red"));
        assert_eq!(result.matched_index, Some(1));
        assert_eq!(result.matched_uid.as_deref(), Some("b"));
        assert_eq!(result.matched_table_position, Some(-1.0));
        assert_eq!(result.contour_data, vec![10.0, -20.0, -10.0]);
    }
}
