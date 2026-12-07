//! Reading of Pinnacle per-beam dose volumes (`plan.Trial.binary.NNN`).
//!
//! Each beam's `DoseVolume` is stored as a big-endian (XDR) `f32` grid in
//! `x`-fastest, `y`, then `z` order, in cGy per monitor unit. The summed
//! per-fraction dose is `sum(volume * monitor_units)` in cGy.

use std::path::Path;

use crate::trial::DoseGridSpec;
use crate::{PinnacleError, Result};

/// Reads a dose volume file and returns it as `f32` voxels.
pub fn read_dose_volume(path: &Path, expected: usize) -> Result<Vec<f32>> {
    let bytes =
        std::fs::read(path).map_err(|error| PinnacleError::io("read dose volume", path, error))?;
    let expected_bytes = expected
        .checked_mul(4)
        .ok_or_else(|| PinnacleError::Format("dose volume voxel count overflows".to_string()))?;
    if bytes.len() != expected_bytes {
        return Err(PinnacleError::Format(format!(
            "dose volume {} declares {} voxels but holds {} bytes",
            path.display(),
            expected,
            bytes.len()
        )));
    }
    Ok(bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|chunk| f32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
        .collect())
}

/// Sums the given per-beam dose volumes into a per-fraction dose in cGy.
///
/// `beam_mu` and `beam_indices` are parallel: for each beam the dose volume
/// file at `plan_dir/plan.Trial.binary.NNN` (zero-padded to three digits) is
/// read and scaled by its monitor units, then added to the running total.
pub fn sum_dose_volumes(
    plan_dir: &Path,
    beam_mu: &[f64],
    beam_indices: &[Option<u32>],
    voxel_count: usize,
) -> Result<Vec<f32>> {
    let mut total = vec![0.0_f32; voxel_count];
    for (mu, index) in beam_mu.iter().zip(beam_indices) {
        let Some(index) = index else {
            continue;
        };
        let path = plan_dir.join(format!("plan.Trial.binary.{index:03}"));
        let volume = read_dose_volume(&path, voxel_count)?;
        for (total, value) in total.iter_mut().zip(volume) {
            *total += (*mu as f32) * value;
        }
    }
    Ok(total)
}

/// Computes the DICOM-ordered total dose in Gy from the summed per-fraction
/// dose (cGy).
///
/// The Pinnacle dose grid is `x`-fastest with dimensions `[x, y, z]`; the
/// DICOM frame order is reversed along `z`. Returns values ordered
/// `frame-major` (frame, row, column).
pub fn to_dicom_order(summed_cgy: &[f32], grid: &DoseGridSpec, fractions: f64) -> Result<Vec<f64>> {
    let [nx, ny, nz] = grid.dimensions;
    if summed_cgy.len() != nx * ny * nz {
        return Err(PinnacleError::Format(format!(
            "summed dose has {} voxels but the grid declares {}",
            summed_cgy.len(),
            nx * ny * nz
        )));
    }
    let scale = fractions / 100.0; // cGy -> Gy total
    let mut output = Vec::with_capacity(nx * ny * nz);
    for k in 0..nz {
        let source_z = nz - 1 - k; // reverse the slice order for DICOM frames
        for j in 0..ny {
            for i in 0..nx {
                let index = (source_z * ny + j) * nx + i;
                output.push(summed_cgy[index] as f64 * scale);
            }
        }
    }
    Ok(output)
}

/// DICOM ImagePositionPatient (mm) of the first dose voxel.
pub fn dose_image_position_mm(grid: &DoseGridSpec) -> [f64; 3] {
    let [_vx, vy, vz] = grid.voxel_size_cm;
    let [ox, oy, oz] = grid.origin_cm;
    let [_, ny, nz] = grid.dimensions;
    [
        ox * 10.0,
        -(oy + (ny as f64 - 1.0) * vy) * 10.0,
        -(oz + (nz as f64 - 1.0) * vz) * 10.0,
    ]
}

/// Reads `plan.Pinnacle.Machines` and maps each energy name to its
/// `DosePerMuAtCalibration` (cGy/MU at the calibration point).
pub fn machine_dose_per_mu(path: &Path) -> Result<std::collections::HashMap<String, f64>> {
    let text = crate::image::read_text_lossy(path)?;
    let mut map = std::collections::HashMap::new();
    for block in crate::trial::find_blocks(&text, "MachineEnergy ={") {
        let name = crate::trial::field_value(&block, "Name");
        let calibration = crate::trial::find_blocks(&block, "OutputFactor ={")
            .into_iter()
            .next()
            .and_then(|factor| crate::trial::number_value(&factor, "DosePerMuAtCalibration"))
            .unwrap_or(0.0);
        if !name.is_empty() {
            map.insert(name, calibration);
        }
    }
    Ok(map)
}

/// Resolves a beam's monitor units.
///
/// Beams with an explicit `MUForODM` use it directly. Otherwise, for a
/// `Set Monitor Units` prescription the MU is the prescription total times the
/// beam weight (stored as percent); for a `Prescribe` plan the MU is derived
/// from `MonitorUnitInfo` (prescription dose over normalized dose scaled by the
/// machine's calibration dose-per-MU).
pub fn beam_monitor_units(
    beam: &crate::trial::Beam,
    prescription: Option<&crate::trial::Prescription>,
    dose_per_mu_at_calibration: f64,
) -> f64 {
    if beam.mu > 0.0 {
        return beam.mu;
    }
    if let Some(rx) = prescription {
        if rx.method == "Set Monitor Units" && rx.monitor_units > 0.0 {
            return rx.monitor_units * (beam.weight_percent / 100.0);
        }
    }
    if beam.normalized_dose > 0.0 && dose_per_mu_at_calibration > 0.0 {
        return beam.prescription_dose / (beam.normalized_dose * dose_per_mu_at_calibration);
    }
    0.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> DoseGridSpec {
        DoseGridSpec {
            voxel_size_cm: [0.3, 0.3, 0.3],
            dimensions: [2, 3, 4],
            origin_cm: [-24.5154, -5.20544, 32.4001],
        }
    }

    #[test]
    fn computes_dicom_image_position() {
        let grid = spec();
        let position = dose_image_position_mm(&grid);
        assert!((position[0] - (-245.154)).abs() < 1e-3);
        assert!((position[1] - 46.0544).abs() < 1e-2);
        assert!((position[2] - (-333.001)).abs() < 1e-2);
    }

    #[test]
    fn reverses_z_and_scales_to_gy() {
        let grid = spec();
        // 2*3*4 = 24 voxels, summed cGy: index = (z*3+y)*2+x
        let summed: Vec<f32> = (0..24).map(|i| i as f32).collect();
        let values = to_dicom_order(&summed, &grid, 30.0).unwrap();
        assert_eq!(values.len(), 24);
        // DICOM frame 0 = z=3; (z=3,y=0,x=0) index = 18 -> 18 * 0.3
        assert!((values[0] - 18.0 * 0.3).abs() < 1e-9);
        // DICOM frame 3 = z=0; (z=0,y=0,x=0) index = 0 -> 0
        let last = 3 * 3 * 2;
        assert!((values[last] - 0.0).abs() < 1e-9);
    }
}
