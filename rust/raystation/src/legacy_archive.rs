//! Legacy RayStation 2.x native archive parsing.
//!
//! RayStation 2.x exports a patient or a machine as a ZIP containing
//! `FileHeader.xml` (a `PatientArchiveInformationHeader` or a
//! `MachineArchiveInformationHeader`), `MainFile.xml` (the serialized domain
//! model), and UUID-named binary payloads. This module detects that layout,
//! parses the XML, decodes the binary payloads, and maps the patient result
//! onto the shared [`RayStationCaseMetadata`] model so the normal conversion
//! pipeline can emit CT, RTSTRUCT, RTPLAN, and RTDOSE. Machine archives are
//! mapped onto a [`LegacyMachine`] projection (machine name, beam energies,
//! SAD, MLC geometry, and jaw limits).
//!
//! Scope: patient/examination/geometry metadata, CT image payloads, inline
//! `Point[X=.. Y=.. Z=..]` contours, static RTPLAN/RTDOSE, `BinaryRoi` mask
//! contours, and machine header/physics summaries. Multi-isocenter, Arc,
//! DMLC, and proton delivery remain fail-closed for this legacy format.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use archive::ZipArchive;
use dicom_core::{DataElement, PrimitiveValue, VR};
use dicom_dictionary_std::{tags, uids};
use dicom_object::{FileMetaTableBuilder, InMemDicomObject};
use flate2::read::GzDecoder;
use roxmltree::{Document, Node};
use zip::result::ZipError;

use crate::archive::{
    RayStationArchiveSummary, RayStationMachineHeader, RayStationPatientHeader,
    RayStationPayloadRef, RayStationPlanHeader,
};
use crate::model::{
    DicomDatasetShape, RayStationBeam, RayStationCaseMetadata, RayStationContourDecodeMode,
    RayStationControlPoint, RayStationDoseDistribution, RayStationDoseGrid, RayStationDoseValues,
    RayStationExamination, RayStationImageStack, RayStationMlcGeometry, RayStationPrescription,
    RayStationRoi, RayStationRoiContour, RayStationSqlitePatient, RayStationTreatmentPlan,
    ResolvedRayStationImagePayload,
};
use crate::sqlite_load::{
    parse_binaryformatter_header, primitive_type_size_bytes, read_le_i32,
    read_length_prefixed_string, read_u8,
};

const CT_SOP_CLASS_UID: &str = "1.2.840.10008.5.1.4.1.1.2";
const LEGACY_IMPLEMENTATION_CLASS_UID: &str =
    "1.2.826.0.1.3680043.8.498.75006884747854523615841001";
const LEGACY_DIALECT: &str = "LegacyXml";
const FILE_HEADER_ENTRY: &str = "FileHeader.xml";
const MAIN_FILE_ENTRY: &str = "MainFile.xml";

// ---------------------------------------------------------------------------
// Archive layout detection
// ---------------------------------------------------------------------------

fn open_zip(archive_path: &Path) -> Result<ZipArchive<File>, String> {
    let file = File::open(archive_path).map_err(|error| {
        format!(
            "Failed to open RayStation archive {}: {}",
            archive_path.display(),
            error
        )
    })?;
    ZipArchive::new(file).map_err(|error| {
        format!(
            "Failed to read ZIP container {}: {}",
            archive_path.display(),
            error
        )
    })
}

pub fn has_legacy_layout(archive_path: &Path) -> Result<bool, String> {
    let file = match File::open(archive_path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => {
            return Err(format!(
                "Failed to open RayStation archive {}: {}",
                archive_path.display(),
                error
            ))
        }
    };
    let zip = match ZipArchive::new(file) {
        Ok(zip) => zip,
        Err(ZipError::InvalidArchive(_)) | Err(ZipError::UnsupportedArchive(_)) => {
            return Ok(false)
        }
        Err(error) => {
            return Err(format!(
                "Failed to read ZIP container {}: {}",
                archive_path.display(),
                error
            ))
        }
    };
    Ok(zip.index_for_name(FILE_HEADER_ENTRY).is_some()
        && zip.index_for_name(MAIN_FILE_ENTRY).is_some())
}

fn read_zip_entry_text(zip: &mut ZipArchive<File>, name: &str) -> Result<String, String> {
    let mut entry = zip
        .by_name(name)
        .map_err(|error| format!("Failed to read {} from archive: {}", name, error))?;
    let mut text = String::new();
    entry
        .read_to_string(&mut text)
        .map_err(|error| format!("Failed to decode {} from archive: {}", name, error))?;
    Ok(text)
}

fn read_zip_entry_bytes(zip: &mut ZipArchive<File>, name: &str) -> Result<Vec<u8>, String> {
    let mut entry = zip
        .by_name(name)
        .map_err(|error| format!("Failed to read {} from archive: {}", name, error))?;
    let mut bytes = Vec::new();
    entry
        .read_to_end(&mut bytes)
        .map_err(|error| format!("Failed to decode {} from archive: {}", name, error))?;
    Ok(bytes)
}

// ---------------------------------------------------------------------------
// Binary payload decoding (RaySearch BinaryFormatter-style stream)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub enum LegacyPayloadValue {
    DoubleArray(Vec<f64>),
    FloatArray(Vec<f32>),
    Int32Array(Vec<i32>),
    ByteArray(Vec<u8>),
    StringArray(Vec<String>),
}

pub fn decode_legacy_payload(bytes: &[u8]) -> Result<Vec<LegacyPayloadValue>, String> {
    parse_binaryformatter_header(bytes).ok_or_else(|| {
        "legacy RaySearch payload has no BinaryFormatter stream header".to_string()
    })?;

    let mut offset = 17usize;
    let mut values = Vec::new();

    while offset < bytes.len() {
        let record_type = read_u8(bytes, &mut offset)
            .ok_or_else(|| "legacy RaySearch payload ended inside a record marker".to_string())?;
        match record_type {
            11 => break, // MessageEnd
            15 => {
                // ArraySinglePrimitive: object_id, length, primitive_type, values.
                let _object_id = read_le_i32(bytes, &mut offset)
                    .ok_or_else(|| "legacy RaySearch array missing object id".to_string())?;
                let length = read_le_i32(bytes, &mut offset)
                    .ok_or_else(|| "legacy RaySearch array missing length".to_string())?;
                let primitive_type = read_u8(bytes, &mut offset)
                    .ok_or_else(|| "legacy RaySearch array missing primitive type".to_string())?;
                let item_size = primitive_type_size_bytes(primitive_type).ok_or_else(|| {
                    format!(
                        "legacy RaySearch array has unsupported primitive type {}",
                        primitive_type
                    )
                })?;
                let count = usize::try_from(length)
                    .map_err(|_| "legacy RaySearch array length is negative".to_string())?;
                let total = count
                    .checked_mul(item_size)
                    .ok_or_else(|| "legacy RaySearch array byte size overflow".to_string())?;
                let payload = bytes
                    .get(offset..offset + total)
                    .ok_or_else(|| "legacy RaySearch array payload is truncated".to_string())?;
                offset += total;

                match primitive_type {
                    2 => values.push(LegacyPayloadValue::ByteArray(payload.to_vec())),
                    6 => values.push(LegacyPayloadValue::DoubleArray(chunk_le_f64(
                        payload, item_size, count,
                    ))),
                    8 => values.push(LegacyPayloadValue::Int32Array(chunk_le_i32(
                        payload, item_size, count,
                    ))),
                    11 => values.push(LegacyPayloadValue::FloatArray(chunk_le_f32(
                        payload, item_size, count,
                    ))),
                    _ => {}
                }
            }
            17 => {
                // ArraySingleString: object_id, length, then length BinaryObjectString records.
                let _object_id = read_le_i32(bytes, &mut offset)
                    .ok_or_else(|| "legacy RaySearch string array missing object id".to_string())?;
                let length = read_le_i32(bytes, &mut offset)
                    .ok_or_else(|| "legacy RaySearch string array missing length".to_string())?;
                let count = usize::try_from(length)
                    .map_err(|_| "legacy RaySearch string array length is negative".to_string())?;
                let mut strings = Vec::with_capacity(count);
                for _ in 0..count {
                    let string_record = read_u8(bytes, &mut offset).ok_or_else(|| {
                        "legacy RaySearch string array ended inside an item".to_string()
                    })?;
                    if string_record != 6 {
                        return Err(format!(
                            "legacy RaySearch string array item has unexpected record type {}",
                            string_record
                        ));
                    }
                    let _item_id = read_le_i32(bytes, &mut offset).ok_or_else(|| {
                        "legacy RaySearch string array item missing object id".to_string()
                    })?;
                    let value =
                        read_length_prefixed_string(bytes, &mut offset).ok_or_else(|| {
                            "legacy RaySearch string array item has invalid string".to_string()
                        })?;
                    strings.push(value);
                }
                values.push(LegacyPayloadValue::StringArray(strings));
            }
            other => {
                return Err(format!(
                    "unsupported legacy RaySearch payload record type {}",
                    other
                ))
            }
        }
    }

    Ok(values)
}

fn chunk_le_f64(bytes: &[u8], _size: usize, count: usize) -> Vec<f64> {
    let mut values = Vec::with_capacity(count);
    for chunk in bytes.as_chunks::<8>().0.iter().take(count) {
        values.push(f64::from_le_bytes([
            chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
        ]));
    }
    values
}

fn chunk_le_f32(bytes: &[u8], _size: usize, count: usize) -> Vec<f32> {
    let mut values = Vec::with_capacity(count);
    for chunk in bytes.as_chunks::<4>().0.iter().take(count) {
        values.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
    }
    values
}

