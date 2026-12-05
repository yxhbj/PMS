//! ROI contour rasterization onto the dose grid.
//!
//! Contours are planar polygons in patient coordinates. Each contour is
//! mapped through the grid's affine transform and filled on its nearest slice
//! plane using an even-odd scanline rule, which preserves holes defined by
//! nested contours. This is an independent, standard implementation — no
//! vendor-specific code is copied from any legacy viewer.

use crate::grid::DoseGrid;

/// A closed planar polygon in patient coordinates (mm).
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Contour {
    pub points: Vec<[f64; 3]>,
}

/// Rasterizes `contours` onto `grid`, returning the set of occupied voxel
/// linear indices (`k * nx * ny + j * nx + i`).
///
/// Contours are grouped by slice plane and filled with a single even-odd
/// scanline pass per slice, which preserves holes defined by nested contours.
pub fn rasterize_contours(grid: &DoseGrid, contours: &[Contour]) -> Vec<usize> {
    let nx = grid.size[0] as i64;
    let ny = grid.size[1] as i64;
    let nz = grid.size[2] as i64;
    let total = (nx * ny * nz) as usize;
    let mut mask = vec![false; total];

    let mut slices: std::collections::HashMap<i64, Vec<Vec<(f64, f64)>>> =
        std::collections::HashMap::new();
    for contour in contours {
        if contour.points.len() < 3 {
            continue;
        }
        let mut indices = Vec::with_capacity(contour.points.len());
        for &point in &contour.points {
            if let Some(index) = grid.world_to_index(point) {
                indices.push(index);
            }
        }
        if indices.len() < 3 {
            continue;
        }

        // All points should share one slice plane for an axial contour; use the
        // mean slice index so slightly off-plane points still land correctly.
        let mean_k = indices.iter().map(|p| p[2]).sum::<f64>() / indices.len() as f64;
        let k = mean_k.round() as i64;
        if k < 0 || k >= nz {
            continue;
        }

        let poly: Vec<(f64, f64)> = indices.iter().map(|p| (p[0], p[1])).collect();
        slices.entry(k).or_default().push(poly);
    }

    for (k, polygons) in slices {
        fill_polygons(&polygons, k, nx, ny, &mut mask);
    }

    mask.iter()
        .enumerate()
        .filter_map(|(index, &marked)| marked.then_some(index))
        .collect()
}

/// Even-odd scanline fill across every polygon on slice `k`.
fn fill_polygons(polygons: &[Vec<(f64, f64)>], k: i64, nx: i64, ny: i64, mask: &mut [bool]) {
    let mut min_y = f64::INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for poly in polygons {
        for &(_, y) in poly {
            min_y = min_y.min(y);
            max_y = max_y.max(y);
        }
    }
    if min_y.is_infinite() {
        return;
    }
    let y_start = (min_y.floor() as i64).max(0);
    let y_end = (max_y.ceil() as i64).min(ny - 1);

    for y in y_start..=y_end {
        let yc = y as f64 + 0.5;
        let mut intersections: Vec<f64> = Vec::new();

        for poly in polygons {
            let n = poly.len();
            for i in 0..n {
                let (x1, y1) = poly[i];
                let (x2, y2) = poly[(i + 1) % n];
                if (y1 > yc) == (y2 > yc) {
                    continue;
                }
                if (y2 - y1).abs() < 1e-12 {
                    continue;
                }
                let x = x1 + (yc - y1) * (x2 - x1) / (y2 - y1);
                intersections.push(x);
            }
        }

        intersections.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let mut pair = 0;
        while pair + 1 < intersections.len() {
            let left = intersections[pair];
            let right = intersections[pair + 1];
            let x_start = (left - 0.5).ceil() as i64;
            let x_end = (right - 0.5).floor() as i64;
            for x in x_start..=x_end {
                if x >= 0 && x < nx {
                    let index = (k * ny + y) * nx + x;
                    mask[index as usize] = true;
                }
            }
            pair += 2;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fills_a_square_on_identity_grid() {
        let grid = DoseGrid {
            size: [10, 10, 1],
            spacing: [1.0, 1.0, 1.0],
            origin: [0.0, 0.0, 0.0],
            column_direction: [1.0, 0.0, 0.0],
            row_direction: [0.0, 1.0, 0.0],
            slice_direction: [0.0, 0.0, 1.0],
            values: vec![0.0; 100],
            dose_unit: "Gy".to_string(),
        };
        let contour = Contour {
            points: vec![
                [1.0, 1.0, 0.0],
                [4.0, 1.0, 0.0],
                [4.0, 4.0, 0.0],
                [1.0, 4.0, 0.0],
            ],
        };
        let voxels = rasterize_contours(&grid, &[contour]);
        // Voxel centres at (0.5..) inside [1,4] -> indices 1,2,3 in both axes.
        assert_eq!(voxels.len(), 9);
    }

    #[test]
    fn nested_contour_preserves_hole() {
        let grid = DoseGrid {
            size: [10, 10, 1],
            spacing: [1.0, 1.0, 1.0],
            origin: [0.0, 0.0, 0.0],
            column_direction: [1.0, 0.0, 0.0],
            row_direction: [0.0, 1.0, 0.0],
            slice_direction: [0.0, 0.0, 1.0],
            values: vec![0.0; 100],
            dose_unit: "Gy".to_string(),
        };
        let outer = Contour {
            points: vec![
                [0.0, 0.0, 0.0],
                [6.0, 0.0, 0.0],
                [6.0, 6.0, 0.0],
                [0.0, 6.0, 0.0],
            ],
        };
        let inner = Contour {
            points: vec![
                [2.0, 2.0, 0.0],
                [4.0, 2.0, 0.0],
                [4.0, 4.0, 0.0],
                [2.0, 4.0, 0.0],
            ],
        };
        let voxels = rasterize_contours(&grid, &[outer, inner]);
        // 6x6 outer minus 2x2 hole = 32 voxels.
        assert_eq!(voxels.len(), 32);
    }
}
