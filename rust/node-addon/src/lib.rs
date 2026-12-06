//! N-API addon exposing PMS compute kernels to Node.js.
//!
//! This crate is a thin binding layer over the existing PMS Rust crates. It
//! does not reimplement any algorithm; it only (de)serializes JSON at the
//! boundary and calls the same kernels the CLI uses.

use std::path::Path;

use base64::Engine as _;
use dvh::{compute_dvh as compute_dvh_kernel, DoseGrid, DvhParams, Roi};
use napi_derive::napi;
use serde::Deserialize;
use serde_json::json;

#[derive(Deserialize)]
struct DvhRequest {
    grid: DoseGrid,
    rois: Vec<Roi>,
    #[serde(default)]
    params: DvhParams,
}

/// Computes DVH curves for every ROI in the request.
///
/// `input` is a JSON object `{ grid: DoseGrid, rois: [Roi], params?: DvhParams }`;
/// the result is a JSON array of `DvhResult` objects.
#[napi]
pub fn compute_dvh(input: String) -> String {
    match compute_dvh_impl(&input) {
        Ok(json) => json,
        Err(error) => format!(
            "{{\"error\":{}}}",
            serde_json::to_string(&error).unwrap_or_default()
        ),
    }
}

fn compute_dvh_impl(input: &str) -> Result<String, String> {
    let request: DvhRequest =
        serde_json::from_str(input).map_err(|error| format!("invalid request: {error}"))?;
    let mut results = Vec::with_capacity(request.rois.len());
    for roi in &request.rois {
        results.push(
            compute_dvh_kernel(&request.grid, roi, &request.params)
                .map_err(|error| error.to_string())?,
        );
    }
    serde_json::to_string(&results).map_err(|error| format!("encode response: {error}"))
}

fn ok() -> String {
    json!({ "ok": true }).to_string()
}

fn err(message: String) -> String {
    json!({ "ok": false, "error": message }).to_string()
}

/// Converts a local Pinnacle source (patient directory or `.tar`) to DICOM RT.
#[napi]
pub fn convert_pinnacle(source: String, output: String) -> String {
    match cli::convert_pinnacle(Path::new(&source), Path::new(&output)) {
        Ok(()) => ok(),
        Err(message) => err(message),
    }
}

/// Converts a non-Pinnacle TPS source to DICOM RT.
#[napi]
pub fn convert_tps(
    tps: String,
    source: String,
    data: Option<String>,
    plan_id: Option<String>,
    output: String,
) -> String {
    match cli::convert_tps(
        &tps,
        Path::new(&source),
        data.as_deref().map(Path::new),
        plan_id.as_deref(),
        Path::new(&output),
    ) {
        Ok(()) => ok(),
        Err(message) => err(message),
    }
}

/// Discovers the viewer inputs (CT dir, RTDOSE/RTSTRUCT/RTPLAN) in `output`.
#[napi]
pub fn viewer_inputs(output: String) -> String {
    cli::viewer_inputs(Path::new(&output)).to_string()
}

/// Lists the converted output files (`.dcm` / `.json`) under `output`.
#[napi]
pub fn list_output_files(output: String) -> Vec<String> {
    cli::list_output_files(Path::new(&output))
}

/// Enumerates the convertible result sets under `output` (JSON array).
#[napi]
pub fn list_result_sets(output: String) -> String {
    cli::list_result_sets(Path::new(&output)).to_string()
}

/// Enumerates the patients (or backup files) under a TPS source (JSON array).
#[napi]
pub fn list_source_patients(tps: String, source: String, data: Option<String>) -> String {
    cli::list_source_patients(&tps, Path::new(&source), data.as_deref().map(Path::new)).to_string()
}

/// Renders one CT slice (with optional dose colorwash and contour overlay).
#[napi]
pub fn render_slice(
    ct_dir: String,
    index: u32,
    dose: Option<String>,
    structure: Option<String>,
    window: f64,
    level: f64,
) -> String {
    match cli::render_slice(
        Path::new(&ct_dir),
        index as u64,
        dose.as_deref().map(Path::new),
        structure.as_deref().map(Path::new),
        window,
        level,
    ) {
        Ok(bytes) => json!({
            "ok": true,
            "png": base64::engine::general_purpose::STANDARD.encode(bytes),
        })
        .to_string(),
        Err(message) => err(message),
    }
}