fn chunk_le_i32(bytes: &[u8], _size: usize, count: usize) -> Vec<i32> {
    let mut values = Vec::with_capacity(count);
    for chunk in bytes.as_chunks::<4>().0.iter().take(count) {
        values.push(i32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
    }
    values
}

pub fn first_double_array(values: &[LegacyPayloadValue]) -> Option<&[f64]> {
    values.iter().find_map(|value| match value {
        LegacyPayloadValue::DoubleArray(items) => Some(items.as_slice()),
        _ => None,
    })
}

pub fn first_string_array(values: &[LegacyPayloadValue]) -> Option<&[String]> {
    values.iter().find_map(|value| match value {
        LegacyPayloadValue::StringArray(items) => Some(items.as_slice()),
        _ => None,
    })
}

pub fn first_byte_array(values: &[LegacyPayloadValue]) -> Option<&[u8]> {
    values.iter().find_map(|value| match value {
        LegacyPayloadValue::ByteArray(items) => Some(items.as_slice()),
        _ => None,
    })
}

pub fn try_gzip_decompress(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut decoder = GzDecoder::new(bytes);
    let mut output = Vec::new();
    decoder.read_to_end(&mut output).ok()?;
    Some(output)
}

// ---------------------------------------------------------------------------
// FileHeader.xml + MainFile.xml parsing
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LegacyArchiveKind {
    Patient,
    Machine,
}

struct LegacyFileHeader {
    kind: LegacyArchiveKind,
    patient_id: String,
    patient_name: String,
    birth_date: String,
    plans: Vec<String>,
    machine_name: String,
    machine_version: String,
    commission_time: String,
}

impl LegacyFileHeader {
    fn empty(kind: LegacyArchiveKind) -> Self {
        LegacyFileHeader {
            kind,
            patient_id: String::new(),
            patient_name: String::new(),
            birth_date: String::new(),
            plans: Vec::new(),
            machine_name: String::new(),
            machine_version: String::new(),
            commission_time: String::new(),
        }
    }
}

fn parse_legacy_file_header(text: &str) -> Result<LegacyFileHeader, String> {
    let document = Document::parse(text)
        .map_err(|error| format!("Failed to parse RayStation FileHeader XML: {}", error))?;

    if let Some(root) = document
        .descendants()
        .find(|node| node.is_element() && node.has_tag_name("MachineArchiveInformationHeader"))
    {
        let mut header = LegacyFileHeader::empty(LegacyArchiveKind::Machine);
        for child in root.children().filter(|node| node.is_element()) {
            match child.tag_name().name() {
                "Name" => header.machine_name = child_text(child),
                "Version" => header.machine_version = child_text(child),
                "CommissionTime" => header.commission_time = child_text(child),
                _ => {}
            }
        }
        return Ok(header);
    }

    let root = document
        .descendants()
        .find(|node| node.is_element() && node.has_tag_name("PatientArchiveInformationHeader"))
        .ok_or_else(|| {
            "RayStation FileHeader has no PatientArchiveInformationHeader node".to_string()
        })?;

    let mut header = LegacyFileHeader::empty(LegacyArchiveKind::Patient);

    for child in root.children().filter(|node| node.is_element()) {
        match child.tag_name().name() {
            "PatientID" => header.patient_id = child_text(child),
            "PatientName" => header.patient_name = child_text(child),
            "PatientBirthDate" => header.birth_date = normalize_legacy_date(&child_text(child)),
            "Plans" => {
                header.plans = child
                    .children()
                    .filter(|node| node.is_element() && node.has_tag_name("string"))
                    .map(child_text)
                    .filter(|value| !value.trim().is_empty())
                    .collect();
            }
            _ => {}
        }
    }

    Ok(header)
}

fn child_text(node: Node<'_, '_>) -> String {
    node.text().unwrap_or_default().trim().to_string()
}

fn normalize_legacy_date(value: &str) -> String {
    let trimmed = value.trim();
    // "01/01/2012 00:00:00" -> "2012-01-01"
    let date_part = trimmed.split_whitespace().next().unwrap_or(trimmed);
    let parts = date_part
        .split('/')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>();
    if parts.len() == 3 {
        if let (Ok(month), Ok(day), Ok(year)) = (
            parts[0].parse::<u32>(),
            parts[1].parse::<u32>(),
            parts[2].parse::<u32>(),
        ) {
            return format!("{:04}-{:02}-{:02}", year, month, day);
        }
    }
    date_part.to_string()
}

/// A legacy RayStation 2.x machine-archive projection: the `Linac` header plus
/// its beam energies, SAD, MLC geometry, and jaw limits.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LegacyMachine {
    pub application_version: String,
    pub machine: RayStationMachineHeader,
    pub source_axis_distance_cm: f64,
    pub max_dose_rate: f64,
    pub reference_field_size_cm: [f64; 2],
    pub is_commissioned: bool,
    pub mlc: Option<RayStationMlcGeometry>,
    pub jaws: LegacyJaws,
    pub dose_curve_count: usize,
    pub output_factor_count: usize,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LegacyJaws {
    pub left_right_jaw_type: String,
    pub top_bottom_jaw_type: String,
    pub max_right_jaw_pos_cm: f64,
    pub min_right_jaw_pos_cm: f64,
    pub max_bottom_jaw_pos_cm: f64,
    pub min_bottom_jaw_pos_cm: f64,
    pub mlc_replaces_jaw: bool,
}

fn software_version(root: Node<'_, '_>) -> String {
    root.descendants()
        .filter(|node| {
            node.is_element()
                && node.has_tag_name("Property")
                && node.attribute("Name") == Some("SoftwareVersion")
        })
        .filter_map(|node| {
            let value = node.text().unwrap_or_default().trim().to_string();
            let value = value.trim_matches('\'').to_string();
            (!value.is_empty()).then_some(value)
        })
        .next()
        .unwrap_or_default()
}

fn parse_legacy_machine_mainfile(text: &str) -> Result<LegacyMachine, String> {
    let document = Document::parse(text)
        .map_err(|error| format!("Failed to parse RayStation machine MainFile XML: {}", error))?;
    let root = document.root_element();

    let application_version = software_version(root);

    let linac_data = composite_by_type(root, "Linac")
        .next()
        .and_then(data_object);
    let machine_name = linac_data
        .and_then(|data| property_text(data, "Name"))
        .unwrap_or_default();
    let source_axis_distance_cm = linac_data
        .and_then(|data| property_text(data, "SourceAxisDistance"))
        .and_then(|value| value.parse::<f64>().ok())
        .unwrap_or_default();
    let max_dose_rate = linac_data
        .and_then(|data| property_text(data, "MaxDoseRate"))
        .and_then(|value| value.parse::<f64>().ok())
        .unwrap_or_default();
    let reference_field_size_cm = linac_data
        .and_then(|data| property_text(data, "ReferenceFieldSize"))
        .and_then(|value| parse_point2_text(&value))
        .map(|(x, y)| [x, y])
        .unwrap_or_default();
    let is_commissioned = linac_data
        .and_then(|data| property_text(data, "IsCommissioned"))
        .is_some_and(|value| value.eq_ignore_ascii_case("True"));

    let mut beam_qualities = composite_by_type(root, "PhotonBeamQuality")
        .filter_map(|quality| data_object(quality))
        .filter_map(|data| property_text(data, "NominalEnergy"))
        .filter(|energy| !energy.is_empty())
        .collect::<Vec<_>>();
    beam_qualities.sort_by(|left, right| {
        left.parse::<f64>()
            .unwrap_or(f64::INFINITY)
            .total_cmp(&right.parse::<f64>().unwrap_or(f64::INFINITY))
    });
    beam_qualities.dedup();

    let mlc = composite_by_type(root, "Mlc").next().and_then(|object| {
        let centers = property_array_values(object, "LeafYCenterPositions");
        let widths = property_array_values(object, "LeafWidths");
        if centers.is_empty() || centers.len() != widths.len() {
            return None;
        }
        Some(RayStationMlcGeometry {
            machine_name: machine_name.clone(),
            machine_commissioning_time: String::new(),
            machine_owner_declared: true,
            number_of_leaf_pairs: centers.len(),
            leaf_center_positions_cm: centers,
            leaf_widths_cm: widths,
        })
    });

    let jaws = composite_by_type(root, "Jaws")
        .next()
        .and_then(data_object)
        .map(|data| LegacyJaws {
            left_right_jaw_type: property_text(data, "LeftRightJawType").unwrap_or_default(),
            top_bottom_jaw_type: property_text(data, "TopBottomJawType").unwrap_or_default(),
            max_right_jaw_pos_cm: property_text(data, "MaxRightJawPos")
                .and_then(|value| value.parse::<f64>().ok())
                .unwrap_or_default(),
            min_right_jaw_pos_cm: property_text(data, "MinRightJawPos")
                .and_then(|value| value.parse::<f64>().ok())
                .unwrap_or_default(),
            max_bottom_jaw_pos_cm: property_text(data, "MaxBottomJawPos")
                .and_then(|value| value.parse::<f64>().ok())
                .unwrap_or_default(),
            min_bottom_jaw_pos_cm: property_text(data, "MinBottomJawPos")
                .and_then(|value| value.parse::<f64>().ok())
                .unwrap_or_default(),
            mlc_replaces_jaw: property_text(data, "MlcReplacesJaw")
                .is_some_and(|value| value.eq_ignore_ascii_case("True")),
        })
        .unwrap_or_default();

    let dose_curve_count = composite_by_type(root, "DoseCurve").count();
    let output_factor_count = composite_by_type(root, "OutputFactor").count();

    let machine = RayStationMachineHeader {
        display_name: machine_name.clone(),
        machine_name: machine_name.clone(),
        machine_type: "LINAC".to_string(),
        version_timestamp: String::new(),
        beam_qualities,
    };

    Ok(LegacyMachine {
        application_version,
        machine,
        source_axis_distance_cm,
        max_dose_rate,
        reference_field_size_cm,
        is_commissioned,
        mlc,
        jaws,
        dose_curve_count,
        output_factor_count,
    })
}

/// Reads a legacy RayStation 2.x machine archive into a [`LegacyMachine`]
/// projection. Returns `None` for non-legacy or patient archives.
pub fn read_legacy_machine(archive_path: &Path) -> Result<Option<LegacyMachine>, String> {
    if !has_legacy_layout(archive_path)? {
        return Ok(None);
    }
    let mut zip = open_zip(archive_path)?;
    let header_text = read_zip_entry_text(&mut zip, FILE_HEADER_ENTRY)?;
    let header = parse_legacy_file_header(&header_text)?;
    if header.kind != LegacyArchiveKind::Machine {
        return Ok(None);
    }
    let mainfile_text = read_zip_entry_text(&mut zip, MAIN_FILE_ENTRY)?;
    parse_legacy_machine_mainfile(&mainfile_text).map(Some)
}

/// One legacy machine measured dose curve (PDD, in-plane X, or cross-plane Y).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LegacyDoseCurve {
    pub energy_mv: f64,
    pub field_size_cm: [f64; 2],
    pub field_corner_cm: [f64; 2],
    pub profile_depth_cm: f64,
    /// `"X"` (in-plane), `"Y"` (cross-plane), or `"Depth"` (PDD).
    pub curve_type: String,
    pub depth_offset_cm: f64,
    pub detector_width_cm: f64,
    pub detector_height_cm: f64,
    pub mlc_retracted: bool,
    pub positions_cm: Vec<f64>,
    pub dose_values: Vec<f64>,
}

/// One legacy machine output factor (field size -> factor).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LegacyOutputFactor {
    pub energy_mv: f64,
    pub field_size_cm: [f64; 2],
    pub factor: f64,
}

/// One legacy machine calibration point (DosePerMU at Depth/SSD).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LegacyCalibrationPoint {
    pub energy_mv: f64,
    pub depth_cm: f64,
    pub dose_per_mu: f64,
    pub ssd_cm: f64,
}

/// Full projection of a legacy RayStation 2.x machine archive: geometry plus
/// the per-energy measured curves, output factors, and calibration values.
#[derive(Clone, Debug, Default)]
pub struct LegacyMachineFull {
    pub geometry: LegacyMachine,
    /// Per-energy output-factor reference depth (cm).
    pub output_factor_depth_cm: Vec<(f64, f64)>,
    /// Per-energy absolute calibration constant.
    pub absolute_calibrations: Vec<(f64, f64)>,
    pub calibration_points: Vec<LegacyCalibrationPoint>,
    pub dose_curves: Vec<LegacyDoseCurve>,
    pub output_factors: Vec<LegacyOutputFactor>,
}

fn first_float_array(values: &[LegacyPayloadValue]) -> Option<&[f32]> {
    values.iter().find_map(|value| match value {
        LegacyPayloadValue::FloatArray(items) => Some(items.as_slice()),
        _ => None,
    })
}

fn read_repo_double_array(
    zip: &mut ZipArchive<File>,
    repo_id: Option<&str>,
) -> Result<Vec<f64>, String> {
    let Some(repo_id) = repo_id else {
        return Ok(Vec::new());
    };
    let bytes = read_zip_entry_bytes(zip, repo_id)?;
    let values = decode_legacy_payload(&bytes)?;
    if let Some(doubles) = first_double_array(&values) {
        return Ok(doubles.to_vec());
    }
    if let Some(floats) = first_float_array(&values) {
        return Ok(floats.iter().map(|value| f64::from(*value)).collect());
    }
    Ok(Vec::new())
}

fn property_optional_f64(node: Node<'_, '_>, name: &str) -> Option<f64> {
    property_text(node, name).and_then(|value| value.parse::<f64>().ok())
}

fn property_optional_bool(node: Node<'_, '_>, name: &str) -> Option<bool> {
    property_text(node, name).map(|value| value.eq_ignore_ascii_case("True"))
}

fn legacy_point2_array(node: Node<'_, '_>, name: &str) -> [f64; 2] {
    property_text(node, name)
        .and_then(|value| parse_point2_text(&value))
        .map(|(x, y)| [x, y])
        .unwrap_or([0.0; 2])
}

