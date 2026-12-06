//! Read-only Monaco treatment-unit (machine) archive parsing.
//!
//! Monaco stores commissioned machine models under `tele/<machine>/` in an
//! installation root: `XVMC/linac.bdt`, `MlcGeometry.xml`, `spectrum`,
//! `meas/pr*`, `meas/ocrr.*`/`ocdr.*`, `op`, and `MonPB/linac.RPB`. This module
//! decodes those members into the `gemini-monaco-machine-archive-inventory.v1`
//! evidence contract so the conversion pipeline can inspect commissioned
//! geometry and measurements without re-deriving them.
//!
//! The parser is intentionally conservative: every member is bound by SHA-256,
//! native units are never relabelled, and the output is declared
//! `diagnosticOnly`/`clinicalDose=false`. It is evidence, not an executable
//! source model.
//!
//! The implementation mirrors the Gemini `monaco_machine` module so both
//! projects emit the same contract for the same archive.

macro_rules! ensure {
    ($condition:expr, $($argument:tt)*) => {
        if !$condition {
            return Err(format!($($argument)*));
        }
    };
}

macro_rules! bail {
    ($($argument:tt)*) => {
        return Err(format!($($argument)*))
    };
}

use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path};

use serde::Serialize;
use sha2::{Digest, Sha256};

mod archive;
mod common;
mod measurements;
mod rpb;
mod source_model;
#[cfg(test)]
mod tests;

use archive::{load_directory, load_zip, sha256_file};
use measurements::{parse_all_depth_dose, parse_all_profiles, parse_output_factors};
use rpb::parse_pencil_beam_reference;
use source_model::{parse_mlc_geometry, parse_spectrum, parse_xvmc_source_prior};

pub const MONACO_MACHINE_ARCHIVE_SCHEMA_VERSION: &str =
    "gemini-monaco-machine-archive-inventory.v1";
