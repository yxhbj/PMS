use pms_dicom::{PrepareRtDoseResponse, WriteRtDoseRequest};

pub fn export_preordered_rtdose_f64(
    request: &WriteRtDoseRequest,
    preordered_values_f64: &[f64],
) -> Result<PrepareRtDoseResponse, String> {
    pms_dicom::export_preordered_rtdose_f64(request, preordered_values_f64)
}

pub fn export_source_scaled_rtdose_u32(
    request: &WriteRtDoseRequest,
    source_pixels: &[u32],
    dose_units: &str,
    dose_grid_scaling: f64,
) -> Result<PrepareRtDoseResponse, String> {
    pms_dicom::export_source_scaled_rtdose_u32(
        request,
        source_pixels,
        dose_units,
        dose_grid_scaling,
    )
}
