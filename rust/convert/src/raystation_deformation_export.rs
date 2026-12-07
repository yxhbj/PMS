//! Neutral deformable-registration displacement-field (DVF) artifact export.
//!
//! Converts a decoded RayStation deformable registration into the versioned
//! neutral contract `gemini-deformable-registration-dvf.v1`: a JSON metadata
//! sidecar plus a content-addressed f32 little-endian displacement payload.
//!
//! RayStation stores the deformation at grid **nodes** (`(NrVoxels+1)^3`,
//! interleaved `x,y,z` `f64` in cm). The neutral contract defines one
//! displacement vector per **voxel center**, so this module resamples node
//! displacements onto voxel centers by averaging the eight surrounding nodes
//! (exact trilinear midpoint) and down-casts `f64` to `f32`.

use raystation::model::RayStationDeformationField;
use sha2::{Digest, Sha256};
use std::path::Path;

pub const NEUTRAL_DVF_SCHEMA_VERSION: &str = "gemini-deformable-registration-dvf.v1";
pub const NEUTRAL_DVF_DIRECTION: &str = "fixed-to-moving";

/// A neutral DVF artifact ready to be written to disk.
#[derive(Debug, Clone)]
pub struct NeutralDvfArtifact {
    pub registration_name: String,
    /// Voxel dimensions per axis (`node_counts - 1`).
    pub dimension: [u32; 3],
    pub spacing_cm: [f64; 3],
    pub origin_corner_cm: [f64; 3],
    /// Node counts per axis, retained for provenance/diagnostics.
    pub node_counts: [u32; 3],
    /// f32 little-endian, component-fastest: `index = component + 3 * (x + nx*(y + ny*z))`.
    pub payload_bytes: Vec<u8>,
    pub payload_sha256: String,
}

