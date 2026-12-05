//! Clean-room Pinnacle (Cliff) source reader.
//!
//! This crate parses the Pinnacle on-disk archive layout (a `Patients`
//! directory containing `ImageSet_*.header` / `ImageSet_*.img` image pairs
//! and `Plan_*` plan directories) into neutral, typed models. It is an
//! independent implementation derived from the observed file format and does
//! not reuse any legacy vendor-derived parser.

mod header;
mod image;
mod source;

use std::fmt;
use std::path::{Path, PathBuf};

pub use header::{ImageHeader, ImageInfoEntry};
pub use image::ImageSet;
pub use source::{detect_source, PatientSource};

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
