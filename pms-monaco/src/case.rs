//! Monaco archive case inventory and payload parsing.
//!
//! This module owns the archive-inventory builders moved out of the CLI and a
//! self-contained lossy DICOM reader used to resolve CT image geometry.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use dicom_core::dictionary::DataDictionary;
use dicom_core::{DataElement, PrimitiveValue, Tag, VR};
use dicom_dictionary_std::{tags, uids, StandardDataDictionary};
use dicom_object::file::ReadPreamble;
use dicom_object::{
    open_file, DefaultDicomObject, DicomCollectorOptions, FileMetaTableBuilder, InMemDicomObject,
};

use crate::hints::{first_number_after, parse_hyp_structure_names, parse_xlog_segment_count};
use crate::inventory::{
    MonacoArchiveInventory, MonacoArchiveProbe, MonacoCaseInventory, MonacoCtSetSummary,
    MonacoDicomMappingSummary, MonacoMappedPlanSummary, MonacoPatientSummary, MonacoPlanSummary,
    MonacoStructureSummary,
};
use crate::naming::parse_bool;
use crate::parse::{parse_coordinate_values, parse_f64, parse_i64, parse_usize};
use crate::readiness::{attach_geometry_stats, build_dicom_rt_summary};
use crate::structure::{parse_monaco_plan_saved_datetime, parse_monaco_structure_records};
use crate::tel::parse_monaco_hyp_prescription_text;
use crate::text::{parse_monaco_info_image_center, parse_multi_float};
use crate::wc::{
    drop_closing_duplicate_point, monaco_wc_has_explicit_dicom_geometry, z_from_wc_path,
    MonacoContourGeometry, MonacoStructureGeometryStats, WcGeometrySummary,
};

const MONACO_SHARED_RESOURCE_DIRS: &[&str] = &["TreatmentUnits", "tele", "~anatomy", "idv"];
const G_IMPLEMENTATION_CLASS_UID: &str = "1.2.826.0.1.3680043.8.498.75006884747854523615841001";

pub fn probe_directory(root: &Path) -> Result<MonacoArchiveProbe, String> {
    let case_dirs = collect_case_dirs(root)?;
    if case_dirs.is_empty() {
        return Ok(MonacoArchiveProbe::default());
    }

    let mut inventory = MonacoArchiveInventory::default();
    for case_dir in &case_dirs {
        match parse_case(case_dir) {
            Ok(case) => {
                inventory.patient_files += case.file_count;
                inventory.patient_bytes += case.total_bytes;
                merge_counts(
                    &mut inventory.patient_extension_counts,
                    &case.extension_counts,
                );
                inventory.cases.push(case);
            }
            Err(error) => inventory.parse_warnings.push(format!(
                "Failed to parse Monaco case {}: {}",
                case_dir.display(),
                error
            )),
        }
    }
    inventory.case_count = inventory.cases.len();
    collect_file_counts(
        root,
        &mut inventory.total_files,
        &mut inventory.total_bytes,
        &mut inventory.extension_counts,
    )?;
    for resource_root in collect_monaco_shared_resource_roots(root)? {
        inventory
            .shared_resource_roots
            .push(file_name_string(&resource_root));
        collect_file_counts(
            &resource_root,
            &mut inventory.shared_resource_files,
            &mut inventory.shared_resource_bytes,
            &mut inventory.shared_resource_extension_counts,
        )?;
    }

    let mut reasons = vec![format!(
        "Monaco patient-folder layout detected with {} case(s)",
        inventory.case_count
    )];
    if inventory
        .cases
        .iter()
        .any(|case| !case.ct_sets.is_empty() && !case.plans.is_empty())
    {
        reasons.push("case folders contain CT set and plan subfolders".to_string());
    }
    if inventory.cases.iter().any(|case| {
        case.ct_sets
            .iter()
            .any(|ct_set| ct_set.wc_file_count > 0 && ct_set.dcm_file_count > 0)
    }) {
        reasons.push("CT DICOM slices and Monaco WC contour slices were found".to_string());
    }

    Ok(MonacoArchiveProbe {
        is_candidate: inventory.case_count > 0,
        reasons,
        inventory: Some(inventory),
    })
}

pub fn collect_monaco_shared_resource_roots(root: &Path) -> Result<Vec<PathBuf>, String> {
    if looks_like_monaco_case_dir(root) {
        return Ok(Vec::new());
    }
    let mut resource_roots = Vec::<PathBuf>::new();
    for entry in fs::read_dir(root).map_err(|error| {
        format!(
            "Failed to read Monaco directory {}: {}",
            root.display(),
            error
        )
    })? {
        let entry = entry.map_err(|error| {
            format!(
                "Failed to enumerate Monaco directory {}: {}",
                root.display(),
                error
            )
        })?;
        let path = entry.path();
        let name = file_name_string(&path);
        if path.is_dir()
            && MONACO_SHARED_RESOURCE_DIRS
                .iter()
                .any(|candidate| name.eq_ignore_ascii_case(candidate))
        {
            resource_roots.push(path);
        }
    }
    resource_roots.sort();
    Ok(resource_roots)
}

pub fn collect_case_dirs(root: &Path) -> Result<Vec<PathBuf>, String> {
    let mut case_dirs = Vec::<PathBuf>::new();
    if looks_like_monaco_case_dir(root) {
        case_dirs.push(root.to_path_buf());
    } else {
        for entry in fs::read_dir(root).map_err(|error| {
            format!(
                "Failed to read Monaco directory {}: {}",
                root.display(),
                error
            )
        })? {
            let entry = entry.map_err(|error| {
                format!(
                    "Failed to enumerate Monaco directory {}: {}",
                    root.display(),
                    error
                )
            })?;
            let path = entry.path();
            if path.is_dir() && looks_like_monaco_case_dir(&path) {
                case_dirs.push(path);
            }
        }
    }
    case_dirs.sort();
    Ok(case_dirs)
}