/// Reads a legacy RayStation 2.x machine archive into the full projection,
/// decoding every measured dose curve and output factor. Returns `None` for
/// non-legacy or patient archives.
pub fn read_legacy_machine_full(archive_path: &Path) -> Result<Option<LegacyMachineFull>, String> {
    if !has_legacy_layout(archive_path)? {
        return Ok(None);
    }
    let mut zip = open_zip(archive_path)?;
    let header_text = read_zip_entry_text(&mut zip, FILE_HEADER_ENTRY)?;
    let header = parse_legacy_file_header(&header_text)?;
    if header.kind != LegacyArchiveKind::Machine {
        return Ok(None);
    }
    let mainfile_text = read_zip_entry_text(&mut zip, MAIN_FILE_ENTRY)?;
    let document = Document::parse(&mainfile_text)
        .map_err(|error| format!("Failed to parse RayStation machine MainFile XML: {}", error))?;
    let root = document.root_element();

    let geometry = parse_legacy_machine_mainfile(&mainfile_text)?;
    let mut full = LegacyMachineFull {
        geometry,
        ..LegacyMachineFull::default()
    };

    for quality in composite_by_type(root, "PhotonBeamQuality") {
        let data = data_object(quality);
        let energy = data
            .and_then(|item| property_text(item, "NominalEnergy"))
            .and_then(|value| value.parse::<f64>().ok())
            .unwrap_or(0.0);

        for cp in quality.descendants().filter(|node| {
            node.is_element()
                && node.has_tag_name("CompositeObject")
                && node.attribute("TypeName") == Some("CalibrationPoint")
        }) {
            let item = data_object(cp);
            let depth_cm = item.and_then(|data| property_optional_f64(data, "Depth"));
            let dose_per_mu = item.and_then(|data| property_optional_f64(data, "DosePerMU"));
            let ssd_cm = item.and_then(|data| property_optional_f64(data, "Ssd"));
            if let (Some(depth_cm), Some(dose_per_mu), Some(ssd_cm)) =
                (depth_cm, dose_per_mu, ssd_cm)
            {
                full.calibration_points.push(LegacyCalibrationPoint {
                    energy_mv: energy,
                    depth_cm,
                    dose_per_mu,
                    ssd_cm,
                });
            }
        }

        for dd in quality.descendants().filter(|node| {
            node.is_element()
                && node.has_tag_name("CompositeObject")
                && node.attribute("TypeName") == Some("DosimetryData")
        }) {
            if let Some(ofd) =
                data_object(dd).and_then(|data| property_optional_f64(data, "OutputFactorDepth"))
            {
                full.output_factor_depth_cm.push((energy, ofd));
            }
        }

        for cal in quality.descendants().filter(|node| {
            node.is_element()
                && node.has_tag_name("CompositeObject")
                && node.attribute("TypeName") == Some("Calibration")
        }) {
            if let Some(abs) =
                data_object(cal).and_then(|data| property_optional_f64(data, "AbsoluteCalibration"))
            {
                full.absolute_calibrations.push((energy, abs));
            }
        }

        for curve in quality.descendants().filter(|node| {
            node.is_element()
                && node.has_tag_name("CompositeObject")
                && node.attribute("TypeName") == Some("DoseCurve")
        }) {
            let item = data_object(curve);
            let positions_repo = item.and_then(|data| property_repo_id(data, "Positions"));
            let values_repo = item.and_then(|data| property_repo_id(data, "DoseValues"));
            // Positions/DoseValues are normally UUID payload references, but a
            // handful of small-field curves (e.g. 3x3 Y profiles) store the
            // arrays inline; fall back to the inline `<Array>` form.
            let positions_cm = match positions_repo.as_deref() {
                Some(repo) => read_repo_double_array(&mut zip, Some(repo))?,
                None => property_array_values(curve, "Positions"),
            };
            let dose_values = match values_repo.as_deref() {
                Some(repo) => read_repo_double_array(&mut zip, Some(repo))?,
                None => property_array_values(curve, "DoseValues"),
            };
            full.dose_curves.push(LegacyDoseCurve {
                energy_mv: energy,
                field_size_cm: item
                    .map(|data| legacy_point2_array(data, "FieldSize"))
                    .unwrap_or([0.0; 2]),
                field_corner_cm: item
                    .map(|data| legacy_point2_array(data, "FieldCorner"))
                    .unwrap_or([0.0; 2]),
                profile_depth_cm: item
                    .and_then(|data| property_optional_f64(data, "ProfileDepth"))
                    .unwrap_or(0.0),
                curve_type: item
                    .and_then(|data| property_text(data, "Type"))
                    .unwrap_or_default(),
                depth_offset_cm: item
                    .and_then(|data| property_optional_f64(data, "DepthOffset"))
                    .unwrap_or(0.0),
                detector_width_cm: item
                    .and_then(|data| property_optional_f64(data, "DetectorWidth"))
                    .unwrap_or(0.0),
                detector_height_cm: item
                    .and_then(|data| property_optional_f64(data, "DetectorHeight"))
                    .unwrap_or(0.0),
                mlc_retracted: item
                    .and_then(|data| property_optional_bool(data, "MlcRetracted"))
                    .unwrap_or(false),
                positions_cm,
                dose_values,
            });
        }

        for of in quality.descendants().filter(|node| {
            node.is_element()
                && node.has_tag_name("CompositeObject")
                && node.attribute("TypeName") == Some("OutputFactor")
        }) {
            let item = data_object(of);
            let factor = item.and_then(|data| property_optional_f64(data, "Factor"));
            let field_size_cm = item
                .map(|data| legacy_point2_array(data, "FieldSize"))
                .unwrap_or([0.0; 2]);
            if let Some(factor) = factor {
                full.output_factors.push(LegacyOutputFactor {
                    energy_mv: energy,
                    field_size_cm,
                    factor,
                });
            }
        }
    }

    Ok(Some(full))
}

struct LegacyCase {
    application_version: String,
    patient: RayStationSqlitePatient,
    examinations: Vec<RayStationExamination>,
    image_stacks: Vec<LegacyImageStack>,
    rois: Vec<RayStationRoi>,
    plans: Vec<LegacyPlan>,
    machine_summaries: Vec<RayStationMachineHeader>,
    mlc_geometry: Option<RayStationMlcGeometry>,
    dose_grid: Option<RayStationDoseGrid>,
    dose_distributions: Vec<RayStationDoseDistribution>,
    dose_values: Vec<LegacyDoseValue>,
    binary_rois: Vec<LegacyBinaryRoi>,
}

struct LegacyBinaryRoi {
    roi_number: i64,
    corner_cm: Vec<f64>,
    voxel_size_cm: Vec<f64>,
    dimensions: [usize; 3],
    mask: Vec<bool>,
}

struct LegacyImageStack {
    stack: RayStationImageStack,
    pixel_data_entry: String,
    slice_positions_entry: Option<String>,
    slice_uids_entry: Option<String>,
    dicom_dataset_entry: Option<String>,
}

struct LegacyPlan {
    treatment_plan: RayStationTreatmentPlan,
}

struct LegacyDoseValue {
    values: RayStationDoseValues,
    payload_entry: String,
}

fn data_object<'a, 'input>(node: Node<'a, 'input>) -> Option<Node<'a, 'input>> {
    node.descendants()
        .find(|child| child.is_element() && child.has_tag_name("DataObject"))
}

fn property_text(node: Node<'_, '_>, name: &str) -> Option<String> {
    node.descendants().find_map(|child| {
        if child.is_element()
            && child.has_tag_name("Property")
            && child.attribute("Name") == Some(name)
        {
            let text = child.text().unwrap_or_default().trim().to_string();
            let text = text.trim_matches('\'');
            if text.is_empty() {
                None
            } else {
                Some(text.to_string())
            }
        } else {
            None
        }
    })
}

fn property_text_allow_empty(node: Node<'_, '_>, name: &str) -> Option<String> {
    node.descendants().find_map(|child| {
        if child.is_element()
            && child.has_tag_name("Property")
            && child.attribute("Name") == Some(name)
        {
            Some(child.text().unwrap_or_default().trim().to_string())
        } else {
            None
        }
    })
}

fn property_repo_id(node: Node<'_, '_>, name: &str) -> Option<String> {
    node.descendants().find_map(|child| {
        if child.is_element()
            && child.has_tag_name("Property")
            && child.attribute("Name") == Some(name)
        {
            child
                .attribute("RepoId")
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(ToOwned::to_owned)
        } else {
            None
        }
    })
}

fn binary_data_location(node: Node<'_, '_>, name: &str) -> Option<String> {
    node.descendants().find_map(|child| {
        if child.is_element()
            && child.has_tag_name("Property")
            && child.attribute("Name") == Some(name)
        {
            let mut location = None;
            for sub in child.descendants() {
                if sub.is_element() && sub.has_tag_name("Location") {
                    let text = sub.text().unwrap_or_default().trim().to_string();
                    if !text.is_empty() {
                        location = Some(text);
                    }
                }
            }
            location
        } else {
            None
        }
    })
}

fn binary_data_size(node: Node<'_, '_>, name: &str) -> Option<usize> {
    node.descendants().find_map(|child| {
        if child.is_element()
            && child.has_tag_name("Property")
            && child.attribute("Name") == Some(name)
        {
            let mut size = None;
            for sub in child.descendants() {
                if sub.is_element() && sub.has_tag_name("Size") {
                    if let Ok(value) = sub.text().unwrap_or_default().trim().parse::<usize>() {
                        size = Some(value);
                    }
                }
            }
            size
        } else {
            None
        }
    })
}

fn single_property_object<'a, 'input>(
    node: Node<'a, 'input>,
    name: &str,
) -> Option<Node<'a, 'input>> {
    node.descendants().find_map(|child| {
        if child.is_element()
            && child.has_tag_name("SingleProperty")
            && child.attribute("Name") == Some(name)
        {
            child
                .children()
                .find(|sub| sub.is_element() && sub.has_tag_name("CompositeObject"))
        } else {
            None
        }
    })
}

fn single_ref_object_id(node: Node<'_, '_>, name: &str) -> Option<i64> {
    node.descendants().find_map(|child| {
        if child.is_element()
            && child.has_tag_name("SingleRefProperty")
            && child.attribute("Name") == Some(name)
        {
            child.descendants().find_map(|sub| {
                if sub.is_element() && sub.has_tag_name("InstanceInfo") {
                    sub.children()
                        .find(|info| info.is_element() && info.has_tag_name("ObjectId"))
                        .and_then(|info| {
                            info.text().and_then(|text| text.trim().parse::<i64>().ok())
                        })
                } else {
                    None
                }
            })
        } else {
            None
        }
    })
}

fn composite_by_type<'a, 'input>(
    root: Node<'a, 'input>,
    type_name: &'static str,
) -> impl Iterator<Item = Node<'a, 'input>> {
    root.descendants().filter(move |node| {
        node.is_element()
            && node.has_tag_name("CompositeObject")
            && node.attribute("TypeName") == Some(type_name)
    })
}

fn composite_object_id(node: Node<'_, '_>) -> Option<i64> {
    node.descendants()
        .find(|child| child.is_element() && child.has_tag_name("InstanceInfo"))
        .and_then(|info| {
            info.children()
                .find(|child| child.is_element() && child.has_tag_name("ObjectId"))
                .and_then(|child| {
                    child
                        .text()
                        .and_then(|text| text.trim().parse::<i64>().ok())
                })
        })
}

/// Direct `CompositeObject` children of the named `ListProperty` under a
/// composite object's own `Properties` block.
fn list_property_composites<'a, 'input>(
    node: Node<'a, 'input>,
    name: &str,
) -> Vec<Node<'a, 'input>> {
    let Some(properties) = node
        .children()
        .find(|child| child.is_element() && child.has_tag_name("Properties"))
    else {
        return Vec::new();
    };
    let Some(list) = properties.children().find(|child| {
        child.is_element()
            && child.has_tag_name("ListProperty")
            && child.attribute("Name") == Some(name)
    }) else {
        return Vec::new();
    };
    list.children()
        .filter(|child| child.is_element() && child.has_tag_name("CompositeObject"))
        .collect()
}

/// Numeric values from a `Property` whose value is an inline `<Array>` of
/// `<Item>` elements (e.g. `JawPositions`/`LeafPositions`).
fn property_array_values(node: Node<'_, '_>, name: &str) -> Vec<f64> {
    let Some(data) = data_object(node) else {
        return Vec::new();
    };
    let Some(property) = data.descendants().find(|child| {
        child.is_element()
            && child.has_tag_name("Property")
            && child.attribute("Name") == Some(name)
    }) else {
        return Vec::new();
    };
    let mut values = Vec::new();
    for item in property
        .descendants()
        .filter(|child| child.is_element() && child.has_tag_name("Item"))
    {
        if let Ok(value) = item.text().unwrap_or_default().trim().parse::<f64>() {
            values.push(value);
        }
    }
    values
}

fn parse_machine_reference(value: &str) -> (String, String, String) {
    let trimmed = value.trim();
    let inner = trimmed
        .strip_prefix("MachineReference[")
        .or_else(|| trimmed.strip_prefix("ImagingSystemReference["))
        .and_then(|text| text.strip_suffix(']'))
        .unwrap_or(trimmed);

    let mut name = String::new();
    let mut commissioning_time = String::new();
    let mut energy = String::new();
    for part in inner.split_whitespace() {
        if let Some(value) = part.strip_prefix("MachineName=") {
            name = value.to_string();
        } else if let Some(value) = part.strip_prefix("ImagingSystemName=") {
            name = value.to_string();
        } else if let Some(value) = part.strip_prefix("CommissioningTime=") {
            commissioning_time = value.to_string();
        } else if let Some(value) = part.strip_prefix("Energy=") {
            energy = value.to_string();
        }
    }
    (name, commissioning_time, energy)
}

/// Converts a .NET `DateTime` tick count (100 ns intervals since
/// 0001-01-01T00:00:00) into a `YYYY-MM-DD HH:MM:SS` string.
///
/// Legacy RayStation archives carry machine commissioning times as opaque
/// tick counts; this recovers the civil date so the machine identity can carry
/// a parseable version timestamp.
fn net_ticks_to_datetime(ticks: &str) -> Option<String> {
    let ticks = ticks.trim().parse::<i64>().ok()?;
    if ticks <= 0 {
        return None;
    }
    const TICKS_PER_SECOND: i64 = 10_000_000;
    const TICKS_PER_DAY: i64 = TICKS_PER_SECOND * 86_400;
    const DAYS_FROM_YEAR_ONE_TO_UNIX_EPOCH: i64 = 719_162;

    let days_since_year_one = ticks / TICKS_PER_DAY;
    let seconds_in_day = (ticks % TICKS_PER_DAY) / TICKS_PER_SECOND;
    let (year, month, day) =
        civil_from_days(days_since_year_one - DAYS_FROM_YEAR_ONE_TO_UNIX_EPOCH);
    let hour = seconds_in_day / 3600;
    let minute = (seconds_in_day % 3600) / 60;
    let second = seconds_in_day % 60;
    Some(format!(
        "{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}"
    ))
}

