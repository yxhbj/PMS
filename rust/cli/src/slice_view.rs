//! CT slice rendering: grayscale window/level, optional dose colorwash and
//! ROI contour overlay. This is an independent, simple compositor (no
//! vendor-derived viewer code).

use std::path::Path;

use dvh::{Contour, DoseGrid, Roi};

pub struct SliceRender {
    pub rgba: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

#[allow(clippy::too_many_arguments)]
pub fn render_ct_slice(
    volume: &drr::CtVolume,
    index: usize,
    window: f64,
    level: f64,
    dose: Option<&DoseGrid>,
    rois: Option<&[Roi]>,
    roi_filter: &[String],
    max_dose: f64,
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
        overlay_dose(&mut rgba, volume, grid, z_mm, max_dose);
    }

    if let Some(rois) = rois {
        let tolerance = volume.spacing_mm[2] * 0.6;
        for (roi_index, roi) in rois.iter().enumerate() {
            if !roi_filter.is_empty() && !roi_filter.iter().any(|name| name == &roi.name) {
                continue;
            }
            let color = roi.color.unwrap_or_else(|| roi_color(roi_index));
            for contour in &roi.contours {
                overlay_contour(&mut rgba, volume, contour, z_mm, tolerance, color);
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

/// Distinct contour colors, assigned per ROI (cycling beyond the palette).
const ROI_COLORS: [[u8; 3]; 16] = [
    [255, 80, 80],
    [80, 189, 255],
    [80, 220, 100],
    [255, 193, 80],
    [186, 130, 255],
    [80, 240, 200],
    [255, 130, 200],
    [210, 210, 90],
    [255, 160, 80],
    [130, 220, 255],
    [160, 255, 130],
    [255, 120, 120],
    [200, 160, 255],
    [120, 255, 255],
    [255, 220, 120],
    [220, 120, 255],
];

fn roi_color(index: usize) -> [u8; 3] {
    ROI_COLORS[index % ROI_COLORS.len()]
}

fn overlay_dose(
    rgba: &mut [u8],
    volume: &drr::CtVolume,
    grid: &DoseGrid,
    z_mm: f64,
    max_dose: f64,
) {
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
            let t = (dose / max_dose).clamp(0.0, 1.0);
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
    volume: &drr::CtVolume,
    contour: &Contour,
    z_mm: f64,
    tolerance: f64,
    color: [u8; 3],
) {
    if contour.points.is_empty() {
        return;
    }
    // A single-point contour is a point of interest (isocentre, marker, ...);
    // draw it as a crosshair instead of a zero-length polygon.
    if contour.points.len() == 1 {
        let point = contour.points[0];
        if (point[2] - z_mm).abs() <= tolerance {
            let cx = ((point[0] - volume.origin_mm[0]) / volume.spacing_mm[0]).round() as i64;
            let cy = ((point[1] - volume.origin_mm[1]) / volume.spacing_mm[1]).round() as i64;
            draw_crosshair(rgba, volume.columns, volume.rows, cx, cy, color);
        }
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

/// Renders a beam's-eye view: a DRR of the patient from the beam's eye with
/// the jaw and MLC aperture overlaid. The DRR is computed at the beam's
/// gantry/collimator/couch angles centred on the beam isocenter, so the
/// aperture (mm at isocenter) shares the detector plane.
pub fn render_bev_drr(
    volume: &drr::CtVolume,
    aperture: &bev::BevAperture,
    zoom: f64,
) -> SliceRender {
    let mut params = drr::DrrParams::for_volume(volume);
    params.gantry_angle_deg = aperture.gantry_deg;
    params.collimator_angle_deg = aperture.collimator_deg;
    params.couch_angle_deg = aperture.couch_deg;
    params.isocenter_mm = aperture.isocenter_mm;

    // Zoom changes the field of view, not the canvas: the detector stays the
    // same pixel size while its physical size (pixel_size_mm) scales with
    // 1/zoom, so zooming out reveals more of the patient around the aperture.
    let zoom = zoom.clamp(0.05, 16.0);
    let pixel_size_mm = 1.0 / zoom;
    params.pixel_size_mm = pixel_size_mm;

    let max_x = aperture.jaw_x2.abs().max(aperture.jaw_x1.abs()).max(120.0);
    let max_y = aperture.jaw_y2.abs().max(aperture.jaw_y1.abs()).max(120.0);
    params.width = ((2.0 * (max_x + 25.0)) / 1.0).ceil() as u32;
    params.height = ((2.0 * (max_y + 25.0)) / 1.0).ceil() as u32;

    let width = params.width;
    let height = params.height;
    let drr = drr::compute_drr(volume, &params);

    let mut rgba = vec![0u8; (width * height * 4) as usize];
    let (lo, hi) = drr
        .iter()
        .fold((f32::INFINITY, f32::NEG_INFINITY), |(l, h), &v| {
            (l.min(v), h.max(v))
        });
    let scale = if hi > lo { 255.0 / (hi - lo) } else { 0.0 };
    for (i, &v) in drr.iter().enumerate() {
        let gray = ((v - lo) * scale).clamp(0.0, 255.0) as u8;
        let o = i * 4;
        rgba[o] = gray;
        rgba[o + 1] = gray;
        rgba[o + 2] = gray;
        rgba[o + 3] = 255;
    }

    let cx = (width as f64 - 1.0) * 0.5;
    let cy = (height as f64 - 1.0) * 0.5;
    let col = |x: f64| cx + x / pixel_size_mm;
    let row = |y: f64| cy - y / pixel_size_mm;

    for leaf in &aperture.mlc {
        let [x1, x2, y1, y2] = *leaf;
        draw_rect_filled(
            &mut rgba,
            width,
            height,
            col(x1),
            row(y2),
            col(x2),
            row(y1),
            [63, 185, 80],
        );
    }

    draw_rect_outline(
        &mut rgba,
        width,
        height,
        col(aperture.jaw_x1),
        row(aperture.jaw_y2),
        col(aperture.jaw_x2),
        row(aperture.jaw_y1),
        [240, 136, 62],
    );

    SliceRender {
        rgba,
        width,
        height,
    }
}

fn set_pixel(rgba: &mut [u8], width: u32, height: u32, x: i64, y: i64, color: [u8; 3]) {
    if x < 0 || y < 0 || x >= width as i64 || y >= height as i64 {
        return;
    }
    let offset = ((y * width as i64 + x) * 4) as usize;
    rgba[offset] = color[0];
    rgba[offset + 1] = color[1];
    rgba[offset + 2] = color[2];
    rgba[offset + 3] = 255;
}

#[allow(clippy::too_many_arguments)]
fn draw_rect_filled(
    rgba: &mut [u8],
    width: u32,
    height: u32,
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    color: [u8; 3],
) {
    let (left, right) = if x0 <= x1 { (x0, x1) } else { (x1, x0) };
    let (top, bottom) = if y0 <= y1 { (y0, y1) } else { (y1, y0) };
    let left = left.round() as i64;
    let right = right.round() as i64;
    let top = top.round() as i64;
    let bottom = bottom.round() as i64;
    for y in top..=bottom {
        for x in left..=right {
            set_pixel(rgba, width, height, x, y, color);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_rect_outline(
    rgba: &mut [u8],
    width: u32,
    height: u32,
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    color: [u8; 3],
) {
    draw_line(rgba, width, height, (x0, y0), (x1, y0), color);
    draw_line(rgba, width, height, (x1, y0), (x1, y1), color);
    draw_line(rgba, width, height, (x1, y1), (x0, y1), color);
    draw_line(rgba, width, height, (x0, y1), (x0, y0), color);
}

/// Orthogonal MPR (multi-planar reconstruction) slice orientation.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum MprAxis {
    Axial,
    Coronal,
    Sagittal,
}

impl MprAxis {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "axial" => Some(Self::Axial),
            "coronal" => Some(Self::Coronal),
            "sagittal" => Some(Self::Sagittal),
            _ => None,
        }
    }
}

/// Renders an axial, coronal or sagittal slice of the CT volume with the
/// window/level grayscale, optional dose colorwash and ROI contour overlay.
#[allow(clippy::too_many_arguments)]
pub fn render_mpr_slice(
    volume: &drr::CtVolume,
    axis: MprAxis,
    index: usize,
    window: f64,
    level: f64,
    dose: Option<&DoseGrid>,
    rois: Option<&[Roi]>,
    roi_filter: &[String],
    max_dose: f64,
) -> SliceRender {
    match axis {
        MprAxis::Axial => render_ct_slice(
            volume, index, window, level, dose, rois, roi_filter, max_dose,
        ),
        MprAxis::Coronal => render_coronal(
            volume, index, window, level, dose, rois, roi_filter, max_dose,
        ),
        MprAxis::Sagittal => render_sagittal(
            volume, index, window, level, dose, rois, roi_filter, max_dose,
        ),
    }
}

#[allow(clippy::too_many_arguments)]
fn render_coronal(
    volume: &drr::CtVolume,
    y_index: usize,
    window: f64,
    level: f64,
    dose: Option<&DoseGrid>,
    rois: Option<&[Roi]>,
    roi_filter: &[String],
    max_dose: f64,
) -> SliceRender {
    let y = y_index.min((volume.rows - 1) as usize);
    let cols = volume.columns as usize;
    let rows_out = volume.slices as usize;
    let frame = cols * rows_out;
    let mut rgba = vec![0u8; frame * 4];
    for z in 0..rows_out {
        let src = z * (volume.rows * volume.columns) as usize + y * volume.columns as usize;
        let out_row = rows_out - 1 - z;
        for x in 0..cols {
            let gray = window_level_gray(f64::from(volume.voxels[src + x]), window, level);
            let offset = (out_row * cols + x) * 4;
            rgba[offset] = gray;
            rgba[offset + 1] = gray;
            rgba[offset + 2] = gray;
            rgba[offset + 3] = 255;
        }
    }

    let y_mm = volume.origin_mm[1] + y as f64 * volume.spacing_mm[1];
    if let Some(grid) = dose {
        overlay_dose_coronal(&mut rgba, volume, grid, y_mm, max_dose);
    }
    if let Some(rois) = rois {
        let tolerance = volume.spacing_mm[1] * 0.6;
        for (roi_index, roi) in rois.iter().enumerate() {
            if !roi_filter.is_empty() && !roi_filter.iter().any(|name| name == &roi.name) {
                continue;
            }
            let color = roi.color.unwrap_or_else(|| roi_color(roi_index));
            for contour in &roi.contours {
                overlay_contour_mpr(&mut rgba, volume, contour, 1, y_mm, tolerance, color);
            }
        }
    }

    // Scale the inferior-superior axis by the voxel aspect ratio so one
    // pixel represents the same physical distance on both axes.
    let dst_height = ((rows_out as f64 * volume.spacing_mm[2] / volume.spacing_mm[0]).round()
        as usize)
        .clamp(1, 8192);
    let rgba = resize_vertical(&rgba, cols, rows_out, dst_height);

    SliceRender {
        rgba,
        width: volume.columns,
        height: dst_height as u32,
    }
}

#[allow(clippy::too_many_arguments)]
fn render_sagittal(
    volume: &drr::CtVolume,
    x_index: usize,
    window: f64,
    level: f64,
    dose: Option<&DoseGrid>,
    rois: Option<&[Roi]>,
    roi_filter: &[String],
    max_dose: f64,
) -> SliceRender {
    let x = x_index.min((volume.columns - 1) as usize);
    let rows_out = volume.rows as usize;
    let height = volume.slices as usize;
    let frame = rows_out * height;
    let mut rgba = vec![0u8; frame * 4];
    for z in 0..height {
        let src = z * (volume.rows * volume.columns) as usize;
        let out_row = height - 1 - z;
        for y in 0..rows_out {
            let gray = window_level_gray(
                f64::from(volume.voxels[src + y * volume.columns as usize + x]),
                window,
                level,
            );
            let offset = (out_row * rows_out + y) * 4;
            rgba[offset] = gray;
            rgba[offset + 1] = gray;
            rgba[offset + 2] = gray;
            rgba[offset + 3] = 255;
        }
    }

    let x_mm = volume.origin_mm[0] + x as f64 * volume.spacing_mm[0];
    if let Some(grid) = dose {
        overlay_dose_sagittal(&mut rgba, volume, grid, x_mm, max_dose);
    }
    if let Some(rois) = rois {
        let tolerance = volume.spacing_mm[0] * 0.6;
        for (roi_index, roi) in rois.iter().enumerate() {
            if !roi_filter.is_empty() && !roi_filter.iter().any(|name| name == &roi.name) {
                continue;
            }
            let color = roi.color.unwrap_or_else(|| roi_color(roi_index));
            for contour in &roi.contours {
                overlay_contour_mpr(&mut rgba, volume, contour, 2, x_mm, tolerance, color);
            }
        }
    }

    // Scale the inferior-superior axis by the voxel aspect ratio so one
    // pixel represents the same physical distance on both axes.
    let dst_height = ((height as f64 * volume.spacing_mm[2] / volume.spacing_mm[1]).round()
        as usize)
        .clamp(1, 8192);
    let rgba = resize_vertical(&rgba, rows_out, height, dst_height);

    SliceRender {
        rgba,
        width: volume.rows,
        height: dst_height as u32,
    }
}

fn overlay_dose_coronal(
    rgba: &mut [u8],
    volume: &drr::CtVolume,
    grid: &DoseGrid,
    y_mm: f64,
    max_dose: f64,
) {
    if max_dose <= 0.0 {
        return;
    }
    let cols = volume.columns as usize;
    let rows_out = volume.slices as usize;
    for z in 0..rows_out {
        let z_mm = volume.origin_mm[2] + z as f64 * volume.spacing_mm[2];
        let out_row = rows_out - 1 - z;
        for x in 0..cols {
            let x_mm = volume.origin_mm[0] + x as f64 * volume.spacing_mm[0];
            let dose = sample_dose(grid, x_mm, y_mm, z_mm);
            if dose <= 0.0 {
                continue;
            }
            let t = (dose / max_dose).clamp(0.0, 1.0);
            let (r, g, b) = dose_color(t);
            let offset = (out_row * cols + x) * 4;
            let alpha = 0.45;
            rgba[offset] = blend(rgba[offset], r, alpha);
            rgba[offset + 1] = blend(rgba[offset + 1], g, alpha);
            rgba[offset + 2] = blend(rgba[offset + 2], b, alpha);
        }
    }
}

fn overlay_dose_sagittal(
    rgba: &mut [u8],
    volume: &drr::CtVolume,
    grid: &DoseGrid,
    x_mm: f64,
    max_dose: f64,
) {
    if max_dose <= 0.0 {
        return;
    }
    let cols = volume.rows as usize;
    let rows_out = volume.slices as usize;
    for z in 0..rows_out {
        let z_mm = volume.origin_mm[2] + z as f64 * volume.spacing_mm[2];
        let out_row = rows_out - 1 - z;
        for y in 0..cols {
            let y_mm = volume.origin_mm[1] + y as f64 * volume.spacing_mm[1];
            let dose = sample_dose(grid, x_mm, y_mm, z_mm);
            if dose <= 0.0 {
                continue;
            }
            let t = (dose / max_dose).clamp(0.0, 1.0);
            let (r, g, b) = dose_color(t);
            let offset = (out_row * cols + y) * 4;
            let alpha = 0.45;
            rgba[offset] = blend(rgba[offset], r, alpha);
            rgba[offset + 1] = blend(rgba[offset + 1], g, alpha);
            rgba[offset + 2] = blend(rgba[offset + 2], b, alpha);
        }
    }
}

/// Draws the intersection of a contour polygon with an orthogonal plane
/// (`axis`: 1 = coronal / y-fixed, 2 = sagittal / x-fixed) as small markers.
fn overlay_contour_mpr(
    rgba: &mut [u8],
    volume: &drr::CtVolume,
    contour: &Contour,
    axis: u32,
    plane_mm: f64,
    tolerance: f64,
    color: [u8; 3],
) {
    let width = if axis == 1 {
        volume.columns
    } else {
        volume.rows
    };
    let height = volume.slices;
    let points = &contour.points;
    let n = points.len();

    let project = |p: [f64; 3]| -> (f64, f64) {
        let z_index = (p[2] - volume.origin_mm[2]) / volume.spacing_mm[2];
        let row = (height as f64 - 1.0) - z_index;
        let col = if axis == 1 {
            (p[0] - volume.origin_mm[0]) / volume.spacing_mm[0]
        } else {
            (p[1] - volume.origin_mm[1]) / volume.spacing_mm[1]
        };
        (col, row)
    };

    if n == 1 {
        let point = points[0];
        let coordinate = if axis == 1 { point[1] } else { point[0] };
        if (coordinate - plane_mm).abs() <= tolerance {
            let (col, row) = project(point);
            draw_crosshair(
                rgba,
                width,
                height,
                col.round() as i64,
                row.round() as i64,
                color,
            );
        }
        return;
    }
    if n < 2 {
        return;
    }

    let mut hits = Vec::new();
    for index in 0..n {
        let a = points[index];
        let b = points[(index + 1) % n];
        let (va, vb) = if axis == 1 {
            (a[1], b[1])
        } else {
            (a[0], b[0])
        };
        if (va - plane_mm).abs() <= tolerance && (vb - plane_mm).abs() <= tolerance {
            let (pa, pb) = (project(a), project(b));
            draw_line(rgba, width, height, pa, pb, color);
            continue;
        }
        if (va - plane_mm) * (vb - plane_mm) < 0.0 {
            let t = (plane_mm - va) / (vb - va);
            hits.push([
                a[0] + t * (b[0] - a[0]),
                a[1] + t * (b[1] - a[1]),
                a[2] + t * (b[2] - a[2]),
            ]);
        }
    }

    for p in hits {
        let (col, row) = project(p);
        let cx = col.round() as i64;
        let cy = row.round() as i64;
        for dx in 0..2 {
            for dy in 0..2 {
                set_pixel(rgba, width, height, cx + dx, cy + dy, color);
            }
        }
    }
}

/// Draws a small crosshair centred on `(cx, cy)`.
fn draw_crosshair(rgba: &mut [u8], width: u32, height: u32, cx: i64, cy: i64, color: [u8; 3]) {
    for dx in -3..=3 {
        set_pixel(rgba, width, height, cx + dx, cy, color);
    }
    for dy in -3..=3 {
        set_pixel(rgba, width, height, cx, cy + dy, color);
    }
}

/// Vertically resizes an RGBA buffer using nearest-neighbour sampling.
fn resize_vertical(rgba: &[u8], width: usize, src_h: usize, dst_h: usize) -> Vec<u8> {
    if src_h == dst_h {
        return rgba.to_vec();
    }
    let mut out = vec![0u8; width * dst_h * 4];
    for dst_row in 0..dst_h {
        let src_row = (((dst_row as f64 + 0.5) * src_h as f64 / dst_h as f64) as usize)
            .min(src_h.saturating_sub(1));
        let src_start = src_row * width * 4;
        let dst_start = dst_row * width * 4;
        out[dst_start..dst_start + width * 4]
            .copy_from_slice(&rgba[src_start..src_start + width * 4]);
    }
    out
}
