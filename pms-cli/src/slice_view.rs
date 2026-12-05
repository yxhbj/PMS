//! CT slice rendering: grayscale window/level, optional dose colorwash and
//! ROI contour overlay. This is an independent, simple compositor (no
//! vendor-derived viewer code).

use std::path::Path;

use pms_dvh::{Contour, DoseGrid, Roi};

pub struct SliceRender {
    pub rgba: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

pub fn render_ct_slice(
    volume: &pms_drr::CtVolume,
    index: usize,
    window: f64,
    level: f64,
    dose: Option<&DoseGrid>,
    rois: Option<&[Roi]>,
    roi_filter: &[String],
) -> SliceRender {
    let z = index.min((volume.slices - 1) as usize);
    let frame = (volume.rows * volume.columns) as usize;
    let hu = &volume.voxels[z * frame..z * frame + frame];

    let mut rgba = vec![0u8; frame * 4];
    for (i, &value) in hu.iter().enumerate() {
        let gray = window_level_gray(f64::from(value), window, level);
        let offset = i * 4;
        rgba[offset] = gray;
        rgba[offset + 1] = gray;
        rgba[offset + 2] = gray;
        rgba[offset + 3] = 255;
    }

    let z_mm = volume.origin_mm[2] + z as f64 * volume.spacing_mm[2];

    if let Some(grid) = dose {
        overlay_dose(&mut rgba, volume, grid, z_mm);
    }

    if let Some(rois) = rois {
        let tolerance = volume.spacing_mm[2] * 0.6;
        for roi in rois {
            if !roi_filter.is_empty() && !roi_filter.iter().any(|name| name == &roi.name) {
                continue;
            }
            for contour in &roi.contours {
                overlay_contour(&mut rgba, volume, contour, z_mm, tolerance, [255, 80, 80]);
            }
        }
    }

    SliceRender {
        rgba,
        width: volume.columns,
        height: volume.rows,
    }
}

fn window_level_gray(hu: f64, window: f64, level: f64) -> u8 {
    let scaled = (hu - (level - window / 2.0)) / window;
    (scaled * 255.0).clamp(0.0, 255.0) as u8
}

fn overlay_dose(rgba: &mut [u8], volume: &pms_drr::CtVolume, grid: &DoseGrid, z_mm: f64) {
    let max_dose = grid.values.iter().copied().fold(0.0f32, f32::max);
    if max_dose <= 0.0 {
        return;
    }
    for row in 0..volume.rows {
        for col in 0..volume.columns {
            let x = volume.origin_mm[0] + f64::from(col) * volume.spacing_mm[0];
            let y = volume.origin_mm[1] + f64::from(row) * volume.spacing_mm[1];
            let dose = sample_dose(grid, x, y, z_mm);
            if dose <= 0.0 {
                continue;
            }
            let t = (dose / f64::from(max_dose)).clamp(0.0, 1.0);
            let (r, g, b) = dose_color(t);
            let offset = ((row * volume.columns + col) * 4) as usize;
            let alpha = 0.45;
            rgba[offset] = blend(rgba[offset], r, alpha);
            rgba[offset + 1] = blend(rgba[offset + 1], g, alpha);
            rgba[offset + 2] = blend(rgba[offset + 2], b, alpha);
        }
    }
}

fn sample_dose(grid: &DoseGrid, x: f64, y: f64, z: f64) -> f64 {
    let nx = grid.size[0] as i64;
    let ny = grid.size[1] as i64;
    let nz = grid.size[2] as i64;
    if nx == 0 || ny == 0 || nz == 0 {
        return 0.0;
    }
    let px = x - grid.origin[0];
    let py = y - grid.origin[1];
    let pz = z - grid.origin[2];
    let ix = (px * grid.column_direction[0]
        + py * grid.column_direction[1]
        + pz * grid.column_direction[2])
        / grid.spacing[0];
    let iy = (px * grid.row_direction[0] + py * grid.row_direction[1] + pz * grid.row_direction[2])
        / grid.spacing[1];
    let iz = (px * grid.slice_direction[0]
        + py * grid.slice_direction[1]
        + pz * grid.slice_direction[2])
        / grid.spacing[2];

    let x0 = ix.floor();
    let y0 = iy.floor();
    let z0 = iz.floor();
    if x0 < 0.0
        || y0 < 0.0
        || z0 < 0.0
        || x0 + 1.0 >= nx as f64
        || y0 + 1.0 >= ny as f64
        || z0 + 1.0 >= nz as f64
    {
        return 0.0;
    }
    let fx = ix - x0;
    let fy = iy - y0;
    let fz = iz - z0;

    let at = |xi: i64, yi: i64, zi: i64| -> f64 {
        let index = (zi * ny + yi) * nx + xi;
        f64::from(grid.values[index as usize])
    };

    let c000 = at(x0 as i64, y0 as i64, z0 as i64);
    let c100 = at(x0 as i64 + 1, y0 as i64, z0 as i64);
    let c010 = at(x0 as i64, y0 as i64 + 1, z0 as i64);
    let c110 = at(x0 as i64 + 1, y0 as i64 + 1, z0 as i64);
    let c001 = at(x0 as i64, y0 as i64, z0 as i64 + 1);
    let c101 = at(x0 as i64 + 1, y0 as i64, z0 as i64 + 1);
    let c011 = at(x0 as i64, y0 as i64 + 1, z0 as i64 + 1);
    let c111 = at(x0 as i64 + 1, y0 as i64 + 1, z0 as i64 + 1);

    let c00 = c000 * (1.0 - fx) + c100 * fx;
    let c10 = c010 * (1.0 - fx) + c110 * fx;
    let c01 = c001 * (1.0 - fx) + c101 * fx;
    let c11 = c011 * (1.0 - fx) + c111 * fx;
    let c0 = c00 * (1.0 - fy) + c10 * fy;
    let c1 = c01 * (1.0 - fy) + c11 * fy;
    c0 * (1.0 - fz) + c1 * fz
}

fn dose_color(t: f64) -> (u8, u8, u8) {
    let t = t.clamp(0.0, 1.0);
    let (r, g, b) = if t < 0.25 {
        (0.0, t / 0.25, 1.0)
    } else if t < 0.5 {
        (0.0, 1.0, 1.0 - (t - 0.25) / 0.25)
    } else if t < 0.75 {
        ((t - 0.5) / 0.25, 1.0, 0.0)
    } else {
        (1.0, 1.0 - (t - 0.75) / 0.25, 0.0)
    };
    ((r * 255.0) as u8, (g * 255.0) as u8, (b * 255.0) as u8)
}

fn blend(base: u8, overlay: u8, alpha: f64) -> u8 {
    (f64::from(base) * (1.0 - alpha) + f64::from(overlay) * alpha).round() as u8
}

fn overlay_contour(
    rgba: &mut [u8],
    volume: &pms_drr::CtVolume,
    contour: &Contour,
    z_mm: f64,
    tolerance: f64,
    color: [u8; 3],
) {
    if contour.points.is_empty() {
        return;
    }
    let points: Vec<(f64, f64)> = contour
        .points
        .iter()
        .map(|point| {
            (
                (point[0] - volume.origin_mm[0]) / volume.spacing_mm[0],
                (point[1] - volume.origin_mm[1]) / volume.spacing_mm[1],
            )
        })
        .collect();

    // A planar contour lies at a single z; only draw when it matches the slice.
    let avg_z =
        contour.points.iter().map(|point| point[2]).sum::<f64>() / contour.points.len() as f64;
    if (avg_z - z_mm).abs() > tolerance {
        return;
    }

    let first = *points.first().expect("non-empty");
    let mut prev = first;
    for point in points.iter().skip(1) {
        draw_line(rgba, volume.columns, volume.rows, prev, *point, color);
        prev = *point;
    }
    // Close the loop.
    draw_line(rgba, volume.columns, volume.rows, prev, first, color);
}

fn draw_line(
    rgba: &mut [u8],
    width: u32,
    height: u32,
    start: (f64, f64),
    end: (f64, f64),
    color: [u8; 3],
) {
    let steps = ((end.0 - start.0).abs().max((end.1 - start.1).abs()) * 2.0).ceil() as i64;
    if steps <= 0 {
        return;
    }
    for step in 0..=steps {
        let t = step as f64 / steps as f64;
        let x = start.0 + (end.0 - start.0) * t;
        let y = start.1 + (end.1 - start.1) * t;
        let col = x.round() as i64;
        let row = y.round() as i64;
        if col < 0 || row < 0 || col >= width as i64 || row >= height as i64 {
            continue;
        }
        let offset = ((row * width as i64 + col) * 4) as usize;
        rgba[offset] = color[0];
        rgba[offset + 1] = color[1];
        rgba[offset + 2] = color[2];
        rgba[offset + 3] = 255;
    }
}

pub fn write_png(path: &Path, width: u32, height: u32, rgba: &[u8]) -> Result<(), String> {
    let file = std::fs::File::create(path)
        .map_err(|error| format!("failed to create {}: {error}", path.display()))?;
    let writer = std::io::BufWriter::new(file);
    let mut encoder = png::Encoder::new(writer, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder
        .write_header()
        .map_err(|error| format!("failed to write PNG header: {error}"))?;
    writer
        .write_image_data(rgba)
        .map_err(|error| format!("failed to write PNG data: {error}"))?;
    Ok(())
}