/// Resample a RayStation node displacement field onto voxel centers and build
/// the neutral artifact payload + content hash.
pub fn build_neutral_dvf_artifact(
    registration_name: &str,
    field: &RayStationDeformationField,
) -> Result<NeutralDvfArtifact, String> {
    let node_counts = field.node_counts;
    let [nx, ny, nz] = node_counts.map(|count| count as usize);
    if nx < 2 || ny < 2 || nz < 2 {
        return Err("deformation grid must have at least two nodes per axis".to_string());
    }
    let expected = nx * ny * nz * 3;
    if field.displacements_cm.len() != expected {
        return Err(format!(
            "deformation field has {} values; expected {expected} (3 per node for {nx}x{ny}x{nz} nodes)",
            field.displacements_cm.len()
        ));
    }
    let node = |x: usize, y: usize, z: usize| -> [f64; 3] {
        let index = 3 * (x + nx * (y + ny * z));
        [
            field.displacements_cm[index],
            field.displacements_cm[index + 1],
            field.displacements_cm[index + 2],
        ]
    };

    let dimension = [(nx - 1) as u32, (ny - 1) as u32, (nz - 1) as u32];
    let [vx, vy, vz] = dimension.map(|count| count as usize);
    let voxel_count = vx * vy * vz;
    let mut payload = vec![0u8; voxel_count * 3 * 4];
    for z in 0..vz {
        for y in 0..vy {
            for x in 0..vx {
                let mut sum = [0.0f64; 3];
                for dz in 0..2 {
                    for dy in 0..2 {
                        for dx in 0..2 {
                            let displacement = node(x + dx, y + dy, z + dz);
                            sum[0] += displacement[0];
                            sum[1] += displacement[1];
                            sum[2] += displacement[2];
                        }
                    }
                }
                let out_index = 3 * (x + vx * (y + vy * z));
                for component in 0..3 {
                    let value = (sum[component] / 8.0) as f32;
                    let offset = (out_index + component) * 4;
                    payload[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
                }
            }
        }
    }
    let payload_sha256 = sha256_hex(&payload);
    Ok(NeutralDvfArtifact {
        registration_name: registration_name.to_string(),
        dimension,
        spacing_cm: field.voxel_size_cm,
        origin_corner_cm: field.corner_cm,
        node_counts,
        payload_bytes: payload,
        payload_sha256,
    })
}

/// Write the neutral DVF artifact (JSON metadata + binary payload) under
/// `output_dir`. Returns the written metadata path.
pub fn write_neutral_dvf_artifact(
    artifact: &NeutralDvfArtifact,
    output_dir: &Path,
) -> Result<std::path::PathBuf, String> {
    let safe_name = sanitize_name(&artifact.registration_name);
    let metadata_path = output_dir.join(format!("DVF.{safe_name}.v1.json"));
    let payload_path = output_dir.join(format!("DVF.{safe_name}.v1.f32le.bin"));
    let metadata = serde_json::json!({
        "schema": NEUTRAL_DVF_SCHEMA_VERSION,
        "direction": NEUTRAL_DVF_DIRECTION,
        "registrationName": artifact.registration_name,
        "dataRef": { "id": artifact.payload_sha256, "format": "raw-f32-le", "units": "cm" },
        "dimension": {
            "x": artifact.dimension[0],
            "y": artifact.dimension[1],
            "z": artifact.dimension[2],
        },
        "spacingCm": {
            "x": artifact.spacing_cm[0],
            "y": artifact.spacing_cm[1],
            "z": artifact.spacing_cm[2],
        },
        "originCornerCm": {
            "x": artifact.origin_corner_cm[0],
            "y": artifact.origin_corner_cm[1],
            "z": artifact.origin_corner_cm[2],
        },
        "nodeCounts": {
            "x": artifact.node_counts[0],
            "y": artifact.node_counts[1],
            "z": artifact.node_counts[2],
        },
    });
    let metadata_text = serde_json::to_string_pretty(&metadata)
        .map_err(|error| format!("serialize DVF metadata: {error}"))?;
    std::fs::write(&metadata_path, metadata_text)
        .map_err(|error| format!("write DVF metadata {}: {error}", metadata_path.display()))?;
    std::fs::write(&payload_path, &artifact.payload_bytes)
        .map_err(|error| format!("write DVF payload {}: {error}", payload_path.display()))?;
    Ok(metadata_path)
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn sanitize_name(value: &str) -> String {
    let sanitized: String = value
        .chars()
        .map(|character| match character {
            '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            _ if character.is_whitespace() => '_',
            _ => character,
        })
        .collect();
    let trimmed = sanitized.trim_matches('_');
    if trimmed.is_empty() {
        "registration".to_string()
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity_field() -> RayStationDeformationField {
        // 2x2x2 nodes -> 1 voxel, all-zero displacement.
        RayStationDeformationField {
            node_counts: [2, 2, 2],
            voxel_size_cm: [0.25, 0.25, 0.25],
            corner_cm: [-1.0, -1.0, -1.0],
            displacements_cm: vec![0.0; 2 * 2 * 2 * 3],
            declared_byte_length: 2 * 2 * 2 * 3 * 8,
        }
    }

    #[test]
    fn identity_field_yields_zero_displacement_and_single_voxel() {
        let artifact = build_neutral_dvf_artifact("reg", &identity_field()).unwrap();
        assert_eq!(artifact.dimension, [1, 1, 1]);
        assert_eq!(artifact.spacing_cm, [0.25, 0.25, 0.25]);
        assert_eq!(artifact.origin_corner_cm, [-1.0, -1.0, -1.0]);
        assert_eq!(artifact.payload_bytes.len(), 12);
        assert!(artifact.payload_bytes.iter().all(|byte| *byte == 0));
    }

    #[test]
    fn uniform_shift_is_preserved_on_voxel_centers() {
        // 3x2x2 nodes -> 2x1x1 voxels; every node displaced +1.0 cm in x.
        let field = RayStationDeformationField {
            node_counts: [3, 2, 2],
            voxel_size_cm: [0.25, 0.25, 0.25],
            corner_cm: [0.0, 0.0, 0.0],
            displacements_cm: (0..3 * 2 * 2).flat_map(|_| [1.0f64, 0.0, 0.0]).collect(),
            declared_byte_length: 3 * 2 * 2 * 3 * 8,
        };
        let artifact = build_neutral_dvf_artifact("reg", &field).unwrap();
        assert_eq!(artifact.dimension, [2, 1, 1]);
        let values: Vec<f32> = artifact
            .payload_bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|chunk| f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
            .collect();
        assert_eq!(values, vec![1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
    }
}
