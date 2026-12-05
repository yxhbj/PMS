//! TOMO archive case inventory building and source payload reading.
//!
//! Owns the inventory probe types, the ZIP/directory inventory walkers, and
//! the byte-level readers that load TOMO binary payloads (Short_Data pixels
//! and Float_Data dose grids) from an archive or directory case.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use pms_zip::ZipArchive;
use serde::Serialize;
use zip::result::ZipError;

use crate::inventory::{
    TomoDeliveryPayloadSummary, TomoDicomRtSummary, TomoDosePayloadSummary, TomoImageSummary,
    TomoMachineSummary, TomoPatientSummary, TomoRoiCurveFileSummary, TomoRtDoseReadiness,
    TomoRtPlanReadiness, TomoRtStructReadiness,
};
use crate::payload::{
    expected_delivery_payload_bytes, expected_payload_bytes, fill_f64_payload_stats,
    fill_float_payload_stats,
};
use crate::pixels::{decode_tomo_float_data_values, decode_tomo_short_data_pixels};
use crate::xml::{parse_machine_summary, parse_patient_summary, parse_roi_curve_file};

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct TomoArchiveProbe {
    pub is_candidate: bool,
    pub reasons: Vec<String>,
    pub inventory: Option<TomoArchiveInventory>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct TomoArchiveInventory {
    pub root_names: Vec<String>,
    pub outer_folder: Option<String>,
    pub case_count: usize,
    pub total_entries: usize,
    pub total_files: usize,
    pub total_uncompressed_bytes: u64,
    pub extension_counts: BTreeMap<String, usize>,
    pub xml_root_counts: BTreeMap<String, usize>,
    pub cases: Vec<TomoCaseInventory>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct TomoCaseInventory {
    pub folder_name: String,
    pub file_count: usize,
    pub uncompressed_bytes: u64,
    pub extension_counts: BTreeMap<String, usize>,
    pub xml_root_counts: BTreeMap<String, usize>,
    pub patient_xml_files: Vec<String>,
    pub machine_xml_files: Vec<String>,
    pub imaging_equipment_xml_files: Vec<String>,
    pub roi_curve_xml_count: usize,
    pub roi_curve_count_declared: usize,
    pub sin_count: usize,
    pub img_count: usize,
    pub dpe_count: usize,
    pub signature_count: usize,
    pub patient: Option<TomoPatientSummary>,
    pub machine: Option<TomoMachineSummary>,
    pub roi_curve_files: Vec<TomoRoiCurveFileSummary>,
    pub dose_payloads: Vec<TomoDosePayloadSummary>,
    pub delivery_payloads: Vec<TomoDeliveryPayloadSummary>,
    pub dicom_rt: Option<TomoDicomRtSummary>,
    pub parse_warnings: Vec<String>,
    #[serde(skip)]
    pub file_names: BTreeSet<String>,
    #[serde(skip)]
    pub file_sizes: BTreeMap<String, u64>,
    #[serde(skip)]
    pub file_indices: BTreeMap<String, usize>,
    #[serde(skip)]
    pub file_paths: BTreeMap<String, PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ZipEntryInventorySource {
    index: usize,
    full_name: String,
    parts: Vec<String>,
    is_dir: bool,
    size: u64,
    extension: String,
    filesystem_path: Option<PathBuf>,
}

pub fn normalized_extension(path: &Path) -> String {
    path.extension()
        .and_then(|value| value.to_str())
        .map(|value| value.to_ascii_lowercase())
        .unwrap_or_default()
}

pub fn try_read_zip_inventory(archive_path: &Path) -> Result<Option<TomoArchiveInventory>, String> {
    let file = File::open(archive_path).map_err(|error| {
        format!(
            "Failed to open TOMO archive candidate {}: {}",
            archive_path.display(),
            error
        )
    })?;
    let mut zip = match ZipArchive::new(file) {
        Ok(zip) => zip,
        Err(ZipError::InvalidArchive(_)) | Err(ZipError::UnsupportedArchive(_)) => return Ok(None),
        Err(error) => {
            return Err(format!(
                "Failed to read TOMO ZIP container {}: {}",
                archive_path.display(),
                error
            ));
        }
    };

    let total_entries = zip.len();
    let sources = collect_zip_entry_sources(&mut zip, archive_path)?;
    let outer_folder = infer_outer_folder(&sources);
    let mut root_names = BTreeSet::<String>::new();
    let mut extension_counts = BTreeMap::<String, usize>::new();
    let mut xml_root_counts = BTreeMap::<String, usize>::new();
    let mut cases = BTreeMap::<String, TomoCaseInventory>::new();
    let mut total_files = 0usize;
    let mut total_uncompressed_bytes = 0u64;

    for source in sources {
        if let Some(root) = source.parts.first() {
            root_names.insert(root.clone());
        }
        if source.is_dir {
            continue;
        }

        total_files += 1;
        total_uncompressed_bytes = total_uncompressed_bytes.saturating_add(source.size);
        increment(&mut extension_counts, &source.extension);

        let Some(folder_name) = case_folder_from_parts(&source.parts, outer_folder.as_deref())
        else {
            continue;
        };
        let case = cases
            .entry(folder_name.clone())
            .or_insert_with(|| TomoCaseInventory {
                folder_name,
                ..TomoCaseInventory::default()
            });
        case.file_count += 1;
        case.uncompressed_bytes = case.uncompressed_bytes.saturating_add(source.size);
        increment(&mut case.extension_counts, &source.extension);

        let lower = source.full_name.to_ascii_lowercase();
        let file_name = source.parts.last().cloned().unwrap_or_default();
        if !file_name.is_empty() {
            case.file_names.insert(file_name.clone());
            case.file_sizes.insert(file_name.clone(), source.size);
            case.file_indices.insert(file_name.clone(), source.index);
        }
        if lower.ends_with(".sin") {
            case.sin_count += 1;
        } else if lower.ends_with(".img") {
            case.img_count += 1;
        } else if lower.ends_with(".dpe") {
            case.dpe_count += 1;
        } else if lower.ends_with(".sig") {
            case.signature_count += 1;
        }

        if !lower.ends_with(".xml") {
            continue;
        }

        let mut entry = zip.by_index(source.index).map_err(|error| {
            format!(
                "Failed to read TOMO ZIP entry {} from {}: {}",
                source.index,
                archive_path.display(),
                error
            )
        })?;

        if lower.ends_with("_patient.xml") {
            case.patient_xml_files.push(file_name);
            let mut text = String::new();
            entry.read_to_string(&mut text).map_err(|error| {
                format!(
                    "Failed to read TOMO patient XML {}: {}",
                    source.full_name, error
                )
            })?;
            add_xml_root_counts(&text, &mut xml_root_counts, &mut case.xml_root_counts);
            match parse_patient_summary(&text) {
                Ok(summary) => case.patient = Some(summary),
                Err(error) => case.parse_warnings.push(error),
            }
        } else if lower.ends_with("_machine.xml") {
            case.machine_xml_files.push(file_name);
            let mut text = String::new();
            entry.read_to_string(&mut text).map_err(|error| {
                format!(
                    "Failed to read TOMO machine XML {}: {}",
                    source.full_name, error
                )
            })?;
            add_xml_root_counts(&text, &mut xml_root_counts, &mut case.xml_root_counts);
            match parse_machine_summary(&text) {
                Ok(summary) => case.machine = Some(summary),
                Err(error) => case.parse_warnings.push(error),
            }
        } else if lower.ends_with("_set.xml") {
            let mut text = String::new();
            entry.read_to_string(&mut text).map_err(|error| {
                format!(
                    "Failed to read TOMO ROI curve XML {}: {}",
                    source.full_name, error
                )
            })?;
            add_xml_root_counts(&text, &mut xml_root_counts, &mut case.xml_root_counts);
            case.roi_curve_xml_count += 1;
            match parse_roi_curve_file(&file_name, &text) {
                Ok(summary) => {
                    case.roi_curve_count_declared = case
                        .roi_curve_count_declared
                        .saturating_add(summary.curve_count_declared);
                    case.roi_curve_files.push(summary);
                }
                Err(error) => case.parse_warnings.push(error),
            }
        } else {
            let prefix = read_entry_prefix(&mut entry, 4096).map_err(|error| {
                format!(
                    "Failed to read TOMO XML prefix {}: {}",
                    source.full_name, error
                )
            })?;
            add_xml_root_counts(&prefix, &mut xml_root_counts, &mut case.xml_root_counts);

            if lower.contains("imagingequipment") {
                case.imaging_equipment_xml_files.push(file_name);
            }
        }
    }

    for case in cases.values_mut() {
        case.dose_payloads = parse_dose_payloads(case, archive_path)?;
        case.delivery_payloads = parse_delivery_payloads(case, archive_path)?;
        case.dicom_rt = Some(build_dicom_rt_summary(case));
    }

    Ok(Some(TomoArchiveInventory {
        root_names: root_names.into_iter().collect(),
        outer_folder,
        case_count: cases.len(),
        total_entries,
        total_files,
        total_uncompressed_bytes,
        extension_counts,
        xml_root_counts,
        cases: cases.into_values().collect(),
    }))
}

pub fn try_read_directory_inventory(root: &Path) -> Result<Option<TomoArchiveInventory>, String> {
    let sources = collect_directory_entry_sources(root)?;
    if sources.is_empty() {
        return Ok(None);
    }

    let total_entries = sources.len();
    let outer_folder = infer_outer_folder(&sources);
    let mut root_names = BTreeSet::<String>::new();
    let mut extension_counts = BTreeMap::<String, usize>::new();
    let mut xml_root_counts = BTreeMap::<String, usize>::new();
    let mut cases = BTreeMap::<String, TomoCaseInventory>::new();
    let mut total_files = 0usize;
    let mut total_uncompressed_bytes = 0u64;

    for source in sources {
        if let Some(root_name) = source.parts.first() {
            root_names.insert(root_name.clone());
        }
        total_files += 1;
        total_uncompressed_bytes = total_uncompressed_bytes.saturating_add(source.size);
        increment(&mut extension_counts, &source.extension);

        let Some(folder_name) = case_folder_from_parts(&source.parts, outer_folder.as_deref())
        else {
            continue;
        };
        let case = cases
            .entry(folder_name.clone())
            .or_insert_with(|| TomoCaseInventory {
                folder_name,
                ..TomoCaseInventory::default()
            });
        case.file_count += 1;
        case.uncompressed_bytes = case.uncompressed_bytes.saturating_add(source.size);
        increment(&mut case.extension_counts, &source.extension);

        let lower = source.full_name.to_ascii_lowercase();
        let file_name = source.parts.last().cloned().unwrap_or_default();
        if !file_name.is_empty() {
            case.file_names.insert(file_name.clone());
            case.file_sizes.insert(file_name.clone(), source.size);
            if let Some(path) = source.filesystem_path.clone() {
                case.file_paths.insert(file_name.clone(), path);
            }
        }
        if lower.ends_with(".sin") {
            case.sin_count += 1;
        } else if lower.ends_with(".img") {
            case.img_count += 1;
        } else if lower.ends_with(".dpe") {
            case.dpe_count += 1;
        } else if lower.ends_with(".sig") {
            case.signature_count += 1;
        }

        if !lower.ends_with(".xml") {
            continue;
        }
        let source_path = source
            .filesystem_path
            .as_ref()
            .ok_or_else(|| format!("TOMO directory source {} has no path", source.full_name))?;
        let bytes = fs::read(source_path).map_err(|error| {
            format!(
                "Failed to read TOMO XML {}: {}",
                source_path.display(),
                error
            )
        })?;

        if lower.ends_with("_patient.xml") {
            case.patient_xml_files.push(file_name);
            let text = String::from_utf8_lossy(&bytes);
            add_xml_root_counts(&text, &mut xml_root_counts, &mut case.xml_root_counts);
            match parse_patient_summary(&text) {
                Ok(summary) => case.patient = Some(summary),
                Err(error) => case.parse_warnings.push(error),
            }
        } else if lower.ends_with("_machine.xml") {
            case.machine_xml_files.push(file_name);
            let text = String::from_utf8_lossy(&bytes);
            add_xml_root_counts(&text, &mut xml_root_counts, &mut case.xml_root_counts);
            match parse_machine_summary(&text) {
                Ok(summary) => case.machine = Some(summary),
                Err(error) => case.parse_warnings.push(error),
            }
        } else if lower.ends_with("_set.xml") {
            let text = String::from_utf8_lossy(&bytes);
            add_xml_root_counts(&text, &mut xml_root_counts, &mut case.xml_root_counts);
            case.roi_curve_xml_count += 1;
            match parse_roi_curve_file(&file_name, &text) {
                Ok(summary) => {
                    case.roi_curve_count_declared = case
                        .roi_curve_count_declared
                        .saturating_add(summary.curve_count_declared);
                    case.roi_curve_files.push(summary);
                }
                Err(error) => case.parse_warnings.push(error),
            }
        } else {
            let prefix = String::from_utf8_lossy(&bytes[..bytes.len().min(4096)]);
            add_xml_root_counts(&prefix, &mut xml_root_counts, &mut case.xml_root_counts);
            if lower.contains("imagingequipment") {
                case.imaging_equipment_xml_files.push(file_name);
            }
        }
    }

    for case in cases.values_mut() {
        case.dose_payloads = summarize_directory_dose_payloads(case);
        case.delivery_payloads = summarize_directory_delivery_payloads(case);
        case.dicom_rt = Some(build_dicom_rt_summary(case));
    }

    Ok(Some(TomoArchiveInventory {
        root_names: root_names.into_iter().collect(),
        outer_folder,
        case_count: cases.len(),
        total_entries,
        total_files,
        total_uncompressed_bytes,
        extension_counts,
        xml_root_counts,
        cases: cases.into_values().collect(),
    }))
}

pub fn collect_directory_entry_sources(
    root: &Path,
) -> Result<Vec<ZipEntryInventorySource>, String> {
    let root_is_case = fs::read_dir(root)
        .map_err(|error| {
            format!(
                "Failed to read TOMO directory {}: {}",
                root.display(),
                error
            )
        })?
        .filter_map(Result::ok)
        .any(|entry| {
            entry.path().is_file()
                && entry
                    .file_name()
                    .to_string_lossy()
                    .to_ascii_lowercase()
                    .ends_with("_patient.xml")
        });
    let prefix = root_is_case.then(|| {
        root.file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("tomo_case")
            .to_string()
    });
    let mut sources = Vec::new();
    collect_directory_sources_recursive(root, root, prefix.as_deref(), &mut sources)?;
    sources.sort_by(|left, right| left.full_name.cmp(&right.full_name));
    for (index, source) in sources.iter_mut().enumerate() {
        source.index = index;
    }
    Ok(sources)
}

pub fn collect_directory_sources_recursive(
    root: &Path,
    current: &Path,
    prefix: Option<&str>,
    sources: &mut Vec<ZipEntryInventorySource>,
) -> Result<(), String> {
    let entries = fs::read_dir(current).map_err(|error| {
        format!(
            "Failed to read TOMO directory {}: {}",
            current.display(),
            error
        )
    })?;
    for entry in entries {
        let entry =
            entry.map_err(|error| format!("Failed to inspect TOMO directory entry: {}", error))?;
        let path = entry.path();
        if path.is_dir() {
            collect_directory_sources_recursive(root, &path, prefix, sources)?;
            continue;
        }
        if !path.is_file() {
            continue;
        }
        let relative = path.strip_prefix(root).map_err(|error| {
            format!(
                "Failed to resolve TOMO file {} relative to {}: {}",
                path.display(),
                root.display(),
                error
            )
        })?;
        let relative_name = relative.to_string_lossy().replace('\\', "/");
        let full_name = match prefix {
            Some(prefix) => format!("{}/{}", prefix, relative_name),
            None => relative_name,
        };
        let metadata = entry.metadata().map_err(|error| {
            format!("Failed to inspect TOMO file {}: {}", path.display(), error)
        })?;
        sources.push(ZipEntryInventorySource {
            index: sources.len(),
            parts: split_archive_path(&full_name),
            extension: entry_extension(&full_name),
            full_name,
            is_dir: false,
            size: metadata.len(),
            filesystem_path: Some(path),
        });
    }
    Ok(())
}

pub fn collect_zip_entry_sources(
    zip: &mut ZipArchive<File>,
    archive_path: &Path,
) -> Result<Vec<ZipEntryInventorySource>, String> {
    let mut sources = Vec::<ZipEntryInventorySource>::with_capacity(zip.len());
    for index in 0..zip.len() {
        let full_name = zip
            .name_for_index(index)
            .map_err(|error| {
                format!(
                    "Failed to decode TOMO ZIP entry {} from {}: {}",
                    index,
                    archive_path.display(),
                    error
                )
            })?
            .replace('\\', "/");
        let entry = zip.by_index(index).map_err(|error| {
            format!(
                "Failed to read TOMO ZIP entry {} from {}: {}",
                index,
                archive_path.display(),
                error
            )
        })?;
        let parts = split_archive_path(&full_name);
        sources.push(ZipEntryInventorySource {
            index,
            extension: entry_extension(&full_name),
            full_name,
            parts,
            is_dir: entry.is_dir(),
            size: entry.size(),
            filesystem_path: None,
        });
    }
    Ok(sources)
}

pub fn read_tomo_short_data_pixels(
    archive_path: &Path,
    case: &TomoCaseInventory,
    image: &TomoImageSummary,
    rows: usize,
    columns: usize,
    frames: usize,
) -> Result<Vec<u8>, String> {
    if !image.data_type.eq_ignore_ascii_case("Short_Data")
        || !image.compression_type.eq_ignore_ascii_case("NONE")
    {
        return Err(format!(
            "TOMO image {} uses unsupported {}/{} payload",
            image.database_uid, image.data_type, image.compression_type
        ));
    }
    let source = read_tomo_case_file_bytes(archive_path, case, &image.binary_file_name)?;
    let expected_bytes = rows
        .checked_mul(columns)
        .and_then(|value| value.checked_mul(frames))
        .and_then(|value| value.checked_mul(2))
        .ok_or_else(|| "TOMO CT payload size overflows usize".to_string())?;
    if source.len() != expected_bytes {
        return Err(format!(
            "TOMO image {} expected {} bytes but found {}",
            image.database_uid,
            expected_bytes,
            source.len()
        ));
    }

    decode_tomo_short_data_pixels(&source)
}

pub fn read_tomo_case_file_bytes(
    input_path: &Path,
    case: &TomoCaseInventory,
    file_name: &str,
) -> Result<Vec<u8>, String> {
    if let Some(path) = case.file_paths.get(file_name) {
        return fs::read(path).map_err(|error| {
            format!(
                "Failed to read TOMO case file {} from {}: {}",
                file_name,
                path.display(),
                error
            )
        });
    }

    let Some(index) = case.file_indices.get(file_name).copied() else {
        return Err(format!(
            "TOMO case file {} is missing from {}",
            file_name,
            input_path.display()
        ));
    };
    let file = File::open(input_path).map_err(|error| {
        format!(
            "Failed to open TOMO archive {}: {}",
            input_path.display(),
            error
        )
    })?;
    let mut zip = ZipArchive::new(file).map_err(|error| {
        format!(
            "Failed to read TOMO archive {}: {}",
            input_path.display(),
            error
        )
    })?;
    let mut entry = zip.by_index(index).map_err(|error| {
        format!(
            "Failed to read TOMO case file {} from {}: {}",
            file_name,
            input_path.display(),
            error
        )
    })?;
    let mut bytes = Vec::new();
    entry.read_to_end(&mut bytes).map_err(|error| {
        format!(
            "Failed to decode TOMO case file {} from {}: {}",
            file_name,
            input_path.display(),
            error
        )
    })?;
    Ok(bytes)
}

pub fn read_tomo_dose_payload_values(
    archive_path: &Path,
    case: &TomoCaseInventory,
    dose: &TomoImageSummary,
) -> Result<Vec<f64>, String> {
    let Some(expected) = expected_payload_bytes(&dose.dimensions, &dose.data_type) else {
        return Err(format!(
            "TOMO dose {} has unsupported dimensions/data type",
            dose.database_uid
        ));
    };
    let bytes = read_tomo_case_file_bytes(archive_path, case, &dose.binary_file_name)?;
    if bytes.len() != expected {
        return Err(format!(
            "TOMO dose payload {} length does not match the uncompressed Float_Data grid: {} != {} bytes",
            dose.binary_file_name,
            bytes.len(),
            expected
        ));
    }
    decode_tomo_float_data_values(&bytes)
}

pub fn infer_outer_folder(sources: &[ZipEntryInventorySource]) -> Option<String> {
    let patient_xml_sources = sources
        .iter()
        .filter(|source| {
            !source.is_dir
                && source
                    .full_name
                    .to_ascii_lowercase()
                    .ends_with("_patient.xml")
                && source.parts.len() >= 2
        })
        .collect::<Vec<_>>();
    if patient_xml_sources.is_empty() {
        return None;
    }

    let top_level_roots = patient_xml_sources
        .iter()
        .filter_map(|source| source.parts.first())
        .cloned()
        .collect::<BTreeSet<_>>();
    if top_level_roots.len() != 1
        || patient_xml_sources
            .iter()
            .any(|source| source.parts.len() < 3)
    {
        return None;
    }

    top_level_roots.into_iter().next()
}

pub fn split_archive_path(path: &str) -> Vec<String> {
    path.split('/')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(str::to_string)
        .collect()
}

pub fn case_folder_from_parts(parts: &[String], outer_folder: Option<&str>) -> Option<String> {
    if parts.len() < 2 {
        return None;
    }
    let case_index = match outer_folder {
        Some(outer)
            if parts
                .first()
                .is_some_and(|part| part.eq_ignore_ascii_case(outer)) =>
        {
            1
        }
        _ => 0,
    };
    if parts.len() <= case_index + 1 {
        return None;
    }
    parts.get(case_index).cloned()
}

pub fn entry_extension(path: &str) -> String {
    let file_name = path.rsplit('/').next().unwrap_or_default();
    Path::new(file_name)
        .extension()
        .and_then(|value| value.to_str())
        .map(|value| format!(".{}", value.to_ascii_lowercase()))
        .unwrap_or_else(|| "<none>".to_string())
}

pub fn increment(map: &mut BTreeMap<String, usize>, key: &str) {
    *map.entry(key.to_string()).or_insert(0) += 1;
}

pub fn read_entry_prefix<R: Read>(
    reader: &mut R,
    max_bytes: usize,
) -> Result<String, std::io::Error> {
    let mut buffer = vec![0u8; max_bytes];
    let read = reader.read(&mut buffer)?;
    buffer.truncate(read);
    Ok(String::from_utf8_lossy(&buffer).into_owned())
}

pub fn add_xml_root_counts(
    text: &str,
    global_counts: &mut BTreeMap<String, usize>,
    case_counts: &mut BTreeMap<String, usize>,
) {
    if let Some(root) = xml_root_name(text) {
        increment(global_counts, &root);
        increment(case_counts, &root);
    }
}

pub fn xml_root_name(text: &str) -> Option<String> {
    let mut rest = text;
    while let Some(start) = rest.find('<') {
        rest = &rest[start + 1..];
        if rest.starts_with('?') || rest.starts_with('!') || rest.starts_with('/') {
            if let Some(end) = rest.find('>') {
                rest = &rest[end + 1..];
                continue;
            }
            return None;
        }

        let name = rest
            .chars()
            .take_while(|ch| !ch.is_whitespace() && *ch != '>' && *ch != '/')
            .collect::<String>();
        if !name.is_empty() {
            return Some(name);
        }
        if let Some(end) = rest.find('>') {
            rest = &rest[end + 1..];
        } else {
            return None;
        }
    }
    None
}

pub fn summarize_directory_dose_payloads(case: &TomoCaseInventory) -> Vec<TomoDosePayloadSummary> {
    let Some(patient) = case.patient.as_ref() else {
        return Vec::new();
    };
    patient
        .dose_volumes
        .iter()
        .map(|dose| {
            let expected_bytes = expected_payload_bytes(&dose.dimensions, &dose.data_type);
            let actual_bytes = case.file_sizes.get(&dose.binary_file_name).copied();
            let size_matches = expected_bytes
                .zip(actual_bytes.and_then(|value| usize::try_from(value).ok()))
                .is_some_and(|(expected, actual)| expected == actual);
            let mut summary = TomoDosePayloadSummary {
                image_uid: dose.database_uid.clone(),
                binary_file_name: dose.binary_file_name.clone(),
                data_type: dose.data_type.clone(),
                byte_order: "big_endian_float32".to_string(),
                dimensions: dose.dimensions,
                expected_bytes,
                actual_bytes,
                size_matches,
                ..TomoDosePayloadSummary::default()
            };
            summary.skipped_reason = if dose.binary_file_name.trim().is_empty() {
                Some("dose volume has no binaryFileName".to_string())
            } else if !dose.data_type.eq_ignore_ascii_case("Float_Data") {
                Some(format!(
                    "unsupported TOMO dose payload data type {}",
                    dose.data_type
                ))
            } else if !case.file_paths.contains_key(&dose.binary_file_name) {
                Some("referenced dose payload file is missing".to_string())
            } else if !size_matches {
                Some("dose payload size does not match dose grid dimensions".to_string())
            } else {
                None
            };
            summary
        })
        .collect()
}

pub fn summarize_directory_delivery_payloads(
    case: &TomoCaseInventory,
) -> Vec<TomoDeliveryPayloadSummary> {
    let Some(patient) = case.patient.as_ref() else {
        return Vec::new();
    };
    let mut summaries = Vec::new();
    for delivery in &patient.delivery_plans {
        for binary_file_name in &delivery.binary_file_names {
            let expected_bytes = expected_delivery_payload_bytes(delivery);
            let actual_bytes = case.file_sizes.get(binary_file_name).copied();
            let size_matches = expected_bytes
                .zip(actual_bytes.and_then(|value| usize::try_from(value).ok()))
                .is_some_and(|(expected, actual)| expected == actual);
            let mut summary = TomoDeliveryPayloadSummary {
                delivery_plan_uid: delivery.database_uid.clone(),
                purpose: delivery.purpose.clone(),
                binary_file_name: binary_file_name.clone(),
                byte_order: if delivery.purpose.eq_ignore_ascii_case("Fluence") {
                    "fluence_leaf_record_17_bytes".to_string()
                } else {
                    "big_endian_float64".to_string()
                },
                number_of_projections: delivery.number_of_projections,
                number_of_leaves: delivery.number_of_leaves,
                leaf_events_per_projection: delivery.leaf_events_per_projection,
                expected_bytes,
                actual_bytes,
                size_matches,
                ..TomoDeliveryPayloadSummary::default()
            };
            summary.skipped_reason = if binary_file_name.trim().is_empty() {
                Some("delivery plan has empty .dpe file reference".to_string())
            } else if !case.file_paths.contains_key(binary_file_name) {
                Some("referenced .dpe payload file is missing".to_string())
            } else if expected_bytes.is_none() {
                Some("delivery payload dimensions overflow expected size".to_string())
            } else if !size_matches {
                Some("delivery payload size does not match declared geometry".to_string())
            } else if !delivery.purpose.eq_ignore_ascii_case("Fluence")
                && !delivery.purpose.eq_ignore_ascii_case("Machine_Specific")
                && !delivery.purpose.eq_ignore_ascii_case("Machine_Agnostic")
            {
                Some(format!(
                    "unsupported delivery payload purpose {}",
                    delivery.purpose
                ))
            } else {
                None
            };
            summaries.push(summary);
        }
    }
    summaries
}

pub fn parse_dose_payloads(
    case: &TomoCaseInventory,
    archive_path: &Path,
) -> Result<Vec<TomoDosePayloadSummary>, String> {
    let Some(patient) = case.patient.as_ref() else {
        return Ok(Vec::new());
    };

    let mut payloads = Vec::<TomoDosePayloadSummary>::new();
    for dose in &patient.dose_volumes {
        let expected_bytes = expected_payload_bytes(&dose.dimensions, &dose.data_type);
        let actual_bytes = case.file_sizes.get(&dose.binary_file_name).copied();
        let mut summary = TomoDosePayloadSummary {
            image_uid: dose.database_uid.clone(),
            binary_file_name: dose.binary_file_name.clone(),
            data_type: dose.data_type.clone(),
            dimensions: dose.dimensions,
            expected_bytes,
            actual_bytes,
            size_matches: expected_bytes
                .zip(actual_bytes.and_then(|value| usize::try_from(value).ok()))
                .is_some_and(|(expected, actual)| expected == actual),
            ..TomoDosePayloadSummary::default()
        };

        if summary.binary_file_name.trim().is_empty() {
            summary.skipped_reason = Some("dose volume has no binaryFileName".to_string());
            payloads.push(summary);
            continue;
        }
        if !dose.data_type.eq_ignore_ascii_case("Float_Data") {
            summary.skipped_reason = Some(format!(
                "unsupported TOMO dose payload data type {}",
                dose.data_type
            ));
            payloads.push(summary);
            continue;
        }
        if !case.file_indices.contains_key(&dose.binary_file_name)
            && !case.file_paths.contains_key(&dose.binary_file_name)
        {
            summary.skipped_reason = Some("referenced dose payload file is missing".to_string());
            payloads.push(summary);
            continue;
        }
        let Some(expected) = expected_bytes else {
            summary.skipped_reason =
                Some("dose payload dimensions overflow expected size".to_string());
            payloads.push(summary);
            continue;
        };

        let bytes = read_tomo_case_file_bytes(archive_path, case, &dose.binary_file_name)?;
        summary.content_inspected = true;
        summary.actual_bytes = Some(bytes.len() as u64);
        summary.size_matches = bytes.len() == expected;
        if bytes.len() < expected {
            summary.skipped_reason = Some(format!(
                "dose payload is shorter than expected: {} < {} bytes",
                bytes.len(),
                expected
            ));
            payloads.push(summary);
            continue;
        }

        fill_float_payload_stats(&mut summary, &bytes[..expected]);
        payloads.push(summary);
    }

    Ok(payloads)
}

pub fn parse_delivery_payloads(
    case: &TomoCaseInventory,
    archive_path: &Path,
) -> Result<Vec<TomoDeliveryPayloadSummary>, String> {
    let Some(patient) = case.patient.as_ref() else {
        return Ok(Vec::new());
    };

    let mut payloads = Vec::<TomoDeliveryPayloadSummary>::new();
    for delivery in &patient.delivery_plans {
        for binary_file_name in &delivery.binary_file_names {
            let expected_bytes = expected_delivery_payload_bytes(delivery);
            let actual_bytes = case.file_sizes.get(binary_file_name).copied();
            let mut summary = TomoDeliveryPayloadSummary {
                delivery_plan_uid: delivery.database_uid.clone(),
                purpose: delivery.purpose.clone(),
                binary_file_name: binary_file_name.clone(),
                byte_order: "big_endian_float64".to_string(),
                number_of_projections: delivery.number_of_projections,
                number_of_leaves: delivery.number_of_leaves,
                leaf_events_per_projection: delivery.leaf_events_per_projection,
                expected_bytes,
                actual_bytes,
                size_matches: expected_bytes
                    .zip(actual_bytes.and_then(|value| usize::try_from(value).ok()))
                    .is_some_and(|(expected, actual)| expected == actual),
                ..TomoDeliveryPayloadSummary::default()
            };

            if binary_file_name.trim().is_empty() {
                summary.skipped_reason =
                    Some("delivery plan has empty .dpe file reference".to_string());
                payloads.push(summary);
                continue;
            }
            if !case.file_indices.contains_key(binary_file_name)
                && !case.file_paths.contains_key(binary_file_name)
            {
                summary.skipped_reason =
                    Some("referenced .dpe payload file is missing".to_string());
                payloads.push(summary);
                continue;
            }
            let Some(expected) = expected_bytes else {
                summary.skipped_reason =
                    Some("delivery payload dimensions overflow expected size".to_string());
                payloads.push(summary);
                continue;
            };

            let bytes = read_tomo_case_file_bytes(archive_path, case, binary_file_name)?;
            summary.content_inspected = true;
            summary.actual_bytes = Some(bytes.len() as u64);
            summary.size_matches = bytes.len() == expected;
            if bytes.len() < expected {
                summary.skipped_reason = Some(format!(
                    "delivery payload is shorter than expected: {} < {} bytes",
                    bytes.len(),
                    expected
                ));
                payloads.push(summary);
                continue;
            }
            if delivery.purpose.eq_ignore_ascii_case("Fluence") {
                summary.byte_order = "fluence_leaf_record_17_bytes".to_string();
                payloads.push(summary);
                continue;
            }
            if !delivery.purpose.eq_ignore_ascii_case("Machine_Specific")
                && !delivery.purpose.eq_ignore_ascii_case("Machine_Agnostic")
            {
                summary.skipped_reason = Some(format!(
                    "unsupported delivery payload purpose {}",
                    delivery.purpose
                ));
                payloads.push(summary);
                continue;
            }
            fill_f64_payload_stats(&mut summary, &bytes[..expected]);
            payloads.push(summary);
        }
    }

    Ok(payloads)
}

pub fn build_dicom_rt_summary(case: &TomoCaseInventory) -> TomoDicomRtSummary {
    let patient = case.patient.as_ref();
    let structure_sets = patient
        .map(|patient| patient.structure_sets.as_slice())
        .unwrap_or(&[]);
    let plans = patient
        .map(|patient| patient.plans.as_slice())
        .unwrap_or(&[]);
    let dose_volumes = patient
        .map(|patient| patient.dose_volumes.as_slice())
        .unwrap_or(&[]);
    let delivery_plans = patient
        .map(|patient| patient.delivery_plans.as_slice())
        .unwrap_or(&[]);

    let patient_roi_file_names = structure_sets
        .iter()
        .flat_map(|set| set.rois.iter().map(|roi| roi.curve_file_name.clone()))
        .filter(|value| !value.is_empty())
        .collect::<BTreeSet<_>>();
    let curve_file_names = case
        .roi_curve_files
        .iter()
        .map(|file| file.file_name.clone())
        .collect::<BTreeSet<_>>();
    let missing_roi_curve_files = patient_roi_file_names
        .difference(&curve_file_names)
        .cloned()
        .collect::<Vec<_>>();
    let curve_files_without_patient_roi = curve_file_names
        .difference(&patient_roi_file_names)
        .cloned()
        .collect::<Vec<_>>();
    let contour_count = case
        .roi_curve_files
        .iter()
        .map(|file| file.curve_count_parsed)
        .sum::<usize>();
    let point_count = case
        .roi_curve_files
        .iter()
        .map(|file| file.total_points)
        .sum::<usize>();
    let transverse_contour_count = case
        .roi_curve_files
        .iter()
        .flat_map(|file| file.contours.iter())
        .filter(|contour| contour.orientation.eq_ignore_ascii_case("TRANSVERSE"))
        .count();
    let non_transverse_contour_count = contour_count.saturating_sub(transverse_contour_count);
    let mut rtstruct_blockers = Vec::<String>::new();
    if patient.is_none() {
        rtstruct_blockers.push("missing patient XML".to_string());
    }
    if structure_sets.is_empty() {
        rtstruct_blockers.push("missing structureSet entries".to_string());
    }
    if case.roi_curve_files.is_empty() {
        rtstruct_blockers.push("missing ROI curve XML files".to_string());
    }
    if !missing_roi_curve_files.is_empty() {
        rtstruct_blockers
            .push("some patient ROI entries have no matching ROI curve XML".to_string());
    }
    if point_count == 0 {
        rtstruct_blockers.push("ROI curve XML has no parsed contour points".to_string());
    }
    if non_transverse_contour_count > 0 {
        rtstruct_blockers.push("non-transverse TOMO contours need orientation mapping".to_string());
    }

    let delivery_binary_file_count = delivery_plans
        .iter()
        .map(|plan| plan.binary_file_names.len())
        .sum::<usize>();
    let delivery_state_count = delivery_plans
        .iter()
        .map(|plan| plan.state_count)
        .sum::<usize>();
    let decoded_delivery_payload_count = case
        .delivery_payloads
        .iter()
        .filter(|payload| payload.skipped_reason.is_none() && payload.decoded_value_count > 0)
        .count();
    let inspected_numeric_delivery_payload_count = case
        .delivery_payloads
        .iter()
        .filter(|payload| {
            payload.content_inspected && !payload.purpose.eq_ignore_ascii_case("Fluence")
        })
        .count();
    let delivery_value_count = case
        .delivery_payloads
        .iter()
        .map(|payload| payload.decoded_value_count)
        .sum::<usize>();
    let delivery_payload_size_mismatch_count = case
        .delivery_payloads
        .iter()
        .filter(|payload| !payload.size_matches)
        .count();
    let skipped_delivery_payload_count = case
        .delivery_payloads
        .iter()
        .filter(|payload| payload.skipped_reason.is_some())
        .count();
    let approved_plan_trial_uids = plans
        .iter()
        .map(|plan| plan.approved_plan_trial_uid.clone())
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>();
    let mut rtplan_blockers = Vec::<String>::new();
    if plans.is_empty() {
        rtplan_blockers.push("missing TOMO plan metadata".to_string());
    }
    if case.machine.is_none() {
        rtplan_blockers.push("missing machine XML".to_string());
    }
    if delivery_plans.is_empty() {
        rtplan_blockers.push("missing deliveryPlan metadata".to_string());
    }
    if delivery_binary_file_count == 0 {
        rtplan_blockers.push("missing delivery .dpe references".to_string());
    }
    if delivery_payload_size_mismatch_count > 0 {
        rtplan_blockers
            .push("some delivery .dpe payload sizes do not match delivery dimensions".to_string());
    }
    if skipped_delivery_payload_count > 0 {
        rtplan_blockers.push("some delivery .dpe payloads could not be decoded".to_string());
    }
    if decoded_delivery_payload_count == 0 && inspected_numeric_delivery_payload_count > 0 {
        rtplan_blockers
            .push("delivery .dpe payloads were referenced but no values decoded".to_string());
    }

    let dose_file_names = dose_volumes
        .iter()
        .map(|dose| dose.binary_file_name.clone())
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>();
    let missing_dose_payload_files = dose_file_names
        .iter()
        .filter(|file_name| !case.file_names.contains(*file_name))
        .cloned()
        .collect::<Vec<_>>();
    let float_dose_volume_count = dose_volumes
        .iter()
        .filter(|dose| dose.data_type.eq_ignore_ascii_case("Float_Data"))
        .count();
    let decoded_payload_count = case
        .dose_payloads
        .iter()
        .filter(|payload| payload.skipped_reason.is_none() && payload.decoded_value_count > 0)
        .count();
    let inspected_dose_payload_count = case
        .dose_payloads
        .iter()
        .filter(|payload| payload.content_inspected)
        .count();
    let decoded_value_count = case
        .dose_payloads
        .iter()
        .map(|payload| payload.decoded_value_count)
        .sum::<usize>();
    let nonzero_value_count = case
        .dose_payloads
        .iter()
        .map(|payload| payload.nonzero_value_count)
        .sum::<usize>();
    let payload_size_mismatch_count = case
        .dose_payloads
        .iter()
        .filter(|payload| !payload.size_matches)
        .count();
    let skipped_payload_count = case
        .dose_payloads
        .iter()
        .filter(|payload| payload.skipped_reason.is_some())
        .count();
    let full_dose_volume_uids = plans
        .iter()
        .map(|plan| plan.full_dose_volume_uid.clone())
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>();
    let final_dose_volume_uids = plans
        .iter()
        .map(|plan| plan.final_dose_volume_uid.clone())
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>();
    let mut rtdose_blockers = Vec::<String>::new();
    if dose_volumes.is_empty() {
        rtdose_blockers.push("missing TOMO doseVolumeList entries".to_string());
    }
    if !missing_dose_payload_files.is_empty() {
        rtdose_blockers.push("some dose volume .img payload files are missing".to_string());
    }
    if float_dose_volume_count == 0 {
        rtdose_blockers.push("no Float_Data dose volumes found".to_string());
    }
    if payload_size_mismatch_count > 0 {
        rtdose_blockers
            .push("some dose payload sizes do not match dose grid dimensions".to_string());
    }
    if skipped_payload_count > 0 {
        rtdose_blockers.push("some dose payloads could not be decoded".to_string());
    }
    if decoded_payload_count == 0 && inspected_dose_payload_count > 0 {
        rtdose_blockers
            .push("Float_Data dose payloads were located but no values decoded".to_string());
    }

    let mut blockers = Vec::<String>::new();
    blockers.extend(
        rtstruct_blockers
            .iter()
            .map(|value| format!("RTSTRUCT: {}", value)),
    );
    blockers.extend(
        rtplan_blockers
            .iter()
            .map(|value| format!("RTPLAN: {}", value)),
    );
    blockers.extend(
        rtdose_blockers
            .iter()
            .map(|value| format!("RTDOSE: {}", value)),
    );

    TomoDicomRtSummary {
        source_coordinate_unit: "cm".to_string(),
        dicom_coordinate_scale_to_mm: 10.0,
        rtstruct: TomoRtStructReadiness {
            structure_set_count: structure_sets.len(),
            roi_count: structure_sets.iter().map(|set| set.roi_count).sum(),
            roi_curve_file_count: case.roi_curve_files.len(),
            contour_count,
            point_count,
            transverse_contour_count,
            non_transverse_contour_count,
            missing_roi_curve_files,
            curve_files_without_patient_roi,
            can_build_geometry: rtstruct_blockers.is_empty(),
            blockers: rtstruct_blockers,
        },
        rtplan: TomoRtPlanReadiness {
            plan_count: plans.len(),
            prescription_count: plans.iter().map(|plan| plan.prescription_count).sum(),
            delivery_plan_count: delivery_plans.len(),
            delivery_state_count,
            delivery_binary_file_count,
            decoded_delivery_payload_count,
            delivery_value_count,
            delivery_payload_size_mismatch_count,
            skipped_delivery_payload_count,
            machine_name: case
                .machine
                .as_ref()
                .map(|machine| machine.machine_name.clone())
                .unwrap_or_default(),
            machine_model_type: case
                .machine
                .as_ref()
                .map(|machine| machine.machine_model_type.clone())
                .unwrap_or_default(),
            machine_leaf_count: case
                .machine
                .as_ref()
                .and_then(|machine| machine.number_of_leaves),
            approved_plan_trial_uids,
            can_describe_metadata: rtplan_blockers.is_empty(),
            blockers: rtplan_blockers,
        },
        rtdose: TomoRtDoseReadiness {
            dose_volume_count: dose_volumes.len(),
            float_dose_volume_count,
            dose_binary_file_count: dose_file_names.len(),
            decoded_payload_count,
            decoded_value_count,
            nonzero_value_count,
            payload_size_mismatch_count,
            skipped_payload_count,
            missing_dose_payload_files,
            full_dose_volume_uids,
            final_dose_volume_uids,
            can_locate_payloads: rtdose_blockers.is_empty(),
            blockers: rtdose_blockers,
        },
        blockers,
    }
}

#[cfg(test)]
mod zip_tests {
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};

    use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};

    use super::*;

    static NEXT_ARCHIVE: AtomicU64 = AtomicU64::new(0);

    #[test]
    fn zip_inventory_and_payload_preserve_names_and_bytes() {
        let path = std::env::temp_dir().join(format!(
            "pms-tomo-zip-{}-{}.zip",
            std::process::id(),
            NEXT_ARCHIVE.fetch_add(1, Ordering::Relaxed)
        ));
        let mut writer = ZipWriter::new(File::create(&path).unwrap());
        for (name, method, content) in [
            (
                "case\\图像.img",
                CompressionMethod::Stored,
                b"stored".as_slice(),
            ),
            (
                "case/dose.img",
                CompressionMethod::Deflated,
                b"deflated".as_slice(),
            ),
            (
                "case/caf\u{e9}.img",
                CompressionMethod::Deflated,
                b"unflagged".as_slice(),
            ),
        ] {
            writer
                .start_file(
                    name,
                    SimpleFileOptions::default().compression_method(method),
                )
                .unwrap();
            writer.write_all(content).unwrap();
        }
        writer.finish().unwrap();
        let mut bytes = fs::read(&path).unwrap();
        let raw_zip = zip::ZipArchive::new(std::io::Cursor::new(&bytes)).unwrap();
        let metadata = raw_zip.metadata();
        let entry = metadata.entry(2).unwrap();
        let flag_offsets = [
            entry.header_start() as usize + 6,
            entry.central_header_start() as usize + 8,
        ];
        drop(raw_zip);
        for offset in flag_offsets {
            let flags = u16::from_le_bytes([bytes[offset], bytes[offset + 1]]) & !(1 << 11);
            bytes[offset..offset + 2].copy_from_slice(&flags.to_le_bytes());
        }
        fs::write(&path, bytes).unwrap();

        let mut zip = ZipArchive::new(File::open(&path).unwrap()).unwrap();
        let sources = collect_zip_entry_sources(&mut zip, &path).unwrap();
        assert_eq!(sources.len(), 3);
        assert_eq!(sources[0].full_name, "case/图像.img");
        assert_eq!(sources[1].full_name, "case/dose.img");
        assert_eq!(sources[2].full_name, "case/caf\u{251c}\u{2310}.img");
        let mut case = TomoCaseInventory::default();
        for source in sources {
            case.file_indices.insert(source.full_name, source.index);
        }
        assert_eq!(
            read_tomo_case_file_bytes(&path, &case, "case/图像.img").unwrap(),
            b"stored"
        );
        assert_eq!(
            read_tomo_case_file_bytes(&path, &case, "case/dose.img").unwrap(),
            b"deflated"
        );
        assert_eq!(
            read_tomo_case_file_bytes(&path, &case, "case/caf\u{251c}\u{2310}.img").unwrap(),
            b"unflagged"
        );
        drop(zip);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn zip_probe_reports_ambiguous_names_instead_of_hiding_members() {
        let path = std::env::temp_dir().join(format!(
            "pms-tomo-ambiguous-{}-{}.zip",
            std::process::id(),
            NEXT_ARCHIVE.fetch_add(1, Ordering::Relaxed)
        ));
        let mut writer = ZipWriter::new(File::create(&path).unwrap());
        for name in [
            b"case/caf\x82.img".as_slice(),
            "case/caf\u{e9}.img".as_bytes(),
        ] {
            writer
                .start_file_with_options(SimpleFileOptions::default().name(name))
                .unwrap();
            writer.write_all(b"payload").unwrap();
        }
        writer.finish().unwrap();
        let error = try_read_zip_inventory(&path).unwrap_err();
        assert!(error.contains("duplicate decoded member name"));
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn corrupt_zip_payload_reports_decode_failure() {
        let path = std::env::temp_dir().join(format!(
            "pms-tomo-corrupt-{}-{}.zip",
            std::process::id(),
            NEXT_ARCHIVE.fetch_add(1, Ordering::Relaxed)
        ));
        let mut writer = ZipWriter::new(File::create(&path).unwrap());
        writer
            .start_file(
                "case/dose.img",
                SimpleFileOptions::default().compression_method(CompressionMethod::Stored),
            )
            .unwrap();
        writer.write_all(b"payload").unwrap();
        writer.finish().unwrap();
        let mut zip = ZipArchive::new(File::open(&path).unwrap()).unwrap();
        let offset = usize::try_from(zip.by_index(0).unwrap().data_start().unwrap()).unwrap();
        drop(zip);
        let mut bytes = fs::read(&path).unwrap();
        bytes[offset] ^= 1;
        fs::write(&path, bytes).unwrap();
        let mut case = TomoCaseInventory::default();
        case.file_indices.insert("case/dose.img".to_string(), 0);
        let error = read_tomo_case_file_bytes(&path, &case, "case/dose.img").unwrap_err();
        assert!(error.contains("Failed to decode TOMO case file case/dose.img"));
        fs::remove_file(path).unwrap();
    }
}