pub fn looks_like_monaco_case_dir(path: &Path) -> bool {
    if !path.is_dir() {
        return false;
    }
    let mut has_demographic = false;
    let mut has_ct_set = false;
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(_) => return false,
    };
    for entry in entries.filter_map(Result::ok) {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if entry.path().is_file() && name.starts_with("demographic.") {
            has_demographic = true;
        }
        if entry.path().is_dir() && name.to_ascii_uppercase().contains("~CT") {
            has_ct_set = true;
        }
    }
    has_demographic && (has_ct_set || path.join("plan").is_dir())
}

pub fn parse_case(case_dir: &Path) -> Result<MonacoCaseInventory, String> {
    let mut case = MonacoCaseInventory {
        folder_name: file_name_string(case_dir),
        ..Default::default()
    };

    collect_file_counts(
        case_dir,
        &mut case.file_count,
        &mut case.total_bytes,
        &mut case.extension_counts,
    )?;
    case.patient = parse_patient_summary(case_dir, &mut case.parse_warnings)?;
    case.mapping = parse_dicom_mapping(case_dir, &mut case.parse_warnings)?;
    case.ct_sets = parse_ct_sets(case_dir, &mut case.parse_warnings)?;
    case.plans = parse_plans(case_dir, case.mapping.as_ref(), &mut case.parse_warnings)?;
    case.dicom_rt = build_dicom_rt_summary(&case);

    Ok(case)
}

pub fn parse_patient_summary(
    case_dir: &Path,
    warnings: &mut Vec<String>,
) -> Result<Option<MonacoPatientSummary>, String> {
    let demographic_path = fs::read_dir(case_dir)
        .map_err(|error| {
            format!(
                "Failed to read case directory {}: {}",
                case_dir.display(),
                error
            )
        })?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| {
            path.is_file()
                && path
                    .file_name()
                    .and_then(|value| value.to_str())
                    .map(|name| name.starts_with("demographic."))
                    .unwrap_or(false)
        });
    let Some(path) = demographic_path else {
        warnings.push("missing demographic file".to_string());
        return Ok(None);
    };
    let lines = read_trimmed_lines(&path)?;
    let source_patient_key = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_string();
    let (birth_date, sex) = find_birth_date_and_sex(&lines);
    Ok(Some(MonacoPatientSummary {
        patient_name: line_at(&lines, 2),
        patient_id: line_at(&lines, 3),
        birth_date,
        sex,
        archive_date_time: lines.last().cloned().unwrap_or_default(),
        source_patient_key,
    }))
}

/// Monaco does not keep a fixed line count between the patient block and the
/// date of birth, so the pair is located by content instead of an offset: a
/// `YYYYMMDD.hhmmss` line followed by a one-letter sex code.
fn find_birth_date_and_sex(lines: &[String]) -> (String, String) {
    for (index, line) in lines.iter().enumerate().skip(5) {
        let value = line.trim();
        if !looks_like_monaco_datetime(value) || value.starts_with("19700101") {
            continue;
        }
        let sex = lines
            .iter()
            .skip(index + 1)
            .map(|candidate| candidate.trim())
            .find(|candidate| !candidate.is_empty())
            .filter(|candidate| is_sex_code(candidate))
            .map(|candidate| candidate.to_ascii_uppercase())
            .unwrap_or_default();
        return (value.to_string(), sex);
    }
    (String::new(), String::new())
}

fn looks_like_monaco_datetime(value: &str) -> bool {
    match value.split_once('.') {
        Some((date, time)) => {
            date.len() == 8
                && time.len() == 6
                && date.chars().all(|character| character.is_ascii_digit())
                && time.chars().all(|character| character.is_ascii_digit())
        }
        None => false,
    }
}

fn is_sex_code(value: &str) -> bool {
    matches!(
        value.to_ascii_uppercase().as_str(),
        "M" | "F" | "O" | "MALE" | "FEMALE" | "OTHER"
    )
}

pub fn parse_dicom_mapping(
    case_dir: &Path,
    warnings: &mut Vec<String>,
) -> Result<Option<MonacoDicomMappingSummary>, String> {
    let path = case_dir.join("DcmMappingData.xml");
    if !path.is_file() {
        return Ok(None);
    }
    let text = fs::read_to_string(&path)
        .map_err(|error| format!("Failed to read {}: {}", path.display(), error))?;
    let document = match roxmltree::Document::parse(&text) {
        Ok(document) => document,
        Err(error) => {
            warnings.push(format!("failed to parse DcmMappingData.xml: {}", error));
            return Ok(None);
        }
    };
    let mut plans = Vec::<MonacoMappedPlanSummary>::new();
    for node in document
        .descendants()
        .filter(|node| node.has_tag_name("Plan"))
    {
        plans.push(MonacoMappedPlanSummary {
            id: node.attribute("Id").unwrap_or_default().to_string(),
            dicom_uid: child_text(node, "DicomUid").unwrap_or_default(),
            cfs: child_text(node, "CFS").and_then(|value| parse_bool(&value)),
            to_adapted_plan_integrator: child_text(node, "ToAdaptedPlanIntegrator")
                .and_then(|value| parse_bool(&value)),
        });
    }
    Ok(Some(MonacoDicomMappingSummary {
        plan_count: plans.len(),
        plans,
    }))
}