/// Howard Hinnant's proleptic Gregorian `civil_from_days` conversion; the input
/// is days since 1970-01-01.
fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = (if z >= 0 { z } else { z - 146_096 }) / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (year + i64::from(month <= 2), month as u32, day as u32)
}

fn point3_cm_to_mm(value: &str) -> Vec<f64> {
    match parse_point3_text(value) {
        Some((x, y, z)) => vec![x * 10.0, y * 10.0, z * 10.0],
        None => Vec::new(),
    }
}

/// Byte items from a `Property` whose value is an inline `<List>` of `<Item>`
/// elements (the legacy `PackedArray` payload).
fn property_byte_items(node: Node<'_, '_>, name: &str) -> Vec<u8> {
    let Some(data) = data_object(node) else {
        return Vec::new();
    };
    let Some(property) = data.descendants().find(|child| {
        child.is_element()
            && child.has_tag_name("Property")
            && child.attribute("Name") == Some(name)
    }) else {
        return Vec::new();
    };
    let mut values = Vec::new();
    for item in property
        .descendants()
        .filter(|child| child.is_element() && child.has_tag_name("Item"))
    {
        if let Ok(value) = item.text().unwrap_or_default().trim().parse::<u8>() {
            values.push(value);
        }
    }
    values
}

fn decode_legacy_binary_roi(roi_number: i64, shape: Node<'_, '_>) -> Option<LegacyBinaryRoi> {
    let data = data_object(shape)?;
    let corner = parse_point3_text(&property_text_allow_empty(data, "Corner").unwrap_or_default())?;
    let voxel_size =
        parse_point3_text(&property_text_allow_empty(data, "VoxelSize").unwrap_or_default())?;
    let nr_voxels =
        parse_point3_text(&property_text_allow_empty(data, "NrVoxels").unwrap_or_default())?;
    let dimensions = [
        nr_voxels.0.round().max(0.0) as usize,
        nr_voxels.1.round().max(0.0) as usize,
        nr_voxels.2.round().max(0.0) as usize,
    ];
    let expected_voxels = dimensions
        .iter()
        .try_fold(1usize, |total, value| total.checked_mul(*value))?;
    if expected_voxels == 0 {
        return None;
    }

    let packed_object = single_property_object(shape, "PackedBinaryArray")?;
    let packed = property_byte_items(packed_object, "PackedArray");
    let mask = decode_packed_binary_mask(&packed, expected_voxels);
    if mask.len() != expected_voxels {
        return None;
    }

    Some(LegacyBinaryRoi {
        roi_number,
        corner_cm: vec![corner.0, corner.1, corner.2],
        voxel_size_cm: vec![voxel_size.0, voxel_size.1, voxel_size.2],
        dimensions,
        mask,
    })
}

/// Decodes a legacy `PackedBinaryArray` payload into a binary volume.
///
/// The payload is a `[count][value]` byte run-length encoding; expanding it
/// yields one byte per voxel holding an 8-bit membership value, which is
/// thresholded at 128 to recover the binary mask. Voxels are stored z-slowest,
/// x-fastest (`index = (z * ny + y) * nx + x`).
fn decode_packed_binary_mask(packed: &[u8], expected_voxels: usize) -> Vec<bool> {
    let mut bytes = Vec::with_capacity(expected_voxels);
    let mut offset = 0usize;
    while offset + 1 < packed.len() && bytes.len() < expected_voxels {
        let count = usize::from(packed[offset]);
        let value = packed[offset + 1];
        offset += 2;
        bytes.extend(std::iter::repeat_n(value, count));
    }
    bytes
        .into_iter()
        .take(expected_voxels)
        .map(|value| value >= 128)
        .collect()
}

/// Extracts closed contour loops from a 2D binary slice using marching squares.
///
/// The returned loops are in pixel coordinates (`x` along `nx`, `y` along `ny`)
/// with sub-pixel edge interpolation for binary corners. Loops are closed and
/// do not repeat their first point.
fn extract_mask_contour_loops(slice: &[bool], nx: usize, ny: usize) -> Vec<Vec<(f64, f64)>> {
    let edge_point = |edge: u8, i: usize, j: usize| -> (f64, f64) {
        match edge {
            0 => (i as f64 + 0.5, j as f64),
            1 => (i as f64 + 1.0, j as f64 + 0.5),
            2 => (i as f64 + 0.5, j as f64 + 1.0),
            _ => (i as f64, j as f64 + 0.5),
        }
    };

    let mut segments = Vec::new();
    for j in 0..ny.saturating_sub(1) {
        for i in 0..nx.saturating_sub(1) {
            let tl = slice[j * nx + i];
            let tr = slice[j * nx + i + 1];
            let br = slice[(j + 1) * nx + i + 1];
            let bl = slice[(j + 1) * nx + i];
            let case = (tl as u8) | ((tr as u8) << 1) | ((br as u8) << 2) | ((bl as u8) << 3);
            let pairs: &[(u8, u8)] = match case {
                0 | 15 => &[],
                1 | 14 => &[(3, 0)],
                2 | 13 => &[(0, 1)],
                3 | 12 => &[(3, 1)],
                4 | 11 => &[(1, 2)],
                5 => &[(3, 0), (1, 2)],
                6 | 9 => &[(0, 2)],
                7 | 8 => &[(3, 2)],
                _ => &[(3, 2), (0, 1)],
            };
            for &(first, second) in pairs {
                let a = edge_point(first, i, j);
                let b = edge_point(second, i, j);
                if a != b {
                    segments.push((a, b));
                }
            }
        }
    }

    chain_contour_segments(segments)
}

fn chain_contour_segments(segments: Vec<((f64, f64), (f64, f64))>) -> Vec<Vec<(f64, f64)>> {
    if segments.is_empty() {
        return Vec::new();
    }
    let mut remaining = segments;
    let mut loops = Vec::new();
    while !remaining.is_empty() {
        let mut loop_points = vec![remaining[0].0, remaining[0].1];
        remaining.remove(0);
        while let Some(tail) = loop_points.last().copied() {
            let Some(index) = remaining
                .iter()
                .position(|(a, b)| points_equal(*a, tail) || points_equal(*b, tail))
            else {
                break;
            };
            let (a, b) = remaining.remove(index);
            let next = if points_equal(a, tail) { b } else { a };
            if points_equal(next, loop_points[0]) {
                break;
            }
            loop_points.push(next);
        }
        loops.push(loop_points);
    }
    loops
}

fn points_equal(left: (f64, f64), right: (f64, f64)) -> bool {
    (left.0 - right.0).abs() < 1e-9 && (left.1 - right.1).abs() < 1e-9
}

fn parse_point3_text(value: &str) -> Option<(f64, f64, f64)> {
    let trimmed = value.trim();
    if !trimmed.starts_with("Point[") {
        return None;
    }
    let inner = trimmed.trim_start_matches("Point[").trim_end_matches(']');
    let mut x = None;
    let mut y = None;
    let mut z = None;
    for part in inner.split_whitespace() {
        if let Some(value) = part.strip_prefix("X=") {
            x = value.parse::<f64>().ok();
        } else if let Some(value) = part.strip_prefix("Y=") {
            y = value.parse::<f64>().ok();
        } else if let Some(value) = part.strip_prefix("Z=") {
            z = value.parse::<f64>().ok();
        }
    }
    match (x, y, z) {
        (Some(x), Some(y), Some(z)) => Some((x, y, z)),
        _ => None,
    }
}

fn parse_point2_text(value: &str) -> Option<(f64, f64)> {
    let trimmed = value.trim();
    if !trimmed.starts_with("Point[") {
        return None;
    }
    let inner = trimmed.trim_start_matches("Point[").trim_end_matches(']');
    let mut x = None;
    let mut y = None;
    for part in inner.split_whitespace() {
        if let Some(value) = part.strip_prefix("X=") {
            x = value.parse::<f64>().ok();
        } else if let Some(value) = part.strip_prefix("Y=") {
            y = value.parse::<f64>().ok();
        }
    }
    match (x, y) {
        (Some(x), Some(y)) => Some((x, y)),
        _ => None,
    }
}

