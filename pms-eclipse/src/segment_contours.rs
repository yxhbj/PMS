//! Eclipse SEGMENT slice contour extraction.

use contour::{ContourBuilder, Pt};

use crate::structure_payload::EclipseSegmentVolume;

const MAX_CONTOURS: usize = 1_000_000;
const MAX_CONTOUR_POINTS: usize = 50_000_000;
const MAX_REFINED_PLANE_SAMPLES: usize = 4_194_304;

#[derive(Clone, Debug)]
pub struct SegmentSliceContour {
    pub z_index: usize,
    pub rings: Vec<Vec<[f64; 2]>>,
    pub contains_holes: bool,
    pub xy_refined: bool,
}

pub fn extract_segment_slice_contours(
    volume: &EclipseSegmentVolume,
) -> Result<Vec<SegmentSliceContour>, String> {
    extract_segment_slice_contours_with_ct_refinement(volume, false)
}

fn has_interior_gray_saddle(values: &[f64], width: usize, height: usize, threshold: f64) -> bool {
    if width < 3 || height < 3 {
        return false;
    }
    if (0..width).any(|column| {
        values[column] >= threshold || values[(height - 1) * width + column] >= threshold
    }) || (0..height)
        .any(|row| values[row * width] >= threshold || values[row * width + width - 1] >= threshold)
    {
        return false;
    }
    for row in 0..height - 1 {
        for column in 0..width - 1 {
            let corners = [
                values[row * width + column],
                values[row * width + column + 1],
                values[(row + 1) * width + column],
                values[(row + 1) * width + column + 1],
            ];
            let inside = corners.map(|value| value >= threshold);
            if inside[0] == inside[3]
                && inside[1] == inside[2]
                && inside[0] != inside[1]
                && corners.iter().all(|value| *value != threshold)
                && corners.iter().any(|value| *value > 0.0 && *value < 255.0)
            {
                return true;
            }
        }
    }
    false
}

fn refine_plane(values: &[f64], width: usize, height: usize) -> Vec<f64> {
    let target_width = width * 2;
    let target_height = height * 2;
    let mut output = vec![0.0; target_width * target_height];
    for row in 0..target_height {
        for column in 0..target_width {
            let source_x = (column as f64 / 2.0).min((width - 1) as f64);
            let source_y = (row as f64 / 2.0).min((height - 1) as f64);
            let left = source_x.floor() as usize;
            let top = source_y.floor() as usize;
            let right = (left + 1).min(width - 1);
            let bottom = (top + 1).min(height - 1);
            let horizontal = source_x - left as f64;
            let vertical = source_y - top as f64;
            let upper = values[top * width + left] * (1.0 - horizontal)
                + values[top * width + right] * horizontal;
            let lower = values[bottom * width + left] * (1.0 - horizontal)
                + values[bottom * width + right] * horizontal;
            output[row * target_width + column] = upper * (1.0 - vertical) + lower * vertical;
        }
    }
    output
}