pub fn parse_ct_sets(
    case_dir: &Path,
    warnings: &mut Vec<String>,
) -> Result<Vec<MonacoCtSetSummary>, String> {
    let mut ct_sets = Vec::<MonacoCtSetSummary>::new();
    for entry in fs::read_dir(case_dir).map_err(|error| {
        format!(
            "Failed to read case directory {}: {}",
            case_dir.display(),
            error
        )
    })? {
        let entry = entry.map_err(|error| {
            format!(
                "Failed to enumerate case directory {}: {}",
                case_dir.display(),
                error
            )
        })?;
        let ct_dir = entry.path();
        if !ct_dir.is_dir() || !ct_dir.join("info").is_file() {
            continue;
        }

        let mut ct_set = MonacoCtSetSummary {
            folder_name: file_name_string(&ct_dir),
            ..Default::default()
        };
        let info_lines = read_trimmed_lines(&ct_dir.join("info"))?;
        ct_set.description = line_at(&info_lines, 1);
        ct_set.patient_position = line_at(&info_lines, 14);
        ct_set.slice_count_declared = line_at(&info_lines, 6)
            .split(',')
            .next()
            .and_then(parse_usize);
        ct_set.image_uid_sample = sample_uids(&info_lines, 3);
        ct_set.frame_or_study_uid_sample = info_lines
            .iter()
            .filter(|line| line.starts_with("1."))
            .skip(3)
            .take(3)
            .cloned()
            .collect();

        ct_set.ct_file_count = count_files_with_extension(&ct_dir, "ct")?;
        ct_set.wc_file_count = count_files_with_extension(&ct_dir, "wc")?;
        ct_set.dcm_file_count = count_files_with_extension(&ct_dir.join("DCMData"), "dcm")?;
        ct_set.image_center_patient_mm = read_monaco_ct_image_center(&ct_dir)?;
        ct_set.structures = parse_contournames(&ct_dir.join("contournames"), warnings)?;
        ct_set.structure_count_parsed = ct_set.structures.len();
        ct_set.structure_count_declared =
            parse_structure_count_declared(&ct_dir.join("contournames"))?;

        let geometry = parse_wc_geometry(&ct_dir)?;
        ct_set.wc_has_explicit_dicom_geometry = geometry.has_explicit_dicom_geometry;
        ct_set.wc_slice_count = geometry.slice_count;
        ct_set.contour_count = geometry.contour_count;
        ct_set.contour_point_count = geometry.point_count;
        ct_set.contour_structure_numbers = geometry.structure_numbers.iter().copied().collect();
        ct_set.contour_z_min_mm = geometry.z_min_mm;
        ct_set.contour_z_max_mm = geometry.z_max_mm;
        warnings.extend(geometry.warnings.clone());
        attach_geometry_stats(&mut ct_set.structures, &geometry.structure_stats);

        if ct_set.structure_count_declared != Some(ct_set.structure_count_parsed) {
            warnings.push(format!(
                "{} contournames declared {:?} structure(s), parsed {} record(s)",
                ct_set.folder_name, ct_set.structure_count_declared, ct_set.structure_count_parsed
            ));
        }

        ct_sets.push(ct_set);
    }
    ct_sets.sort_by(|left, right| left.folder_name.cmp(&right.folder_name));
    Ok(ct_sets)
}

pub fn parse_plans(
    case_dir: &Path,
    mapping: Option<&MonacoDicomMappingSummary>,
    warnings: &mut Vec<String>,
) -> Result<Vec<MonacoPlanSummary>, String> {
    let plan_root = case_dir.join("plan");
    if !plan_root.is_dir() {
        return Ok(Vec::new());
    }
    let mut plans = Vec::<MonacoPlanSummary>::new();
    for entry in fs::read_dir(&plan_root).map_err(|error| {
        format!(
            "Failed to read plan directory {}: {}",
            plan_root.display(),
            error
        )
    })? {
        let entry = entry.map_err(|error| {
            format!(
                "Failed to enumerate plan directory {}: {}",
                plan_root.display(),
                error
            )
        })?;
        let plan_dir = entry.path();
        if !plan_dir.is_dir() {
            continue;
        }
        plans.push(parse_plan_dir(&plan_dir, mapping, warnings)?);
    }
    plans.sort_by(|left, right| left.folder_name.cmp(&right.folder_name));
    Ok(plans)
}

pub fn parse_plan_dir(
    plan_dir: &Path,
    mapping: Option<&MonacoDicomMappingSummary>,
    warnings: &mut Vec<String>,
) -> Result<MonacoPlanSummary, String> {
    let mut summary = MonacoPlanSummary {
        folder_name: file_name_string(plan_dir),
        ..Default::default()
    };
    summary.mapped_dicom_uid = mapping
        .and_then(|mapping| {
            mapping
                .plans
                .iter()
                .find(|plan| plan.id == summary.folder_name)
                .map(|plan| plan.dicom_uid.clone())
        })
        .unwrap_or_default();

    let plan_file = plan_dir.join("plan");
    if plan_file.is_file() {
        let lines = read_trimmed_lines(&plan_file)?;
        summary.plan_label = line_at(&lines, 2);
        summary.patient_id = line_at(&lines, 4);
        summary.ct_set_label = line_at(&lines, 6);
        summary.anatomy = line_at(&lines, 7);
        let (plan_saved_date, plan_saved_time) = parse_monaco_plan_saved_datetime(&lines);
        summary.plan_saved_date = plan_saved_date;
        summary.plan_saved_time = plan_saved_time;
    } else {
        summary.plan_label = summary.folder_name.clone();
    }

    let mut hyp_files = files_with_extension(plan_dir, "hyp")?;
    hyp_files.sort();
    if let Some(path) = hyp_files.first() {
        summary.hyp_file = path
            .file_name()
            .and_then(|value| value.to_str())
            .map(str::to_string);
        summary.hyp_bytes = Some(file_size(path).unwrap_or_default());
        let text = fs::read_to_string(path)
            .map_err(|error| format!("Failed to read {}: {}", path.display(), error))?;
        summary.hyp_voi_count = count_marker_lines(&text, "!VOIDEF");
        summary.hyp_cost_function_count = count_marker_lines(&text, "!COSTFUNCTION");
        summary.hyp_structure_names = parse_hyp_structure_names(&text);
        let prescription = parse_monaco_hyp_prescription_text(&text);
        summary.hyp_fraction_count = prescription.fraction_count;
        summary.hyp_prescription_dose_gy = prescription.total_dose_gy;
    }

    for entry in fs::read_dir(plan_dir).map_err(|error| {
        format!(
            "Failed to read plan directory {}: {}",
            plan_dir.display(),
            error
        )
    })? {
        let entry = entry.map_err(|error| {
            format!(
                "Failed to enumerate plan directory {}: {}",
                plan_dir.display(),
                error
            )
        })?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = path
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let size = file_size(&path).unwrap_or_default();
        if name.starts_with("dose.") {
            summary.dose_file_count += 1;
            summary.dose_bytes += size;
        }
        if name.starts_with("tel.") {
            summary.tel_file_count += 1;
            summary.tel_bytes += size;
        }
        if name.ends_with(".xlog") {
            summary.xlog_file_count += 1;
            summary.xlog_bytes += size;
            parse_xlog_hints(&path, &mut summary, warnings)?;
        }
        if name.ends_with(".xml") {
            summary.xml_file_count += 1;
        }
    }

    parse_dose_norm_settings(plan_dir, &mut summary, warnings)?;
    parse_dvh_params(plan_dir, &mut summary, warnings)?;

    Ok(summary)
}

