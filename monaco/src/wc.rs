//! Monaco WC contour geometry parsing helpers.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::parse::{parse_coordinate_values, parse_f64};

#[derive(Clone, Debug, Default)]
pub struct WcGeometrySummary {
    pub has_explicit_dicom_geometry: bool,
    pub slice_count: usize,
    pub contour_count: usize,
    pub point_count: usize,
    pub structure_numbers: BTreeSet<i64>,
    pub structure_stats: BTreeMap<i64, MonacoStructureGeometryStats>,
    pub contours: Vec<MonacoContourGeometry>,
    pub z_min_mm: Option<f64>,
    pub z_max_mm: Option<f64>,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MonacoStructureGeometryStats {
    pub contour_count: usize,
    pub point_count: usize,
    pub z_values: BTreeSet<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MonacoContourGeometry {
    pub structure_number: i64,
    pub z_mm: f64,
    pub points_mm: Vec<[f64; 2]>,
}

pub fn monaco_wc_has_explicit_dicom_geometry(lines: &[String]) -> bool {
    lines
        .get(5)
        .map(|line| parse_coordinate_values(std::slice::from_ref(line)).len() == 3)
        .unwrap_or(false)
        && lines
            .get(6)
            .map(|line| parse_coordinate_values(std::slice::from_ref(line)).len() == 6)
            .unwrap_or(false)
}

pub fn z_from_wc_path(path: &Path) -> Option<f64> {
    let name = path.file_name()?.to_str()?;
    let value = name.strip_prefix("T.")?;
    let value = value
        .strip_suffix(".WC")
        .or_else(|| value.strip_suffix(".wc"))?;
    parse_f64(value)
}

pub fn z_from_dcm_path(path: &Path) -> Option<f64> {
    let name = path.file_name()?.to_str()?;
    let value = name
        .strip_suffix(".CT.DCM")
        .or_else(|| name.strip_suffix(".ct.dcm"))
        .or_else(|| name.strip_suffix(".DCM"))
        .or_else(|| name.strip_suffix(".dcm"))?;
    parse_f64(value)
}

pub fn drop_closing_duplicate_point(points: &mut Vec<[f64; 2]>) {
    if points.len() < 2 {
        return;
    }
    let first = points[0];
    let last = *points.last().unwrap_or(&first);
    if (first[0] - last[0]).abs() <= 1e-6 && (first[1] - last[1]).abs() <= 1e-6 {
        points.pop();
    }
}
