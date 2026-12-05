//! N-API addon exposing PMS compute kernels to Node.js.
//!
//! This crate is a thin binding layer over the existing PMS Rust crates. It
//! does not reimplement any algorithm; it only (de)serializes JSON at the
//! boundary and calls the same kernels the CLI uses.

use dvh::{compute_dvh as compute_dvh_kernel, DoseGrid, DvhParams, Roi};
use napi_derive::napi;
use serde::Deserialize;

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