pub fn parse_contournames(
    path: &Path,
    warnings: &mut Vec<String>,
) -> Result<Vec<MonacoStructureSummary>, String> {
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let lines = read_trimmed_lines(path)?;
    let structures = parse_monaco_structure_records(&lines);

    if structures.is_empty() {
        warnings.push(format!(
            "failed to parse structure records from {}",
            path.display()
        ));
    }
    Ok(structures)
}

pub fn parse_structure_count_declared(path: &Path) -> Result<Option<usize>, String> {
    if !path.is_file() {
        return Ok(None);
    }
    let lines = read_trimmed_lines(path)?;
    Ok(lines.get(1).and_then(|value| parse_usize(value)))
}

pub fn parse_wc_geometry(ct_dir: &Path) -> Result<WcGeometrySummary, String> {
    let mut summary = WcGeometrySummary::default();
    let mut explicit_geometry_mode = None::<bool>;
    let mut wc_files = files_with_extension(ct_dir, "wc")?;
    wc_files.sort();
    for path in wc_files {
        let z_mm = z_from_wc_path(&path);
        if let Some(z) = z_mm {
            summary.z_min_mm = Some(summary.z_min_mm.map_or(z, |current| current.min(z)));
            summary.z_max_mm = Some(summary.z_max_mm.map_or(z, |current| current.max(z)));
        }
        let lines = read_trimmed_lines(&path)?;
        if lines.len() <= 8 {
            continue;
        }
        let has_explicit_geometry = monaco_wc_has_explicit_dicom_geometry(&lines);
        if let Some(expected) = explicit_geometry_mode {
            if expected != has_explicit_geometry {
                return Err(format!(
                    "Monaco CT set {} mixes legacy and explicit-DICOM WC geometry",
                    ct_dir.display()
                ));
            }
        } else {
            explicit_geometry_mode = Some(has_explicit_geometry);
            summary.has_explicit_dicom_geometry = has_explicit_geometry;
        }
        summary.slice_count += 1;
        let mut index = 5usize;
        while index + 1 < lines.len() {
            let point_count = match parse_usize(&lines[index]) {
                Some(value) if value > 0 => value,
                _ => {
                    index += 1;
                    continue;
                }
            };
            let Some(structure_number) = parse_i64(&lines[index + 1]) else {
                index += 1;
                continue;
            };
            let coord_line_count = (point_count * 2).div_ceil(10);
            if index + 2 + coord_line_count > lines.len() + 1 {
                summary.warnings.push(format!(
                    "{} ended before {} point contour for structure {} was complete",
                    path.display(),
                    point_count,
                    structure_number
                ));
                break;
            }
            summary.contour_count += 1;
            summary.point_count += point_count;
            summary.structure_numbers.insert(structure_number);
            let stats = summary
                .structure_stats
                .entry(structure_number)
                .or_insert_with(MonacoStructureGeometryStats::default);
            stats.contour_count += 1;
            stats.point_count += point_count;
            if let Some(z) = z_mm {
                stats.z_values.insert(format!("{:.3}", z));
            }
            if let Some(z) = z_mm {
                let coordinate_values =
                    parse_coordinate_values(&lines[index + 2..index + 2 + coord_line_count]);
                if coordinate_values.len() < point_count.saturating_mul(2) {
                    summary.warnings.push(format!(
                        "{} contour for structure {} declared {} point(s), parsed {} coordinate value(s)",
                        path.display(),
                        structure_number,
                        point_count,
                        coordinate_values.len()
                    ));
                } else {
                    let mut points_mm = Vec::<[f64; 2]>::new();
                    for chunk in coordinate_values.chunks(2).take(point_count) {
                        if chunk.len() == 2 {
                            points_mm.push([chunk[0], chunk[1]]);
                        }
                    }
                    if points_mm.len() >= 3 {
                        drop_closing_duplicate_point(&mut points_mm);
                        summary.contours.push(MonacoContourGeometry {
                            structure_number,
                            z_mm: z,
                            points_mm,
                        });
                    }
                }
            }
            index += 2 + coord_line_count;
        }
    }
    Ok(summary)
}