pub fn extract_segment_slice_contours_with_ct_refinement(
    volume: &EclipseSegmentVolume,
    allow_xy_refinement: bool,
) -> Result<Vec<SegmentSliceContour>, String> {
    let [size_x, size_y, size_z] = volume.dimensions;
    let plane_size = size_x
        .checked_mul(size_y)
        .ok_or_else(|| "SEGMENT plane size overflows usize".to_string())?;
    let expected_voxels = plane_size
        .checked_mul(size_z)
        .ok_or_else(|| "SEGMENT voxel count overflows usize".to_string())?;
    if volume.voxels.len() != expected_voxels {
        return Err(format!(
            "SEGMENT volume has {} voxels; expected {}",
            volume.voxels.len(),
            expected_voxels
        ));
    }
    let builder = ContourBuilder::new(size_x, size_y, true);
    let refined_dimensions = size_x.checked_mul(2).zip(size_y.checked_mul(2));
    let refined_builder = if allow_xy_refinement && volume.crossing_value == 128 {
        refined_dimensions
            .filter(|(width, height)| {
                width
                    .checked_mul(*height)
                    .is_some_and(|count| count <= MAX_REFINED_PLANE_SAMPLES)
            })
            .map(|(width, height)| ContourBuilder::new(width, height, true))
    } else {
        None
    };
    let threshold = f64::from(volume.crossing_value);
    let mut values = vec![0.0f64; plane_size];
    let mut output = Vec::new();
    let mut total_contours = 0usize;
    let mut total_points = 0usize;

    for z_index in 0..size_z {
        let start = z_index * plane_size;
        for (target, source) in values
            .iter_mut()
            .zip(&volume.voxels[start..start + plane_size])
        {
            *target = f64::from(*source);
        }
        if !values.iter().any(|value| *value >= threshold) {
            continue;
        }
        let original_contours = builder
            .contours(&values, &[threshold])
            .map_err(|error| format!("Marching squares failed at Z {}: {}", z_index, error))?;
        let candidate = if refined_builder.is_some()
            && has_interior_gray_saddle(&values, size_x, size_y, threshold)
        {
            Some(
                refined_builder
                    .as_ref()
                    .unwrap()
                    .contours(&refine_plane(&values, size_x, size_y), &[threshold])
                    .map_err(|error| {
                        format!(
                            "Refined marching squares failed at Z {}: {}",
                            z_index, error
                        )
                    })?,
            )
        } else {
            None
        };
        let topology = |contours: &[contour::Contour]| {
            let polygons = &contours[0].geometry().0;
            (
                polygons.len(),
                polygons
                    .iter()
                    .map(|polygon| polygon.interiors().len())
                    .sum::<usize>(),
            )
        };
        let original_topology = topology(&original_contours);
        let xy_refined = candidate.as_ref().is_some_and(|refined| {
            let refined_topology = topology(refined);
            refined_topology.0 + refined_topology.1 > original_topology.0 + original_topology.1
                && refined_topology.0 >= original_topology.0
                && refined_topology.1 >= original_topology.1
        });
        let contours = if xy_refined {
            candidate.as_ref().unwrap()
        } else {
            &original_contours
        };
        let mut rings = Vec::new();
        let mut contains_holes = false;
        for polygon in &contours[0].geometry().0 {
            append_ring(&mut rings, &polygon.exterior().0)?;
            for interior in polygon.interiors() {
                contains_holes = true;
                append_ring(&mut rings, &interior.0)?;
            }
        }
        if xy_refined {
            for coordinate in rings.iter_mut().flatten() {
                coordinate[0] = coordinate[0] / 2.0 + 0.25;
                coordinate[1] = coordinate[1] / 2.0 + 0.25;
            }
        }
        total_contours = total_contours
            .checked_add(rings.len())
            .filter(|value| *value <= MAX_CONTOURS)
            .ok_or_else(|| format!("SEGMENT contour count exceeds {}", MAX_CONTOURS))?;
        total_points = total_points
            .checked_add(rings.iter().map(Vec::len).sum::<usize>())
            .filter(|value| *value <= MAX_CONTOUR_POINTS)
            .ok_or_else(|| format!("SEGMENT contour point count exceeds {}", MAX_CONTOUR_POINTS))?;
        if !rings.is_empty() {
            output.push(SegmentSliceContour {
                z_index,
                rings,
                contains_holes,
                xy_refined,
            });
        }
    }
    Ok(output)
}

