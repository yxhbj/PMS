//! Neutral RTPLAN source-model input types.
//!
//! These are the typed inputs produced by TPS readers (Eclipse, Pinnacle,
//! Monaco, TOMO, RayStation) and consumed by the DICOM RTPLAN writer. Keeping
//! them in the domain crate avoids a writer-dependent source model.

use serde::{Deserialize, Serialize};

fn default_treatment_delivery_type() -> String {
    "TREATMENT".to_string()
}

#[derive(Clone, Debug, Deserialize)]
pub struct LeafPair {
    pub center_position: f64,
    pub width: f64,
}

#[derive(Clone, Debug, Deserialize)]
pub struct PhotonEnergy {
    pub name: String,
    pub dose_per_mu_at_calibration: f64,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Prescription {
    pub name: String,
    pub number_of_fractions: f64,
    pub dose_value: Option<f64>,
    pub dose_volume: Option<f64>,
    pub dose_absolute_volume: Option<f64>,
    pub prescription_type: Option<String>,
    pub relative_prescription_level: Option<f64>,
    #[serde(default)]
    pub referenced_roi_number: Option<i64>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct PointEntry {
    pub name: String,
    pub refpoint: Vec<f64>,
}

/// One verbatim private attribute written into an RTPLAN item.
///
/// Used only when a vendor format carries clinically meaningful data in a
/// private element (for example the TomoTherapy helical leaf-open fractions in
/// `(300D,10A7)`). The value is written as raw bytes with the declared VR.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PrivateTag {
    pub group: u16,
    pub element: u16,
    pub vr: String,
    pub value: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct BeamInput {
    pub name: String,
    pub field_id: Option<String>,
    pub beam_number: Option<i64>,
    pub beam_dose_value: Option<f64>,
    pub modality: String,
    pub set_beam_type: String,
    /// DICOM TreatmentDeliveryType: TREATMENT for therapy beams, SETUP for
    /// imaging/setup beams such as kV and CBCT.
    #[serde(default = "default_treatment_delivery_type")]
    pub treatment_delivery_type: String,
    pub machine_name_and_version: String,
    pub machine_energy_name: String,
    #[serde(default)]
    pub source_axis_distance_mm: Option<f64>,
    pub ssd: f64,
    pub dose_rate: Option<f64>,
    /// Whether the source machine models an X jaw pair. `None` keeps the
    /// historical behaviour (write `ASYMX` from the jaw box). Monaco defines the
    /// X direction with its MLC and its own DICOM export omits `ASYMX`, so the
    /// Monaco reader sets `Some(false)`.
    #[serde(default)]
    pub x_jaws: Option<bool>,
    /// `MU` (default) or `MINUTE`. TomoTherapy helical delivery is timed in
    /// minutes rather than monitor units.
    #[serde(default)]
    pub primary_dosimeter_unit: Option<String>,
    /// `BeamDescription` (300A,00C3) when the source carries one.
    #[serde(default)]
    pub beam_description: Option<String>,
    /// Replaces the default `ASYMX`/`ASYMY`/`MLCX` device model with exactly
    /// these types, in order. TomoTherapy uses `["X", "ASYMY"]` and carries the
    /// modulation in a private element instead of an `MLCX` device.
    #[serde(default)]
    pub device_types: Option<Vec<String>>,
    #[serde(default)]
    pub private_tags: Vec<PrivateTag>,
    pub prescription_point_name: Option<String>,
    pub prescription_name: String,
    pub prescription_dose: f64,
    pub normalized_dose: f64,
    pub monitor_units: Option<f64>,
    pub gantry_is_ccw: Option<i64>,
    pub gantry_is_cw: Option<i64>,
    pub control_points: Vec<ControlPointInput>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ControlPointInput {
    pub weight: f64,
    pub left_jaw_position: f64,
    pub right_jaw_position: f64,
    pub top_jaw_position: f64,
    pub bottom_jaw_position: f64,
    pub mlc_leaf_positions_raw: Option<String>,
    pub gantry: f64,
    pub collimator: f64,
    pub couch: f64,
    pub wedge_name: Option<String>,
    pub wedge_angle: Option<f64>,
    pub wedge_orientation: Option<String>,
    /// Optional per-control-point isocenter position in patient DICOM
    /// coordinates (mm). When present it overrides the beam-level isocenter
    /// for this control point, which is how helical deliveries encode couch
    /// longitudinal travel.
    #[serde(default)]
    pub isocenter_position: Option<Vec<f64>>,
    #[serde(default)]
    pub table_top_vertical_position: Option<f64>,
    #[serde(default)]
    pub table_top_longitudinal_position: Option<f64>,
    #[serde(default)]
    pub table_top_lateral_position: Option<f64>,
    #[serde(default)]
    pub table_top_pitch_angle: Option<f64>,
    #[serde(default)]
    pub table_top_roll_angle: Option<f64>,
    #[serde(default)]
    pub private_tags: Vec<PrivateTag>,
}