pub fn read_monaco_ct_image_center(ct_dir: &Path) -> Result<Option<[f64; 2]>, String> {
    let mut files = files_with_extension(&ct_dir.join("DCMData"), "dcm")?;
    files.sort();
    for path in files {
        let Ok(object) = open_dicom_file_lossy(&path) else {
            continue;
        };
        let Some(ipp) = object
            .element(tags::IMAGE_POSITION_PATIENT)
            .ok()
            .and_then(|element| element.to_multi_float64().ok())
        else {
            continue;
        };
        let Some(iop) = object
            .element(tags::IMAGE_ORIENTATION_PATIENT)
            .ok()
            .and_then(|element| element.to_multi_float64().ok())
        else {
            continue;
        };
        let Some(spacing) = object
            .element(tags::PIXEL_SPACING)
            .ok()
            .and_then(|element| element.to_multi_float64().ok())
        else {
            continue;
        };
        let Some(rows) = object
            .element(tags::ROWS)
            .ok()
            .and_then(|element| element.to_int::<usize>().ok())
        else {
            continue;
        };
        let Some(columns) = object
            .element(tags::COLUMNS)
            .ok()
            .and_then(|element| element.to_int::<usize>().ok())
        else {
            continue;
        };
        if ipp.len() < 3 || iop.len() < 6 || spacing.len() < 2 || rows == 0 || columns == 0 {
            continue;
        }
        let column_offset = spacing[1] * columns.saturating_sub(1) as f64 / 2.0;
        let row_offset = spacing[0] * rows.saturating_sub(1) as f64 / 2.0;
        return Ok(Some([
            ipp[0] + iop[0] * column_offset + iop[3] * row_offset,
            ipp[1] + iop[1] * column_offset + iop[4] * row_offset,
        ]));
    }
    let info_lines = read_trimmed_lines(&ct_dir.join("info"))?;
    Ok(parse_monaco_info_image_center(&info_lines))
}

pub fn parse_xlog_hints(
    path: &Path,
    summary: &mut MonacoPlanSummary,
    warnings: &mut Vec<String>,
) -> Result<(), String> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) => {
            warnings.push(format!("failed to read {}: {}", path.display(), error));
            return Ok(());
        }
    };
    for line in text.lines() {
        if summary.segment_count_hint.is_none() {
            summary.segment_count_hint = parse_xlog_segment_count(line);
        }
        if summary.total_mu_hint.is_none() && line.contains("Total MU:") {
            summary.total_mu_hint = first_number_after(line, "Total MU:");
        }
        if line.contains("Dose Calculation Completed") {
            summary.dose_calculation_completed = true;
        }
    }
    Ok(())
}

pub fn parse_dose_norm_settings(
    plan_dir: &Path,
    summary: &mut MonacoPlanSummary,
    warnings: &mut Vec<String>,
) -> Result<(), String> {
    let path = plan_dir.join("dosenormsettings.xml");
    if !path.is_file() {
        return Ok(());
    }
    let text = fs::read_to_string(&path)
        .map_err(|error| format!("Failed to read {}: {}", path.display(), error))?;
    let document = match roxmltree::Document::parse(&text) {
        Ok(document) => document,
        Err(error) => {
            warnings.push(format!("failed to parse dosenormsettings.xml: {}", error));
            return Ok(());
        }
    };
    summary.dose_norm_ref_value = document
        .descendants()
        .find(|node| node.has_tag_name("RefValue"))
        .and_then(|node| node.text())
        .and_then(parse_f64);
    summary.dose_norm_ref_percent = document
        .descendants()
        .find(|node| node.has_tag_name("RefPercent"))
        .and_then(|node| node.text())
        .and_then(parse_f64);
    Ok(())
}

pub fn parse_dvh_params(
    plan_dir: &Path,
    summary: &mut MonacoPlanSummary,
    warnings: &mut Vec<String>,
) -> Result<(), String> {
    let path = plan_dir.join("dvhparam.xml");
    if !path.is_file() {
        return Ok(());
    }
    let text = fs::read_to_string(&path)
        .map_err(|error| format!("Failed to read {}: {}", path.display(), error))?;
    let document = match roxmltree::Document::parse(&text) {
        Ok(document) => document,
        Err(error) => {
            warnings.push(format!("failed to parse dvhparam.xml: {}", error));
            return Ok(());
        }
    };
    for axis in document.descendants().filter(|node| node.has_tag_name("X")) {
        summary.dvh_x_absolute = child_text(axis, "Absolute").and_then(|value| parse_f64(&value));
    }
    for axis in document.descendants().filter(|node| node.has_tag_name("Y")) {
        summary.dvh_y_absolute = child_text(axis, "Absolute").and_then(|value| parse_f64(&value));
    }
    Ok(())
}

pub fn collect_file_counts(
    root: &Path,
    file_count: &mut usize,
    total_bytes: &mut u64,
    extension_counts: &mut BTreeMap<String, usize>,
) -> Result<(), String> {
    if !root.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(root)
        .map_err(|error| format!("Failed to read directory {}: {}", root.display(), error))?
    {
        let entry = entry.map_err(|error| {
            format!(
                "Failed to enumerate directory {}: {}",
                root.display(),
                error
            )
        })?;
        let path = entry.path();
        if path.is_dir() {
            collect_file_counts(&path, file_count, total_bytes, extension_counts)?;
        } else if path.is_file() {
            *file_count += 1;
            *total_bytes += file_size(&path).unwrap_or_default();
            let extension = normalized_extension(&path);
            *extension_counts.entry(extension).or_insert(0) += 1;
        }
    }
    Ok(())
}

pub fn merge_counts(target: &mut BTreeMap<String, usize>, source: &BTreeMap<String, usize>) {
    for (key, value) in source {
        *target.entry(key.clone()).or_insert(0) += value;
    }
}

