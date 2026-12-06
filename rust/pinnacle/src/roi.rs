//! Parsing of `plan.roi` (regions of interest and their contours).
//!
//! The file is a sequence of `roi={ ... }` blocks, each containing flat
//! fields (`name:`, `roiinterpretedtype:`, `color:`, `UID:`, `num_curve =`)
//! and nested `curve={ ... points={ x y z ... } ... }` blocks. Coordinates
//! are in centimetres in the Pinnacle internal frame.

/// A planar contour: a closed sequence of `(x, y, z)` points in centimetres.
#[derive(Clone, Debug, Default)]
pub struct Curve {
    pub points: Vec<[f64; 3]>,
}

/// One `roi={ ... }` record.
#[derive(Clone, Debug, Default)]
pub struct RoiRecord {
    pub name: String,
    pub interpreted_type: String,
    pub color: String,
    pub uid: String,
    pub curves: Vec<Curve>,
}

/// Parses a `plan.roi` file into its ROI records, preserving file order.
pub fn parse_roi_file(text: &str) -> Vec<RoiRecord> {
    let mut rois: Vec<RoiRecord> = Vec::new();
    let mut current_roi: Option<RoiRecord> = None;
    let mut current_curve: Option<Curve> = None;
    let mut in_points = false;

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with("//") {
            continue;
        }

        if line.starts_with("roi={") || line == "roi={" {
            if let Some(roi) = current_roi.take() {
                rois.push(roi);
            }
            current_roi = Some(RoiRecord::default());
        } else if line.starts_with("curve={") {
            current_curve = Some(Curve::default());
        } else if line.starts_with("points={") {
            in_points = true;
        } else if line.starts_with("};") || line == "}" {
            if in_points {
                in_points = false;
            } else if let Some(curve) = current_curve.take() {
                if let Some(roi) = current_roi.as_mut() {
                    roi.curves.push(curve);
                }
            } else if let Some(roi) = current_roi.take() {
                rois.push(roi);
            }
        } else if in_points {
            if let Some(point) = parse_point(line) {
                if let Some(curve) = current_curve.as_mut() {
                    curve.points.push(point);
                }
            }
        } else if let Some(roi) = current_roi.as_mut() {
            parse_roi_field(roi, line);
        }
    }

    if let Some(roi) = current_roi.take() {
        rois.push(roi);
    }
    rois
}

fn parse_point(line: &str) -> Option<[f64; 3]> {
    let mut parts = line.split_whitespace();
    let x = parts.next()?.parse::<f64>().ok()?;
    let y = parts.next()?.parse::<f64>().ok()?;
    let z = parts.next()?.parse::<f64>().ok()?;
    Some([x, y, z])
}

fn parse_roi_field(roi: &mut RoiRecord, line: &str) {
    let (key, value) = match split_key_value(line) {
        Some(pair) => pair,
        None => return,
    };
    match key.as_str() {
        "name" => roi.name = value,
        "roiinterpretedtype" => roi.interpreted_type = value,
        "color" => roi.color = value,
        "UID" => roi.uid = value,
        _ => {}
    }
}

/// Splits a `key = value;` or `key : value` line into `(key, value)` with the
/// value trimmed and surrounding quotes removed.
pub(crate) fn split_key_value(line: &str) -> Option<(String, String)> {
    let line = line.trim();
    let (key, value) = if let Some(pos) = line.find('=') {
        (line[..pos].trim(), line[pos + 1..].trim())
    } else if let Some(pos) = line.find(':') {
        (line[..pos].trim(), line[pos + 1..].trim())
    } else {
        return None;
    };
    if key.is_empty() {
        return None;
    }
    let value = value.trim_end_matches(';').trim();
    let value = strip_quotes(value);
    Some((key.to_string(), value))
}

fn strip_quotes(value: &str) -> String {
    if value.len() >= 2 {
        let bytes = value.as_bytes();
        if (bytes[0] == b'"' && bytes[value.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[value.len() - 1] == b'\'')
        {
            return value[1..value.len() - 1].to_string();
        }
    }
    value.to_string()
}

/// Maps a Pinnacle `plan.roi` color name to an RGB triple. The palette follows
/// the vendor's native export colors; unknown names return `None` so they are
/// not silently approximated with a CSS/X11 lookup.
pub fn roi_color_rgb(name: &str) -> Option<[u8; 3]> {
    let value = match name.to_ascii_lowercase().as_str() {
        "red" => [255, 0, 0],
        "blue" => [0, 0, 255],
        "green" => [0, 255, 0],
        "purple" => [255, 0, 255],
        "yellow" => [255, 255, 0],
        "orange" => [255, 150, 0],
        "skyblue" => [0, 255, 255],
        "brown" => [165, 80, 65],
        "olive" => [165, 161, 55],
        "lightblue" => [0, 128, 255],
        "maroon" => [180, 30, 30],
        "tomato" => [255, 83, 76],
        "lavender" => [200, 180, 255],
        "khaki" => [240, 230, 140],
        "skin" => [255, 200, 150],
        "seashell" => [255, 228, 196],
        "yellowgreen" => [192, 255, 0],
        "forest" => [34, 139, 34],
        "slateblue" => [128, 0, 255],
        "grey" => [192, 192, 192],
        "aquamarine" => [127, 255, 212],
        "lightorange" => [255, 192, 0],
        "steelblue" => [70, 130, 180],
        "teal" => [0, 160, 160],
        "greyscale" => [255, 255, 255],
        "spectrum" => [0, 0, 0],
        _ => return None,
    };
    Some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_roi_with_curves() {
        let text = r#"
// comment
 roi={
           name: Spinal Cord
roiinterpretedtype: ORGAN
           color:           teal
           UID: 2.16.840.1.113669.2.931128.429434260.20260624102328.134689
           num_curve = 2;
               curve={
                       num_points =  3;
points={
-1.074 13.618 77.4
-0.879 13.668 77.4
-0.684 13.677 77.4
 };
}; // End of curve
}; // End of roi
"#;
        let rois = parse_roi_file(text);
        assert_eq!(rois.len(), 1);
        let roi = &rois[0];
        assert_eq!(roi.name, "Spinal Cord");
        assert_eq!(roi.interpreted_type, "ORGAN");
        assert_eq!(roi.color, "teal");
        assert_eq!(roi.curves.len(), 1);
        assert_eq!(roi.curves[0].points.len(), 3);
        assert!((roi.curves[0].points[0][0] - (-1.074)).abs() < 1e-9);
        assert!((roi.curves[0].points[0][2] - 77.4).abs() < 1e-9);
    }
}
