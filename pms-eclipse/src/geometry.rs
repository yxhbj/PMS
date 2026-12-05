//! Eclipse DICOM image geometry derived from SQL transforms.

use base64::engine::general_purpose::STANDARD;
use base64::Engine;

#[derive(Clone, Debug)]
pub struct EclipseTransform {
    pub axis_x: [f64; 3],
    pub axis_y: [f64; 3],
    pub axis_z: [f64; 3],
    pub translation: [f64; 3],
}

pub fn relative_electron_density(calibration: &str, ct_value: f64) -> Result<f64, String> {
    if !ct_value.is_finite() {
        return Err("Material CT value is not finite".to_string());
    }
    let mut lines = calibration.trim_start_matches('\u{feff}').lines();
    if lines.next().map(str::trim) != Some("VARIAN_VA_INTERNAL_CT_CURVE_1.2") {
        return Err("Unsupported Eclipse CT calibration format".to_string());
    }
    let mut points = Vec::<(f64, f64)>::new();
    let mut active = false;
    for line in lines.map(str::trim).filter(|line| !line.is_empty()) {
        if line.starts_with("Electron_Density,") {
            if active || !points.is_empty() {
                return Err("Duplicate electron density calibration".to_string());
            }
            if !line
                .split(',')
                .nth(1)
                .is_some_and(|status| status.trim().starts_with("Approved"))
            {
                return Err("Electron density calibration is not approved".to_string());
            }
            active = true;
            continue;
        }
        if !active {
            continue;
        }
        if line
            .chars()
            .next()
            .is_some_and(|value| value.is_ascii_alphabetic())
        {
            break;
        }
        let fields = line.split(',').map(str::trim).collect::<Vec<_>>();
        if fields.len() != 2 {
            return Err("Invalid electron density calibration point".to_string());
        }
        let position = fields[0]
            .parse::<f64>()
            .map_err(|_| "Invalid calibration CT value")?;
        let density = fields[1]
            .parse::<f64>()
            .map_err(|_| "Invalid calibration electron density")?;
        if !position.is_finite()
            || !density.is_finite()
            || density < 0.0
            || points
                .last()
                .is_some_and(|previous| position <= previous.0 || density < previous.1)
        {
            return Err("Non-finite or non-monotone electron density calibration".to_string());
        }
        points.push((position, density));
    }
    if points.len() < 2 {
        return Err("Electron density calibration needs at least two points".to_string());
    }
    for pair in points.windows(2) {
        let (left, right) = (pair[0], pair[1]);
        if ct_value >= left.0 && ct_value <= right.0 {
            return Ok(left.1 + (ct_value - left.0) / (right.0 - left.0) * (right.1 - left.1));
        }
    }
    Err("Material CT value is outside the electron density calibration".to_string())
}

pub fn decode_reference_position(encoded: &str) -> Result<[f64; 3], String> {
    let bytes = STANDARD
        .decode(encoded.trim())
        .map_err(|error| format!("Reference position is not base64: {}", error))?;
    if bytes.len() != 24 {
        return Err("Reference position must contain three f64 values".to_string());
    }
    let mut position = [0.0; 3];
    for (index, value) in position.iter_mut().enumerate() {
        *value = f64::from_le_bytes(bytes[index * 8..index * 8 + 8].try_into().unwrap());
        if !value.is_finite() {
            return Err("Reference position contains a non-finite value".to_string());
        }
    }
    Ok(position)
}

pub fn decode_transform(encoded: &str) -> Result<EclipseTransform, String> {
    let bytes = STANDARD
        .decode(encoded.trim())
        .map_err(|error| format!("Transformation is not valid base64: {}", error))?;
    if bytes.len() != 96 {
        return Err(format!(
            "Transformation has {} bytes; expected 96",
            bytes.len()
        ));
    }
    let mut values = [0.0f64; 12];
    for (index, value) in values.iter_mut().enumerate() {
        let offset = index * 8;
        *value = f64::from_le_bytes(
            bytes[offset..offset + 8]
                .try_into()
                .map_err(|_| "Transformation is truncated".to_string())?,
        );
        if !value.is_finite() {
            return Err(format!("Transformation element {} is not finite", index));
        }
    }
    let axis_x = normalize([values[0], values[1], values[2]], "X axis")?;
    let axis_y = normalize([values[3], values[4], values[5]], "Y axis")?;
    let axis_z = normalize([values[6], values[7], values[8]], "Z axis")?;
    if dot(axis_x, axis_y).abs() > 1e-6
        || dot(axis_x, axis_z).abs() > 1e-6
        || dot(axis_y, axis_z).abs() > 1e-6
    {
        return Err("Transformation axes are not orthogonal".to_string());
    }
    let expected_z = cross(axis_x, axis_y);
    if dot(expected_z, axis_z).abs() < 1.0 - 1e-6 {
        return Err("Transformation Z axis is inconsistent with X/Y axes".to_string());
    }
    Ok(EclipseTransform {
        axis_x,
        axis_y,
        axis_z,
        translation: [values[9], values[10], values[11]],
    })
}