pub fn read_trimmed_lines(path: &Path) -> Result<Vec<String>, String> {
    let text = fs::read_to_string(path)
        .map_err(|error| format!("Failed to read {}: {}", path.display(), error))?;
    Ok(text.lines().map(|line| line.trim().to_string()).collect())
}

pub fn files_with_extension(root: &Path, extension: &str) -> Result<Vec<PathBuf>, String> {
    if !root.is_dir() {
        return Ok(Vec::new());
    }
    let mut files = Vec::<PathBuf>::new();
    let extension = extension.to_ascii_lowercase();
    for entry in fs::read_dir(root)
        .map_err(|error| format!("Failed to read directory {}: {}", root.display(), error))?
    {
        let entry = entry.map_err(|error| {
            format!(
                "Failed to enumerate directory {}: {}",
                root.display(),
                error
            )
        })?;
        let path = entry.path();
        if path.is_file() && normalized_extension(&path) == extension {
            files.push(path);
        }
    }
    Ok(files)
}

pub fn count_files_with_extension(root: &Path, extension: &str) -> Result<usize, String> {
    Ok(files_with_extension(root, extension)?.len())
}

pub fn count_marker_lines(text: &str, marker: &str) -> usize {
    text.lines().filter(|line| line.trim() == marker).count()
}

pub fn sample_uids(lines: &[String], limit: usize) -> Vec<String> {
    lines
        .iter()
        .filter(|line| line.starts_with("1."))
        .take(limit)
        .cloned()
        .collect()
}

pub fn child_text(node: roxmltree::Node<'_, '_>, tag_name: &str) -> Option<String> {
    node.children()
        .find(|child| child.has_tag_name(tag_name))
        .and_then(|child| child.text())
        .map(|value| value.trim().to_string())
}

pub fn line_at(lines: &[String], index: usize) -> String {
    lines.get(index).cloned().unwrap_or_default()
}

pub fn file_size(path: &Path) -> Option<u64> {
    fs::metadata(path).ok().map(|metadata| metadata.len())
}

pub fn file_name_string(path: &Path) -> String {
    path.file_name()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_string()
}

pub fn normalized_extension(path: &Path) -> String {
    path.extension()
        .and_then(|value| value.to_str())
        .map(|value| value.to_ascii_lowercase())
        .unwrap_or_default()
}

pub fn read_required_dicom_string(
    object: &dicom_object::DefaultDicomObject,
    tag: dicom_core::Tag,
) -> Result<String, String> {
    read_optional_dicom_string(object, tag)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| format!("Missing required DICOM tag {:?}", tag))
}

pub fn read_optional_dicom_string(
    object: &dicom_object::DefaultDicomObject,
    tag: dicom_core::Tag,
) -> Option<String> {
    object
        .element(tag)
        .ok()?
        .to_str()
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

pub fn read_slice_z_mm(object: &dicom_object::DefaultDicomObject) -> Option<f64> {
    let ipp = read_optional_dicom_string(object, tags::IMAGE_POSITION_PATIENT)
        .map(|value| parse_multi_float(&value))
        .unwrap_or_default();
    let iop = read_optional_dicom_string(object, tags::IMAGE_ORIENTATION_PATIENT)
        .map(|value| parse_multi_float(&value))
        .unwrap_or_default();
    if ipp.len() >= 3 && iop.len() >= 6 {
        let row = [iop[0], iop[1], iop[2]];
        let col = [iop[3], iop[4], iop[5]];
        let normal = [
            row[1] * col[2] - row[2] * col[1],
            row[2] * col[0] - row[0] * col[2],
            row[0] * col[1] - row[1] * col[0],
        ];
        return Some(normal[0] * ipp[0] + normal[1] * ipp[1] + normal[2] * ipp[2]);
    }
    read_optional_dicom_string(object, tags::SLICE_LOCATION).and_then(|value| parse_f64(&value))
}

pub fn open_dicom_file_lossy(path: &Path) -> Result<DefaultDicomObject, String> {
    if let Ok(object) = open_file(path) {
        return Ok(object);
    }

    for transfer_syntax in [
        uids::EXPLICIT_VR_LITTLE_ENDIAN,
        uids::IMPLICIT_VR_LITTLE_ENDIAN,
    ] {
        for read_preamble in [ReadPreamble::Always, ReadPreamble::Never] {
            let mut collector = match DicomCollectorOptions::new()
                .read_preamble(read_preamble)
                .expected_ts(transfer_syntax)
                .open_file(path)
            {
                Ok(value) => value,
                Err(_) => continue,
            };
            let mut dataset = InMemDicomObject::new_empty();
            if collector.read_dataset_to_end(&mut dataset).is_err() {
                continue;
            }
            let sop_class_uid = match dataset
                .element(tags::SOP_CLASS_UID)
                .ok()
                .and_then(|value| value.to_str().ok().map(|text| text.trim().to_string()))
                .filter(|value| !value.is_empty())
            {
                Some(value) => value,
                None => continue,
            };
            let sop_instance_uid = match dataset
                .element(tags::SOP_INSTANCE_UID)
                .ok()
                .and_then(|value| value.to_str().ok().map(|text| text.trim().to_string()))
                .filter(|value| !value.is_empty())
            {
                Some(value) => value,
                None => continue,
            };
            if let Ok(object) = dataset.with_meta(
                FileMetaTableBuilder::new()
                    .transfer_syntax(transfer_syntax)
                    .media_storage_sop_class_uid(&sop_class_uid)
                    .media_storage_sop_instance_uid(&sop_instance_uid)
                    .implementation_class_uid(G_IMPLEMENTATION_CLASS_UID),
            ) {
                return Ok(object);
            }
        }
    }

    if let Ok(object) = open_dicom_file_lenient(path) {
        return Ok(object);
    }

    Err(format!(
        "Failed to open embedded DICOM {} with lossy fallback",
        path.display()
    ))
}

fn open_dicom_file_lenient(path: &Path) -> Result<DefaultDicomObject, String> {
    let bytes =
        fs::read(path).map_err(|error| format!("Failed to read {}: {}", path.display(), error))?;
    parse_dicom_bytes_lenient(&bytes)
        .map_err(|error| format!("Failed to parse {}: {}", path.display(), error))
}

fn parse_dicom_bytes_lenient(bytes: &[u8]) -> Result<DefaultDicomObject, String> {
    let (dataset_offset, explicit_vr, ts_uid) = parse_file_meta_lenient(bytes)?;

    let mut dataset = InMemDicomObject::new_empty();
    walk_lenient_dataset(
        bytes,
        dataset_offset,
        bytes.len(),
        explicit_vr,
        &mut dataset,
    );

    dataset
        .with_meta(FileMetaTableBuilder::new().transfer_syntax(ts_uid.as_str()))
        .map_err(|error| format!("Failed to attach file meta: {}", error))
}

/// Locate the data set start and transfer syntax.
///
/// Returns `(dataset_offset, explicit_vr, transfer_syntax_uid)`.
fn parse_file_meta_lenient(bytes: &[u8]) -> Result<(usize, bool, String), String> {
    let mut pos: usize;
    if bytes.len() >= 132 && &bytes[128..132] == b"DICM" {
        pos = 132;
    } else if bytes.len() >= 4 && &bytes[0..4] == b"DICM" {
        pos = 4;
    } else {
        // No preamble / file meta group: assume Explicit VR Little Endian.
        return Ok((0, true, uids::EXPLICIT_VR_LITTLE_ENDIAN.to_string()));
    }

    let mut ts_uid = String::new();
    // The file meta group (0002) is always Explicit VR Little Endian.
    while pos + 8 <= bytes.len() {
        let group = u16_at(bytes, pos);
        if group != 0x0002 {
            break;
        }
        let (tag, _vr, len, header_len) = match explicit_vr_header(bytes, pos) {
            Ok(value) => value,
            Err(_) => break,
        };
        let value_start = pos + header_len;
        let value_end = value_start.saturating_add(len).min(bytes.len());
        if tag == tags::TRANSFER_SYNTAX_UID {
            ts_uid = String::from_utf8_lossy(&bytes[value_start..value_end])
                .trim_end_matches(['\0', ' '])
                .to_string();
        }
        pos = value_end;
    }

    let explicit_vr = match ts_uid.as_str() {
        uids::EXPLICIT_VR_LITTLE_ENDIAN => true,
        uids::IMPLICIT_VR_LITTLE_ENDIAN => false,
        other => {
            return Err(format!(
                "Unsupported transfer syntax for lenient reader: {}",
                other
            ));
        }
    };

    Ok((pos, explicit_vr, ts_uid))
}

fn u16_at(bytes: &[u8], pos: usize) -> u16 {
    u16::from_le_bytes([bytes[pos], bytes[pos + 1]])
}

fn u32_at(bytes: &[u8], pos: usize) -> u32 {
    u32::from_le_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]])
}