const INVENTORY_MODEL: &str = "read-only-monaco-machine-archive-evidence.v1";
const DEPTH_DOSE_FORMAT: &str = "00031020";
const PROFILE_FORMAT: &str = "00021005";
const OUTPUT_FACTOR_FORMAT: &str = "0002100d";
const XVMC_FORMAT: &str = "000010bd";
const RPB_FORMAT: &str = "000010bc";
const SPECTRUM_FORMAT: &str = "00001051";
const MAX_MEMBER_BYTES: u64 = 128 * 1024 * 1024;
const MAX_ARCHIVE_UNCOMPRESSED_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonacoMachineArchiveInventory {
    pub schema_version: String,
    pub model: String,
    pub source: MonacoMachineArchiveSource,
    pub members: Vec<MonacoMachineArchiveMember>,
    pub machine: MonacoMachineIdentity,
    pub measurements: MonacoMeasurementInventory,
    pub output_factors: MonacoOutputFactorTable,
    pub xvmc_source_prior: MonacoXvmcSourcePrior,
    pub mlc_geometry: MonacoMlcGeometry,
    pub monaco_pencil_beam_reference: MonacoPencilBeamReference,
    pub spectrum: Option<MonacoSpectrum>,
    pub limitations: Vec<String>,
    pub independent_validation_required: bool,
    pub diagnostic_only: bool,
    pub clinical_dose: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonacoMachineArchiveSource {
    pub label: String,
    pub input_kind: String,
    pub content_sha256: String,
    pub byte_length: u64,
    pub root_directory: String,
    pub archive_member_count: usize,
    pub file_member_count: usize,
    pub read_only: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonacoMachineArchiveMember {
    pub path: String,
    pub directory: bool,
    pub byte_length: u64,
    pub compressed_byte_length: u64,
    pub crc32: u32,
    pub content_sha256: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonacoMachineIdentity {
    pub identity_status: String,
    pub particle_type: String,
    pub nominal_energy_native: f64,
    pub mlc_type: String,
    pub archive_root_directory: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonacoMeasurementInventory {
    pub coordinate_unit_status: String,
    pub dose_value_unit_status: String,
    pub filename_parameter_model: String,
    pub depth_dose_curves: Vec<MonacoDepthDoseCurve>,
    pub profiles: Vec<MonacoProfileSet>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonacoDepthDoseCurve {
    pub member_path: String,
    pub format_marker: String,
    pub ssd_native: f64,
    pub field_x_native: f64,
    pub field_y_native: f64,
    pub axis_native: Vec<f64>,
    pub dose_native: Vec<f64>,
    pub trailer_native: f64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonacoProfileSet {
    pub member_path: String,
    pub format_marker: String,
    pub profile_geometry: String,
    pub ssd_native: f64,
    pub orientation_code_native: f64,
    pub field_x_native: f64,
    pub field_y_native: f64,
    pub curves: Vec<MonacoProfileCurve>,
    pub trailer_native: f64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonacoProfileCurve {
    pub depth_native: f64,
    pub axis_native: Vec<f64>,
    pub dose_native: Vec<f64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonacoOutputFactorTable {
    pub member_path: String,
    pub format_marker: String,
    pub coordinate_unit_status: String,
    pub coordinates_native: Vec<f64>,
    pub relative_output_factors: Vec<f64>,
    pub trailer_native: Vec<f64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonacoXvmcSourcePrior {
    pub member_path: String,
    pub format_marker: String,
    pub base_data_file_version: String,
    pub particle_type: String,
    pub nominal_energy_native: f64,
    pub beam_model_id: u32,
    pub parameters: BTreeMap<String, Vec<f64>>,
    pub parameter_unit_status: String,
    pub classification: String,
    pub executable_gemini_source: bool,
    pub particle_phase_space: bool,
    pub missing_execution_requirements: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonacoMlcGeometry {
    pub member_path: String,
    pub format_version: u32,
    pub mlc_type: String,
    pub native_parameters: BTreeMap<String, String>,
    pub parameter_unit_status: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonacoPencilBeamReference {
    pub member_path: String,
    pub format_marker: String,
    pub metadata_native: BTreeMap<String, Vec<f64>>,
    pub table_length: usize,
    pub sections: Vec<MonacoPencilBeamSection>,
    pub role: String,
    pub monte_carlo_source_input: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonacoPencilBeamSection {
    pub field_size_native: f64,
    pub offset_tables: Vec<MonacoPencilBeamOffsetTable>,
    pub named_tables: Vec<MonacoPencilBeamNamedTable>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonacoPencilBeamOffsetTable {
    pub offset_native: f64,
    pub values_native: Vec<f64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonacoPencilBeamNamedTable {
    pub name: String,
    pub values_native: Vec<f64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonacoSpectrum {
    pub member_path: String,
    pub format_marker: String,
    pub component_count: u32,
    pub native_parameter_line: String,
    pub energy_bins_native: Vec<f64>,
    pub components_native: Vec<Vec<f64>>,
    pub unit_status: String,
}

pub(crate) struct LoadedMonacoMachineArchive {
    pub root_directory: String,
    pub members: Vec<MonacoMachineArchiveMember>,
    pub files: BTreeMap<String, Vec<u8>>,
}

/// Parses one Monaco machine archive given as a ZIP of a single machine folder.
pub fn export_monaco_machine_archive(
    archive_path: &Path,
    source_label: &str,
) -> Result<MonacoMachineArchiveInventory, String> {
    let metadata = fs::metadata(archive_path)
        .map_err(|error| format!("open Monaco machine archive: {error}"))?;
    ensure!(
        metadata.is_file(),
        "Monaco machine archive is not a file: {}",
        archive_path.display()
    );
    let content_sha256 = sha256_file(archive_path)?;
    let loaded = load_zip(archive_path)?;
    build_inventory(
        loaded,
        source_label,
        content_sha256,
        metadata.len(),
        "zip-archive",
    )
}

/// Parses one Monaco machine directory (`tele/<machine>/`) from an installation
/// root or a restored machine backup.
pub fn export_monaco_machine_directory(
    directory: &Path,
    source_label: &str,
) -> Result<MonacoMachineArchiveInventory, String> {
    let metadata = fs::metadata(directory)
        .map_err(|error| format!("open Monaco machine directory: {error}"))?;
    ensure!(
        metadata.is_dir(),
        "Monaco machine input is not a directory: {}",
        directory.display()
    );
    let loaded = load_directory(directory)?;
    let content_sha256 = members_sha256(&loaded.members);
    let byte_length = members_byte_length(&loaded.members);
    build_inventory(
        loaded,
        source_label,
        content_sha256,
        byte_length,
        "directory",
    )
}

/// Parses a Monaco machine input, accepting either a ZIP or a directory.
pub fn export_monaco_machine(
    input_path: &Path,
    source_label: &str,
) -> Result<MonacoMachineArchiveInventory, String> {
    let metadata =
        fs::metadata(input_path).map_err(|error| format!("open Monaco machine input: {error}"))?;
    if metadata.is_dir() {
        export_monaco_machine_directory(input_path, source_label)
    } else {
        export_monaco_machine_archive(input_path, source_label)
    }
}

/// Jaw/MLC evidence for one machine directory.
///
/// The Monaco DICOM RTPLAN export defines the X direction with its MLC and omits
/// `ASYMX`, while the commissioned machine model still carries P (X) jaws. This
/// probe records that machine-side evidence so a conversion summary can state the
/// difference without changing what is written.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonacoMachineEvidence {
    pub root_directory: String,
    pub member_paths: Vec<String>,
    pub mlc_geometry: Option<MonacoMlcGeometry>,
    pub particle_type: Option<String>,
    pub nominal_energy_native: Option<f64>,
    pub p_jaw_plane_position_native: Option<f64>,
    pub t_jaw_plane_position_native: Option<f64>,
    pub p_jaw_transmission_native: Option<f64>,
    pub t_jaw_transmission_native: Option<f64>,
    pub x_jaw_evidence: String,
    pub x_jaw_evidence_basis: String,
}

/// Reads the machine evidence available in one `tele/<machine>/` directory.
///
/// Only `MlcGeometry.xml` and `XVMC/linac.bdt` are consulted, so a directory that
/// lacks the measured data set is still usable as evidence.
pub fn probe_monaco_machine_evidence(directory: &Path) -> Result<MonacoMachineEvidence, String> {
    let loaded = archive::load_directory(directory)?;
    let mut evidence = MonacoMachineEvidence {
        root_directory: loaded.root_directory.clone(),
        member_paths: loaded.members.iter().map(|m| m.path.clone()).collect(),
        mlc_geometry: None,
        particle_type: None,
        nominal_energy_native: None,
        p_jaw_plane_position_native: None,
        t_jaw_plane_position_native: None,
        p_jaw_transmission_native: None,
        t_jaw_transmission_native: None,
        x_jaw_evidence: "unknown".to_string(),
        x_jaw_evidence_basis: "MlcGeometry.xml is not available".to_string(),
    };

    if let Some((path, bytes)) = loaded
        .files
        .iter()
        .find(|(path, _)| path.ends_with("/MlcGeometry.xml"))
    {
        let text = common::decode_text(path, bytes)?;
        let mlc = source_model::parse_mlc_geometry_text(path, text)?;
        let number = |key: &str| {
            mlc.native_parameters
                .get(key)
                .and_then(|value| value.parse::<f64>().ok())
        };
        evidence.p_jaw_plane_position_native = number("PJawPlanePosition");
        evidence.t_jaw_plane_position_native = number("TJawPlanePosition");
        evidence.p_jaw_transmission_native = number("PJawTransmission");
        evidence.t_jaw_transmission_native = number("TJawTransmission");
        evidence.x_jaw_evidence = match evidence.p_jaw_plane_position_native {
            Some(value) if value > 0.0 => "present".to_string(),
            Some(_) => "unknown".to_string(),
            None => "unknown".to_string(),
        };
        evidence.x_jaw_evidence_basis = match evidence.p_jaw_plane_position_native {
            Some(value) => format!("{path}: PJawPlanePosition={value}"),
            None => format!("{path}: PJawPlanePosition is absent"),
        };
        evidence.mlc_geometry = Some(mlc);
    }

    if let Ok(intent) = source_model::parse_xvmc_source_prior(&loaded) {
        evidence.particle_type = Some(intent.particle_type);
        evidence.nominal_energy_native = Some(intent.nominal_energy_native);
    }

    Ok(evidence)
}

fn build_inventory(
    loaded: LoadedMonacoMachineArchive,
    source_label: &str,
    content_sha256: String,
    byte_length: u64,
    input_kind: &str,
) -> Result<MonacoMachineArchiveInventory, String> {
    ensure!(
        !source_label.trim().is_empty(),
        "Monaco archive source label must not be empty"
    );
    let depth_dose_curves = parse_all_depth_dose(&loaded)?;
    let profiles = parse_all_profiles(&loaded)?;
    ensure!(
        !depth_dose_curves.is_empty() && !profiles.is_empty(),
        "Monaco archive requires raw measured depth-dose and profile files"
    );
    let output_factors = parse_output_factors(&loaded)?;
    let xvmc_source_prior = parse_xvmc_source_prior(&loaded)?;
    let mlc_geometry = parse_mlc_geometry(&loaded)?;
    let monaco_pencil_beam_reference = parse_pencil_beam_reference(&loaded)?;
    let spectrum = parse_spectrum(&loaded)?;
    let file_member_count = loaded.files.len();
    let machine = MonacoMachineIdentity {
        identity_status: "archive-and-model-fields-only-not-serial-number-bound".to_string(),
        particle_type: xvmc_source_prior.particle_type.clone(),
        nominal_energy_native: xvmc_source_prior.nominal_energy_native,
        mlc_type: mlc_geometry.mlc_type.clone(),
        archive_root_directory: loaded.root_directory.clone(),
    };

    Ok(MonacoMachineArchiveInventory {
        schema_version: MONACO_MACHINE_ARCHIVE_SCHEMA_VERSION.to_string(),
        model: INVENTORY_MODEL.to_string(),
        source: MonacoMachineArchiveSource {
            label: source_label.to_string(),
            input_kind: input_kind.to_string(),
            content_sha256,
            byte_length,
            root_directory: loaded.root_directory,
            archive_member_count: loaded.members.len(),
            file_member_count,
            read_only: true,
        },
        members: loaded.members,
        machine,
        measurements: MonacoMeasurementInventory {
            coordinate_unit_status:
                "monaco-native-values-preserved-unit-not-declared-in-archive".to_string(),
            dose_value_unit_status:
                "monaco-native-relative-or-commissioning-value-not-relabelled".to_string(),
            filename_parameter_model:
                "pr-ssd-field-x-field-y-and-ocr-ssd-orientation-field-x-field-y.v1".to_string(),
            depth_dose_curves,
            profiles,
        },
        output_factors,
        xvmc_source_prior,
        mlc_geometry,
        monaco_pencil_beam_reference,
        spectrum,
        limitations: vec![
            "The Monaco archive supplies commissioned measurements and model parameters, not independent holdout evidence.".to_string(),
            "XVMC linac.bdt is preserved as a commissioned virtual-source prior; the archive does not document a lossless particle-sampling formula or contain particle phase-space records.".to_string(),
            "Native Monaco parameter units are not inferred when the archive does not declare them.".to_string(),
            "The MonPB reference tables are not Monte Carlo source inputs.".to_string(),
            "Machine serial number, head revision, and clinical approval require separate authoritative evidence.".to_string(),
        ],
        independent_validation_required: true,
        diagnostic_only: true,
        clinical_dose: false,
    })
}

/// Stable digest of a whole member set, used when the input has no single file
/// to hash (directory input).
fn members_sha256(members: &[MonacoMachineArchiveMember]) -> String {
    let mut hasher = Sha256::new();
    for member in members {
        hasher.update(member.path.as_bytes());
        hasher.update([0_u8]);
        hasher.update(member.content_sha256.as_bytes());
        hasher.update([0_u8]);
    }
    to_hex(&hasher.finalize())
}

fn members_byte_length(members: &[MonacoMachineArchiveMember]) -> u64 {
    members
        .iter()
        .filter(|member| !member.directory)
        .map(|member| member.byte_length)
        .sum()
}

pub(crate) fn to_hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        text.push(DIGITS[(byte >> 4) as usize] as char);
        text.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    text
}

fn sha256_bytes(bytes: &[u8]) -> String {
    to_hex(&Sha256::digest(bytes))
}

/// Rejects member paths that could escape the machine root.
pub(crate) fn portable_relative_path(path: &Path) -> Result<String, String> {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(value) => {
                let text = value
                    .to_str()
                    .ok_or_else(|| "Monaco member name is not valid UTF-8".to_string())?;
                parts.push(text.to_string());
            }
            _ => return Err("Monaco member path contains a nonportable component".to_string()),
        }
    }
    if parts.is_empty() {
        return Err("Monaco member path is empty".to_string());
    }
    Ok(parts.join("/"))
}