pub fn dicom_image_geometry(
    transform: &EclipseTransform,
    size_x: usize,
    size_y: usize,
    resolution_x: f64,
    resolution_y: f64,
) -> Result<([f64; 6], [f64; 3]), String> {
    if size_x == 0 || size_y == 0 {
        return Err("Image dimensions must be positive".to_string());
    }
    if !resolution_x.is_finite()
        || !resolution_y.is_finite()
        || resolution_x <= 0.0
        || resolution_y <= 0.0
    {
        return Err("Image resolution must be finite and positive".to_string());
    }
    let x_offset = (size_x - 1) as f64 * resolution_x / 2.0;
    let y_offset = (size_y - 1) as f64 * resolution_y / 2.0;
    let position = [
        transform.translation[0] - transform.axis_x[0] * x_offset - transform.axis_y[0] * y_offset,
        transform.translation[1] - transform.axis_x[1] * x_offset - transform.axis_y[1] * y_offset,
        transform.translation[2] - transform.axis_x[2] * x_offset - transform.axis_y[2] * y_offset,
    ];
    Ok((
        [
            transform.axis_x[0],
            transform.axis_x[1],
            transform.axis_x[2],
            transform.axis_y[0],
            transform.axis_y[1],
            transform.axis_y[2],
        ],
        position,
    ))
}

fn normalize(vector: [f64; 3], label: &str) -> Result<[f64; 3], String> {
    let length = dot(vector, vector).sqrt();
    if !length.is_finite() || length <= 1e-12 {
        return Err(format!("Transformation {} has zero length", label));
    }
    Ok([vector[0] / length, vector[1] / length, vector[2] / length])
}

fn dot(left: [f64; 3], right: [f64; 3]) -> f64 {
    left[0] * right[0] + left[1] * right[1] + left[2] * right[2]
}

fn cross(left: [f64; 3], right: [f64; 3]) -> [f64; 3] {
    [
        left[1] * right[2] - left[2] * right[1],
        left[2] * right[0] - left[0] * right[2],
        left[0] * right[1] - left[1] * right[0],
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interpolates_only_the_approved_source_electron_density_curve() {
        let curve = "\u{feff}VARIAN_VA_INTERNAL_CT_CURVE_1.2\nElectron_Density,Approved synthetic\n-1000,0\n0,1\n1000,1.5\nMass_Density,Approved\n-1000,0.001\n0,2\n";
        assert_eq!(relative_electron_density(curve, -500.0).unwrap(), 0.5);
        assert_eq!(relative_electron_density(curve, 500.0).unwrap(), 1.25);
        assert_eq!(relative_electron_density(curve, -1000.0).unwrap(), 0.0);
        for value in [f64::NAN, f64::INFINITY, -1001.0, 1001.0] {
            assert!(relative_electron_density(curve, value).is_err());
        }
        assert!(
            relative_electron_density(&curve.replace("Approved synthetic", "Draft"), 0.0).is_err()
        );
        assert!(relative_electron_density(&curve.replace("1000,1.5", "0,1.5"), 0.0).is_err());
        assert!(relative_electron_density(&curve.replace("1000,1.5", "1000,0.5"), 0.0).is_err());
    }

    #[test]
    fn projects_volume_center_to_first_pixel_center() {
        let transform = EclipseTransform {
            axis_x: [1.0, 0.0, 0.0],
            axis_y: [0.0, 1.0, 0.0],
            axis_z: [0.0, 0.0, 1.0],
            translation: [5.2, 0.0, 149.51],
        };
        let (orientation, position) =
            dicom_image_geometry(&transform, 512, 512, 1.105469, 1.105469).unwrap();
        assert_eq!(orientation, [1.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
        assert!((position[0] - -277.2473295).abs() < 1e-7);
        assert!((position[1] - -282.4473295).abs() < 1e-7);
        assert!((position[2] - 149.51).abs() < 1e-12);
    }
}