fn parse_legacy_mainfile(text: &str) -> Result<LegacyCase, String> {
    let document = Document::parse(text)
        .map_err(|error| format!("Failed to parse RayStation MainFile XML: {}", error))?;
    let root = document.root_element();

    let application_version = software_version(root);

    // Patient + DicomPersonName.
    let mut patient = RayStationSqlitePatient::default();
    if let Some(patient_object) = composite_by_type(root, "Patient").next() {
        if let Some(data) = data_object(patient_object) {
            patient.patient_id = property_text(data, "PatientID").unwrap_or_default();
            patient.gender = property_text(data, "Gender").unwrap_or_default();
            patient.date_of_birth = normalize_legacy_iso_date(
                &property_text_allow_empty(data, "DateOfBirth").unwrap_or_default(),
            );
            patient.body_site = property_text(data, "BodySite").unwrap_or_default();
            patient.physician = property_text(data, "Physician").unwrap_or_default();
        }
    }

    // Examinations.
    let mut examinations = Vec::new();
    for exam in composite_by_type(root, "Examination") {
        if let Some(data) = data_object(exam) {
            examinations.push(RayStationExamination {
                id: None,
                name: property_text(data, "Name").unwrap_or_default(),
                patient_position: property_text(data, "PatientPosition").unwrap_or_default(),
            });
        }
    }

    // Image stacks (nested under Series -> ImageStack).
    let mut image_stacks = Vec::new();
    for stack_object in composite_by_type(root, "ImageStack") {
        let Some(data) = data_object(stack_object) else {
            continue;
        };
        let nr_pixels =
            parse_point2_text(&property_text_allow_empty(data, "NrPixels").unwrap_or_default());
        let pixel_size_cm =
            parse_point2_text(&property_text_allow_empty(data, "PixelSize").unwrap_or_default());
        let corner_cm =
            parse_point3_text(&property_text_allow_empty(data, "Corner").unwrap_or_default());
        let row_direction =
            parse_point3_text(&property_text_allow_empty(data, "RowDirection").unwrap_or_default());
        let column_direction = parse_point3_text(
            &property_text_allow_empty(data, "ColumnDirection").unwrap_or_default(),
        );
        let slice_direction = parse_point3_text(
            &property_text_allow_empty(data, "SliceDirection").unwrap_or_default(),
        );

        let pixel_data_entry = binary_data_location(data, "PixelData").unwrap_or_default();
        let pixel_data_size = binary_data_size(data, "PixelData").unwrap_or(0);
        let slice_positions_entry = property_repo_id(data, "SlicePositions");
        let slice_uids_entry = property_repo_id(data, "ImportedDicomSliceUIDs");
        let dicom_dataset_entry = property_repo_id(data, "DicomDataSet");

        let (rows, columns) = match nr_pixels {
            Some((x, y)) => (y as i64, x as i64),
            None => (0, 0),
        };
        let (pixel_x_mm, pixel_y_mm) = match pixel_size_cm {
            Some((x, y)) => (x * 10.0, y * 10.0),
            None => (0.0, 0.0),
        };
        let corner_mm = match corner_cm {
            Some((x, y, z)) => vec![x * 10.0, y * 10.0, z * 10.0],
            None => Vec::new(),
        };
        let row_direction = match row_direction {
            Some((x, y, z)) => vec![x, y, z],
            None => Vec::new(),
        };
        let column_direction = match column_direction {
            Some((x, y, z)) => vec![x, y, z],
            None => Vec::new(),
        };
        let slice_direction = match slice_direction {
            Some((x, y, z)) => vec![x, y, z],
            None => Vec::new(),
        };

        let examination_reference = examinations
            .first()
            .map(|exam| exam.name.trim().to_string())
            .filter(|value| !value.is_empty());

        image_stacks.push(LegacyImageStack {
            stack: RayStationImageStack {
                examination_reference,
                modality: Some("CT".to_string()),
                dimensions: vec![rows, columns],
                pixel_size_mm: vec![pixel_x_mm, pixel_y_mm],
                slice_positions_cm: Vec::new(),
                imported_dicom_slice_uids: Vec::new(),
                slice_positions_count: 0,
                row_direction,
                column_direction,
                slice_direction,
                corner_mm,
                has_pixel_data_payload: !pixel_data_entry.is_empty(),
                pixel_data_payload_size_bytes: (pixel_data_size > 0).then_some(pixel_data_size),
                has_dicom_dataset_payload: dicom_dataset_entry.is_some(),
                dicom_dataset_payload_size_bytes: None,
            },
            pixel_data_entry,
            slice_positions_entry,
            slice_uids_entry,
            dicom_dataset_entry,
        });
    }

    // ROIs: RegionOfInterest (name/number/type) plus RoiGeometry -> OfRoi link.
    let mut rois = Vec::new();
    let mut roi_refs = composite_by_type(root, "RegionOfInterest")
        .filter_map(|roi_object| {
            let data = data_object(roi_object)?;
            let object_id = roi_object
                .descendants()
                .find(|node| node.is_element() && node.has_tag_name("InstanceInfo"))
                .and_then(|info| {
                    info.children()
                        .find(|node| node.is_element() && node.has_tag_name("ObjectId"))
                        .and_then(|node| {
                            node.text().and_then(|text| text.trim().parse::<i64>().ok())
                        })
                })?;
            Some((
                object_id,
                RayStationRoi {
                    name: property_text(data, "Name").unwrap_or_default(),
                    roi_number: property_text(data, "RoiNumber")
                        .and_then(|value| value.parse::<i64>().ok())
                        .unwrap_or(0),
                    roi_type: property_text(data, "Type").unwrap_or_default(),
                    examination_reference: examinations
                        .first()
                        .map(|exam| exam.name.trim().to_string())
                        .filter(|value| !value.is_empty()),
                    contours: Vec::new(),
                },
            ))
        })
        .collect::<Vec<_>>();

    let mut binary_rois = Vec::new();
    for geometry in composite_by_type(root, "RoiGeometry") {
        let Some(of_roi_id) = single_ref_object_id(geometry, "OfRoi") else {
            continue;
        };
        let Some(shape) = single_property_object(geometry, "PrimaryShape") else {
            continue;
        };
        if shape.attribute("TypeName") == Some("RoiContourSet") {
            let contours = composite_by_type(shape, "Contour")
                .filter_map(parse_legacy_contour)
                .collect::<Vec<_>>();
            if let Some((_, roi)) = roi_refs
                .iter_mut()
                .find(|(object_id, _)| *object_id == of_roi_id)
            {
                roi.contours = contours;
            }
        } else if shape.attribute("TypeName") == Some("BinaryRoi") {
            let roi_number = roi_refs
                .iter()
                .find(|(object_id, _)| *object_id == of_roi_id)
                .map(|(_, roi)| roi.roi_number)
                .unwrap_or(0);
            if let Some(binary_roi) = decode_legacy_binary_roi(roi_number, shape) {
                binary_rois.push(binary_roi);
            }
        }
    }

    rois.extend(roi_refs.into_iter().map(|(_, roi)| roi));

    // Frame of reference UID (declared once on the CT EquipmentInfo).
    let frame_of_reference = composite_by_type(root, "EquipmentInfo")
        .filter_map(|object| data_object(object))
        .filter_map(|data| property_text(data, "FrameOfReference"))
        .next()
        .unwrap_or_default();

    // Machine summaries (deduplicated beam/treatment-setup machine references).
    // The source `CommissioningTime` is a .NET tick count; it is converted to a
    // civil `YYYY-MM-DD HH:MM:SS` timestamp and carried as the machine version.
    let mut machine_summaries = Vec::<RayStationMachineHeader>::new();
    for beam_object in composite_by_type(root, "PhotonBeam") {
        let Some(data) = data_object(beam_object) else {
            continue;
        };
        let Some(reference) = property_text(data, "MachineReference") else {
            continue;
        };
        let (machine_name, commissioning_time, energy) = parse_machine_reference(&reference);
        if machine_name.is_empty() {
            continue;
        }
        let machine = RayStationMachineHeader {
            display_name: machine_name.clone(),
            machine_name,
            machine_type: "LINAC".to_string(),
            version_timestamp: net_ticks_to_datetime(&commissioning_time).unwrap_or_default(),
            beam_qualities: (!energy.is_empty())
                .then(|| vec![energy])
                .unwrap_or_default(),
        };
        if !machine_summaries.contains(&machine) {
            machine_summaries.push(machine);
        }
    }

    // MLC geometry (leaf centers + widths) shared by the machine's beams.
    // The legacy `SegmentBaseProperties` carries them as inline centimeter
    // arrays; when absent the beams are emitted as jaws-only fields. The
    // geometry is declared ownerless because the legacy machine reference has
    // no parseable commissioning-time key (opaque .NET ticks).
    let mlc_geometry = composite_by_type(root, "SegmentBaseProperties")
        .filter_map(|object| {
            let centers = property_array_values(object, "LeafCenterPositions");
            let widths = property_array_values(object, "LeafHeights");
            if centers.is_empty() || centers.len() != widths.len() {
                return None;
            }
            Some(RayStationMlcGeometry {
                machine_name: String::new(),
                machine_commissioning_time: String::new(),
                machine_owner_declared: false,
                number_of_leaf_pairs: centers.len(),
                leaf_center_positions_cm: centers,
                leaf_widths_cm: widths,
            })
        })
        .next();

    // Dose grid (single shared grid).
    let dose_grid = composite_by_type(root, "DoseGrid")
        .filter_map(|grid_object| {
            let data = data_object(grid_object)?;
            let id = composite_object_id(grid_object)?;
            let nr_voxels = parse_point3_text(
                &property_text_allow_empty(data, "NrVoxels").unwrap_or_default(),
            )?;
            let voxel_size_cm = parse_point3_text(
                &property_text_allow_empty(data, "VoxelSize").unwrap_or_default(),
            )?;
            let corner_cm =
                parse_point3_text(&property_text_allow_empty(data, "Corner").unwrap_or_default())?;
            Some(RayStationDoseGrid {
                id,
                linked_dose_distribution_id: None,
                linked_radiation_set_id: None,
                dose_values_id: None,
                dimensions: vec![
                    nr_voxels.0.round() as i64,
                    nr_voxels.1.round() as i64,
                    nr_voxels.2.round() as i64,
                ],
                // The shared model stores these in source centimeters despite
                // the `_mm` suffix; the export boundary converts to DICOM mm.
                voxel_size_mm: vec![voxel_size_cm.0, voxel_size_cm.1, voxel_size_cm.2],
                corner_mm: vec![corner_cm.0, corner_cm.1, corner_cm.2],
            })
        })
        .next();

    // Treatment plans, beams, prescriptions, and plan-dose linkage.
    let mut plans = Vec::new();
    let mut dose_distributions = Vec::new();
    let mut dose_values = Vec::new();
    for plan_object in composite_by_type(root, "TreatmentPlan") {
        let Some(data) = data_object(plan_object) else {
            continue;
        };
        let name = property_text(data, "Name").unwrap_or_default();
        if name.trim().is_empty() {
            continue;
        }
        let Some(radiation_set) = list_property_composites(plan_object, "RadiationSets")
            .into_iter()
            .next()
        else {
            continue;
        };
        let Some(radiation_set_id) = composite_object_id(radiation_set) else {
            continue;
        };
        let Some(radiation_set_data) = data_object(radiation_set) else {
            continue;
        };
        let dicom_plan_label =
            property_text(radiation_set_data, "DicomPlanLabel").unwrap_or_default();
        let plan_intent = property_text(radiation_set_data, "PlanIntent").unwrap_or_default();

        // Prescription (dose value + type + fractions).
        let mut prescriptions = Vec::new();
        let number_of_fractions = single_property_object(radiation_set, "FractionationPattern")
            .and_then(|object| data_object(object))
            .and_then(|data| property_text(data, "NumberOfFractions"))
            .and_then(|value| value.parse::<f64>().ok())
            .unwrap_or(0.0);
        if let Some(prescription_object) = single_property_object(radiation_set, "Prescription") {
            for dose_prescription in
                list_property_composites(prescription_object, "DosePrescriptions")
            {
                let Some(dose_prescription_data) = data_object(dose_prescription) else {
                    continue;
                };
                prescriptions.push(RayStationPrescription {
                    name: property_text(dose_prescription_data, "Description").unwrap_or_default(),
                    number_of_fractions,
                    dose_value: property_text(dose_prescription_data, "DoseValue")
                        .and_then(|value| value.parse::<f64>().ok())
                        .unwrap_or(0.0),
                    dose_volume: property_text(dose_prescription_data, "DoseVolume")
                        .and_then(|value| value.parse::<f64>().ok())
                        .unwrap_or(0.0),
                    dose_absolute_volume: property_text(
                        dose_prescription_data,
                        "DoseAbsoluteVolume",
                    )
                    .and_then(|value| value.parse::<f64>().ok())
                    .unwrap_or(0.0),
                    prescription_type: property_text(dose_prescription_data, "PrescriptionType")
                        .unwrap_or_default(),
                    relative_prescription_level: 0.0,
                    referenced_roi_number: None,
                });
            }
        }

        // Beams + isocenter.
        let mut beams = Vec::new();
        let mut isocenter_mm = Vec::new();
        if let Some(setup) = single_property_object(radiation_set, "TreatmentSetup") {
            let isocenters = list_property_composites(setup, "PatientToBeamMappings")
                .into_iter()
                .filter_map(|mapping| {
                    data_object(mapping).and_then(|data| {
                        property_text(data, "IsocenterPoint").map(|value| point3_cm_to_mm(&value))
                    })
                })
                .collect::<Vec<_>>();
            if isocenters.len() == 1 {
                isocenter_mm = isocenters.into_iter().next().unwrap_or_default();
            }

            for beam_object in list_property_composites(setup, "Beams") {
                let Some(beam_data) = data_object(beam_object) else {
                    continue;
                };
                let (machine_name, commissioning_time, energy) =
                    property_text(beam_data, "MachineReference")
                        .map(|reference| parse_machine_reference(&reference))
                        .unwrap_or_default();
                let machine_version_timestamp = net_ticks_to_datetime(&commissioning_time);

                let mut control_points = Vec::new();
                for segment in list_property_composites(beam_object, "Segments") {
                    let Some(segment_data) = data_object(segment) else {
                        continue;
                    };
                    control_points.push(RayStationControlPoint {
                        segment_number: property_text(segment_data, "SegmentNumber")
                            .and_then(|value| value.parse::<i64>().ok())
                            .unwrap_or(i64::MIN),
                        relative_weight: property_text(segment_data, "RelativeWeight")
                            .and_then(|value| value.parse::<f64>().ok())
                            .unwrap_or(f64::NAN),
                        delta_gantry_angle: None,
                        nominal_energy: String::new(),
                        dose_rate: property_text(segment_data, "DoseRate")
                            .and_then(|value| value.parse::<f64>().ok()),
                        collimator_angle: property_text(segment_data, "CollimatorAngle")
                            .and_then(|value| value.parse::<f64>().ok()),
                        jaw_positions: property_array_values(segment, "JawPositions"),
                        leaf_positions: if mlc_geometry.is_some() {
                            property_array_values(segment, "LeafPositions")
                        } else {
                            Vec::new()
                        },
                    });
                }

                beams.push(RayStationBeam {
                    name: property_text(beam_data, "Name").unwrap_or_default(),
                    description: property_text(beam_data, "Description").unwrap_or_default(),
                    modality: "Photons".to_string(),
                    machine_reference_machine_name: machine_name,
                    machine_reference_version_timestamp: machine_version_timestamp
                        .clone()
                        .unwrap_or_default(),
                    machine_reference_commissioning_time: machine_version_timestamp
                        .unwrap_or_default(),
                    machine_reference_energy: energy,
                    beam_number: property_text(beam_data, "BeamNumber")
                        .and_then(|value| value.parse::<i64>().ok()),
                    monitor_units: property_text(beam_data, "BeamMU")
                        .and_then(|value| value.parse::<f64>().ok()),
                    gantry_angle: property_text(beam_data, "GantryAngle")
                        .and_then(|value| value.parse::<f64>().ok()),
                    arc_stop_gantry_angle: property_text(beam_data, "ArcStopGantryAngle")
                        .and_then(|value| value.parse::<f64>().ok()),
                    couch_angle: property_text(beam_data, "CouchAngle")
                        .and_then(|value| value.parse::<f64>().ok()),
                    collimator_angle: property_text(beam_data, "InitialCollimatorAngle")
                        .and_then(|value| value.parse::<f64>().ok()),
                    delivery_technique: property_text(beam_data, "DeliveryTechnique")
                        .unwrap_or_default(),
                    arc_rotation_direction: property_text(beam_data, "ArcRotationDirection")
                        .unwrap_or_default(),
                    patient_position: property_text(beam_data, "PatientPosition")
                        .unwrap_or_default(),
                    isocenter_mm: isocenter_mm.clone(),
                    machine_reference_payload: Vec::new(),
                    control_points,
                    dose_points: Vec::new(),
                    ..RayStationBeam::default()
                });
            }
        }

        // Plan dose linkage: RadiationSet -> FractionDose -> DoseValues.
        let dose_values_id = single_property_object(radiation_set, "FractionDose")
            .and_then(|fraction_dose| single_property_object(fraction_dose, "DoseValues"))
            .and_then(composite_object_id);

        if let (Some(dose_values_id), Some(grid)) = (dose_values_id, &dose_grid) {
            let distribution_id = single_property_object(radiation_set, "FractionDose")
                .and_then(composite_object_id)
                .unwrap_or(dose_values_id);
            if let Some(fraction_dose) = single_property_object(radiation_set, "FractionDose") {
                let dose_data_entry = single_property_object(fraction_dose, "DoseValues")
                    .and_then(|object| data_object(object))
                    .and_then(|data| binary_data_location(data, "DoseData"))
                    .unwrap_or_default();
                let payload_size = single_property_object(fraction_dose, "DoseValues")
                    .and_then(|object| data_object(object))
                    .and_then(|data| binary_data_size(data, "DoseData"))
                    .unwrap_or(0);
                dose_values.push(LegacyDoseValue {
                    values: RayStationDoseValues {
                        id: dose_values_id,
                        linked_dose_distribution_id: Some(distribution_id),
                        payload_size_bytes: payload_size,
                        decoded_f64_count: 0,
                        uses_snappy: false,
                        decoded_f64_values: Vec::new(),
                    },
                    payload_entry: dose_data_entry,
                });
                dose_distributions.push(RayStationDoseDistribution {
                    id: distribution_id,
                    parent_distribution_id: None,
                    radiation_set_id: Some(radiation_set_id),
                    treatment_setup_id: None,
                    beam_id: None,
                    dose_on_examination_id: None,
                    deformation_registration_id: None,
                    fraction_number: None,
                    grid_id: Some(grid.id),
                });
            }
        }

        plans.push(LegacyPlan {
            treatment_plan: RayStationTreatmentPlan {
                name,
                dicom_plan_label,
                plan_intent,
                frame_of_reference: frame_of_reference.clone(),
                radiation_set_id: Some(radiation_set_id),
                prescriptions,
                beams,
                ..RayStationTreatmentPlan::default()
            },
        });
    }

    Ok(LegacyCase {
        application_version,
        patient,
        examinations,
        image_stacks,
        rois,
        plans,
        machine_summaries,
        mlc_geometry,
        dose_grid,
        dose_distributions,
        dose_values,
        binary_rois,
    })
}