/// Renders an axial, coronal or sagittal slice of the CT volume. `index`
/// selects the slice; pass -1 to use the centre of the volume.
#[napi]
pub fn render_orthogonal(
    ct_dir: String,
    axis: String,
    index: i64,
    dose: Option<String>,
    structure: Option<String>,
    window: f64,
    level: f64,
) -> String {
    let index = if index >= 0 {
        Some(index as usize)
    } else {
        None
    };
    match cli::render_orthogonal(
        Path::new(&ct_dir),
        &axis,
        index,
        dose.as_deref().map(Path::new),
        structure.as_deref().map(Path::new),
        window,
        level,
    ) {
        Ok(bytes) => json!({
            "ok": true,
            "png": base64::engine::general_purpose::STANDARD.encode(bytes),
        })
        .to_string(),
        Err(message) => err(message),
    }
}

/// Lists the beams of an RT Plan (JSON array of beam metadata).
#[napi]
pub fn list_beams(rtplan: String) -> String {
    match cli::list_beams_json(Path::new(&rtplan)) {
        Ok(json) => json,
        Err(message) => err(message),
    }
}

/// Exports the CT volume for client-side slice rendering (JSON object).
#[napi]
pub fn viewer_volume(ct_dir: String) -> String {
    match cli::viewer_volume_json(Path::new(&ct_dir)) {
        Ok(json) => json,
        Err(message) => err(message),
    }
}

/// Exports the dose grid for client-side dose colourwash (JSON object).
#[napi]
pub fn viewer_dose(dose: String) -> String {
    match cli::viewer_dose_json(Path::new(&dose)) {
        Ok(json) => json,
        Err(message) => err(message),
    }
}

/// Exports the RTSTRUCT ROIs for client-side contour overlay (JSON array).
#[napi]
pub fn viewer_rois(structure: String) -> String {
    match cli::viewer_rois_json(Path::new(&structure)) {
        Ok(json) => json,
        Err(message) => err(message),
    }
}

/// Reads fractionation and dose-reference info from an RT Plan (JSON object).
#[napi]
pub fn plan_info(rtplan: String) -> String {
    cli::plan_info(Path::new(&rtplan)).to_string()
}

/// Renders a BEV image (DRR background + aperture overlay) for one beam, or
/// one control point / subfield of that beam when `cp_index` is non-negative.
/// `zoom` scales the field of view (values below 1 show more of the patient).
#[napi]
pub fn render_bev(
    rtplan: String,
    beam: u32,
    ct_dir: Option<String>,
    cp_index: Option<i64>,
    zoom: f64,
) -> String {
    let cp_index = cp_index
        .filter(|value| *value >= 0)
        .map(|value| value as usize);
    match cli::render_bev(
        Path::new(&rtplan),
        beam as u64,
        ct_dir.as_deref().map(Path::new),
        cp_index,
        zoom,
    ) {
        Ok(bytes) => json!({
            "ok": true,
            "png": base64::engine::general_purpose::STANDARD.encode(bytes),
        })
        .to_string(),
        Err(message) => err(message),
    }
}

/// Computes DVH from DICOM RTDOSE + RTSTRUCT and returns the JSON text.
/// `max_dose` and `dose_step` set the dose-axis upper bound and bin width.
#[napi]
pub fn dvh_from_dicom(
    dose: String,
    structure: String,
    roi: Vec<String>,
    max_dose: Option<f64>,
    dose_step: Option<f64>,
) -> String {
    match cli::dvh_from_dicom_json(
        Path::new(&dose),
        Path::new(&structure),
        roi,
        max_dose,
        dose_step,
    ) {
        Ok(json) => json,
        Err(message) => err(message),
    }
}

/// Shows a native file/folder picker and returns the chosen path, if any.
#[napi]
pub fn native_pick(kind: String, start: String) -> Option<String> {
    cli::native_pick(&kind, &start)
}
