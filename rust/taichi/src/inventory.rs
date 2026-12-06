//! TaiChiPro patient and block inventory.

use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::container::{parse_block, TaichiBlock};
use crate::detect_patient_directory;

/// What a TaiChiPro file carries, inferred from its name.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TaiChiBlockKind {
    PatientHeader,
    PatientData,
    Image,
    Packet,
}

impl TaiChiBlockKind {
    fn from_file_name(name: &str) -> Option<Self> {
        let lower = name.to_ascii_lowercase();
        if lower == "patientheader.dat" {
            Some(Self::PatientHeader)
        } else if lower == "patientdata.dat" {
            Some(Self::PatientData)
        } else if lower.starts_with("patientimage-") && lower.ends_with(".img") {
            Some(Self::Image)
        } else if lower.starts_with("patientpacket-") && lower.ends_with(".pkt") {
            Some(Self::Packet)
        } else {
            None
        }
    }
}

/// One inventory entry for a TaiChiPro container file.
#[derive(Clone, Debug, Serialize)]
pub struct TaichiBlockEntry {
    pub file_name: String,
    pub kind: TaiChiBlockKind,
    pub block_name: String,
    pub payload_len: usize,
    pub header_bytes: usize,
    pub format_marker: u64,
    pub content_checksum: u64,
    pub compression: crate::container::TaichiCompression,
    /// Block names are DICOM style UIDs; this is true when the name parses as one.
    pub dicom_uid_block_name: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<TaichiImageSummary>,
}

/// Decoded geometry and value range of one image block.
#[derive(Clone, Debug, Serialize)]
pub struct TaichiImageSummary {
    pub rows: Option<usize>,
    pub columns: Option<usize>,
    pub pixel_area: usize,
    pub min_value: Option<i16>,
    pub max_value: Option<i16>,
    /// TaiChiPro stores the axial image bottom-up; DICOM rows are top-down.
    pub stored_bottom_up: bool,
    /// FNV-1a over the little-endian pixels in DICOM row order.
    pub pixel_checksum: u64,
}

/// Patient identity decoded from `PatientHeader.dat`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct TaichiPatientData {
    pub patient_name: String,
    pub patient_id: String,
    pub birth_date: String,
    pub sex: String,
    pub register_date_time: String,
    pub physician: String,
    pub patient_uid: String,
    pub declared_data_checksum: Option<u64>,
}

/// Inventory for one TaiChiPro patient directory.
#[derive(Clone, Debug, Serialize)]
pub struct TaichiCaseInventory {
    pub folder_name: String,
    pub container_version: String,
    pub patient: TaichiPatientData,
    pub blocks: Vec<TaichiBlockEntry>,
    pub image_block_count: usize,
    pub packet_block_count: usize,
    pub data_payload_bytes: u64,
    pub image_payload_bytes: u64,
    pub packet_payload_bytes: u64,
    /// Strings, ROI summaries, image/frame geometry and model collections.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub patient_data: Option<crate::patient_data::TaichiPatientDataScan>,
    pub warnings: Vec<String>,
}

/// Inventory for a TaiChiPro patient directory or a root of such directories.
#[derive(Clone, Debug, Serialize)]
pub struct TaichiInventory {
    pub input_path: String,
    pub case_count: usize,
    pub total_files: u64,
    pub total_bytes: u64,
    pub cases: Vec<TaichiCaseInventory>,
    pub blockers: Vec<String>,
}

/// Result of probing a TaiChiPro path.
#[derive(Clone, Debug, Serialize)]
pub struct TaichiProbe {
    pub input_path: String,
    pub detection: TaichiDetection,
    pub inventory: Option<TaichiInventory>,
}

#[derive(Clone, Debug, Serialize)]
pub struct TaichiDetection {
    pub is_candidate: bool,
    pub reasons: Vec<String>,
}

/// What a probe should decode in addition to the block inventory.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TaichiProbeOptions {
    /// Decode every image block into its geometry and value summary.
    pub decode_images: bool,
    /// Decode diagnostic strings, ROI/image geometry and model memberships.
    pub scan_patient_data: bool,
}

/// Inventories a TaiChiPro patient directory or a root containing patient
/// directories.
pub fn probe_root(path: &Path) -> Result<TaichiProbe, String> {
    probe_root_with_options(path, TaichiProbeOptions::default())
}