fn normalize_legacy_iso_date(value: &str) -> String {
    let trimmed = value.trim().trim_matches('\'');
    // "2012-01-01T00:00:00.0000000" -> "2012-01-01"
    trimmed.split('T').next().unwrap_or(trimmed).to_string()
}

fn parse_legacy_contour(contour_object: Node<'_, '_>) -> Option<RayStationRoiContour> {
    let data = data_object(contour_object)?;
    let contour_data = data.descendants().find(|node| {
        node.is_element()
            && node.has_tag_name("Property")
            && node.attribute("Name") == Some("ContourData")
    })?;

    let mut points_mm = Vec::new();
    for item in contour_data
        .descendants()
        .filter(|node| node.is_element() && node.has_tag_name("Item"))
    {
        let text = item.text().unwrap_or_default().trim().to_string();
        if let Some((x, y, z)) = parse_point3_text(&text) {
            points_mm.extend_from_slice(&[x * 10.0, y * 10.0, z * 10.0]);
        }
    }
    if points_mm.is_empty() {
        return None;
    }
    let line_type = property_text(data, "LineType").unwrap_or_default();
    let is_closed = property_text(data, "IsClosed")
        .map(|value| value.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    Some(RayStationRoiContour {
        points_mm,
        line_type,
        is_closed,
        decode_mode: RayStationContourDecodeMode::SourcePoint3,
        source_point_count: None,
        source_slot_count: None,
        source_byte_len: 0,
        source_family_signature: "legacy-xml-point".to_string(),
    })
}

// ---------------------------------------------------------------------------
// Mapping to the shared model
// ---------------------------------------------------------------------------

pub fn read_legacy_summary(
    archive_path: &Path,
) -> Result<Option<RayStationArchiveSummary>, String> {
    if !has_legacy_layout(archive_path)? {
        return Ok(None);
    }

    let mut zip = open_zip(archive_path)?;
    let header_text = read_zip_entry_text(&mut zip, FILE_HEADER_ENTRY)?;
    let mainfile_text = read_zip_entry_text(&mut zip, MAIN_FILE_ENTRY)?;

    let header = parse_legacy_file_header(&header_text)?;

    if header.kind == LegacyArchiveKind::Machine {
        let LegacyMachine {
            application_version,
            machine,
            ..
        } = parse_legacy_machine_mainfile(&mainfile_text)?;
        return Ok(Some(RayStationArchiveSummary {
            archive_path: archive_path.to_path_buf(),
            application_version,
            archive_type: "Machine".to_string(),
            patient: RayStationPatientHeader::default(),
            plans: Vec::new(),
            machine_summaries: vec![machine],
            imaging_systems: Vec::new(),
            template_summaries: Vec::new(),
            payloads: vec![RayStationPayloadRef {
                name: MAIN_FILE_ENTRY.to_string(),
                domain_model_id: MAIN_FILE_ENTRY.to_string(),
                internal_path: MAIN_FILE_ENTRY.to_string(),
                dialect: LEGACY_DIALECT.to_string(),
            }],
        }));
    }

    let case = parse_legacy_mainfile(&mainfile_text)?;

    let summary = RayStationArchiveSummary {
        archive_path: archive_path.to_path_buf(),
        application_version: case.application_version,
        archive_type: "Patient".to_string(),
        patient: RayStationPatientHeader {
            display_name: header.patient_name,
            patient_id: header.patient_id,
            gender: case.patient.gender.clone(),
            date_of_birth: header.birth_date,
            body_site: case.patient.body_site.clone(),
            physician: case.patient.physician.clone(),
            family_name: String::new(),
            given_name: String::new(),
        },
        plans: header
            .plans
            .iter()
            .map(|name| RayStationPlanHeader {
                display_name: name.clone(),
                approval_status: String::new(),
                last_modified: String::new(),
                is_approved: false,
            })
            .collect(),
        machine_summaries: case.machine_summaries,
        imaging_systems: Vec::new(),
        template_summaries: Vec::new(),
        payloads: vec![RayStationPayloadRef {
            name: MAIN_FILE_ENTRY.to_string(),
            domain_model_id: MAIN_FILE_ENTRY.to_string(),
            internal_path: MAIN_FILE_ENTRY.to_string(),
            dialect: LEGACY_DIALECT.to_string(),
        }],
    };

    Ok(Some(summary))
}

pub fn read_legacy_case_metadata(
    archive_path: &Path,
) -> Result<Option<RayStationCaseMetadata>, String> {
    let Some(archive) = read_legacy_summary(archive_path)? else {
        return Ok(None);
    };

    let mut zip = open_zip(archive_path)?;
    let mainfile_text = read_zip_entry_text(&mut zip, MAIN_FILE_ENTRY)?;
    let case = parse_legacy_mainfile(&mainfile_text)?;

    // First image stack's slice positions drive binary-mask contour placement
    // on the exported CT slices.
    let slice_positions_cm = case
        .image_stacks
        .iter()
        .filter_map(|stack| stack.slice_positions_entry.as_deref())
        .next()
        .and_then(|entry| read_zip_entry_bytes(&mut zip, entry).ok())
        .and_then(|bytes| decode_legacy_payload(&bytes).ok())
        .and_then(|values| first_double_array(&values).map(<[f64]>::to_vec))
        .unwrap_or_default();

    let treatment_plans = case
        .plans
        .into_iter()
        .map(|plan| plan.treatment_plan)
        .collect::<Vec<_>>();
    let dose_grids = case.dose_grid.into_iter().collect::<Vec<_>>();
    let dose_distributions = case.dose_distributions;
    let dose_values = case
        .dose_values
        .into_iter()
        .map(|entry| {
            let mut values = entry.values;
            if !entry.payload_entry.is_empty() {
                if let Ok(bytes) = read_zip_entry_bytes(&mut zip, &entry.payload_entry) {
                    let decoded = decode_legacy_dose_f32_payload(&bytes);
                    values.decoded_f64_count = decoded.len();
                    values.decoded_f64_values = decoded;
                }
            }
            values
        })
        .collect::<Vec<_>>();

    let mut rois = case.rois;
    for binary_roi in &case.binary_rois {
        let contours = build_binary_roi_contours(binary_roi, &slice_positions_cm);
        if let Some(roi) = rois
            .iter_mut()
            .find(|roi| roi.roi_number == binary_roi.roi_number)
        {
            roi.contours.extend(contours);
        }
    }

    let metadata = RayStationCaseMetadata {
        archive,
        patient: Some(case.patient),
        examinations: case.examinations,
        image_stacks: case
            .image_stacks
            .into_iter()
            .map(|image_stack| image_stack.stack)
            .collect(),
        rois,
        dose_distributions,
        dose_grids,
        dose_values,
        raw_dose_value_row_count: None,
        mlc_geometries: case.mlc_geometry.into_iter().collect(),
        treatment_plans,
        frame_of_reference_registrations: Vec::new(),
        structure_registrations: Vec::new(),
    };

    Ok(Some(metadata))
}

/// Projects a decoded binary ROI mask onto the exported CT slices, producing
/// one closed planar contour per CT slice that intersects the mask's z-range.
fn build_binary_roi_contours(
    binary_roi: &LegacyBinaryRoi,
    slice_positions_cm: &[f64],
) -> Vec<RayStationRoiContour> {
    let [nx, ny, nz] = binary_roi.dimensions;
    if nx == 0
        || ny == 0
        || nz == 0
        || binary_roi.corner_cm.len() < 3
        || binary_roi.voxel_size_cm.len() < 3
    {
        return Vec::new();
    }
    let (corner_x, corner_y, corner_z) = (
        binary_roi.corner_cm[0],
        binary_roi.corner_cm[1],
        binary_roi.corner_cm[2],
    );
    let (voxel_x, voxel_y, voxel_z) = (
        binary_roi.voxel_size_cm[0],
        binary_roi.voxel_size_cm[1],
        binary_roi.voxel_size_cm[2],
    );
    if voxel_z <= 0.0 {
        return Vec::new();
    }

    let mut contours = Vec::new();
    let mut last_mask_z = None;
    for &z_cm in slice_positions_cm {
        let mask_z_float = (z_cm - corner_z) / voxel_z;
        if mask_z_float < -0.5 || mask_z_float >= nz as f64 - 0.5 {
            continue;
        }
        let mask_z = mask_z_float.round() as usize;
        if last_mask_z == Some(mask_z) {
            continue;
        }
        last_mask_z = Some(mask_z);

        let slice_start = mask_z * ny * nx;
        let slice = &binary_roi.mask[slice_start..slice_start + ny * nx];
        for loop_points in extract_mask_contour_loops(slice, nx, ny) {
            let mut points_mm = Vec::with_capacity(loop_points.len() * 3);
            for (px, py) in loop_points {
                let x_mm = (corner_x + px * voxel_x) * 10.0;
                let y_mm = (corner_y + py * voxel_y) * 10.0;
                points_mm.extend_from_slice(&[x_mm, y_mm, z_cm * 10.0]);
            }
            if points_mm.len() >= 9 {
                contours.push(RayStationRoiContour {
                    points_mm,
                    line_type: "Contour".to_string(),
                    is_closed: true,
                    decode_mode: RayStationContourDecodeMode::SourcePoint3,
                    source_point_count: None,
                    source_slot_count: None,
                    source_byte_len: 0,
                    source_family_signature: "legacy-binary-roi".to_string(),
                });
            }
        }
    }
    contours
}

/// Decodes a raw little-endian `f32` dose payload into `f64` values in source
/// order (x-fastest for the observed legacy layout).
fn decode_legacy_dose_f32_payload(bytes: &[u8]) -> Vec<f64> {
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|chunk| f64::from(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]])))
        .collect()
}

// ---------------------------------------------------------------------------
// Image payload resolution
// ---------------------------------------------------------------------------

