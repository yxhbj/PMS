use serde::Deserialize;
use serde_json::Value as JsonValue;

#[derive(Clone, Debug, Deserialize)]
pub struct ConvertPointsRequest {
    pub points: Vec<JsonValue>,
    pub use_internal_lookup: bool,
    pub internal_frame_signs: Option<[f64; 3]>,
    pub dicom_signs: Option<[f64; 3]>,
    pub geom_translation_mm: Option<[f64; 3]>,
}

pub fn convert_points_json(request: &ConvertPointsRequest) -> Vec<Option<Vec<f64>>> {
    request
        .points
        .iter()
        .map(|point| convert_point_value(point, request))
        .collect::<Vec<_>>()
}

fn convert_point_value(point: &JsonValue, request: &ConvertPointsRequest) -> Option<Vec<f64>> {
    let cached = point.get("refpoint").and_then(|value| value.as_array());
    if let Some(cached) = cached {
        if cached.len() >= 3 {
            let converted = cached
                .iter()
                .take(3)
                .map(|value| value.as_f64())
                .collect::<Option<Vec<_>>>();
            if converted.is_some() {
                return converted;
            }
        }
    }

    let x_coord = json_f64(point.get("XCoord")?)?;
    let y_coord = json_f64(point.get("YCoord")?)?;
    let z_coord = json_f64(point.get("ZCoord")?)?;
    Some(convert_xyz(x_coord, y_coord, z_coord, request))
}

fn json_f64(value: &JsonValue) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_i64().map(|v| v as f64))
        .or_else(|| value.as_u64().map(|v| v as f64))
        .or_else(|| value.as_str().and_then(|raw| raw.parse::<f64>().ok()))
}

fn convert_xyz(
    x_coord: f64,
    y_coord: f64,
    z_coord: f64,
    request: &ConvertPointsRequest,
) -> Vec<f64> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_points_using_dicom_signs_and_translation() {
        let request = ConvertPointsRequest {
            points: vec![serde_json::json!({
                "XCoord": 1.0,
                "YCoord": 2.0,
                "ZCoord": 3.0,
            })],
            use_internal_lookup: false,
            internal_frame_signs: None,
            dicom_signs: Some([1.0, -1.0, -1.0]),
            geom_translation_mm: Some([0.5, 1.5, -2.0]),
        };

        let converted = convert_points_json(&request);
        assert_eq!(converted, vec![Some(vec![10.5, -18.5, -32.0])]);
    }

    #[test]
    fn converts_points_using_internal_lookup_signs() {
        let request = ConvertPointsRequest {
            points: vec![serde_json::json!({
                "XCoord": -1.25,
                "YCoord": 2.0,
                "ZCoord": 0.4,
            })],
            use_internal_lookup: true,
            internal_frame_signs: Some([1.0, -1.0, -1.0]),
            dicom_signs: Some([1.0, 1.0, 1.0]),
            geom_translation_mm: Some([9.0, 9.0, 9.0]),
        };

        let converted = convert_points_json(&request);
        assert_eq!(converted, vec![Some(vec![-3.5, -11.0, 5.0])]);
    }
}