/// Inventories a TaiChiPro path and optionally decodes extra content.
pub fn probe_root_with_options(
    path: &Path,
    options: TaichiProbeOptions,
) -> Result<TaichiProbe, String> {
    let report = detect_patient_directory(path);
    let mut reasons = report.reasons.clone();
    let mut case_dirs = Vec::new();
    if report.is_candidate {
        case_dirs.push(path.to_path_buf());
    } else if path.is_dir() {
        let mut entries = fs::read_dir(path)
            .map_err(|error| {
                format!(
                    "Failed to read TaiChiPro root {}: {}",
                    path.display(),
                    error
                )
            })?
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|child| child.is_dir() && detect_patient_directory(child).is_candidate)
            .collect::<Vec<_>>();
        entries.sort();
        if !entries.is_empty() {
            reasons.push(format!(
                "{} TaiChiPro patient directorie(s) found under the root",
                entries.len()
            ));
        }
        case_dirs = entries;
    }
    let is_candidate = !case_dirs.is_empty();
    let inventory = if is_candidate {
        Some(build_inventory(path, &case_dirs, options)?)
    } else {
        None
    };
    Ok(TaichiProbe {
        input_path: path.display().to_string(),
        detection: TaichiDetection {
            is_candidate,
            reasons,
        },
        inventory,
    })
}

/// Inventories one patient directory.
pub fn probe_patient_directory(path: &Path) -> Result<TaichiCaseInventory, String> {
    probe_patient_directory_with_options(path, TaichiProbeOptions::default())
}

/// Inventories one TaiChiPro patient directory and optionally decodes extra content.
pub fn probe_patient_directory_with_options(
    path: &Path,
    options: TaichiProbeOptions,
) -> Result<TaichiCaseInventory, String> {
    inventory_case(path, options)
}

fn build_inventory(
    root: &Path,
    case_dirs: &[PathBuf],
    options: TaichiProbeOptions,
) -> Result<TaichiInventory, String> {
    let mut cases = Vec::with_capacity(case_dirs.len());
    let mut total_files = 0u64;
    let mut total_bytes = 0u64;
    for case_dir in case_dirs {
        for entry in fs::read_dir(case_dir)
            .map_err(|error| {
                format!(
                    "Failed to read TaiChiPro patient directory {}: {}",
                    case_dir.display(),
                    error
                )
            })?
            .filter_map(Result::ok)
        {
            if let Ok(metadata) = entry.metadata() {
                if metadata.is_file() {
                    total_files += 1;
                    total_bytes += metadata.len();
                }
            }
        }
        cases.push(inventory_case(case_dir, options)?);
    }
    Ok(TaichiInventory {
        input_path: root.display().to_string(),
        case_count: cases.len(),
        total_files,
        total_bytes,
        cases,
        blockers: standard_blockers(),
    })
}

fn standard_blockers() -> Vec<String> {
    vec![
        "Observed model image/volume membership supports explicit source UID selection for diagnostics and research CT/RTSTRUCT writing; automatic active-model selection, enclosing graph completeness, unobserved transforms and clinical writer integration remain unresolved".to_string(),
        "Counted plan headers, beam tails and declared packet/image links establish same-plan fractions, MU/CMW/point-dose and sample-scoped Gy-grid projections. Source machine geometry, complete RTPLAN/RTDOSE writing/reference closure and current approval remain unresolved. Full source conversion is not enabled".to_string(),
    ]
}