pub fn resolve_legacy_image_payload(
    archive_path: &Path,
    image_stack: &RayStationImageStack,
) -> Result<ResolvedRayStationImagePayload, String> {
    let mut zip = open_zip(archive_path)?;
    let mainfile_text = read_zip_entry_text(&mut zip, MAIN_FILE_ENTRY)?;
    let case = parse_legacy_mainfile(&mainfile_text)?;

    let matching = case
        .image_stacks
        .iter()
        .find(|entry| &entry.stack == image_stack)
        .ok_or_else(|| "matching legacy ImageStack not found in MainFile.xml".to_string())?;

    let pixel_data = if matching.pixel_data_entry.is_empty() {
        Vec::new()
    } else {
        read_zip_entry_bytes(&mut zip, &matching.pixel_data_entry)?
    };

    let slice_positions_cm = match matching.slice_positions_entry.as_deref() {
        Some(entry) => {
            let bytes = read_zip_entry_bytes(&mut zip, entry)?;
            let values = decode_legacy_payload(&bytes)?;
            first_double_array(&values).unwrap_or_default().to_vec()
        }
        None => Vec::new(),
    };

    let slice_uids = match matching.slice_uids_entry.as_deref() {
        Some(entry) => {
            let bytes = read_zip_entry_bytes(&mut zip, entry)?;
            let values = decode_legacy_payload(&bytes)?;
            first_string_array(&values).unwrap_or_default().to_vec()
        }
        None => Vec::new(),
    };

    let template = match matching.dicom_dataset_entry.as_deref() {
        Some(entry) => {
            let bytes = read_zip_entry_bytes(&mut zip, entry)?;
            let values = decode_legacy_payload(&bytes)?;
            first_byte_array(&values)
                .and_then(try_gzip_decompress)
                .and_then(|decompressed| extract_legacy_dicom_template(&decompressed))
                .unwrap_or_default()
        }
        None => LegacyDicomTemplate::default(),
    };

    let slice_count = if !slice_positions_cm.is_empty() {
        slice_positions_cm.len()
    } else if !slice_uids.is_empty() {
        slice_uids.len()
    } else {
        0
    };

    let (rows, columns) = if image_stack.dimensions.len() >= 2 {
        (
            image_stack.dimensions[0] as usize,
            image_stack.dimensions[1] as usize,
        )
    } else {
        (0, 0)
    };

    let shape = DicomDatasetShape {
        modality: "CT".to_string(),
        rows,
        columns,
        frames: 1,
        samples_per_pixel: 1,
        bits_allocated: 16,
    };

    let bytes_per_slice = rows
        .checked_mul(columns)
        .and_then(|value| value.checked_mul(2));
    let expected_total = bytes_per_slice.and_then(|value| value.checked_mul(slice_count));
    if let Some(expected_total) = expected_total {
        if pixel_data.len() != expected_total {
            return Err(format!(
                "legacy PixelData payload has {} bytes, expected {} for {} slices of {}x{} Int16",
                pixel_data.len(),
                expected_total,
                slice_count,
                rows,
                columns
            ));
        }
    }

    let mut slice_datasets = Vec::with_capacity(slice_count);
    for index in 0..slice_count {
        let instance_uid = slice_uids.get(index).cloned().unwrap_or_default();
        let slice_position_cm = slice_positions_cm.get(index).copied().unwrap_or_default();
        let dataset = build_legacy_slice_dataset(
            image_stack,
            &template,
            index,
            &instance_uid,
            slice_position_cm,
            slice_positions_cm.first().copied().unwrap_or_default(),
        )?;
        slice_datasets.push(dataset);
    }

    Ok(ResolvedRayStationImagePayload {
        slice_datasets,
        pixel_data,
        shape,
    })
}

#[derive(Clone, Debug, Default)]
struct LegacyDicomTemplate {
    study_instance_uid: String,
    series_instance_uid: String,
    frame_of_reference_uid: String,
    study_date: String,
    study_time: String,
    manufacturer: String,
    manufacturer_model_name: String,
}

fn extract_legacy_dicom_template(decompressed: &[u8]) -> Option<LegacyDicomTemplate> {
    let dicm_offset = find_bytes(decompressed, b"DICM")?;
    let data = &decompressed[dicm_offset + 4..];

    let template = LegacyDicomTemplate {
        study_instance_uid: extract_legacy_dicom_text(data, 0x0020, 0x000D, b"UI"),
        series_instance_uid: extract_legacy_dicom_text(data, 0x0020, 0x000E, b"UI"),
        frame_of_reference_uid: extract_legacy_dicom_text(data, 0x0020, 0x0052, b"UI"),
        study_date: extract_legacy_dicom_text(data, 0x0008, 0x0020, b"DA"),
        study_time: extract_legacy_dicom_text(data, 0x0008, 0x0030, b"TM"),
        manufacturer: extract_legacy_dicom_text(data, 0x0008, 0x0070, b"LO"),
        manufacturer_model_name: extract_legacy_dicom_text(data, 0x0008, 0x1090, b"LO"),
    };

    if template.study_instance_uid.is_empty() && template.frame_of_reference_uid.is_empty() {
        return None;
    }
    Some(template)
}

