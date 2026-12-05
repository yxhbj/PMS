//! Monaco dose grid header parsing.

use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct MonacoDoseGridHeader {
    pub raw_line: String,
    pub values: Vec<f64>,
    pub extent_mm: [f64; 3],
    pub origin_candidate_raw: [f64; 3],
    pub origin_candidate_mm_if_cm: [f64; 3],
    pub dimensions: [usize; 3],
    pub spacing_mm_from_extent: [f64; 3],
    pub voxel_count: usize,
}

pub fn parse_monaco_dose_grid_header(bytes: &[u8]) -> Option<MonacoDoseGridHeader> {
    let line = std::str::from_utf8(bytes).ok()?.trim();
    let values = line
        .split(',')
        .map(|part| part.trim().parse::<f64>().ok())
        .collect::<Option<Vec<_>>>()?;
    if values.len() != 10 || values.first().copied().unwrap_or_default() != 0.0 {
        return None;
    }
    let dimensions = [
        f64_to_positive_usize(values[7])?,
        f64_to_positive_usize(values[8])?,
        f64_to_positive_usize(values[9])?,
    ];
    let extent_mm = [values[1], values[2], values[3]];
    let origin_candidate_raw = [values[4], values[5], values[6]];
    let origin_candidate_mm_if_cm = [values[4] * 10.0, values[5] * 10.0, values[6] * 10.0];
    let spacing_mm_from_extent = [
        spacing_from_extent(extent_mm[0], dimensions[0]),
        spacing_from_extent(extent_mm[1], dimensions[1]),
        spacing_from_extent(extent_mm[2], dimensions[2]),
    ];
    Some(MonacoDoseGridHeader {
        raw_line: line.to_string(),
        values,
        extent_mm,
        origin_candidate_raw,
        origin_candidate_mm_if_cm,
        dimensions,
        spacing_mm_from_extent,
        voxel_count: dimensions[0]
            .saturating_mul(dimensions[1])
            .saturating_mul(dimensions[2]),
    })
}

pub fn f64_to_positive_usize(value: f64) -> Option<usize> {
    if !value.is_finite() || value < 1.0 || value.fract().abs() > 0.000001 {
        return None;
    }
    Some(value as usize)
}

fn spacing_from_extent(extent_mm: f64, dimension: usize) -> f64 {
    if dimension <= 1 {
        0.0
    } else {
        extent_mm / ((dimension - 1) as f64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_grid_header_dimensions_and_spacing() {
        let header = parse_monaco_dose_grid_header(b"0,100,100,100,0,0,0,10,10,10").unwrap();
        assert_eq!(header.dimensions, [10, 10, 10]);
        assert_eq!(header.extent_mm, [100.0, 100.0, 100.0]);
        assert_eq!(header.voxel_count, 1000);
        assert_eq!(header.spacing_mm_from_extent, [100.0 / 9.0; 3]);
    }

    #[test]
    fn rejects_non_grid_header_lines() {
        assert!(parse_monaco_dose_grid_header(b"1e-005,1.0").is_none());
        assert!(parse_monaco_dose_grid_header(b"0,0,0,0,0,0,0,0,1,1").is_none());
    }
}