fn inventory_case(
    case_dir: &Path,
    options: TaichiProbeOptions,
) -> Result<TaichiCaseInventory, String> {
    let mut warnings = Vec::new();
    let mut block_files = Vec::new();
    for entry in fs::read_dir(case_dir)
        .map_err(|error| {
            format!(
                "Failed to read TaiChiPro patient directory {}: {}",
                case_dir.display(),
                error
            )
        })?
        .filter_map(Result::ok)
    {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = path
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
            .to_string();
        if let Some(kind) = TaiChiBlockKind::from_file_name(&name) {
            block_files.push((name, kind, path));
        }
    }
    block_files.sort_by(|left, right| left.0.cmp(&right.0));

    let patient = read_patient_header(case_dir, &mut warnings);
    let mut container_version = String::new();
    let mut blocks = Vec::with_capacity(block_files.len());
    let mut data_payload_bytes = 0u64;
    let mut image_payload_bytes = 0u64;
    let mut image_block_count = 0usize;
    let mut packet_payload_bytes = 0u64;
    let mut packet_block_count = 0usize;
    let mut patient_data = None;
    for (file_name, kind, path) in block_files {
        // PatientHeader.dat is plain UTF-16 text, not a container with a payload.
        if kind == TaiChiBlockKind::PatientHeader {
            continue;
        }
        match parse_block(&path) {
            Ok(block) => {
                if container_version.is_empty() {
                    container_version = block.version.clone();
                }
                match kind {
                    TaiChiBlockKind::PatientData => {
                        data_payload_bytes += block.payload_len as u64;
                        if options.scan_patient_data {
                            match fs::read(&path) {
                                Ok(file_bytes) => {
                                    match crate::container::decompress_payload(
                                        block.payload_bytes(&file_bytes),
                                    ) {
                                        Ok(decompressed) => {
                                            patient_data =
                                                Some(crate::patient_data::scan_patient_data(
                                                    &decompressed,
                                                ));
                                        }
                                        Err(error) => warnings.push(error),
                                    }
                                }
                                Err(error) => warnings.push(format!(
                                    "Failed to read TaiChiPro block {}: {}",
                                    path.display(),
                                    error
                                )),
                            }
                        }
                    }
                    TaiChiBlockKind::Image => {
                        image_payload_bytes += block.payload_len as u64;
                        image_block_count += 1;
                    }
                    TaiChiBlockKind::Packet => {
                        packet_payload_bytes += block.payload_len as u64;
                        packet_block_count += 1;
                    }
                    TaiChiBlockKind::PatientHeader => {}
                }
                let image_summary = if options.decode_images && kind == TaiChiBlockKind::Image {
                    match fs::read(&path) {
                        Ok(file_bytes) => {
                            decode_image_summary(block.payload_bytes(&file_bytes), &mut warnings)
                        }
                        Err(error) => {
                            warnings.push(format!(
                                "Failed to read TaiChiPro block {}: {}",
                                path.display(),
                                error
                            ));
                            None
                        }
                    }
                } else {
                    None
                };
                blocks.push(block_entry(file_name, kind, &block, image_summary));
            }
            Err(error) => warnings.push(error),
        }
    }
    if data_payload_bytes == 0 {
        warnings.push("PatientData.dat block could not be parsed".to_string());
    }
    Ok(TaichiCaseInventory {
        folder_name: case_dir
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
            .to_string(),
        container_version,
        patient,
        blocks,
        image_block_count,
        packet_block_count,
        data_payload_bytes,
        image_payload_bytes,
        packet_payload_bytes,
        patient_data,
        warnings,
    })
}

fn decode_image_summary(payload: &[u8], warnings: &mut Vec<String>) -> Option<TaichiImageSummary> {
    match crate::image::decode_image_payload(payload) {
        Ok(decoded) => Some(TaichiImageSummary {
            rows: decoded.rows,
            columns: decoded.columns,
            pixel_area: decoded.pixel_area,
            min_value: decoded.min_value(),
            max_value: decoded.max_value(),
            stored_bottom_up: true,
            pixel_checksum: decoded.pixel_checksum(),
        }),
        Err(error) => {
            warnings.push(error);
            None
        }
    }
}

fn block_entry(
    file_name: String,
    kind: TaiChiBlockKind,
    block: &TaichiBlock,
    image: Option<TaichiImageSummary>,
) -> TaichiBlockEntry {
    TaichiBlockEntry {
        file_name,
        kind,
        block_name: block.block_name.clone(),
        payload_len: block.payload_len,
        header_bytes: block.header_bytes,
        format_marker: block.format_marker,
        content_checksum: block.content_checksum,
        compression: block.compression,
        dicom_uid_block_name: looks_like_dicom_uid(&block.block_name),
        image,
    }
}

/// DICOM style UIDs are dot separated digit groups starting with a root arc.
pub fn looks_like_dicom_uid(value: &str) -> bool {
    let parts = value.split('.').collect::<Vec<_>>();
    parts.len() >= 4
        && parts.iter().all(|part| {
            !part.is_empty() && part.len() <= 20 && part.chars().all(|ch| ch.is_ascii_digit())
        })
}

