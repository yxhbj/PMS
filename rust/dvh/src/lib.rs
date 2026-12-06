//! PMS dose-volume histogram extraction.
//!
//! Computes differential and cumulative DVH curves plus common dose metrics
//! from a dose grid and a set of planar ROI contours. The algorithm follows
//! the standard ICRU 83 / TG-166 definition: the ROI is rasterized onto the
//! dose grid, every occupied voxel contributes its volume to the dose bin of
//! its sampled dose, and the cumulative curve is the fraction of the ROI
//! volume receiving at least a given dose. This is an independent
//! implementation and does not reuse any vendor-derived viewer code.

mod grid;
mod raster;

use serde::{Deserialize, Serialize};

pub use grid::DoseGrid;
pub use raster::Contour;

/// A named structure described by one or more planar contours.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Roi {
    pub name: String,
    pub number: u32,
    pub contours: Vec<Contour>,
    /// DICOM ROIDisplayColor, when present in the source RTSTRUCT.
    #[serde(default)]
    pub color: Option<[u8; 3]>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DvhParams {
    /// Number of histogram bins across the dose axis.
    #[serde(default = "default_bin_count")]
    pub bin_count: usize,
    /// Lower dose-axis bound. `None` defaults to zero.
    #[serde(default)]
    pub min_dose: Option<f64>,
    /// Upper dose-axis bound. `None` defaults to the ROI maximum dose.
    #[serde(default)]
    pub max_dose: Option<f64>,
    /// Exponent for the generalized EUD (0 selects the geometric mean,
    /// 1 the arithmetic mean).
    #[serde(default = "default_eud_a")]
    pub eud_a: f64,
}

fn default_bin_count() -> usize {
    200
}

fn default_eud_a() -> f64 {
    1.0
}

