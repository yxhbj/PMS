//! Clean-room Pinnacle (Cliff) source reader.
//!
//! This crate parses the Pinnacle on-disk archive layout (a `Patients`
//! directory containing `ImageSet_*.header` / `ImageSet_*.img` image pairs
//! and `Plan_*` plan directories) into neutral, typed models. It is an
//! independent implementation derived from the observed file format and does
//! not reuse any legacy vendor-derived parser.

mod dose;
mod header;
mod image;
mod machine;
mod points;
mod roi;
mod source;
mod trial;

use std::fmt;
use std::path::{Path, PathBuf};

pub use dose::{
    beam_monitor_units, dose_image_position_mm, machine_dose_per_mu, read_dose_volume,
    sum_dose_volumes, to_dicom_order,
};
pub use header::{parse_image_info, ImageHeader, ImageInfoEntry};
pub use image::ImageSet;
pub use machine::{parse_machine_file, LeafPairGeometry, Machine};
pub use points::{parse_points_file, PoiRecord};
pub use roi::{parse_roi_file, roi_color_rgb, Curve, RoiRecord};
pub use source::{detect_source, PatientSource};
pub use trial::{
    parse_trial_file, parse_trials, Beam, ControlPoint, DoseGridSpec, Prescription, TrialPlan,
};

pub type Result<T> = std::result::Result<T, PinnacleError>;

#[derive(Debug)]
pub enum PinnacleError {
    Io {
        action: &'static str,
        path: PathBuf,
        source: std::io::Error,
    },
    Format(String),
}

impl PinnacleError {
    pub fn io(action: &'static str, path: impl AsRef<Path>, source: std::io::Error) -> Self {
        Self::Io {
            action,
            path: path.as_ref().to_path_buf(),
            source,
        }
    }
}

impl fmt::Display for PinnacleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io {
                action,
                path,
                source,
            } => write!(f, "failed to {action} {}: {source}", path.display()),
            Self::Format(message) => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for PinnacleError {}

/// Reads the image set at `index` (e.g. `ImageSet_0`) from a patient directory.
pub fn read_image_set(patient_dir: &Path, index: usize) -> Result<ImageSet> {
    image::read_image_set(patient_dir, index)
}

/// Lists the image sets (by index) present in a patient directory.
pub fn list_image_sets(patient_dir: &Path) -> Result<Vec<usize>> {
    source::list_image_sets(patient_dir)
}

/// Lists the plan indices (e.g. `Plan_0`, `Plan_2`) present in a patient
/// directory.
pub fn list_plans(patient_dir: &Path) -> Result<Vec<usize>> {
    source::list_plans(patient_dir)
}

/// Converts a Pinnacle internal coordinate (centimetres) to DICOM LPS
/// coordinates (millimetres). The `x` axis matches DICOM directly, while
/// `y` and `z` are negated.
pub fn to_dicom_mm(point: [f64; 3]) -> [f64; 3] {
    [point[0] * 10.0, -point[1] * 10.0, -point[2] * 10.0]
}

/// Reads a plan text file (`plan.roi`, `plan.Points`) with lossy UTF-8
/// decoding, since Pinnacle files can carry a non-UTF-8 version marker.
pub fn read_plan_text(plan_dir: &Path, file_name: &str) -> Result<String> {
    image::read_text_lossy(&plan_dir.join(file_name))
}