fn explicit_vr_header(bytes: &[u8], pos: usize) -> Result<(Tag, VR, usize, usize), String> {
    if pos + 8 > bytes.len() {
        return Err("truncated element header".to_string());
    }
    let tag = Tag(u16_at(bytes, pos), u16_at(bytes, pos + 2));
    let vr = VR::from_binary([bytes[pos + 4], bytes[pos + 5]])
        .ok_or_else(|| format!("invalid VR at offset {}", pos))?;
    let (len, header_len) = match vr {
        VR::OB | VR::OD | VR::OF | VR::OL | VR::OW | VR::SQ | VR::UC | VR::UR | VR::UT | VR::UN => {
            (u32_at(bytes, pos + 8) as usize, 12)
        }
        _ => (u16_at(bytes, pos + 6) as usize, 8),
    };
    Ok((tag, vr, len, header_len))
}

/// Resolve the VR of an element read with Implicit VR (mirrors dicom-core's
/// Implicit VR Little Endian decoder: Pixel Data / Overlay Data are OW, unknown
/// tags fall back to UN).
fn resolve_implicit_vr(tag: Tag) -> VR {
    if tag == Tag(0x7FE0, 0x0010) || (tag.0 >> 8 == 0x60 && tag.1 == 0x3000) {
        VR::OW
    } else {
        StandardDataDictionary
            .by_tag(tag)
            .map(|entry| entry.vr.relaxed())
            .unwrap_or(VR::UN)
    }
}

/// Best-effort walk of a DICOM data set, collecting flat elements into `dataset`
/// and skipping sequences/items leniently. Returns the final cursor position.
///
/// Sequences are *flattened* rather than skipped by length: their declared
/// length is frequently wrong in real-world files, so we step into the content
/// and keep collecting the flat elements while ignoring Item / Item
/// Delimitation / Sequence Delimitation markers.
fn walk_lenient_dataset(
    bytes: &[u8],
    mut pos: usize,
    end: usize,
    explicit_vr: bool,
    dataset: &mut InMemDicomObject,
) -> usize {
    let mut guard = 0usize;
    while pos + 8 <= end {
        guard += 1;
        if guard > 1_000_000 {
            break;
        }
        let group = u16_at(bytes, pos);
        let elem = u16_at(bytes, pos + 2);
        let tag = Tag(group, elem);

        if group == 0xFFFE {
            // Item (E000), Item Delimitation (E00D) or Sequence Delimitation
            // (E0DD). These may appear out of place in malformed files; skip
            // them without disturbing the surrounding elements.
            let len = u32_at(bytes, pos + 4);
            pos += 8;
            if elem == 0xE000 && len != 0xFFFF_FFFF {
                pos = pos.saturating_add(len as usize).min(end);
            }
            continue;
        }

        let (vr, len, header_len) = if explicit_vr {
            match explicit_vr_header(bytes, pos) {
                Ok((_tag, vr, len, header_len)) => (vr, len, header_len),
                Err(_) => break,
            }
        } else {
            let vr = resolve_implicit_vr(tag);
            let len = u32_at(bytes, pos + 4) as usize;
            (vr, len, 8)
        };

        if vr == VR::SQ || len == 0xFFFF_FFFF {
            // Sequence or undefined-length element: step into the content and
            // continue (the declared length is not trusted).
            pos += header_len;
            continue;
        }

        let value_start = pos + header_len;
        let value_end = value_start.saturating_add(len).min(end);
        let value = &bytes[value_start..value_end];
        dataset.put(DataElement::new(tag, vr, decode_value(vr, value)));
        pos = value_end;
    }
    pos
}

