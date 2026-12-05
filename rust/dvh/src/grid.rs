//! Dose grid geometry and patient-to-voxel coordinate mapping.

use serde::{Deserialize, Serialize};

/// A rectilinear 3D dose grid in patient coordinates.
///
/// Voxel `(i, j, k)` (column, row, slice) has its centre at
///
/// ```text
/// origin + i * column_direction * spacing[0]
///        + j * row_direction    * spacing[1]
///        + k * slice_direction  * spacing[2]
/// ```
///
/// `values` is row-major with stride `size[0]`, i.e.
/// `index = k * size[0] * size[1] + j * size[0] + i`, and must contain
/// exactly `size[0] * size[1] * size[2]` entries. Dose values are expected
/// to be already scaled into the declared `dose_unit`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DoseGrid {
    /// Voxel counts along column (x), row (y) and slice (z).
    pub size: [u32; 3],
    /// Voxel spacing in millimetres along column, row and slice.
    pub spacing: [f64; 3],
    /// Patient coordinate of the centre of the first voxel (mm).
    pub origin: [f64; 3],
    /// Direction cosine of increasing column index.
    pub column_direction: [f64; 3],
    /// Direction cosine of increasing row index.
    pub row_direction: [f64; 3],
    /// Direction cosine of increasing slice index.
    pub slice_direction: [f64; 3],
    /// Dose samples, scaled into `dose_unit`.
    pub values: Vec<f32>,
    /// Human-readable unit, e.g. `"Gy"` or `"RELATIVE"`.
    pub dose_unit: String,
}

impl DoseGrid {
    pub fn voxel_count(&self) -> usize {
        self.size[0] as usize * self.size[1] as usize * self.size[2] as usize
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.size.contains(&0) {
            return Err("dose grid has a zero dimension".to_string());
        }
        if self.spacing.iter().any(|&s| s <= 0.0 || !s.is_finite()) {
            return Err("dose grid spacing must be positive".to_string());
        }
        if self.values.len() != self.voxel_count() {
            return Err(format!(
                "dose grid declares {} voxels but holds {} values",
                self.voxel_count(),
                self.values.len()
            ));
        }
        Ok(())
    }

    /// Patient coordinate (mm) of the centre of voxel `(i, j, k)`.
    pub fn voxel_position(&self, i: u32, j: u32, k: u32) -> [f64; 3] {
        let i = i as f64;
        let j = j as f64;
        let k = k as f64;
        [
            self.origin[0]
                + i * self.column_direction[0] * self.spacing[0]
                + j * self.row_direction[0] * self.spacing[1]
                + k * self.slice_direction[0] * self.spacing[2],
            self.origin[1]
                + i * self.column_direction[1] * self.spacing[0]
                + j * self.row_direction[1] * self.spacing[1]
                + k * self.slice_direction[1] * self.spacing[2],
            self.origin[2]
                + i * self.column_direction[2] * self.spacing[0]
                + j * self.row_direction[2] * self.spacing[1]
                + k * self.slice_direction[2] * self.spacing[2],
        ]
    }

    /// Maps a patient coordinate (mm) to fractional voxel indices.
    ///
    /// Returns `None` when the direction-cosine basis is singular (non
    /// axis-aligned or degenerate orientation).
    pub fn world_to_index(&self, point: [f64; 3]) -> Option<[f64; 3]> {
        let matrix = [
            [
                self.column_direction[0] * self.spacing[0],
                self.row_direction[0] * self.spacing[1],
                self.slice_direction[0] * self.spacing[2],
            ],
            [
                self.column_direction[1] * self.spacing[0],
                self.row_direction[1] * self.spacing[1],
                self.slice_direction[1] * self.spacing[2],
            ],
            [
                self.column_direction[2] * self.spacing[0],
                self.row_direction[2] * self.spacing[1],
                self.slice_direction[2] * self.spacing[2],
            ],
        ];
        let inverse = invert3(matrix)?;
        let delta = [
            point[0] - self.origin[0],
            point[1] - self.origin[1],
            point[2] - self.origin[2],
        ];
        Some([
            inverse[0][0] * delta[0] + inverse[0][1] * delta[1] + inverse[0][2] * delta[2],
            inverse[1][0] * delta[0] + inverse[1][1] * delta[1] + inverse[1][2] * delta[2],
            inverse[2][0] * delta[0] + inverse[2][1] * delta[1] + inverse[2][2] * delta[2],
        ])
    }
}

/// Inverts a 3x3 matrix, returning `None` when it is singular.
fn invert3(m: [[f64; 3]; 3]) -> Option<[[f64; 3]; 3]> {
    let a = m[0][0];
    let b = m[0][1];
    let c = m[0][2];
    let d = m[1][0];
    let e = m[1][1];
    let f = m[1][2];
    let g = m[2][0];
    let h = m[2][1];
    let i = m[2][2];

    let a_det = e * i - f * h;
    let b_det = d * i - f * g;
    let c_det = d * h - e * g;
    let det = a * a_det - b * b_det + c * c_det;
    if det.abs() < 1e-12 {
        return None;
    }

    Some([
        [a_det / det, (c * h - b * i) / det, (b * f - c * e) / det],
        [-b_det / det, (a * i - c * g) / det, (c * d - a * f) / det],
        [c_det / det, (b * g - a * h) / det, (a * e - b * d) / det],
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity_grid() -> DoseGrid {
        DoseGrid {
            size: [4, 4, 4],
            spacing: [1.0, 1.0, 1.0],
            origin: [0.0, 0.0, 0.0],
            column_direction: [1.0, 0.0, 0.0],
            row_direction: [0.0, 1.0, 0.0],
            slice_direction: [0.0, 0.0, 1.0],
            values: vec![0.0; 64],
            dose_unit: "Gy".to_string(),
        }
    }

    #[test]
    fn round_trips_voxel_position() {
        let grid = identity_grid();
        let world = grid.voxel_position(1, 2, 3);
        let index = grid.world_to_index(world).unwrap();
        assert!((index[0] - 1.0).abs() < 1e-9);
        assert!((index[1] - 2.0).abs() < 1e-9);
        assert!((index[2] - 3.0).abs() < 1e-9);
    }

    #[test]
    fn validates_value_count() {
        let mut grid = identity_grid();
        grid.values = vec![0.0; 63];
        assert!(grid.validate().is_err());
    }
}