fn append_ring(output: &mut Vec<Vec<[f64; 2]>>, coordinates: &[Pt]) -> Result<(), String> {
    let mut ring = coordinates
        .iter()
        .map(|coordinate| [coordinate.x, coordinate.y])
        .collect::<Vec<_>>();
    if ring.len() >= 2 && ring.first() == ring.last() {
        ring.pop();
    }
    if ring.len() < 3 {
        return Ok(());
    }
    if ring
        .iter()
        .flat_map(|point| point.iter())
        .any(|value| !value.is_finite())
    {
        return Err("marching squares produced a non-finite coordinate".to_string());
    }
    output.push(ring);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_closed_outer_and_hole_rings() {
        let mut voxels = vec![0u8; 7 * 7];
        for y in 1..=5 {
            for x in 1..=5 {
                voxels[y * 7 + x] = 255;
            }
        }
        voxels[3 * 7 + 3] = 0;
        let volume = EclipseSegmentVolume {
            dimensions: [7, 7, 1],
            resolution_mm: [1.0, 1.0, 1.0],
            crossing_value: 128,
            voxels,
        };
        let contours = extract_segment_slice_contours(&volume).unwrap();
        assert_eq!(contours.len(), 1);
        assert_eq!(contours[0].z_index, 0);
        assert_eq!(contours[0].rings.len(), 2);
        assert!(contours[0].contains_holes);
        assert!(contours[0].rings.iter().all(|ring| ring.len() >= 4));
        assert!(contours[0]
            .rings
            .iter()
            .flatten()
            .all(|point| point[0] >= 1.0 && point[0] <= 6.0));
    }

    #[test]
    fn scoped_refinement_preserves_normal_planes_exactly() {
        let mut voxels = vec![0; 8 * 8];
        for row in 2..6 {
            for column in 2..6 {
                voxels[row * 8 + column] = 255;
            }
        }
        let volume = EclipseSegmentVolume {
            dimensions: [8, 8, 1],
            resolution_mm: [2.0, 2.0, 1.0],
            crossing_value: 128,
            voxels,
        };
        let original = extract_segment_slice_contours(&volume).unwrap();
        let guarded = extract_segment_slice_contours_with_ct_refinement(&volume, true).unwrap();
        assert_eq!(format!("{:?}", original), format!("{:?}", guarded));
        assert!(guarded.iter().all(|slice| !slice.xy_refined));
    }

    #[test]
    fn scoped_refinement_restores_source_saddle_holes() {
        let mut voxels = vec![0; 8 * 8];
        for row in 1..7 {
            for column in 1..7 {
                voxels[row * 8 + column] = 255;
            }
        }
        voxels[3 * 8 + 3] = 98;
        voxels[3 * 8 + 4] = 234;
        voxels[4 * 8 + 3] = 221;
        voxels[4 * 8 + 4] = 127;
        let volume = EclipseSegmentVolume {
            dimensions: [8, 8, 1],
            resolution_mm: [2.0, 2.0, 1.0],
            crossing_value: 128,
            voxels,
        };
        let original = extract_segment_slice_contours(&volume).unwrap();
        let guarded = extract_segment_slice_contours_with_ct_refinement(&volume, true).unwrap();
        assert_eq!(original.len(), 1);
        assert_eq!(guarded.len(), 1);
        assert!(guarded[0].xy_refined);
        assert!(guarded[0].contains_holes);
        assert!(guarded[0].rings.len() > original[0].rings.len());
    }

    #[test]
    fn scoped_refinement_requires_gray_saddle_and_unclipped_border() {
        let mut values = vec![0.0; 8 * 8];
        values[3 * 8 + 3] = 98.0;
        values[3 * 8 + 4] = 234.0;
        values[4 * 8 + 3] = 221.0;
        values[4 * 8 + 4] = 127.0;
        assert!(has_interior_gray_saddle(&values, 8, 8, 128.0));
        let volume = EclipseSegmentVolume {
            dimensions: [8, 8, 1],
            resolution_mm: [2.0, 2.0, 1.0],
            crossing_value: 128,
            voxels: values.iter().map(|value| *value as u8).collect(),
        };
        let original = extract_segment_slice_contours(&volume).unwrap();
        let guarded = extract_segment_slice_contours_with_ct_refinement(&volume, true).unwrap();
        if original
            .iter()
            .map(|slice| slice.rings.len())
            .sum::<usize>()
            == guarded.iter().map(|slice| slice.rings.len()).sum::<usize>()
        {
            assert_eq!(format!("{:?}", original), format!("{:?}", guarded));
        }
        assert!(extract_segment_slice_contours(&volume)
            .unwrap()
            .iter()
            .all(|slice| !slice.xy_refined));
        values[0] = 255.0;
        assert!(!has_interior_gray_saddle(&values, 8, 8, 128.0));
        values[0] = 0.0;
        values[3 * 8 + 3] = 0.0;
        values[3 * 8 + 4] = 255.0;
        values[4 * 8 + 3] = 255.0;
        values[4 * 8 + 4] = 0.0;
        assert!(!has_interior_gray_saddle(&values, 8, 8, 128.0));
    }
}