/// Reads `PatientHeader.dat`, which is a plain UTF-16 text file.
pub fn read_patient_header(case_dir: &Path, warnings: &mut Vec<String>) -> TaichiPatientData {
    let path = case_dir.join("PatientHeader.dat");
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) => {
            warnings.push(format!("Failed to read {}: {}", path.display(), error));
            return TaichiPatientData::default();
        }
    };
    let mut units = Vec::with_capacity(bytes.len() / 2);
    let body = if bytes.starts_with(&[0xFF, 0xFE]) {
        &bytes[2..]
    } else {
        &bytes[..]
    };
    for pair in body.as_chunks::<2>().0 {
        units.push(u16::from_le_bytes([pair[0], pair[1]]));
    }
    let text = String::from_utf16_lossy(&units);
    let lines = text
        .lines()
        .map(|line| line.trim_end_matches('\r').trim().to_string())
        .collect::<Vec<_>>();
    let name_at = |index: usize| lines.get(index).cloned().unwrap_or_default();
    let name_and_mrn = name_at(3);
    let (inline_name, inline_mrn) = match name_and_mrn.split_once('@') {
        Some((name, mrn)) => (name.trim().to_string(), mrn.trim().to_string()),
        None => (String::new(), String::new()),
    };
    let patient_name = {
        let explicit = name_at(2);
        if explicit.is_empty() {
            inline_name
        } else {
            explicit
        }
    };
    let patient_id = {
        let explicit = name_at(8);
        if explicit.is_empty() {
            inline_mrn
        } else {
            explicit
        }
    };
    TaichiPatientData {
        patient_name,
        patient_id,
        birth_date: name_at(4),
        sex: name_at(10),
        register_date_time: name_at(5),
        physician: name_at(9),
        patient_uid: name_at(1),
        declared_data_checksum: name_at(13).parse::<u64>().ok(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_container(path: &Path, version: &str, block_name: &str, payload: &[u8]) {
        let mut text = String::from("\u{feff}");
        text.push_str(&format!("<Version: {version} >\r\n"));
        text.push_str("<DataBlock>\r\n");
        text.push_str(&format!("{block_name}\r\n"));
        text.push_str(&format!("14038 {} 42\r\n", payload.len()));
        let mut bytes = Vec::new();
        for unit in text.encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes.extend_from_slice(payload);
        fs::write(path, bytes).unwrap();
    }

    fn write_patient_header(path: &Path) {
        let lines = [
            "1",
            "1.2.840.113729.1.54504.13792.2026.10.14.6.4.33.911.30950",
            "Geng Jing Min",
            "Geng Jing Min@B20997",
            "5/10/1968",
            "10/14/2026/14/4/32",
            "0",
            "0",
            "B20997",
            "Physician",
            "F",
            "Anatomical Site",
            "wj",
            "3017905558",
            "393767108",
        ];
        let mut text = String::from("\u{feff}");
        text.push_str(&lines.join("\r\n"));
        let mut bytes = Vec::new();
        for unit in text.encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        fs::write(path, bytes).unwrap();
    }

    fn temp_dir(label: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "pms-taichi-reader-{}-{}",
            label,
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn parses_patient_header_and_counts_blocks() {
        let dir = temp_dir("case");
        write_patient_header(&dir.join("PatientHeader.dat"));
        write_container(
            &dir.join("PatientData.dat"),
            "6.30.4981",
            "Empty",
            &[0u8; 16],
        );
        write_container(
            &dir.join("PatientImage-1.2.840.113729.1.1.1.1.img"),
            "6.30.4981",
            "1.2.840.113729.1.54504.1",
            &[0u8; 8],
        );
        write_container(
            &dir.join("PatientPacket-1.2.840.113729.1.1.1.2.pkt"),
            "6.30.4981",
            "1.2.840.113729.1.1.1.2",
            &[0u8; 12],
        );

        let case = probe_patient_directory(&dir).unwrap();
        assert_eq!(case.container_version, "6.30.4981");
        assert_eq!(case.patient.patient_name, "Geng Jing Min");
        assert_eq!(case.patient.patient_id, "B20997");
        assert_eq!(
            case.patient.patient_uid,
            "1.2.840.113729.1.54504.13792.2026.10.14.6.4.33.911.30950"
        );
        assert_eq!(case.patient.sex, "F");
        assert_eq!(case.patient.birth_date, "5/10/1968");
        assert_eq!(case.patient.declared_data_checksum, Some(3_017_905_558));
        assert_eq!(case.image_block_count, 1);
        assert_eq!(case.data_payload_bytes, 16);
        assert_eq!(case.image_payload_bytes, 8);
        assert_eq!(case.packet_block_count, 1);
        assert_eq!(case.packet_payload_bytes, 12);
        assert_eq!(
            case.blocks
                .iter()
                .filter(|b| b.kind == TaiChiBlockKind::Packet)
                .count(),
            1
        );
        assert!(case.blocks.iter().any(|block| block.dicom_uid_block_name));

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn detects_a_root_with_one_patient_directory() {
        let root = temp_dir("root");
        let case_dir = root.join("Pro-1B");
        fs::create_dir_all(&case_dir).unwrap();
        write_patient_header(&case_dir.join("PatientHeader.dat"));
        write_container(
            &case_dir.join("PatientData.dat"),
            "6.30.4981",
            "Empty",
            &[0u8; 4],
        );

        let probe = probe_root(&root).unwrap();
        assert!(probe.detection.is_candidate);
        let inventory = probe.inventory.unwrap();
        assert_eq!(inventory.case_count, 1);
        assert!(!inventory.blockers.is_empty());

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn decodes_image_blocks_only_when_asked() {
        let dir = temp_dir("images");
        write_patient_header(&dir.join("PatientHeader.dat"));
        write_container(
            &dir.join("PatientData.dat"),
            "6.30.4981",
            "Empty",
            &[0u8; 4],
        );
        let mut image = vec![0u8; crate::image::IMAGE_HEADER_BYTES];
        for value in [9i16, 9, 9, 9, 3, 4, 1, 2] {
            image.extend_from_slice(&value.to_le_bytes());
        }
        let mut payload = vec![0x01, 0x00, 0x00, 0x00];
        payload.extend_from_slice(&zstd::stream::encode_all(image.as_slice(), 3).unwrap());
        write_container(
            &dir.join("PatientImage-1.2.840.113729.1.1.1.2.img"),
            "6.30.4981",
            "1.2.840.113729.1.54504.2",
            &payload,
        );

        let without = probe_patient_directory(&dir).unwrap();
        assert!(without
            .blocks
            .iter()
            .filter(|block| block.kind == TaiChiBlockKind::Image)
            .all(|block| block.image.is_none()));

        let with = probe_patient_directory_with_options(
            &dir,
            TaichiProbeOptions {
                decode_images: true,
                scan_patient_data: false,
            },
        )
        .unwrap();
        let block = with
            .blocks
            .iter()
            .find(|block| block.kind == TaiChiBlockKind::Image)
            .expect("image block should be inventoried");
        assert_eq!(block.compression, crate::container::TaichiCompression::Zstd);
        let summary = block.image.as_ref().expect("image block should decode");
        assert_eq!(summary.rows, Some(2));
        assert_eq!(summary.columns, Some(2));
        assert_eq!(summary.pixel_area, 4);
        assert_eq!(summary.min_value, Some(1));
        assert_eq!(summary.max_value, Some(4));

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn scans_patient_data_strings_only_when_asked() {
        let dir = temp_dir("patient-data");
        write_patient_header(&dir.join("PatientHeader.dat"));
        let mut payload = vec![0x01, 0x00, 0x00, 0x00];
        let body: Vec<u8> = "Esophagus\0\0Lung_L\0\0"
            .encode_utf16()
            .flat_map(|unit| unit.to_le_bytes())
            .collect();
        payload.extend_from_slice(&zstd::stream::encode_all(body.as_slice(), 3).unwrap());
        write_container(&dir.join("PatientData.dat"), "6.30.4981", "Empty", &payload);

        let without = probe_patient_directory(&dir).unwrap();
        assert!(without.patient_data.is_none());

        let with = probe_patient_directory_with_options(
            &dir,
            TaichiProbeOptions {
                decode_images: false,
                scan_patient_data: true,
            },
        )
        .unwrap();
        let scan = with.patient_data.expect("patient data should be scanned");
        let texts: Vec<&str> = scan
            .strings
            .iter()
            .map(|entry| entry.text.as_str())
            .collect();
        assert!(texts.contains(&"Esophagus"));
        assert!(texts.contains(&"Lung_L"));

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn rejects_a_folder_without_patient_files() {
        let dir = temp_dir("empty");
        assert!(!crate::is_patient_directory(&dir));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn uid_like_block_names_are_recognized() {
        assert!(looks_like_dicom_uid("1.2.840.113729.1.54504.1"));
        assert!(!looks_like_dicom_uid("Empty"));
        assert!(!looks_like_dicom_uid("1.2"));
    }
}