fn extract_legacy_dicom_text(data: &[u8], group: u16, element: u16, vr: &[u8]) -> String {
    let mut pattern = Vec::with_capacity(6);
    pattern.extend_from_slice(&group.to_le_bytes());
    pattern.extend_from_slice(&element.to_le_bytes());
    pattern.extend_from_slice(vr);

    for start in 0..data.len().saturating_sub(8) {
        if data.get(start..start + 6) != Some(pattern.as_slice()) {
            continue;
        }
        let length = u16::from_le_bytes([data[start + 6], data[start + 7]]) as usize;
        if let Some(value) = data.get(start + 8..start + 8 + length) {
            return String::from_utf8_lossy(value)
                .trim_matches(['\0', ' '])
                .to_string();
        }
    }
    String::new()
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn build_legacy_slice_dataset(
    image_stack: &RayStationImageStack,
    template: &LegacyDicomTemplate,
    slice_index: usize,
    instance_uid: &str,
    slice_position_cm: f64,
    first_slice_position_cm: f64,
) -> Result<Vec<u8>, String> {
    let mut object = InMemDicomObject::new_empty();

    put_text(&mut object, tags::SOP_CLASS_UID, VR::UI, CT_SOP_CLASS_UID);
    put_text(&mut object, tags::SOP_INSTANCE_UID, VR::UI, instance_uid);
    put_text(
        &mut object,
        tags::INSTANCE_NUMBER,
        VR::IS,
        &(slice_index + 1).to_string(),
    );
    put_text(
        &mut object,
        tags::STUDY_INSTANCE_UID,
        VR::UI,
        &template.study_instance_uid,
    );
    put_text(
        &mut object,
        tags::SERIES_INSTANCE_UID,
        VR::UI,
        &template.series_instance_uid,
    );
    put_text(
        &mut object,
        tags::FRAME_OF_REFERENCE_UID,
        VR::UI,
        &template.frame_of_reference_uid,
    );
    if !template.study_date.is_empty() {
        put_text(&mut object, tags::STUDY_DATE, VR::DA, &template.study_date);
    }
    if !template.study_time.is_empty() {
        put_text(&mut object, tags::STUDY_TIME, VR::TM, &template.study_time);
    }
    if !template.manufacturer.is_empty() {
        put_text(
            &mut object,
            tags::MANUFACTURER,
            VR::LO,
            &template.manufacturer,
        );
    }
    if !template.manufacturer_model_name.is_empty() {
        put_text(
            &mut object,
            tags::MANUFACTURER_MODEL_NAME,
            VR::LO,
            &template.manufacturer_model_name,
        );
    }

    // Geometry.
    let image_position =
        legacy_image_position_patient(image_stack, slice_position_cm, first_slice_position_cm);
    let position_text = image_position
        .iter()
        .map(|value| format!("{:.6}", value))
        .collect::<Vec<_>>()
        .join("\\");
    put_text(
        &mut object,
        tags::IMAGE_POSITION_PATIENT,
        VR::DS,
        &position_text,
    );
    put_text(
        &mut object,
        tags::SLICE_LOCATION,
        VR::DS,
        &format!("{:.6}", image_position.get(2).copied().unwrap_or(0.0)),
    );

    let orientation = legacy_image_orientation(image_stack);
    if orientation.len() == 6 {
        let orientation_text = orientation
            .iter()
            .map(|value| format!("{:.6}", value))
            .collect::<Vec<_>>()
            .join("\\");
        put_text(
            &mut object,
            tags::IMAGE_ORIENTATION_PATIENT,
            VR::DS,
            &orientation_text,
        );
    }

    if image_stack.pixel_size_mm.len() >= 2 {
        put_text(
            &mut object,
            tags::PIXEL_SPACING,
            VR::DS,
            &format!(
                "{:.6}\\{:.6}",
                image_stack.pixel_size_mm[0], image_stack.pixel_size_mm[1]
            ),
        );
    }

    let slice_thickness = legacy_slice_thickness_mm(image_stack);
    if slice_thickness > 0.0 {
        put_text(
            &mut object,
            tags::SLICE_THICKNESS,
            VR::DS,
            &format!("{:.6}", slice_thickness),
        );
    }

    // Pixel value interpretation (Int16 CT).
    put_u16(&mut object, tags::BITS_ALLOCATED, VR::US, 16);
    put_u16(&mut object, tags::BITS_STORED, VR::US, 16);
    put_u16(&mut object, tags::HIGH_BIT, VR::US, 15);
    put_u16(&mut object, tags::PIXEL_REPRESENTATION, VR::US, 1);
    put_text(&mut object, tags::RESCALE_INTERCEPT, VR::DS, "0");
    put_text(&mut object, tags::RESCALE_SLOPE, VR::DS, "1");

    let file_object = object
        .with_meta(
            FileMetaTableBuilder::new()
                .transfer_syntax(uids::EXPLICIT_VR_LITTLE_ENDIAN)
                .media_storage_sop_class_uid(CT_SOP_CLASS_UID)
                .media_storage_sop_instance_uid(if instance_uid.is_empty() {
                    format!("1.2.826.0.1.3680043.8.176.1.{}.1", slice_index)
                } else {
                    instance_uid.to_string()
                })
                .implementation_class_uid(LEGACY_IMPLEMENTATION_CLASS_UID),
        )
        .map_err(|error| format!("failed to build legacy slice meta: {}", error))?;

    let mut output = Vec::new();
    file_object
        .write_all(&mut output)
        .map_err(|error| format!("failed to serialize legacy slice dataset: {}", error))?;
    Ok(output)
}

fn legacy_image_position_patient(
    image_stack: &RayStationImageStack,
    slice_position_cm: f64,
    first_slice_position_cm: f64,
) -> Vec<f64> {
    if image_stack.corner_mm.len() != 3 {
        return Vec::new();
    }
    let delta_mm = (slice_position_cm - first_slice_position_cm) * 10.0;
    let pixel_x = image_stack.pixel_size_mm.first().copied().unwrap_or(0.0) / 2.0;
    let pixel_y = image_stack.pixel_size_mm.get(1).copied().unwrap_or(0.0) / 2.0;
    let row_direction = image_stack.row_direction.as_slice();
    let column_direction = image_stack.column_direction.as_slice();
    let slice_direction = image_stack.slice_direction.as_slice();

    let mut position = Vec::with_capacity(3);
    for axis in 0..3 {
        let row = row_direction.get(axis).copied().unwrap_or(0.0);
        let column = column_direction.get(axis).copied().unwrap_or(0.0);
        let slice = slice_direction.get(axis).copied().unwrap_or(0.0);
        position.push(
            image_stack.corner_mm[axis] + row * pixel_x + column * pixel_y + slice * delta_mm,
        );
    }
    position
}

fn legacy_image_orientation(image_stack: &RayStationImageStack) -> Vec<f64> {
    let mut orientation = Vec::with_capacity(6);
    orientation.extend_from_slice(&image_stack.row_direction);
    orientation.extend_from_slice(&image_stack.column_direction);
    orientation
}

fn legacy_slice_thickness_mm(image_stack: &RayStationImageStack) -> f64 {
    let positions = &image_stack.slice_positions_cm;
    if positions.len() >= 2 {
        let first = positions.first().copied().unwrap_or(0.0);
        let second = positions.get(1).copied().unwrap_or(first);
        return ((second - first) * 10.0).abs();
    }
    0.0
}

fn put_text(object: &mut InMemDicomObject, tag: dicom_core::Tag, vr: VR, value: &str) {
    if value.trim().is_empty() {
        return;
    }
    object.put(DataElement::new(
        tag,
        vr,
        PrimitiveValue::from(value.to_string()),
    ));
}

fn put_u16(object: &mut InMemDicomObject, tag: dicom_core::Tag, vr: VR, value: u16) {
    object.put(DataElement::new(tag, vr, PrimitiveValue::from(value)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_legacy_primitive_and_string_payloads() {
        let mut bytes = Vec::new();
        // BinaryFormatter stream header.
        bytes.extend_from_slice(&[0x00]);
        bytes.extend_from_slice(&1i32.to_le_bytes());
        bytes.extend_from_slice(&(-1i32).to_le_bytes());
        bytes.extend_from_slice(&1i32.to_le_bytes());
        bytes.extend_from_slice(&0i32.to_le_bytes());
        // double[2]
        bytes.push(15);
        bytes.extend_from_slice(&1i32.to_le_bytes());
        bytes.extend_from_slice(&2i32.to_le_bytes());
        bytes.push(6);
        bytes.extend_from_slice(&0.5f64.to_le_bytes());
        bytes.extend_from_slice(&1.5f64.to_le_bytes());
        // int32[1]
        bytes.push(15);
        bytes.extend_from_slice(&2i32.to_le_bytes());
        bytes.extend_from_slice(&1i32.to_le_bytes());
        bytes.push(8);
        bytes.extend_from_slice(&42i32.to_le_bytes());
        // string[1] ("abc")
        bytes.push(17);
        bytes.extend_from_slice(&3i32.to_le_bytes());
        bytes.extend_from_slice(&1i32.to_le_bytes());
        bytes.push(6);
        bytes.extend_from_slice(&4i32.to_le_bytes());
        bytes.push(3);
        bytes.extend_from_slice(b"abc");
        // MessageEnd
        bytes.push(11);

        let values = decode_legacy_payload(&bytes).unwrap();
        assert_eq!(
            values,
            vec![
                LegacyPayloadValue::DoubleArray(vec![0.5, 1.5]),
                LegacyPayloadValue::Int32Array(vec![42]),
                LegacyPayloadValue::StringArray(vec!["abc".to_string()]),
            ]
        );
    }

    #[test]
    fn parses_legacy_file_header() {
        let header = r#"<?xml version="1.0"?>
<PatientArchiveInformationHeader>
  <PatientID>P123</PatientID>
  <PatientName>Doe^Jane</PatientName>
  <PatientBirthDate>01/02/2012 00:00:00</PatientBirthDate>
  <Plans>
    <string>plan_a</string>
    <string>plan_b</string>
  </Plans>
</PatientArchiveInformationHeader>"#;
        let parsed = parse_legacy_file_header(header).unwrap();
        assert_eq!(parsed.patient_id, "P123");
        assert_eq!(parsed.patient_name, "Doe^Jane");
        assert_eq!(parsed.birth_date, "2012-01-02");
        assert_eq!(
            parsed.plans,
            vec!["plan_a".to_string(), "plan_b".to_string()]
        );
    }

    #[test]
    fn parses_legacy_machine_file_header() {
        let header = r#"<?xml version="1.0"?>
<MachineArchiveInformationHeader>
  <Name>IAEA1540_6,10,18</Name>
  <Version />
  <CommissionTime>0001-01-01T00:00:00</CommissionTime>
</MachineArchiveInformationHeader>"#;
        let parsed = parse_legacy_file_header(header).unwrap();
        assert_eq!(parsed.kind, LegacyArchiveKind::Machine);
        assert_eq!(parsed.machine_name, "IAEA1540_6,10,18");
        assert_eq!(parsed.commission_time, "0001-01-01T00:00:00");
    }

    #[test]
    fn parses_legacy_machine_mainfile() {
        let xml = r#"<SerializedModelData>
  <Property Name="SoftwareVersion">'2.5.0.118'</Property>
  <CompositeObject TypeName="Linac">
    <Data><DataObject TypeName="LinacData_"><Properties>
      <Property Name="Name">'IAEA1540_6,10,18'</Property>
      <Property Name="SourceAxisDistance">100</Property>
      <Property Name="MaxDoseRate">600</Property>
      <Property Name="ReferenceFieldSize">Point[X=10 Y=10]</Property>
      <Property Name="IsCommissioned">False</Property>
    </Properties></DataObject></Data>
  </CompositeObject>
  <CompositeObject TypeName="PhotonBeamQuality">
    <Data><DataObject TypeName="PhotonBeamQualityData_"><Properties>
      <Property Name="NominalEnergy">6</Property>
    </Properties></DataObject></Data>
  </CompositeObject>
  <CompositeObject TypeName="PhotonBeamQuality">
    <Data><DataObject TypeName="PhotonBeamQualityData_"><Properties>
      <Property Name="NominalEnergy">18</Property>
    </Properties></DataObject></Data>
  </CompositeObject>
  <CompositeObject TypeName="PhotonBeamQuality">
    <Data><DataObject TypeName="PhotonBeamQualityData_"><Properties>
      <Property Name="NominalEnergy">10</Property>
    </Properties></DataObject></Data>
  </CompositeObject>
  <CompositeObject TypeName="Mlc">
    <Data><DataObject TypeName="MlcData_"><Properties>
      <Property Name="LeafYCenterPositions"><Array Length="2"><Item Index="0">-0.5</Item><Item Index="1">0.5</Item></Array></Property>
      <Property Name="LeafWidths"><Array Length="2"><Item Index="0">1</Item><Item Index="1">1</Item></Array></Property>
    </Properties></DataObject></Data>
  </CompositeObject>
  <CompositeObject TypeName="Jaws">
    <Data><DataObject TypeName="JawsData_"><Properties>
      <Property Name="LeftRightJawType">AsymmetricX</Property>
      <Property Name="TopBottomJawType">AsymmetricY</Property>
      <Property Name="MaxRightJawPos">20</Property>
      <Property Name="MinRightJawPos">-12.5</Property>
      <Property Name="MaxBottomJawPos">20</Property>
      <Property Name="MinBottomJawPos">0</Property>
      <Property Name="MlcReplacesJaw">False</Property>
    </Properties></DataObject></Data>
  </CompositeObject>
  <CompositeObject TypeName="DoseCurve"><Data><DataObject TypeName="DoseCurveData_"/></Data></CompositeObject>
  <CompositeObject TypeName="DoseCurve"><Data><DataObject TypeName="DoseCurveData_"/></Data></CompositeObject>
  <CompositeObject TypeName="OutputFactor"><Data><DataObject TypeName="OutputFactorData_"/></Data></CompositeObject>
</SerializedModelData>"#;
        let machine = parse_legacy_machine_mainfile(xml).unwrap();
        assert_eq!(machine.application_version, "2.5.0.118");
        assert_eq!(machine.machine.machine_name, "IAEA1540_6,10,18");
        assert_eq!(machine.machine.machine_type, "LINAC");
        assert_eq!(
            machine.machine.beam_qualities,
            vec!["6".to_string(), "10".to_string(), "18".to_string()]
        );
        assert_eq!(machine.source_axis_distance_cm, 100.0);
        assert_eq!(machine.max_dose_rate, 600.0);
        assert_eq!(machine.reference_field_size_cm, [10.0, 10.0]);
        assert!(!machine.is_commissioned);
        let mlc = machine.mlc.expect("MLC geometry");
        assert_eq!(mlc.number_of_leaf_pairs, 2);
        assert_eq!(mlc.leaf_center_positions_cm, vec![-0.5, 0.5]);
        assert_eq!(mlc.leaf_widths_cm, vec![1.0, 1.0]);
        assert_eq!(machine.jaws.left_right_jaw_type, "AsymmetricX");
        assert_eq!(machine.jaws.max_right_jaw_pos_cm, 20.0);
        assert_eq!(machine.jaws.min_right_jaw_pos_cm, -12.5);
        assert_eq!(machine.dose_curve_count, 2);
        assert_eq!(machine.output_factor_count, 1);
    }

    #[test]
    fn parses_point3_text() {
        assert_eq!(
            parse_point3_text("Point[X=1 Y=-2 Z=3.5]"),
            Some((1.0, -2.0, 3.5))
        );
        assert_eq!(parse_point3_text("Point[X=1 Y=2]"), None);
        assert_eq!(
            parse_point2_text("Point[X=512 Y=512]"),
            Some((512.0, 512.0))
        );
    }

    #[test]
    fn parses_machine_reference_text() {
        let (name, time, energy) = parse_machine_reference(
            "MachineReference[MachineName=1540-SWD CommissioningTime=634768473080000000 Energy=6]",
        );
        assert_eq!(name, "1540-SWD");
        assert_eq!(time, "634768473080000000");
        assert_eq!(energy, "6");
    }

    #[test]
    fn flattens_nested_legacy_leaf_position_arrays() {
        let xml = r#"<CompositeObject TypeName="Segment">
  <Data>
    <DataObject TypeName="SegmentData_">
      <Properties>
        <Property Name="LeafPositions" PropertyId="1195">
          <Array Length="2">
            <Item Index="0"><Array Length="2"><Item Index="0">-0.3</Item><Item Index="1">0.3</Item></Array></Item>
            <Item Index="1"><Array Length="2"><Item Index="0">1.0</Item><Item Index="1">2.0</Item></Array></Item>
          </Array>
        </Property>
      </Properties>
    </DataObject>
  </Data>
</CompositeObject>"#;
        let document = roxmltree::Document::parse(xml).unwrap();
        let root = document.root_element();
        let values = property_array_values(root, "LeafPositions");
        assert_eq!(values, vec![-0.3, 0.3, 1.0, 2.0]);
    }

    #[test]
    fn extracts_dicom_template_from_explicit_vr_dataset() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"prefix-DICM");
        // (0020,000D) UI len 3 -> "abc"
        bytes.extend_from_slice(&0x0020u16.to_le_bytes());
        bytes.extend_from_slice(&0x000Du16.to_le_bytes());
        bytes.extend_from_slice(b"UI");
        bytes.extend_from_slice(&3u16.to_le_bytes());
        bytes.extend_from_slice(b"abc");
        // (0020,000E) UI len 4 -> "defg"
        bytes.extend_from_slice(&0x0020u16.to_le_bytes());
        bytes.extend_from_slice(&0x000Eu16.to_le_bytes());
        bytes.extend_from_slice(b"UI");
        bytes.extend_from_slice(&4u16.to_le_bytes());
        bytes.extend_from_slice(b"defg");
        // (0020,0052) UI len 2 -> "hi"
        bytes.extend_from_slice(&0x0020u16.to_le_bytes());
        bytes.extend_from_slice(&0x0052u16.to_le_bytes());
        bytes.extend_from_slice(b"UI");
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(b"hi");

        let template = extract_legacy_dicom_template(&bytes).expect("template should decode");
        assert_eq!(template.study_instance_uid, "abc");
        assert_eq!(template.series_instance_uid, "defg");
        assert_eq!(template.frame_of_reference_uid, "hi");
    }

    #[test]
    fn decodes_packed_binary_mask_rle_and_threshold() {
        // [count=2][value=0][count=1][value=200][count=1][value=129]
        let packed = [2u8, 0u8, 1u8, 200u8, 1u8, 129u8];
        let mask = decode_packed_binary_mask(&packed, 4);
        assert_eq!(mask, vec![false, false, true, true]);
    }

    #[test]
    fn converts_net_ticks_to_datetime() {
        // Legacy IAEA1540 machine commissioning time in .NET ticks.
        assert_eq!(
            net_ticks_to_datetime("634768473080000000").as_deref(),
            Some("2012-07-02 17:35:08")
        );
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(15_523), (2012, 7, 2));
    }

    #[test]
    fn decodes_packed_binary_mask_respects_expected_voxel_limit() {
        // Encoded run is larger than the requested voxel count.
        let packed = [5u8, 200u8];
        let mask = decode_packed_binary_mask(&packed, 3);
        assert_eq!(mask, vec![true, true, true]);
    }

    #[test]
    fn extracts_contour_loop_from_filled_block() {
        // A 4x4 slice with a 2x2 filled interior must yield one closed loop
        // tracing the block boundary at edge midpoints. The block spans
        // x=1..=2, y=1..=2, so the traced border spans 0.5..=2.5 on each axis
        // with eight midpoint vertices.
        let mut slice = vec![false; 4 * 4];
        for &(x, y) in &[(1, 1), (2, 1), (1, 2), (2, 2)] {
            slice[y * 4 + x] = true;
        }
        let loops = extract_mask_contour_loops(&slice, 4, 4);
        assert_eq!(loops.len(), 1);
        assert_eq!(loops[0].len(), 8);
        let min_x = loops[0].iter().map(|p| p.0).fold(f64::INFINITY, f64::min);
        let max_x = loops[0]
            .iter()
            .map(|p| p.0)
            .fold(f64::NEG_INFINITY, f64::max);
        let min_y = loops[0].iter().map(|p| p.1).fold(f64::INFINITY, f64::min);
        let max_y = loops[0]
            .iter()
            .map(|p| p.1)
            .fold(f64::NEG_INFINITY, f64::max);
        assert!((min_x - 0.5).abs() < 1e-9);
        assert!((max_x - 2.5).abs() < 1e-9);
        assert!((min_y - 0.5).abs() < 1e-9);
        assert!((max_y - 2.5).abs() < 1e-9);
    }

    #[test]
    fn extracts_no_contour_from_empty_slice() {
        let slice = vec![false; 3 * 3];
        let loops = extract_mask_contour_loops(&slice, 3, 3);
        assert!(loops.is_empty());
    }
}