/// Decode a flat element value into a `PrimitiveValue`.
///
/// String-like VRs are stored as trimmed strings, binary numeric VRs are
/// decoded and formatted as backslash-joined text (which the downstream
/// `to_str()`-based readers understand), and opaque byte VRs (OB/OW/UN and
/// pixel data) are kept as raw bytes.
fn decode_value(vr: VR, bytes: &[u8]) -> PrimitiveValue {
    use VR::*;
    match vr {
        AE | AS | CS | DA | DS | DT | IS | LO | LT | PN | SH | ST | TM | UI | UT | UC | UR => {
            let text = String::from_utf8_lossy(bytes);
            PrimitiveValue::from(text.trim_end_matches(['\0', ' ']).to_string())
        }
        US => decode_int_string(bytes, 2, false),
        SS => decode_int_string(bytes, 2, true),
        UL => decode_int_string(bytes, 4, false),
        SL => decode_int_string(bytes, 4, true),
        SV => decode_int_string(bytes, 8, true),
        UV => decode_int_string(bytes, 8, false),
        FL => decode_float_string(bytes, 4),
        FD => decode_float_string(bytes, 8),
        _ => PrimitiveValue::from(bytes.to_vec()),
    }
}

fn decode_int_string(bytes: &[u8], width: usize, signed: bool) -> PrimitiveValue {
    let mut parts = Vec::new();
    for chunk in bytes.chunks_exact(width) {
        let text = match (width, signed) {
            (2, false) => u16::from_le_bytes([chunk[0], chunk[1]]).to_string(),
            (2, true) => i16::from_le_bytes([chunk[0], chunk[1]]).to_string(),
            (4, false) => u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]).to_string(),
            (4, true) => i32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]).to_string(),
            (8, false) => u64::from_le_bytes([
                chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
            ])
            .to_string(),
            (8, true) => i64::from_le_bytes([
                chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
            ])
            .to_string(),
            _ => String::new(),
        };
        parts.push(text);
    }
    PrimitiveValue::from(parts.join("\\"))
}

fn decode_float_string(bytes: &[u8], width: usize) -> PrimitiveValue {
    let mut parts = Vec::new();
    for chunk in bytes.chunks_exact(width) {
        let text = if width == 4 {
            f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]).to_string()
        } else {
            f64::from_le_bytes([
                chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
            ])
            .to_string()
        };
        parts.push(text);
    }
    PrimitiveValue::from(parts.join("\\"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn demographic_lines(text: &str) -> Vec<String> {
        text.lines().map(|line| line.trim().to_string()).collect()
    }

    #[test]
    fn locates_birth_date_and_sex_below_extra_blank_lines() {
        // Monaco 6.00.11 layout: three blank lines between the name block and
        // the date of birth.
        let lines = demographic_lines(
            "00081017\n20200101.010203\nFixture^Patient\nFIXTURE-001\nFixture^Patient\n\n\n\n19900102.000000\nF\n\nnone\n",
        );
        assert_eq!(
            find_birth_date_and_sex(&lines),
            ("19900102.000000".to_string(), "F".to_string())
        );
    }

    #[test]
    fn locates_birth_date_and_sex_with_two_blank_lines() {
        let lines = demographic_lines(
            "00081017\n20200101.010203\nFixture^Patient\nFIXTURE-001\nFixture^Patient\n\n\n19900102.000000\nF\n",
        );
        assert_eq!(
            find_birth_date_and_sex(&lines),
            ("19900102.000000".to_string(), "F".to_string())
        );
    }

    #[test]
    fn does_not_treat_an_epoch_placeholder_as_birth_date() {
        let lines = demographic_lines(
            "00081017\n20200101.010203\nFixture^Patient\nFIXTURE-001\nFixture^Patient\n\n\n\n\nnone\n19700101.080000\n0\n",
        );
        assert_eq!(
            find_birth_date_and_sex(&lines),
            (String::new(), String::new())
        );
    }

    #[test]
    fn keeps_birth_date_without_a_sex_code() {
        let lines = demographic_lines(
            "00081017\n20200101.010203\nFixture^Patient\nFIXTURE-001\nFixture^Patient\n\n\n\n19900102.000000\nnone\n",
        );
        assert_eq!(
            find_birth_date_and_sex(&lines),
            ("19900102.000000".to_string(), String::new())
        );
    }

    #[test]
    fn normalizes_the_located_birth_date_for_dicom() {
        let lines = demographic_lines(
            "00081017\n20200101.010203\nFixture^Patient\nFIXTURE-001\nFixture^Patient\n\n\n\n19900102.000000\nF\n",
        );
        let (birth_date, sex) = find_birth_date_and_sex(&lines);
        assert_eq!(crate::naming::normalize_date(&birth_date), "19900102");
        assert_eq!(crate::naming::normalize_patient_sex(&sex), "F");
    }
}