impl Default for DvhParams {
    fn default() -> Self {
        Self {
            bin_count: 200,
            min_dose: None,
            max_dose: None,
            eud_a: 1.0,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct DvhPoint {
    /// Left edge of the dose bin (dose units).
    pub dose: f64,
    /// Fraction of the ROI volume (0..=1).
    pub volume: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DvhResult {
    pub roi_name: String,
    pub roi_number: u32,
    /// DICOM ROIDisplayColor, when present.
    #[serde(default)]
    pub color: Option<[u8; 3]>,
    /// ROI volume in cubic centimetres.
    pub volume_cc: f64,
    pub min_dose: f64,
    pub max_dose: f64,
    pub mean_dose: f64,
    pub eud: f64,
    /// Dose received by at least 98% / 95% / 50% / 2% of the volume.
    pub d98: f64,
    pub d95: f64,
    pub d50: f64,
    pub d2: f64,
    /// Differential histogram (bin centre, fraction of volume in bin).
    pub differential: Vec<DvhPoint>,
    /// Cumulative histogram (bin left edge, fraction receiving >= dose).
    pub cumulative: Vec<DvhPoint>,
}

impl DvhResult {
    /// Dose received by at least `volume` fraction of the ROI (0..=1).
    pub fn dose_at_volume(&self, volume: f64) -> f64 {
        dose_at_volume(&self.cumulative, volume)
    }

    /// Fraction of the ROI volume receiving at least `dose`.
    pub fn volume_at_dose(&self, dose: f64) -> f64 {
        volume_at_dose(&self.cumulative, dose)
    }
}

#[derive(Debug)]
pub enum DvhError {
    Grid(String),
    EmptyMask { roi_name: String },
}

impl std::fmt::Display for DvhError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DvhError::Grid(message) => write!(f, "invalid dose grid: {message}"),
            DvhError::EmptyMask { roi_name } => {
                write!(f, "ROI '{roi_name}' produced no voxels on the dose grid")
            }
        }
    }
}

impl std::error::Error for DvhError {}

pub type Result<T> = std::result::Result<T, DvhError>;

/// Computes the DVH for a single ROI.
pub fn compute_dvh(grid: &DoseGrid, roi: &Roi, params: &DvhParams) -> Result<DvhResult> {
    grid.validate().map_err(DvhError::Grid)?;
    if params.bin_count == 0 {
        return Err(DvhError::Grid("bin_count must be positive".to_string()));
    }

    let voxels = raster::rasterize_contours(grid, &roi.contours);
    if voxels.is_empty() {
        return Err(DvhError::EmptyMask {
            roi_name: roi.name.clone(),
        });
    }

    let voxel_volume_mm3 = grid.spacing[0] * grid.spacing[1] * grid.spacing[2];
    let total_volume_mm3 = voxels.len() as f64 * voxel_volume_mm3;

    let doses: Vec<f64> = voxels
        .iter()
        .map(|&index| grid.values[index] as f64)
        .filter(|dose| dose.is_finite())
        .collect();
    if doses.is_empty() {
        return Err(DvhError::EmptyMask {
            roi_name: roi.name.clone(),
        });
    }

    let min_dose = doses.iter().cloned().fold(f64::INFINITY, f64::min);
    let max_dose = doses.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    let mean_dose = doses.iter().sum::<f64>() / doses.len() as f64;

    let axis_min = params.min_dose.unwrap_or(0.0).min(min_dose);
    let axis_max = params.max_dose.unwrap_or(max_dose).max(max_dose);
    let bin_width = (axis_max - axis_min) / params.bin_count as f64;

    let mut differential = vec![0.0_f64; params.bin_count];
    for dose in &doses {
        let bin = (((dose - axis_min) / bin_width).floor() as isize)
            .clamp(0, params.bin_count as isize - 1) as usize;
        differential[bin] += 1.0;
    }
    for bin in differential.iter_mut() {
        *bin /= doses.len() as f64;
    }

    // Cumulative: fraction of volume receiving >= the bin's left edge.
    let mut cumulative = vec![0.0_f64; params.bin_count];
    let mut running = 0.0_f64;
    for index in (0..params.bin_count).rev() {
        running += differential[index];
        cumulative[index] = running;
    }

    let cumulative_points = cumulative
        .iter()
        .enumerate()
        .map(|(index, &volume)| DvhPoint {
            dose: axis_min + index as f64 * bin_width,
            volume,
        })
        .collect::<Vec<_>>();
    let differential_points = differential
        .iter()
        .enumerate()
        .map(|(index, &volume)| DvhPoint {
            dose: axis_min + (index as f64 + 0.5) * bin_width,
            volume,
        })
        .collect::<Vec<_>>();

    let eud = generalized_eud(&doses, params.eud_a);
    let d98 = dose_at_volume(&cumulative_points, 0.98);
    let d95 = dose_at_volume(&cumulative_points, 0.95);
    let d50 = dose_at_volume(&cumulative_points, 0.50);
    let d2 = dose_at_volume(&cumulative_points, 0.02);

    Ok(DvhResult {
        roi_name: roi.name.clone(),
        roi_number: roi.number,
        color: roi.color,
        volume_cc: total_volume_mm3 / 1000.0,
        min_dose,
        max_dose,
        mean_dose,
        eud,
        d98,
        d95,
        d50,
        d2,
        differential: differential_points,
        cumulative: cumulative_points,
    })
}

/// Dose received by at least `volume` fraction of the ROI, interpolated from
/// the cumulative histogram (dose ascending, volume non-increasing).
fn dose_at_volume(points: &[DvhPoint], volume: f64) -> f64 {
    if points.is_empty() {
        return 0.0;
    }
    let target = volume.clamp(0.0, 1.0);
    for index in (0..points.len()).rev() {
        if points[index].volume >= target {
            if index + 1 >= points.len() {
                return points[index].dose;
            }
            let v0 = points[index].volume;
            let v1 = points[index + 1].volume;
            let d0 = points[index].dose;
            let d1 = points[index + 1].dose;
            if (v1 - v0).abs() < 1e-12 {
                return d0;
            }
            let t = (target - v0) / (v1 - v0);
            return d0 + t * (d1 - d0);
        }
    }
    points[0].dose
}

/// Fraction of the ROI volume receiving at least `dose`.
fn volume_at_dose(points: &[DvhPoint], dose: f64) -> f64 {
    if points.is_empty() {
        return 0.0;
    }
    if dose <= points[0].dose {
        return 1.0;
    }
    if dose >= points[points.len() - 1].dose {
        return points[points.len() - 1].volume;
    }
    for index in 0..points.len() - 1 {
        let d0 = points[index].dose;
        let d1 = points[index + 1].dose;
        if dose >= d0 && dose <= d1 {
            let t = (dose - d0) / (d1 - d0);
            return points[index].volume + t * (points[index + 1].volume - points[index].volume);
        }
    }
    points[points.len() - 1].volume
}

/// Generalized equivalent uniform dose: `(mean(d^a))^(1/a)`.
///
/// `a == 0` selects the geometric mean; `a == 1` is the arithmetic mean.
fn generalized_eud(doses: &[f64], a: f64) -> f64 {
    if doses.is_empty() {
        return 0.0;
    }
    if a == 1.0 {
        return doses.iter().sum::<f64>() / doses.len() as f64;
    }
    if a == 0.0 {
        let positive: Vec<f64> = doses.iter().copied().filter(|&d| d > 0.0).collect();
        if positive.is_empty() {
            return 0.0;
        }
        let log_sum = positive.iter().map(|d| d.ln()).sum::<f64>();
        return (log_sum / positive.len() as f64).exp();
    }
    // For negative exponents, zero-dose voxels are undefined; exclude them.
    let usable: Vec<f64> = if a < 0.0 {
        doses.iter().copied().filter(|&d| d > 0.0).collect()
    } else {
        doses.to_vec()
    };
    if usable.is_empty() {
        return 0.0;
    }
    let mean_pow = usable.iter().map(|d| d.powf(a)).sum::<f64>() / usable.len() as f64;
    mean_pow.powf(1.0 / a)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid_2x2x1(values: Vec<f32>) -> DoseGrid {
        assert_eq!(values.len(), 4);
        DoseGrid {
            size: [2, 2, 1],
            spacing: [1.0, 1.0, 1.0],
            origin: [0.0, 0.0, 0.0],
            column_direction: [1.0, 0.0, 0.0],
            row_direction: [0.0, 1.0, 0.0],
            slice_direction: [0.0, 0.0, 1.0],
            values,
            dose_unit: "Gy".to_string(),
        }
    }

    fn full_square_roi() -> Roi {
        Roi {
            name: "PTV".to_string(),
            number: 1,
            contours: vec![Contour {
                points: vec![
                    [0.0, 0.0, 0.0],
                    [2.0, 0.0, 0.0],
                    [2.0, 2.0, 0.0],
                    [0.0, 2.0, 0.0],
                ],
            }],
            color: None,
        }
    }

    #[test]
    fn uniform_dose_yields_single_step_cumulative() {
        // 2x2x1 grid, all dose 2 Gy, ROI covers all 4 voxels.
        let grid = grid_2x2x1(vec![2.0; 4]);
        let result = compute_dvh(&grid, &full_square_roi(), &DvhParams::default()).unwrap();
        assert_eq!(result.volume_cc, 0.004);
        assert!((result.min_dose - 2.0).abs() < 1e-9);
        assert!((result.mean_dose - 2.0).abs() < 1e-9);
        assert!((result.volume_at_dose(2.0) - 1.0).abs() < 1e-9);
        // D98 is interpolated from the binned cumulative curve, so it is
        // accurate to within one bin width (2 Gy / 200 bins = 0.01 Gy).
        assert!((result.d98 - 2.0).abs() < 0.02);
    }

    #[test]
    fn mean_dose_is_volume_weighted_average() {
        let grid = grid_2x2x1(vec![3.0, 1.0, 1.0, 1.0]);
        let result = compute_dvh(&grid, &full_square_roi(), &DvhParams::default()).unwrap();
        assert!((result.mean_dose - 1.5).abs() < 1e-9);
    }

    #[test]
    fn empty_roi_errors() {
        let grid = grid_2x2x1(vec![2.0; 4]);
        let roi = Roi {
            name: "VOID".to_string(),
            number: 2,
            contours: vec![Contour {
                points: vec![
                    [100.0, 100.0, 100.0],
                    [101.0, 100.0, 100.0],
                    [100.0, 101.0, 100.0],
                ],
            }],
            color: None,
        };
        assert!(compute_dvh(&grid, &roi, &DvhParams::default()).is_err());
    }

    #[test]
    fn generalized_eud_matches_mean_for_a_one() {
        assert!((generalized_eud(&[1.0, 2.0, 3.0], 1.0) - 2.0).abs() < 1e-12);
    }

    #[test]
    fn generalized_eud_geometric_mean_for_a_zero() {
        let value = generalized_eud(&[1.0, 10.0], 0.0);
        assert!((value - 3.16227766).abs() < 1e-6);
    }
}
