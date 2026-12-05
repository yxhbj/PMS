//! Source detection: a Pinnacle archive is either a `.tar` file or an
//! already-extracted patient directory containing `ImageSet_*.header` files.

use std::path::{Path, PathBuf};

use crate::{PinnacleError, Result};

/// A resolved local Pinnacle source.
pub enum PatientSource {
    /// A patient directory used directly.
    Directory(PathBuf),
    /// A `.tar` archive that was extracted into the returned temp directory.
    Archive {
        tar_path: PathBuf,
        patient_dir: PathBuf,
        _temp: tempfile::TempDir,
    },
}

impl PatientSource {
    /// The directory containing `ImageSet_*` and `Plan_*` entries.
    pub fn patient_dir(&self) -> &Path {
        match self {
            Self::Directory(path) => path,
            Self::Archive { patient_dir, .. } => patient_dir,
        }
    }

    /// The path originally supplied by the user.
    pub fn original_path(&self) -> &Path {
        match self {
            Self::Directory(path) => path,
            Self::Archive { tar_path, .. } => tar_path,
        }
    }
}

/// Detects and prepares a source path for reading.
///
/// A `.tar` file is extracted into a temporary directory and the patient
/// directory located by searching for `ImageSet_*.header` entries.
pub fn detect_source(path: &Path) -> Result<PatientSource> {
    if path.is_dir() {
        if has_image_sets(path) {
            return Ok(PatientSource::Directory(path.to_path_buf()));
        }
        return Err(PinnacleError::Format(format!(
            "{} is a directory but contains no ImageSet_*.header files",
            path.display()
        )));
    }

    if path.extension().and_then(|e| e.to_str()) == Some("tar") {
        let temp = tempfile::tempdir()
            .map_err(|error| PinnacleError::io("create extraction directory", path, error))?;
        extract_tar(path, temp.path())?;
        let patient_dir = find_patient_dir(temp.path()).ok_or_else(|| {
            PinnacleError::Format(format!(
                "archive {} contains no patient ImageSet_*.header files",
                path.display()
            ))
        })?;
        return Ok(PatientSource::Archive {
            tar_path: path.to_path_buf(),
            patient_dir,
            _temp: temp,
        });
    }

    Err(PinnacleError::Format(format!(
        "unsupported source {}: expected a directory or a .tar archive",
        path.display()
    )))
}

fn has_image_sets(dir: &Path) -> bool {
    list_image_sets(dir)
        .map(|list| !list.is_empty())
        .unwrap_or(false)
}

/// Finds the directory inside an extracted archive that holds image sets.
fn find_patient_dir(root: &Path) -> Option<PathBuf> {
    let mut current = root.to_path_buf();
    loop {
        if has_image_sets(&current) {
            return Some(current);
        }
        let mut subdirs = std::fs::read_dir(&current)
            .ok()?
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|path| path.is_dir())
            .collect::<Vec<_>>();
        subdirs.sort();
        if subdirs.len() == 1 {
            current = subdirs.remove(0);
        } else {
            // Multiple candidates: pick the first that contains image sets.
            for sub in subdirs {
                if let Some(found) = find_patient_dir(&sub) {
                    return Some(found);
                }
            }
            return None;
        }
    }
}

/// Lists the image-set indices (`ImageSet_<n>.header`) present in a directory.
pub fn list_image_sets(dir: &Path) -> Result<Vec<usize>> {
    list_indexed_dirs(dir, "ImageSet_", ".header")
}

/// Lists the plan indices (`Plan_<n>`) present in a directory.
pub fn list_plans(dir: &Path) -> Result<Vec<usize>> {
    let mut indices = Vec::new();
    let entries = std::fs::read_dir(dir)
        .map_err(|error| PinnacleError::io("read source directory", dir, error))?;
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() {
            continue;
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let Some(stem) = name.strip_prefix("Plan_") else {
            continue;
        };
        if let Ok(index) = stem.parse::<usize>() {
            indices.push(index);
        }
    }
    indices.sort_unstable();
    Ok(indices)
}

fn list_indexed_dirs(dir: &Path, prefix: &str, suffix: &str) -> Result<Vec<usize>> {
    let mut indices = Vec::new();
    let entries = std::fs::read_dir(dir)
        .map_err(|error| PinnacleError::io("read source directory", dir, error))?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let Some(stem) = name.strip_prefix(prefix) else {
            continue;
        };
        let Some(index_part) = stem.strip_suffix(suffix) else {
            continue;
        };
        if let Ok(index) = index_part.parse::<usize>() {
            indices.push(index);
        }
    }
    indices.sort_unstable();
    indices.dedup();
    Ok(indices)
}

fn extract_tar(tar_path: &Path, dest: &Path) -> Result<()> {
    let file = std::fs::File::open(tar_path)
        .map_err(|error| PinnacleError::io("open archive", tar_path, error))?;
    let mut archive = tar::Archive::new(file);
    let entries = archive
        .entries()
        .map_err(|error| PinnacleError::io("read archive entries", tar_path, error))?;
    for entry in entries {
        let mut entry =
            entry.map_err(|error| PinnacleError::io("read archive entry", tar_path, error))?;
        let entry_path = entry
            .path()
            .map_err(|error| PinnacleError::io("read archive entry path", tar_path, error))?;
        // Windows rejects `:` in file names, and Pinnacle backup files embed
        // timestamps such as `Patient.2026-07-23.20:54:49`. Replace `:` so the
        // whole archive extracts on Windows; the reader ignores these files.
        let sanitized = entry_path.to_string_lossy().replace(':', "_");
        let out_path = dest.join(sanitized);
        if entry.header().entry_type().is_dir() {
            std::fs::create_dir_all(&out_path)
                .map_err(|error| PinnacleError::io("create directory", &out_path, error))?;
        } else {
            if let Some(parent) = out_path.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|error| PinnacleError::io("create directory", parent, error))?;
            }
            entry
                .unpack(&out_path)
                .map_err(|error| PinnacleError::io("unpack entry", &out_path, error))?;
        }
    }
    Ok(())
}
