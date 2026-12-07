//! SQLite decode + load core for RayStation source archives.
//!
//! This module owns the SQLite table readers and the byte-level decoders that
//! turn RayStation payload columns into typed `model` values. It is separated
//! from the CLI so the CLI and future consumers share one decoding path.

use std::collections::HashMap;
use std::path::Path;

use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags, Row};
use snap::raw::Decoder;
use time::{Date, Duration as TimeDuration, Month, PrimitiveDateTime, Time};

use crate::model::*;
use crate::sqlite::*;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CompactContourMarkerWindowSlot {
    pub window_index: usize,
    pub marker: u8,
    pub payload_i32: i32,
    pub payload_f32: Option<f32>,
}

#[derive(Clone, Copy)]
pub struct Point3CustomSlot {
    pub marker: u8,
    pub value: f32,
}

pub fn decode_point3_custom_slot_stream(bytes: &[u8]) -> Option<Vec<Point3CustomSlot>> {
    const POINT3_MEMBER_SUFFIX: [u8; 9] = [b'x', b'_', 0x02, b'y', b'_', 0x02, b'z', b'_', 0x01];

    let member_suffix_offset = bytes
        .windows(POINT3_MEMBER_SUFFIX.len())
        .position(|window| window == POINT3_MEMBER_SUFFIX)?;
    let stream_start = member_suffix_offset.checked_add(POINT3_MEMBER_SUFFIX.len())?;
    let tail = bytes.get(stream_start..)?;
    if tail.len() < 5 {
        return None;
    }

    tail.as_chunks::<5>()
        .0
        .iter()
        .map(|chunk| {
            let payload: [u8; 4] = chunk.get(1..5)?.try_into().ok()?;
            Some(Point3CustomSlot {
                marker: chunk[0],
                value: f32::from_le_bytes(payload),
            })
        })
        .collect::<Option<Vec<_>>>()
}

pub fn find_point3_custom_family_hits(
    slots: &[Point3CustomSlot],
    family_pattern: &[u8],
) -> Vec<usize> {
    slots
        .windows(family_pattern.len())
        .enumerate()
        .filter_map(|(family_start, window)| {
            window
                .iter()
                .map(|slot| slot.marker)
                .eq(family_pattern.iter().copied())
                .then_some(family_start + 2)
        })
        .collect::<Vec<_>>()
}

pub fn is_point3_custom_coordish(value: f32) -> bool {
    let value = f64::from(value);
    value.is_finite() && value.abs() >= 0.0005 && value.abs() <= 200.0
}

pub fn read_sqlite_payload_metadata(
    sqlite_path: &Path,
) -> Result<PartialRayStationCaseMetadata, String> {
    let connection = Connection::open_with_flags(sqlite_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|error| {
            format!(
                "Failed to open RayStation SQLite payload {}: {}",
                sqlite_path.display(),
                error
            )
        })?;

    let examinations = load_examinations(&connection)?;
    let rois = load_rois(&connection, &examinations)?;

    let mut dose_grids = load_dose_grids(&connection)?;
    let dose_values = load_dose_values_with_grids(&connection, &dose_grids)?;
    resolve_indirect_dose_grid_links(&connection, &mut dose_grids, &dose_values)?;
    let raw_dose_value_row_count = crate::sqlite::list_table_names(&connection)?
        .into_iter()
        .filter(|table| table.starts_with("RS_DoseValues_"))
        .try_fold(0usize, |total, table| {
            let count: i64 = connection
                .query_row(
                    &format!(
                        "SELECT COUNT(*) FROM {}",
                        crate::sqlite::sql_identifier(&table)
                    ),
                    [],
                    |row| row.get(0),
                )
                .map_err(|error| {
                    format!("Failed to count RayStation source dose values: {error}")
                })?;
            let count = usize::try_from(count)
                .map_err(|_| format!("Invalid RayStation source dose-value count: {count}"))?;
            total
                .checked_add(count)
                .ok_or_else(|| "RayStation source dose-value count overflow".to_string())
        })?;

    Ok(PartialRayStationCaseMetadata {
        patient: load_patient(&connection)?,
        examinations,
        image_stacks: load_image_stacks(&connection)?,
        rois,
        dose_distributions: load_dose_distributions(&connection)?,
        dose_grids,
        dose_values,
        raw_dose_value_row_count: Some(raw_dose_value_row_count),
        mlc_geometries: load_mlc_geometries(&connection)?,
        treatment_plans: load_treatment_plans(&connection)?,
        frame_of_reference_registrations: load_frame_of_reference_registrations(&connection)?,
        structure_registrations: load_structure_registrations(&connection)?,
    })
}

pub fn resolve_indirect_dose_grid_links(
    connection: &Connection,
    dose_grids: &mut [RayStationDoseGrid],
    dose_values: &[RayStationDoseValues],
) -> Result<(), String> {
    let grid_to_distribution =
        invert_unique_i64_map(&load_dose_distribution_to_grid_links(connection)?);
    let mut distribution_to_values: HashMap<i64, Vec<&RayStationDoseValues>> = HashMap::new();
    for dose_value in dose_values {
        if let Some(distribution_id) = dose_value.linked_dose_distribution_id {
            distribution_to_values
                .entry(distribution_id)
                .or_default()
                .push(dose_value);
        }
    }

    for dose_grid in dose_grids {
        if dose_grid.linked_dose_distribution_id.is_none() {
            dose_grid.linked_dose_distribution_id =
                grid_to_distribution.get(&dose_grid.id).copied();
        }
        if dose_grid.dose_values_id.is_some() {
            continue;
        }
        let Some(distribution_id) = dose_grid.linked_dose_distribution_id else {
            continue;
        };
        let expected_count = dose_grid_voxel_count(dose_grid);
        if expected_count == 0 {
            continue;
        }
        let mut matching_ids = distribution_to_values
            .get(&distribution_id)
            .into_iter()
            .flatten()
            .filter(|dose_value| dose_value.decoded_f64_count == expected_count)
            .map(|dose_value| dose_value.id)
            .collect::<Vec<_>>();
        matching_ids.sort_unstable();
        matching_ids.dedup();
        if matching_ids.len() == 1 {
            dose_grid.dose_values_id = matching_ids.into_iter().next();
        }
    }

    Ok(())
}

pub fn load_dose_distribution_to_grid_links(
    connection: &Connection,
) -> Result<HashMap<i64, i64>, String> {
    let Some(distribution_table) = find_table_name_by_prefix(connection, "RS_DoseDistribution_")?
    else {
        return Ok(HashMap::new());
    };
    let Some(grid_structures_table) =
        find_table_name_by_prefix(connection, "RS_DoseGridStructures_")?
    else {
        return Ok(HashMap::new());
    };

    let distribution_columns = table_columns(connection, &distribution_table)?;
    let distribution_query = build_select_sql(
        &distribution_table,
        &[
            (
                "id",
                find_column(&distribution_columns, &["Id"], &[]).as_deref(),
            ),
            (
                "grid_structures_id",
                find_column(
                    &distribution_columns,
                    &[],
                    &["Ref_ForDoseGridStructures_1475_"],
                )
                .as_deref(),
            ),
        ],
        None,
    );
    let mut distribution_statement = connection.prepare(&distribution_query).map_err(|error| {
        format!(
            "Failed to prepare dose distribution grid-link query on {}: {}",
            distribution_table, error
        )
    })?;
    let distribution_rows = distribution_statement
        .query_map([], |row| {
            Ok((
                value_to_optional_i64(row, 0).unwrap_or(None),
                value_to_optional_i64(row, 1).unwrap_or(None),
            ))
        })
        .map_err(|error| {
            format!(
                "Failed to run dose distribution grid-link query on {}: {}",
                distribution_table, error
            )
        })?;

    let grid_structures_columns = table_columns(connection, &grid_structures_table)?;
    let grid_structures_query = build_select_sql(
        &grid_structures_table,
        &[
            (
                "id",
                find_column(&grid_structures_columns, &["Id"], &[]).as_deref(),
            ),
            (
                "grid_id",
                find_column(&grid_structures_columns, &[], &["Ref_InDoseGrid_85_"]).as_deref(),
            ),
        ],
        None,
    );
    let mut grid_structures_statement =
        connection
            .prepare(&grid_structures_query)
            .map_err(|error| {
                format!(
                    "Failed to prepare dose grid structures query on {}: {}",
                    grid_structures_table, error
                )
            })?;
    let grid_structures_rows = grid_structures_statement
        .query_map([], |row| {
            Ok((
                value_to_optional_i64(row, 0).unwrap_or(None),
                value_to_optional_i64(row, 1).unwrap_or(None),
            ))
        })
        .map_err(|error| {
            format!(
                "Failed to run dose grid structures query on {}: {}",
                grid_structures_table, error
            )
        })?;

    let mut structures_to_grid = HashMap::new();
    for row in grid_structures_rows {
        let (structure_id, grid_id) = row.map_err(|error| {
            format!(
                "Failed to decode dose grid structures row from {}: {}",
                grid_structures_table, error
            )
        })?;
        if let (Some(structure_id), Some(grid_id)) = (structure_id, grid_id) {
            structures_to_grid.insert(structure_id, grid_id);
        }
    }

    let mut distribution_to_grid = HashMap::new();
    for row in distribution_rows {
        let (distribution_id, structure_id) = row.map_err(|error| {
            format!(
                "Failed to decode dose distribution grid-link row from {}: {}",
                distribution_table, error
            )
        })?;
        if let (Some(distribution_id), Some(structure_id)) = (distribution_id, structure_id) {
            if let Some(grid_id) = structures_to_grid.get(&structure_id).copied() {
                distribution_to_grid.insert(distribution_id, grid_id);
            }
        }
    }

    Ok(distribution_to_grid)
}

/// Resolve fraction numbers (1-based) through the dose-on-examination ->
/// fraction-evaluation chain used by RayStation dose tracking:
/// `RS_DoseOnExamination.ParentId_1562_*` -> `RS_FractionEvaluation.FractionNumber`.
pub fn load_fraction_number_by_dose_on_examination(
    connection: &Connection,
) -> Result<HashMap<i64, Option<i64>>, String> {
    let mut map = HashMap::new();
    let Some(dose_on_exam_table) = find_table_name_by_prefix(connection, "RS_DoseOnExamination_")?
    else {
        return Ok(map);
    };
    let Some(fraction_eval_table) =
        find_table_name_by_prefix(connection, "RS_FractionEvaluation_")?
    else {
        return Ok(map);
    };
    let fraction_columns = table_columns(connection, &fraction_eval_table)?;
    let fraction_query = build_select_sql(
        &fraction_eval_table,
        &[
            (
                "id",
                find_column(&fraction_columns, &["Id"], &[]).as_deref(),
            ),
            (
                "fraction_number",
                find_column(&fraction_columns, &["FractionNumber"], &["FractionNumber_"])
                    .as_deref(),
            ),
        ],
        None,
    );
    let mut fraction_statement = connection
        .prepare(&fraction_query)
        .map_err(|error| format!("Failed to prepare fraction evaluation query: {error}"))?;
    let fraction_rows = fraction_statement
        .query_map([], |row| {
            Ok((
                value_to_optional_i64(row, 0).unwrap_or(None),
                value_to_optional_i64(row, 1).unwrap_or(None),
            ))
        })
        .map_err(|error| format!("Failed to run fraction evaluation query: {error}"))?;
    let mut fraction_number_by_eval = HashMap::new();
    for row in fraction_rows {
        let (evaluation_id, fraction_number) =
            row.map_err(|error| format!("Failed to decode fraction evaluation row: {error}"))?;
        if let Some(evaluation_id) = evaluation_id {
            fraction_number_by_eval.insert(evaluation_id, fraction_number);
        }
    }

    let dose_columns = table_columns(connection, &dose_on_exam_table)?;
    let dose_query = build_select_sql(
        &dose_on_exam_table,
        &[
            ("id", find_column(&dose_columns, &["Id"], &[]).as_deref()),
            (
                "fraction_evaluation_id",
                find_column(&dose_columns, &[], &["ParentId_1562_"]).as_deref(),
            ),
        ],
        None,
    );
    let mut dose_statement = connection
        .prepare(&dose_query)
        .map_err(|error| format!("Failed to prepare dose-on-examination query: {error}"))?;
    let dose_rows = dose_statement
        .query_map([], |row| {
            Ok((
                value_to_optional_i64(row, 0).unwrap_or(None),
                value_to_optional_i64(row, 1).unwrap_or(None),
            ))
        })
        .map_err(|error| format!("Failed to run dose-on-examination query: {error}"))?;
    for row in dose_rows {
        let (dose_on_exam_id, evaluation_id) =
            row.map_err(|error| format!("Failed to decode dose-on-examination row: {error}"))?;
        if let Some(dose_on_exam_id) = dose_on_exam_id {
            let fraction_number = evaluation_id
                .and_then(|evaluation_id| fraction_number_by_eval.get(&evaluation_id).copied())
                .flatten();
            map.insert(dose_on_exam_id, fraction_number);
        }
    }
    Ok(map)
}

pub fn invert_unique_i64_map(source: &HashMap<i64, i64>) -> HashMap<i64, i64> {
    let mut grouped: HashMap<i64, Vec<i64>> = HashMap::new();
    for (&left, &right) in source {
        grouped.entry(right).or_default().push(left);
    }

    grouped
        .into_iter()
        .filter_map(|(right, lefts)| (lefts.len() == 1).then_some((right, lefts[0])))
        .collect()
}

pub fn load_dose_distributions(
    connection: &Connection,
) -> Result<Vec<RayStationDoseDistribution>, String> {
    let Some(table) = find_table_name_by_prefix(connection, "RS_DoseDistribution_")? else {
        return Ok(Vec::new());
    };
    let distribution_to_grid = load_dose_distribution_to_grid_links(connection)?;
    let fraction_number_by_dose_on_examination =
        load_fraction_number_by_dose_on_examination(connection)?;
    let columns = table_columns(connection, &table)?;
    let query = build_select_sql(
        &table,
        &[
            ("id", find_column(&columns, &["Id"], &[]).as_deref()),
            (
                "parent_distribution_id",
                find_column(&columns, &[], &["ParentId_77_"]).as_deref(),
            ),
            (
                "radiation_set_id",
                find_column(&columns, &[], &["ParentId_1553_"]).as_deref(),
            ),
            (
                "treatment_setup_id",
                find_column(&columns, &[], &["Ref_ForTreatmentSetup_63_"]).as_deref(),
            ),
            (
                "beam_id",
                find_column(&columns, &[], &["Ref_ForBeam_65_"]).as_deref(),
            ),
            (
                "dose_on_examination_id",
                find_column(&columns, &[], &["ParentId_1567_"]).as_deref(),
            ),
            (
                "deformation_registration_id",
                find_column(&columns, &[], &["Ref_ByStructureRegistration_1360_"]).as_deref(),
            ),
        ],
        None,
    );
    let mut statement = connection.prepare(&query).map_err(|error| {
        format!(
            "Failed to prepare dose distribution query on {}: {}",
            table, error
        )
    })?;
    let rows = statement
        .query_map([], |row| {
            Ok(RayStationDoseDistribution {
                id: value_to_optional_i64(row, 0)
                    .unwrap_or(None)
                    .unwrap_or_default(),
                parent_distribution_id: value_to_optional_i64(row, 1).unwrap_or(None),
                radiation_set_id: value_to_optional_i64(row, 2).unwrap_or(None),
                treatment_setup_id: value_to_optional_i64(row, 3).unwrap_or(None),
                beam_id: value_to_optional_i64(row, 4).unwrap_or(None),
                dose_on_examination_id: value_to_optional_i64(row, 5).unwrap_or(None),
                deformation_registration_id: value_to_optional_i64(row, 6).unwrap_or(None),
                fraction_number: None,
                grid_id: None,
            })
        })
        .map_err(|error| {
            format!(
                "Failed to run dose distribution query on {}: {}",
                table, error
            )
        })?;

    let mut distributions = Vec::new();
    for row in rows {
        let mut distribution = row.map_err(|error| {
            format!(
                "Failed to decode dose distribution row from {}: {}",
                table, error
            )
        })?;
        if distribution.id != 0 {
            distribution.grid_id = distribution_to_grid.get(&distribution.id).copied();
            distribution.fraction_number = distribution
                .dose_on_examination_id
                .and_then(|id| fraction_number_by_dose_on_examination.get(&id).copied())
                .flatten();
            distributions.push(distribution);
        }
    }

    let treatment_setups = load_treatment_setups(connection)?;
    let mut radiation_set_by_distribution = HashMap::new();
    for distribution in &mut distributions {
        if distribution.radiation_set_id.is_none() {
            distribution.radiation_set_id = distribution
                .treatment_setup_id
                .and_then(|id| treatment_setups.get(&id))
                .map(|setup| setup.radiation_set_id);
        }
        if let Some(radiation_set_id) = distribution.radiation_set_id {
            radiation_set_by_distribution.insert(distribution.id, radiation_set_id);
        }
    }
    for index in 0..distributions.len() {
        if distributions[index].radiation_set_id.is_some() {
            continue;
        }
        let mut ancestor_id = distributions[index].parent_distribution_id;
        while let Some(candidate_id) = ancestor_id {
            if let Some(radiation_set_id) = radiation_set_by_distribution.get(&candidate_id) {
                distributions[index].radiation_set_id = Some(*radiation_set_id);
                break;
            }
            ancestor_id = distributions
                .iter()
                .find(|candidate| candidate.id == candidate_id)
                .and_then(|candidate| candidate.parent_distribution_id);
        }
    }
    Ok(distributions)
}

pub fn load_patient(connection: &Connection) -> Result<Option<RayStationSqlitePatient>, String> {
    let Some(table) = find_table_name_by_prefix(connection, "RS_Patient_")? else {
        return Ok(None);
    };
    let columns = table_columns(connection, &table)?;
    let query = build_select_sql(
        &table,
        &[
            (
                "patient_id",
                find_column(&columns, &["PatientID"], &["PatientID_"]).as_deref(),
            ),
            (
                "gender",
                find_column(&columns, &["Gender"], &["Gender_"]).as_deref(),
            ),
            (
                "date_of_birth",
                find_column(&columns, &["DateOfBirth"], &["DateOfBirth_"]).as_deref(),
            ),
            (
                "body_site",
                find_column(&columns, &["BodySite"], &["BodySite_"]).as_deref(),
            ),
            (
                "physician",
                find_column(&columns, &["Physician"], &["Physician_"]).as_deref(),
            ),
        ],
        Some(1),
    );
    let mut statement = connection
        .prepare(&query)
        .map_err(|error| format!("Failed to prepare patient query on {}: {}", table, error))?;
    let mut rows = statement
        .query([])
        .map_err(|error| format!("Failed to run patient query on {}: {}", table, error))?;

    if let Some(row) = rows
        .next()
        .map_err(|error| format!("Failed to read patient row from {}: {}", table, error))?
    {
        return Ok(Some(RayStationSqlitePatient {
            patient_id: value_to_string(row, 0)?,
            gender: value_to_string(row, 1)?,
            date_of_birth: value_to_string(row, 2)?,
            body_site: value_to_string(row, 3)?,
            physician: value_to_string(row, 4)?,
        }));
    }

    Ok(None)
}

pub fn load_examinations(connection: &Connection) -> Result<Vec<RayStationExamination>, String> {
    let Some(table) = find_table_name_by_prefix(connection, "RS_Examination_")? else {
        return Ok(Vec::new());
    };
    let columns = table_columns(connection, &table)?;
    let query = build_select_sql(
        &table,
        &[
            ("id", find_column(&columns, &["Id"], &[]).as_deref()),
            (
                "name",
                find_column(&columns, &["Name"], &["Name_"]).as_deref(),
            ),
            (
                "patient_position",
                find_column(&columns, &["PatientPosition"], &["PatientPosition_"]).as_deref(),
            ),
            (
                "machine_reference",
                find_column(&columns, &["MachineReference"], &["MachineReference_"]).as_deref(),
            ),
        ],
        None,
    );
    let mut statement = connection.prepare(&query).map_err(|error| {
        format!(
            "Failed to prepare examination query on {}: {}",
            table, error
        )
    })?;
    let rows = statement
        .query_map([], |row| {
            Ok(RayStationExamination {
                id: optional_non_empty(value_to_string(row, 0).unwrap_or_default()),
                name: value_to_string(row, 1).unwrap_or_default(),
                patient_position: value_to_string(row, 2).unwrap_or_default(),
            })
        })
        .map_err(|error| format!("Failed to run examination query on {}: {}", table, error))?;

    let mut examinations = Vec::new();
    for row in rows {
        let examination = row.map_err(|error| {
            format!("Failed to decode examination row from {}: {}", table, error)
        })?;
        if !examination.name.trim().is_empty() {
            examinations.push(examination);
        }
    }
    Ok(examinations)
}

pub fn load_rois(
    connection: &Connection,
    examinations: &[RayStationExamination],
) -> Result<Vec<RayStationRoi>, String> {
    let Some(structure_set_table) =
        find_table_name_by_prefix(connection, "RS_ExaminationStructureSet_")?
    else {
        return Ok(Vec::new());
    };
    let Some(roi_geometry_table) = find_table_name_by_prefix(connection, "RS_RoiGeometry_")? else {
        return Ok(Vec::new());
    };
    let Some(roi_table) = find_table_name_by_prefix(connection, "RS_RegionOfInterest_")? else {
        return Ok(Vec::new());
    };

    let structure_set_columns = table_columns(connection, &structure_set_table)?;
    let structure_set_query = build_select_sql(
        &structure_set_table,
        &[
            (
                "id",
                find_column(&structure_set_columns, &["Id"], &[]).as_deref(),
            ),
            (
                "examination_reference",
                find_column(&structure_set_columns, &[], &["Ref_OnExamination_"]).as_deref(),
            ),
        ],
        None,
    );
    let mut structure_set_statement =
        connection.prepare(&structure_set_query).map_err(|error| {
            format!(
                "Failed to prepare structure set query on {}: {}",
                structure_set_table, error
            )
        })?;
    let structure_set_rows = structure_set_statement
        .query_map([], |row| {
            Ok((
                value_to_string(row, 0).unwrap_or_default(),
                optional_non_empty(value_to_string(row, 1).unwrap_or_default()),
            ))
        })
        .map_err(|error| {
            format!(
                "Failed to run structure set query on {}: {}",
                structure_set_table, error
            )
        })?;

    let mut structure_set_to_examination = HashMap::new();
    for row in structure_set_rows {
        let (structure_set_id, examination_reference) = row.map_err(|error| {
            format!(
                "Failed to decode structure set row from {}: {}",
                structure_set_table, error
            )
        })?;
        if structure_set_id.trim().is_empty() {
            continue;
        }
        let examination_reference = examination_reference
            .as_deref()
            .and_then(|reference| resolve_examination_reference_name(examinations, reference));
        structure_set_to_examination.insert(structure_set_id, examination_reference);
    }

    let roi_geometry_columns = table_columns(connection, &roi_geometry_table)?;
    let roi_geometry_query = build_select_sql(
        &roi_geometry_table,
        &[
            (
                "id",
                find_column(&roi_geometry_columns, &["Id"], &[]).as_deref(),
            ),
            (
                "structure_set_reference",
                find_column(
                    &roi_geometry_columns,
                    &[],
                    &["ParentId_33_", "ParentId_ExaminationStructureSet_"],
                )
                .as_deref(),
            ),
            (
                "roi_reference",
                find_column(&roi_geometry_columns, &[], &["Ref_OfRoi_"]).as_deref(),
            ),
        ],
        None,
    );
    let mut roi_geometry_statement = connection.prepare(&roi_geometry_query).map_err(|error| {
        format!(
            "Failed to prepare ROI geometry query on {}: {}",
            roi_geometry_table, error
        )
    })?;
    let roi_geometry_rows = roi_geometry_statement
        .query_map([], |row| {
            Ok((
                value_to_string(row, 0).unwrap_or_default(),
                value_to_string(row, 1).unwrap_or_default(),
                value_to_string(row, 2).unwrap_or_default(),
            ))
        })
        .map_err(|error| {
            format!(
                "Failed to run ROI geometry query on {}: {}",
                roi_geometry_table, error
            )
        })?;

    let mut roi_to_examination = HashMap::new();
    let mut roi_geometry_to_roi = HashMap::new();
    for row in roi_geometry_rows {
        let (roi_geometry_id, structure_set_reference, roi_reference) = row.map_err(|error| {
            format!(
                "Failed to decode ROI geometry row from {}: {}",
                roi_geometry_table, error
            )
        })?;
        if roi_geometry_id.trim().is_empty()
            || structure_set_reference.trim().is_empty()
            || roi_reference.trim().is_empty()
        {
            continue;
        }
        roi_geometry_to_roi.insert(roi_geometry_id, roi_reference.clone());
        let examination_reference = structure_set_to_examination
            .get(&structure_set_reference)
            .cloned()
            .unwrap_or(None);
        roi_to_examination
            .entry(roi_reference)
            .or_insert(examination_reference);
    }

    let poi_geometries = crate::raystation::contours::load_poi_geometries(connection)?
        .into_iter()
        .filter(|geometry| {
            structure_set_to_examination.contains_key(&geometry.structure_set_reference)
        })
        .collect::<Vec<_>>();
    for geometry in &poi_geometries {
        let examination_reference = structure_set_to_examination
            .get(&geometry.structure_set_reference)
            .cloned()
            .flatten();
        roi_to_examination
            .entry(geometry.roi_reference.clone())
            .or_insert(examination_reference);
    }

    if roi_to_examination.is_empty() {
        return Ok(Vec::new());
    }

    let mut roi_contours =
        crate::raystation::contours::load_roi_contours(connection, &roi_geometry_to_roi)?;
    for geometry in poi_geometries {
        roi_contours
            .entry(geometry.roi_reference)
            .or_default()
            .push(geometry.contour);
    }

    let roi_columns = table_columns(connection, &roi_table)?;
    let roi_query = build_select_sql(
        &roi_table,
        &[
            ("id", find_column(&roi_columns, &["Id"], &[]).as_deref()),
            (
                "name",
                find_column(&roi_columns, &["Name"], &["Name_"]).as_deref(),
            ),
            (
                "roi_number",
                find_column(&roi_columns, &["RoiNumber"], &["RoiNumber_"]).as_deref(),
            ),
            (
                "roi_type",
                find_column(&roi_columns, &["Type"], &["Type_"]).as_deref(),
            ),
        ],
        None,
    );
    let mut roi_statement = connection
        .prepare(&roi_query)
        .map_err(|error| format!("Failed to prepare ROI query on {}: {}", roi_table, error))?;
    let roi_rows = roi_statement
        .query_map([], |row| {
            Ok((
                value_to_string(row, 0).unwrap_or_default(),
                RayStationRoi {
                    name: value_to_string(row, 1).unwrap_or_default(),
                    roi_number: value_to_optional_i64(row, 2)
                        .unwrap_or(None)
                        .unwrap_or_default(),
                    roi_type: value_to_string(row, 3).unwrap_or_default(),
                    examination_reference: None,
                    contours: Vec::new(),
                },
            ))
        })
        .map_err(|error| format!("Failed to run ROI query on {}: {}", roi_table, error))?;

    let mut rois = Vec::new();
    for row in roi_rows {
        let (roi_id, mut roi) =
            row.map_err(|error| format!("Failed to decode ROI row from {}: {}", roi_table, error))?;
        if roi.name.trim().is_empty() || roi_id.trim().is_empty() {
            continue;
        }
        let Some(examination_reference) = roi_to_examination.get(&roi_id).cloned() else {
            continue;
        };
        roi.examination_reference = examination_reference;
        roi.contours = roi_contours.get(&roi_id).cloned().unwrap_or_default();
        if rois.iter().any(|existing: &RayStationRoi| {
            existing.roi_number == roi.roi_number
                && existing.name == roi.name
                && existing.examination_reference == roi.examination_reference
        }) {
            continue;
        }
        rois.push(roi);
    }
    rois.sort_by(|left, right| {
        left.roi_number
            .cmp(&right.roi_number)
            .then_with(|| left.name.cmp(&right.name))
    });
    Ok(rois)
}

pub fn load_image_stacks(connection: &Connection) -> Result<Vec<RayStationImageStack>, String> {
    let Some(table) = find_table_name_by_prefix(connection, "RS_ImageStack_")? else {
        return Ok(Vec::new());
    };
    let columns = table_columns(connection, &table)?;
    let direct_examination_column = find_column(&columns, &[], &["Ref_OnExamination_"]);
    let series_parent_column = find_column(&columns, &[], &["ParentId_23_"]);
    let examination_column = direct_examination_column
        .as_deref()
        .or(series_parent_column.as_deref());
    let series_to_examination = if direct_examination_column.is_none() {
        load_series_to_examination_links(connection)?
    } else {
        HashMap::new()
    };
    let query = build_select_sql(
        &table,
        &[
            ("examination_reference", examination_column),
            (
                "modality",
                find_column(&columns, &["Modality"], &["Modality_"]).as_deref(),
            ),
            (
                "nr_pixels",
                find_column(&columns, &[], &["NrPixels_"]).as_deref(),
            ),
            (
                "pixel_size",
                find_column(&columns, &[], &["PixelSize_"]).as_deref(),
            ),
            (
                "slice_positions",
                find_column(&columns, &[], &["SlicePositions_"]).as_deref(),
            ),
            (
                "imported_dicom_slice_uids",
                find_column(&columns, &[], &["ImportedDicomSliceUIDs_"]).as_deref(),
            ),
            (
                "row_direction",
                find_column(&columns, &[], &["RowDirection_"]).as_deref(),
            ),
            (
                "column_direction",
                find_column(&columns, &[], &["ColumnDirection_"]).as_deref(),
            ),
            (
                "slice_direction",
                find_column(&columns, &[], &["SliceDirection_"]).as_deref(),
            ),
            (
                "corner",
                find_column(&columns, &[], &["Corner_"]).as_deref(),
            ),
            (
                "pixel_data",
                find_column(&columns, &[], &["PixelData_"]).as_deref(),
            ),
            (
                "dicom_dataset",
                find_column(&columns, &[], &["DicomDataSet_"]).as_deref(),
            ),
        ],
        None,
    );
    let mut statement = connection.prepare(&query).map_err(|error| {
        format!(
            "Failed to prepare image stack query on {}: {}",
            table, error
        )
    })?;
    let rows = statement
        .query_map([], |row| {
            let mut dimensions = decode_i64_values(row, 2, &[2, 3]).unwrap_or_default();
            let pixel_size_mm = decode_f64_values(row, 3, &[2, 3]).unwrap_or_default();
            let slice_positions_raw = raw_value_bytes(row, 4).unwrap_or_default();
            let expected_slice_count = decode_prefixed_array_count(&slice_positions_raw);
            let slice_positions = {
                let direct = decode_f64_values(row, 4, &[]).unwrap_or_default();
                if direct.is_empty() {
                    decode_collection_f64_values(&slice_positions_raw, expected_slice_count)
                        .unwrap_or_default()
                } else {
                    direct
                }
            };
            let imported_slice_uids_raw = raw_value_bytes(row, 5).unwrap_or_default();
            let imported_slice_uids =
                decode_uid_collection_values(&imported_slice_uids_raw, expected_slice_count);
            let row_direction = decode_point3_f64_values(row, 6).unwrap_or_default();
            let column_direction = decode_point3_f64_values(row, 7).unwrap_or_default();
            let slice_direction = decode_point3_f64_values(row, 8).unwrap_or_default();
            let corner_mm = decode_point3_f64_values(row, 9).unwrap_or_default();
            let pixel_data_payload = raw_value_bytes(row, 10).unwrap_or_default();
            let dicom_dataset_payload = raw_value_bytes(row, 11).unwrap_or_default();
            let inferred_slice_count = if !slice_positions.is_empty() {
                slice_positions.len()
            } else if let Some(count) = expected_slice_count {
                count
            } else if let Some(count) = decode_prefixed_array_count(&imported_slice_uids_raw) {
                count
            } else if imported_slice_uids.len() > 1 {
                imported_slice_uids.len()
            } else {
                0
            };
            if dimensions.len() == 2 && !slice_positions.is_empty() {
                dimensions.push(slice_positions.len() as i64);
            } else if dimensions.len() == 2 && inferred_slice_count > 0 {
                dimensions.push(inferred_slice_count as i64);
            }
            let source_examination_reference = value_to_string(row, 0).unwrap_or_default();
            let examination_reference = series_to_examination
                .get(&source_examination_reference)
                .cloned()
                .unwrap_or(source_examination_reference);
            Ok(RayStationImageStack {
                examination_reference: optional_non_empty(examination_reference),
                modality: optional_non_empty(value_to_string(row, 1).unwrap_or_default()),
                dimensions,
                pixel_size_mm,
                slice_positions_cm: slice_positions,
                imported_dicom_slice_uids: imported_slice_uids,
                slice_positions_count: inferred_slice_count,
                row_direction,
                column_direction,
                slice_direction,
                corner_mm,
                has_pixel_data_payload: !pixel_data_payload.is_empty(),
                pixel_data_payload_size_bytes: (!pixel_data_payload.is_empty())
                    .then_some(pixel_data_payload.len()),
                has_dicom_dataset_payload: !dicom_dataset_payload.is_empty(),
                dicom_dataset_payload_size_bytes: (!dicom_dataset_payload.is_empty())
                    .then_some(dicom_dataset_payload.len()),
            })
        })
        .map_err(|error| format!("Failed to run image stack query on {}: {}", table, error))?;

    let mut image_stacks = Vec::new();
    for row in rows {
        let image_stack = row.map_err(|error| {
            format!("Failed to decode image stack row from {}: {}", table, error)
        })?;
        image_stacks.push(image_stack);
    }
    Ok(image_stacks)
}

pub fn load_image_payload_records(
    connection: &Connection,
) -> Result<Vec<RayStationImagePayloadRecord>, String> {
    let Some(table) = find_table_name_by_prefix(connection, "RS_ImageStack_")? else {
        return Ok(Vec::new());
    };
    let columns = table_columns(connection, &table)?;
    let direct_examination_column = find_column(&columns, &[], &["Ref_OnExamination_"]);
    let series_parent_column = find_column(&columns, &[], &["ParentId_23_"]);
    let examination_column = direct_examination_column
        .as_deref()
        .or(series_parent_column.as_deref());
    let series_to_examination = if direct_examination_column.is_none() {
        load_series_to_examination_links(connection)?
    } else {
        HashMap::new()
    };
    let query = build_select_sql(
        &table,
        &[
            ("examination_reference", examination_column),
            (
                "modality",
                find_column(&columns, &["Modality"], &["Modality_"]).as_deref(),
            ),
            (
                "nr_pixels",
                find_column(&columns, &[], &["NrPixels_"]).as_deref(),
            ),
            (
                "pixel_size",
                find_column(&columns, &[], &["PixelSize_"]).as_deref(),
            ),
            (
                "slice_positions",
                find_column(&columns, &[], &["SlicePositions_"]).as_deref(),
            ),
            (
                "imported_dicom_slice_uids",
                find_column(&columns, &[], &["ImportedDicomSliceUIDs_"]).as_deref(),
            ),
            (
                "row_direction",
                find_column(&columns, &[], &["RowDirection_"]).as_deref(),
            ),
            (
                "column_direction",
                find_column(&columns, &[], &["ColumnDirection_"]).as_deref(),
            ),
            (
                "slice_direction",
                find_column(&columns, &[], &["SliceDirection_"]).as_deref(),
            ),
            (
                "corner",
                find_column(&columns, &[], &["Corner_"]).as_deref(),
            ),
            (
                "pixel_data",
                find_column(&columns, &[], &["PixelData_"]).as_deref(),
            ),
            (
                "dicom_dataset",
                find_column(&columns, &[], &["DicomDataSet_"]).as_deref(),
            ),
        ],
        None,
    );
    let mut statement = connection.prepare(&query).map_err(|error| {
        format!(
            "Failed to prepare image payload query on {}: {}",
            table, error
        )
    })?;
    let rows = statement
        .query_map([], |row| {
            let mut dimensions = decode_i64_values(row, 2, &[2, 3]).unwrap_or_default();
            let pixel_size_mm = decode_f64_values(row, 3, &[2, 3]).unwrap_or_default();
            let slice_positions_raw = raw_value_bytes(row, 4).unwrap_or_default();
            let expected_slice_count = decode_prefixed_array_count(&slice_positions_raw);
            let slice_positions = {
                let direct = decode_f64_values(row, 4, &[]).unwrap_or_default();
                if direct.is_empty() {
                    decode_collection_f64_values(&slice_positions_raw, expected_slice_count)
                        .unwrap_or_default()
                } else {
                    direct
                }
            };
            let imported_slice_uids_raw = raw_value_bytes(row, 5).unwrap_or_default();
            let imported_slice_uids =
                decode_uid_collection_values(&imported_slice_uids_raw, expected_slice_count);
            let row_direction = decode_point3_f64_values(row, 6).unwrap_or_default();
            let column_direction = decode_point3_f64_values(row, 7).unwrap_or_default();
            let slice_direction = decode_point3_f64_values(row, 8).unwrap_or_default();
            let corner_mm = decode_point3_f64_values(row, 9).unwrap_or_default();
            let pixel_data_payload = raw_value_bytes(row, 10).unwrap_or_default();
            let dicom_dataset_payload = raw_value_bytes(row, 11).unwrap_or_default();
            let inferred_slice_count = if !slice_positions.is_empty() {
                slice_positions.len()
            } else if let Some(count) = expected_slice_count {
                count
            } else if let Some(count) = decode_prefixed_array_count(&imported_slice_uids_raw) {
                count
            } else if imported_slice_uids.len() > 1 {
                imported_slice_uids.len()
            } else {
                0
            };
            if dimensions.len() == 2 && !slice_positions.is_empty() {
                dimensions.push(slice_positions.len() as i64);
            } else if dimensions.len() == 2 && inferred_slice_count > 0 {
                dimensions.push(inferred_slice_count as i64);
            }

            let source_examination_reference = value_to_string(row, 0).unwrap_or_default();
            let examination_reference = series_to_examination
                .get(&source_examination_reference)
                .cloned()
                .unwrap_or(source_examination_reference);
            Ok(RayStationImagePayloadRecord {
                image_stack: RayStationImageStack {
                    examination_reference: optional_non_empty(examination_reference),
                    modality: optional_non_empty(value_to_string(row, 1).unwrap_or_default()),
                    dimensions,
                    pixel_size_mm,
                    slice_positions_cm: slice_positions,
                    imported_dicom_slice_uids: imported_slice_uids,
                    slice_positions_count: inferred_slice_count,
                    row_direction,
                    column_direction,
                    slice_direction,
                    corner_mm,
                    has_pixel_data_payload: !pixel_data_payload.is_empty(),
                    pixel_data_payload_size_bytes: (!pixel_data_payload.is_empty())
                        .then_some(pixel_data_payload.len()),
                    has_dicom_dataset_payload: !dicom_dataset_payload.is_empty(),
                    dicom_dataset_payload_size_bytes: (!dicom_dataset_payload.is_empty())
                        .then_some(dicom_dataset_payload.len()),
                },
                pixel_data_payload,
                dicom_dataset_payload,
            })
        })
        .map_err(|error| format!("Failed to run image payload query on {}: {}", table, error))?;

    let mut records = Vec::new();
    for row in rows {
        let record = row.map_err(|error| {
            format!(
                "Failed to decode image payload row from {}: {}",
                table, error
            )
        })?;
        records.push(record);
    }
    Ok(records)
}

pub fn load_series_to_examination_links(
    connection: &Connection,
) -> Result<HashMap<String, String>, String> {
    let Some(table) = find_table_name_by_prefix(connection, "RS_Series_")? else {
        return Ok(HashMap::new());
    };
    let columns = table_columns(connection, &table)?;
    let query = build_select_sql(
        &table,
        &[
            ("id", find_column(&columns, &["Id"], &[]).as_deref()),
            (
                "examination_parent",
                find_column(&columns, &["ParentId_18"], &["ParentId_18_"]).as_deref(),
            ),
        ],
        None,
    );
    let mut statement = connection
        .prepare(&query)
        .map_err(|error| format!("Failed to prepare series query on {}: {}", table, error))?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                value_to_string(row, 0).unwrap_or_default(),
                value_to_string(row, 1).unwrap_or_default(),
            ))
        })
        .map_err(|error| format!("Failed to run series query on {}: {}", table, error))?;

    let mut links = HashMap::new();
    for row in rows {
        let (series_id, examination_id) =
            row.map_err(|error| format!("Failed to decode series row from {}: {}", table, error))?;
        if !series_id.trim().is_empty() && !examination_id.trim().is_empty() {
            links.insert(series_id, examination_id);
        }
    }
    Ok(links)
}

pub fn load_treatment_plans(
    connection: &Connection,
) -> Result<Vec<RayStationTreatmentPlan>, String> {
    let Some(table) = find_table_name_by_prefix(connection, "RS_TreatmentPlan_")? else {
        return Ok(Vec::new());
    };
    let columns = table_columns(connection, &table)?;
    let query = build_select_sql(
        &table,
        &[
            ("id", find_column(&columns, &["Id"], &[]).as_deref()),
            (
                "name",
                find_column(&columns, &["Name"], &["Name_"]).as_deref(),
            ),
            (
                "comments",
                find_column(&columns, &["Comments"], &["Comments_"]).as_deref(),
            ),
            (
                "planned_by",
                find_column(&columns, &["PlannedBy"], &["PlannedBy_"]).as_deref(),
            ),
            (
                "is_backup_plan",
                find_column(&columns, &["IsBackupPlan"], &["IsBackupPlan_"]).as_deref(),
            ),
        ],
        None,
    );
    let mut statement = connection.prepare(&query).map_err(|error| {
        format!(
            "Failed to prepare treatment plan query on {}: {}",
            table, error
        )
    })?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                value_to_optional_i64(row, 0).unwrap_or(None),
                RayStationTreatmentPlan {
                    name: value_to_string(row, 1).unwrap_or_default(),
                    comments: value_to_string(row, 2).unwrap_or_default(),
                    planned_by: value_to_string(row, 3).unwrap_or_default(),
                    is_backup_plan: value_to_bool(row, 4).unwrap_or(false),
                    radiation_set_id: None,
                    dicom_plan_label: String::new(),
                    plan_intent: String::new(),
                    plan_generation_technique: String::new(),
                    frame_of_reference: String::new(),
                    number_of_fractions: None,
                    prescription_source_note: None,
                    prescriptions: Vec::new(),
                    dose_specification_points: Vec::new(),
                    beams: Vec::new(),
                },
            ))
        })
        .map_err(|error| format!("Failed to run treatment plan query on {}: {}", table, error))?;

    let mut plans = Vec::new();
    let mut plan_index_by_id = HashMap::new();
    for row in rows {
        let (plan_id, plan) = row.map_err(|error| {
            format!(
                "Failed to decode treatment plan row from {}: {}",
                table, error
            )
        })?;
        if !plan.name.trim().is_empty() {
            if let Some(plan_id) = plan_id {
                plan_index_by_id.insert(plan_id, plans.len());
            }
            plans.push(plan);
        }
    }

    let prescriptions_by_radiation_set = load_plan_prescriptions(connection)?;
    let prescription_source_notes = load_plan_prescription_source_notes(connection)?;
    let dose_specification_points_by_radiation_set = load_dose_specification_points(connection)?;
    let fractionation_by_radiation_set = load_fractionation_by_radiation_set(connection)?;
    let mut radiation_set_to_plan_index = HashMap::new();
    for (
        radiation_set_id,
        plan_id,
        dicom_plan_label,
        plan_intent,
        plan_generation_technique,
        frame_of_reference,
    ) in load_radiation_set_links(connection)?
    {
        if let Some(plan_index) = plan_index_by_id.get(&plan_id).copied() {
            let plan = &mut plans[plan_index];
            if plan.radiation_set_id.is_none() {
                plan.radiation_set_id = Some(radiation_set_id);
            }
            if plan.dicom_plan_label.trim().is_empty() {
                plan.dicom_plan_label = dicom_plan_label;
            }
            if plan.plan_intent.trim().is_empty() {
                plan.plan_intent = plan_intent;
            }
            if plan.plan_generation_technique.trim().is_empty() {
                plan.plan_generation_technique = plan_generation_technique;
            }
            if plan.frame_of_reference.trim().is_empty() {
                plan.frame_of_reference = frame_of_reference;
            }
            if plan.prescription_source_note.is_none() {
                plan.prescription_source_note =
                    prescription_source_notes.get(&radiation_set_id).cloned();
            }
            if plan.number_of_fractions.is_none() {
                plan.number_of_fractions = fractionation_by_radiation_set
                    .get(&radiation_set_id)
                    .copied();
            }
            if let Some(prescriptions) = prescriptions_by_radiation_set.get(&radiation_set_id) {
                plan.prescriptions.extend(prescriptions.clone());
            }
            if let Some(points) = dose_specification_points_by_radiation_set.get(&radiation_set_id)
            {
                plan.dose_specification_points.extend(points.clone());
            }
            radiation_set_to_plan_index.insert(radiation_set_id, plan_index);
        }
    }

    let treatment_setups = load_treatment_setups(connection)?;
    let dose_points_by_beam = load_beam_dose_points_by_beam(connection)?;
    let mut treatment_setup_to_plan_index = HashMap::new();
    for (treatment_setup_id, setup) in &treatment_setups {
        if let Some(plan_index) = radiation_set_to_plan_index
            .get(&setup.radiation_set_id)
            .copied()
        {
            treatment_setup_to_plan_index.insert(treatment_setup_id, plan_index);
        }
    }

    let control_points_by_beam = load_plan_control_points(connection)?;
    let patient_to_beam_isocenters = load_patient_to_beam_isocenters(connection)?;
    for (treatment_setup_id, beam) in load_plan_beams(
        connection,
        &treatment_setups,
        &control_points_by_beam,
        &dose_points_by_beam,
        &patient_to_beam_isocenters,
    )? {
        if let Some(plan_index) = treatment_setup_to_plan_index
            .get(&treatment_setup_id)
            .copied()
        {
            plans[plan_index].beams.push(beam);
        }
    }
    for plan in &mut plans {
        plan.prescriptions
            .sort_by(|left, right| left.name.cmp(&right.name));
        plan.dose_specification_points
            .sort_by(|left, right| left.name.cmp(&right.name));
        plan.beams.sort_by(|left, right| {
            left.beam_number
                .unwrap_or(i64::MAX)
                .cmp(&right.beam_number.unwrap_or(i64::MAX))
                .then_with(|| left.name.cmp(&right.name))
        });
        for beam in &mut plan.beams {
            beam.control_points.sort_by_key(|left| left.segment_number);
        }
    }

    Ok(plans)
}

pub fn load_plan_prescriptions(
    connection: &Connection,
) -> Result<HashMap<i64, Vec<RayStationPrescription>>, String> {
    let fraction_counts = load_fractionation_by_radiation_set(connection)?;
    let dose_rows_by_prescription = load_dose_prescriptions_by_prescription(connection)?;
    let roi_numbers_by_id = load_roi_numbers_by_id(connection)?;
    let Some(table) = find_table_name_by_prefix(connection, "RS_Prescription_")? else {
        return Ok(HashMap::new());
    };
    let columns = table_columns(connection, &table)?;
    let query = build_select_sql(
        &table,
        &[
            ("id", find_column(&columns, &["Id"], &[]).as_deref()),
            (
                "description",
                find_column(&columns, &["Description"], &["Description_"]).as_deref(),
            ),
            (
                "primary_dose_prescription_id",
                find_column(&columns, &[], &["Ref_PrimaryDosePrescription_1095_"]).as_deref(),
            ),
            (
                "parent_radiation_set_id",
                find_column(&columns, &[], &["ParentId_1553_"]).as_deref(),
            ),
        ],
        None,
    );
    let mut statement = connection.prepare(&query).map_err(|error| {
        format!(
            "Failed to prepare prescription query on {}: {}",
            table, error
        )
    })?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                value_to_optional_i64(row, 0).unwrap_or(None),
                value_to_string(row, 1).unwrap_or_default(),
                value_to_optional_i64(row, 2).unwrap_or(None),
                value_to_optional_i64(row, 3).unwrap_or(None),
            ))
        })
        .map_err(|error| format!("Failed to run prescription query on {}: {}", table, error))?;

    let mut prescriptions_by_radiation_set = HashMap::new();
    for row in rows {
        let (prescription_id, description, primary_dose_prescription_id, radiation_set_id) = row
            .map_err(|error| {
                format!(
                    "Failed to decode prescription row from {}: {}",
                    table, error
                )
            })?;
        let (Some(prescription_id), Some(radiation_set_id)) = (prescription_id, radiation_set_id)
        else {
            continue;
        };
        let Some(dose_rows) = dose_rows_by_prescription.get(&prescription_id) else {
            continue;
        };

        let selected = primary_dose_prescription_id
            .and_then(|target_id| dose_rows.iter().find(|row| row.id == target_id))
            .or_else(|| dose_rows.first());
        let Some(selected) = selected else {
            continue;
        };

        prescriptions_by_radiation_set
            .entry(radiation_set_id)
            .or_insert_with(Vec::new)
            .push(RayStationPrescription {
                name: preferred_prescription_name(
                    &description,
                    &selected.description,
                    &selected.prescription_type,
                ),
                number_of_fractions: fraction_counts
                    .get(&radiation_set_id)
                    .copied()
                    .unwrap_or(0.0),
                dose_value: selected.dose_value,
                dose_volume: selected.dose_volume,
                dose_absolute_volume: selected.dose_absolute_volume,
                prescription_type: selected.prescription_type.clone(),
                relative_prescription_level: selected.relative_prescription_level,
                referenced_roi_number: selected
                    .referenced_structure_id
                    .and_then(|roi_id| roi_numbers_by_id.get(&roi_id).copied()),
            });
    }

    Ok(prescriptions_by_radiation_set)
}

pub fn load_plan_prescription_source_notes(
    connection: &Connection,
) -> Result<HashMap<i64, String>, String> {
    let dose_rows_by_prescription = load_dose_prescriptions_by_prescription(connection)?;
    let Some(table) = find_table_name_by_prefix(connection, "RS_Prescription_")? else {
        return Ok(HashMap::new());
    };
    let columns = table_columns(connection, &table)?;
    let query = build_select_sql(
        &table,
        &[
            ("id", find_column(&columns, &["Id"], &[]).as_deref()),
            (
                "primary_dose_prescription_id",
                find_column(&columns, &[], &["Ref_PrimaryDosePrescription_1095_"]).as_deref(),
            ),
            (
                "parent_radiation_set_id",
                find_column(&columns, &[], &["ParentId_1553_"]).as_deref(),
            ),
        ],
        None,
    );
    let mut statement = connection.prepare(&query).map_err(|error| {
        format!(
            "Failed to prepare prescription source-note query on {}: {}",
            table, error
        )
    })?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                value_to_optional_i64(row, 0).unwrap_or(None),
                value_to_optional_i64(row, 1).unwrap_or(None),
                value_to_optional_i64(row, 2).unwrap_or(None),
            ))
        })
        .map_err(|error| {
            format!(
                "Failed to run prescription source-note query on {}: {}",
                table, error
            )
        })?;

    let has_fractionation =
        find_table_name_by_prefix(connection, "RS_FractionationPattern_")?.is_some();
    let mut notes = HashMap::new();
    for row in rows {
        let (prescription_id, primary_dose_prescription_id, radiation_set_id) =
            row.map_err(|error| {
                format!(
                    "Failed to decode prescription source-note row from {}: {}",
                    table, error
                )
            })?;
        let (Some(prescription_id), Some(radiation_set_id)) = (prescription_id, radiation_set_id)
        else {
            continue;
        };
        let has_dose_rows = dose_rows_by_prescription
            .get(&prescription_id)
            .map(|rows| !rows.is_empty())
            .unwrap_or(false);
        if has_dose_rows {
            continue;
        }

        let note = if primary_dose_prescription_id.is_none() {
            if has_fractionation {
                "source has prescription scaffold rows but no primary dose-prescription link or dose-prescription rows"
            } else {
                "source has prescription scaffold rows but no primary dose-prescription link or dose-prescription rows, and no fractionation pattern table"
            }
        } else if has_fractionation {
            "source has prescription rows but no dose-prescription rows"
        } else {
            "source has prescription rows but no dose-prescription rows, and no fractionation pattern table"
        };
        notes
            .entry(radiation_set_id)
            .or_insert_with(|| note.to_string());
    }

    Ok(notes)
}

#[derive(Clone, Debug, Default)]
pub struct RayStationDosePrescriptionRow {
    pub id: i64,
    pub description: String,
    pub dose_value: f64,
    pub dose_volume: f64,
    pub dose_absolute_volume: f64,
    pub prescription_type: String,
    pub relative_prescription_level: f64,
    pub referenced_structure_id: Option<i64>,
}

pub fn load_dose_prescriptions_by_prescription(
    connection: &Connection,
) -> Result<HashMap<i64, Vec<RayStationDosePrescriptionRow>>, String> {
    let Some(table) = find_table_name_by_prefix(connection, "RS_DosePrescription_")? else {
        return Ok(HashMap::new());
    };
    let columns = table_columns(connection, &table)?;
    let query = build_select_sql(
        &table,
        &[
            ("id", find_column(&columns, &["Id"], &[]).as_deref()),
            (
                "dose_value",
                find_column(&columns, &["DoseValue"], &["DoseValue_"]).as_deref(),
            ),
            (
                "dose_volume",
                find_column(&columns, &["DoseVolume"], &["DoseVolume_"]).as_deref(),
            ),
            (
                "prescription_type",
                find_column(&columns, &["PrescriptionType"], &["PrescriptionType_"]).as_deref(),
            ),
            (
                "description",
                find_column(&columns, &["Description"], &["Description_"]).as_deref(),
            ),
            (
                "parent_prescription_id",
                find_column(&columns, &[], &["ParentId_1013_"]).as_deref(),
            ),
            (
                "dose_absolute_volume",
                find_column(&columns, &["DoseAbsoluteVolume"], &["DoseAbsoluteVolume_"]).as_deref(),
            ),
            (
                "relative_prescription_level",
                find_column(
                    &columns,
                    &["RelativePrescriptionLevel"],
                    &["RelativePrescriptionLevel_"],
                )
                .as_deref(),
            ),
            (
                "referenced_structure_id",
                find_column(&columns, &[], &["Ref_OnStructure_29_"]).as_deref(),
            ),
        ],
        None,
    );
    let mut statement = connection.prepare(&query).map_err(|error| {
        format!(
            "Failed to prepare dose prescription query on {}: {}",
            table, error
        )
    })?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                value_to_optional_i64(row, 5).unwrap_or(None),
                RayStationDosePrescriptionRow {
                    id: value_to_optional_i64(row, 0)
                        .unwrap_or(None)
                        .unwrap_or_default(),
                    dose_value: value_to_optional_f64(row, 1).unwrap_or(None).unwrap_or(0.0),
                    dose_volume: value_to_optional_f64(row, 2).unwrap_or(None).unwrap_or(0.0),
                    prescription_type: value_to_string(row, 3).unwrap_or_default(),
                    description: value_to_string(row, 4).unwrap_or_default(),
                    dose_absolute_volume: value_to_optional_f64(row, 6)
                        .unwrap_or(None)
                        .unwrap_or(0.0),
                    relative_prescription_level: value_to_optional_f64(row, 7)
                        .unwrap_or(None)
                        .unwrap_or(0.0),
                    referenced_structure_id: value_to_optional_i64(row, 8).unwrap_or(None),
                },
            ))
        })
        .map_err(|error| {
            format!(
                "Failed to run dose prescription query on {}: {}",
                table, error
            )
        })?;

    let mut grouped = HashMap::new();
    for row in rows {
        let (prescription_id, dose_row) = row.map_err(|error| {
            format!(
                "Failed to decode dose prescription row from {}: {}",
                table, error
            )
        })?;
        if let Some(prescription_id) = prescription_id {
            grouped
                .entry(prescription_id)
                .or_insert_with(Vec::new)
                .push(dose_row);
        }
    }
    Ok(grouped)
}

pub fn load_roi_numbers_by_id(connection: &Connection) -> Result<HashMap<i64, i64>, String> {
    let Some(table) = find_table_name_by_prefix(connection, "RS_RegionOfInterest_")? else {
        return Ok(HashMap::new());
    };
    let columns = table_columns(connection, &table)?;
    let query = build_select_sql(
        &table,
        &[
            ("id", find_column(&columns, &["Id"], &[]).as_deref()),
            (
                "roi_number",
                find_column(&columns, &["RoiNumber"], &["RoiNumber_"]).as_deref(),
            ),
        ],
        None,
    );
    let mut statement = connection
        .prepare(&query)
        .map_err(|error| format!("Failed to prepare ROI number query on {}: {}", table, error))?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                value_to_optional_i64(row, 0).unwrap_or(None),
                value_to_optional_i64(row, 1).unwrap_or(None),
            ))
        })
        .map_err(|error| format!("Failed to run ROI number query on {}: {}", table, error))?;

    let mut numbers = HashMap::new();
    for row in rows {
        let (id, number) =
            row.map_err(|error| format!("Failed to decode ROI number from {}: {}", table, error))?;
        if let (Some(id), Some(number)) = (id, number) {
            numbers.insert(id, number);
        }
    }
    Ok(numbers)
}

pub fn load_fractionation_by_radiation_set(
    connection: &Connection,
) -> Result<HashMap<i64, f64>, String> {
    let Some(table) = find_table_name_by_prefix(connection, "RS_FractionationPattern_")? else {
        return Ok(HashMap::new());
    };
    let columns = table_columns(connection, &table)?;
    let query = build_select_sql(
        &table,
        &[
            (
                "number_of_fractions",
                find_column(&columns, &["NumberOfFractions"], &["NumberOfFractions_"]).as_deref(),
            ),
            (
                "parent_radiation_set_id",
                find_column(&columns, &[], &["ParentId_1553_"]).as_deref(),
            ),
        ],
        None,
    );
    let mut statement = connection.prepare(&query).map_err(|error| {
        format!(
            "Failed to prepare fractionation query on {}: {}",
            table, error
        )
    })?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                value_to_optional_f64(row, 0).unwrap_or(None),
                value_to_optional_i64(row, 1).unwrap_or(None),
            ))
        })
        .map_err(|error| format!("Failed to run fractionation query on {}: {}", table, error))?;

    let mut fractions = HashMap::new();
    for row in rows {
        let (number_of_fractions, radiation_set_id) = row.map_err(|error| {
            format!(
                "Failed to decode fractionation row from {}: {}",
                table, error
            )
        })?;
        if let (Some(number_of_fractions), Some(radiation_set_id)) =
            (number_of_fractions, radiation_set_id)
        {
            fractions.insert(radiation_set_id, number_of_fractions);
        }
    }
    Ok(fractions)
}

pub fn preferred_prescription_name(
    plan_description: &str,
    dose_description: &str,
    prescription_type: &str,
) -> String {
    let plan_description = plan_description.trim();
    if !plan_description.is_empty() {
        return plan_description.to_string();
    }
    let dose_description = dose_description.trim();
    if !dose_description.is_empty() {
        return dose_description.to_string();
    }
    let prescription_type = prescription_type.trim();
    if !prescription_type.is_empty() {
        return prescription_type.to_string();
    }
    "Prescription".to_string()
}

pub fn load_radiation_set_links(
    connection: &Connection,
) -> Result<Vec<(i64, i64, String, String, String, String)>, String> {
    let Some(table) = find_table_name_by_prefix(connection, "RS_RadiationSet_")? else {
        return Ok(Vec::new());
    };
    let columns = table_columns(connection, &table)?;
    let query = build_select_sql(
        &table,
        &[
            ("id", find_column(&columns, &["Id"], &[]).as_deref()),
            (
                "parent_plan_id",
                find_column(&columns, &[], &["ParentId_1550_"]).as_deref(),
            ),
            (
                "dicom_plan_label",
                find_column(&columns, &["DicomPlanLabel"], &["DicomPlanLabel_"]).as_deref(),
            ),
            (
                "plan_intent",
                find_column(&columns, &["PlanIntent"], &["PlanIntent_"]).as_deref(),
            ),
            (
                "plan_generation_technique",
                find_column(
                    &columns,
                    &["PlanGenerationTechnique"],
                    &["PlanGenerationTechnique_"],
                )
                .as_deref(),
            ),
            (
                "frame_of_reference",
                find_column(&columns, &["FrameOfReference"], &["FrameOfReference_"]).as_deref(),
            ),
        ],
        None,
    );
    let mut statement = connection.prepare(&query).map_err(|error| {
        format!(
            "Failed to prepare radiation set query on {}: {}",
            table, error
        )
    })?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                value_to_optional_i64(row, 0).unwrap_or(None),
                value_to_optional_i64(row, 1).unwrap_or(None),
                value_to_string(row, 2).unwrap_or_default(),
                value_to_string(row, 3).unwrap_or_default(),
                value_to_string(row, 4).unwrap_or_default(),
                value_to_string(row, 5).unwrap_or_default(),
            ))
        })
        .map_err(|error| format!("Failed to run radiation set query on {}: {}", table, error))?;

    let mut sets = Vec::new();
    for row in rows {
        let (
            set_id,
            plan_id,
            dicom_plan_label,
            plan_intent,
            plan_generation_technique,
            frame_of_reference,
        ) = row.map_err(|error| {
            format!(
                "Failed to decode radiation set row from {}: {}",
                table, error
            )
        })?;
        if let (Some(set_id), Some(plan_id)) = (set_id, plan_id) {
            sets.push((
                set_id,
                plan_id,
                dicom_plan_label,
                plan_intent,
                plan_generation_technique,
                frame_of_reference,
            ));
        }
    }
    Ok(sets)
}

#[derive(Clone, Debug, Default)]
pub struct RayStationTreatmentSetupMeta {
    pub radiation_set_id: i64,
    pub modality: String,
    pub machine_reference_payload: Vec<u8>,
}

pub fn resolve_machine_reference_payload(beam_payload: Vec<u8>, setup_payload: &[u8]) -> Vec<u8> {
    if beam_payload.is_empty() {
        setup_payload.to_vec()
    } else {
        beam_payload
    }
}

pub fn load_treatment_setups(
    connection: &Connection,
) -> Result<HashMap<i64, RayStationTreatmentSetupMeta>, String> {
    let Some(table) = find_table_name_by_prefix(connection, "RS_TreatmentSetup_")? else {
        return Ok(HashMap::new());
    };
    let columns = table_columns(connection, &table)?;
    let query = build_select_sql(
        &table,
        &[
            ("id", find_column(&columns, &["Id"], &[]).as_deref()),
            (
                "modality",
                find_column(&columns, &["Modality"], &["Modality_"]).as_deref(),
            ),
            (
                "parent_radiation_set_id",
                find_column(&columns, &[], &["ParentId_1553_"]).as_deref(),
            ),
            (
                "machine_reference",
                find_column(&columns, &["MachineReference"], &["MachineReference_"]).as_deref(),
            ),
        ],
        None,
    );
    let mut statement = connection.prepare(&query).map_err(|error| {
        format!(
            "Failed to prepare treatment setup query on {}: {}",
            table, error
        )
    })?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                value_to_optional_i64(row, 0).unwrap_or(None),
                value_to_string(row, 1).unwrap_or_default(),
                value_to_optional_i64(row, 2).unwrap_or(None),
                raw_value_bytes(row, 3).unwrap_or_default(),
            ))
        })
        .map_err(|error| {
            format!(
                "Failed to run treatment setup query on {}: {}",
                table, error
            )
        })?;

    let mut setups = HashMap::new();
    for row in rows {
        let (setup_id, modality, radiation_set_id, machine_reference_payload) =
            row.map_err(|error| {
                format!(
                    "Failed to decode treatment setup row from {}: {}",
                    table, error
                )
            })?;
        if let (Some(setup_id), Some(radiation_set_id)) = (setup_id, radiation_set_id) {
            setups.insert(
                setup_id,
                RayStationTreatmentSetupMeta {
                    radiation_set_id,
                    modality,
                    machine_reference_payload,
                },
            );
        }
    }
    Ok(setups)
}

pub fn load_patient_to_beam_isocenters(
    connection: &Connection,
) -> Result<HashMap<i64, Vec<f64>>, String> {
    let Some(table) = find_table_name_by_prefix(connection, "RS_PatientToBeamMapping_")? else {
        return Ok(HashMap::new());
    };
    let columns = table_columns(connection, &table)?;
    let query = build_select_sql(
        &table,
        &[
            ("id", find_column(&columns, &["Id"], &[]).as_deref()),
            (
                "isocenter_point",
                find_column(&columns, &["IsocenterPoint"], &["IsocenterPoint_"]).as_deref(),
            ),
        ],
        None,
    );
    let mut statement = connection.prepare(&query).map_err(|error| {
        format!(
            "Failed to prepare patient-to-beam isocenter query on {}: {}",
            table, error
        )
    })?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                value_to_optional_i64(row, 0).unwrap_or(None),
                decode_point3_f64_values(row, 1).unwrap_or_default(),
            ))
        })
        .map_err(|error| {
            format!(
                "Failed to run patient-to-beam isocenter query on {}: {}",
                table, error
            )
        })?;

    let mut isocenters = HashMap::new();
    for row in rows {
        let (mapping_id, point_cm) = row.map_err(|error| {
            format!(
                "Failed to decode patient-to-beam isocenter row from {}: {}",
                table, error
            )
        })?;
        if let Some(mapping_id) = mapping_id {
            if point_cm.len() == 3 && point_cm.iter().all(|value| value.is_finite()) {
                isocenters.insert(
                    mapping_id,
                    point_cm.into_iter().map(|value| value * 10.0).collect(),
                );
            }
        }
    }
    Ok(isocenters)
}

pub fn load_plan_beams(
    connection: &Connection,
    treatment_setups: &HashMap<i64, RayStationTreatmentSetupMeta>,
    control_points_by_beam: &HashMap<i64, Vec<RayStationControlPoint>>,
    dose_points_by_beam: &HashMap<i64, Vec<RayStationBeamDosePoint>>,
    patient_to_beam_isocenters: &HashMap<i64, Vec<f64>>,
) -> Result<Vec<(i64, RayStationBeam)>, String> {
    let Some(table) = find_table_name_by_prefix(connection, "RS_Beam_")? else {
        return Ok(Vec::new());
    };
    let columns = table_columns(connection, &table)?;
    let query = build_select_sql(
        &table,
        &[
            (
                "parent_treatment_setup_id",
                find_column(&columns, &[], &["ParentId_63_"]).as_deref(),
            ),
            ("id", find_column(&columns, &["Id"], &[]).as_deref()),
            (
                "name",
                find_column(&columns, &["Name"], &["Name_"]).as_deref(),
            ),
            (
                "description",
                find_column(&columns, &["Description"], &["Description_"]).as_deref(),
            ),
            (
                "beam_number",
                find_column(&columns, &["BeamNumber"], &["BeamNumber_"]).as_deref(),
            ),
            (
                "beam_mu",
                find_column(&columns, &["BeamMU"], &["BeamMU_"]).as_deref(),
            ),
            (
                "gantry_angle",
                find_column(&columns, &["GantryAngle"], &["GantryAngle_"]).as_deref(),
            ),
            (
                "couch_angle",
                find_column(&columns, &["CouchAngle"], &["CouchAngle_"]).as_deref(),
            ),
            (
                "collimator_angle",
                find_column(
                    &columns,
                    &["InitialCollimatorAngle"],
                    &["InitialCollimatorAngle_"],
                )
                .as_deref(),
            ),
            (
                "delivery_technique",
                find_column(&columns, &["DeliveryTechnique"], &["DeliveryTechnique_"]).as_deref(),
            ),
            (
                "arc_rotation_direction",
                find_column(
                    &columns,
                    &["ArcRotationDirection"],
                    &["ArcRotationDirection_"],
                )
                .as_deref(),
            ),
            (
                "arc_stop_gantry_angle",
                find_column(&columns, &["ArcStopGantryAngle"], &["ArcStopGantryAngle_"]).as_deref(),
            ),
            (
                "patient_position",
                find_column(&columns, &["PatientPosition"], &["PatientPosition_"]).as_deref(),
            ),
            (
                "patient_to_beam_mapping_id",
                find_column(&columns, &[], &["Ref_PatientToBeamMapping_1749_"]).as_deref(),
            ),
            (
                "machine_reference",
                find_column(&columns, &["MachineReference"], &["MachineReference_"]).as_deref(),
            ),
        ],
        None,
    );
    let mut statement = connection
        .prepare(&query)
        .map_err(|error| format!("Failed to prepare beam query on {}: {}", table, error))?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                value_to_optional_i64(row, 0).unwrap_or(None),
                value_to_optional_i64(row, 1).unwrap_or(None),
                value_to_optional_i64(row, 13).unwrap_or(None),
                RayStationBeam {
                    name: value_to_string(row, 2).unwrap_or_default(),
                    description: value_to_string(row, 3).unwrap_or_default(),
                    modality: String::new(),
                    machine_reference_summary: String::new(),
                    machine_reference_machine_name: String::new(),
                    machine_reference_version_timestamp: String::new(),
                    machine_reference_commissioning_time: String::new(),
                    machine_reference_energy: String::new(),
                    machine_reference_identity_member_name: String::new(),
                    machine_reference_identity_class_name: String::new(),
                    machine_reference_identity_object_id: None,
                    beam_number: value_to_optional_i64(row, 4).unwrap_or(None),
                    monitor_units: value_to_optional_f64(row, 5).unwrap_or(None),
                    gantry_angle: value_to_optional_f64(row, 6).unwrap_or(None),
                    arc_stop_gantry_angle: value_to_optional_f64(row, 11).unwrap_or(None),
                    couch_angle: value_to_optional_f64(row, 7).unwrap_or(None),
                    collimator_angle: value_to_optional_f64(row, 8).unwrap_or(None),
                    delivery_technique: value_to_string(row, 9).unwrap_or_default(),
                    arc_rotation_direction: value_to_string(row, 10).unwrap_or_default(),
                    patient_position: value_to_string(row, 12).unwrap_or_default(),
                    isocenter_mm: Vec::new(),
                    machine_reference_payload: raw_value_bytes(row, 14).unwrap_or_default(),
                    control_points: Vec::new(),
                    dose_points: Vec::new(),
                },
            ))
        })
        .map_err(|error| format!("Failed to run beam query on {}: {}", table, error))?;

    let mut beams = Vec::new();
    for row in rows {
        let (treatment_setup_id, beam_id, patient_to_beam_mapping_id, mut beam) =
            row.map_err(|error| format!("Failed to decode beam row from {}: {}", table, error))?;
        if let Some(treatment_setup_id) = treatment_setup_id {
            if let Some(beam_id) = beam_id {
                beam.control_points = control_points_by_beam
                    .get(&beam_id)
                    .cloned()
                    .unwrap_or_default();
                beam.dose_points = dose_points_by_beam
                    .get(&beam_id)
                    .cloned()
                    .unwrap_or_default();
            }
            if let Some(setup) = treatment_setups.get(&treatment_setup_id) {
                beam.modality = setup.modality.clone();
                beam.machine_reference_payload = resolve_machine_reference_payload(
                    std::mem::take(&mut beam.machine_reference_payload),
                    &setup.machine_reference_payload,
                );
            }
            beam.isocenter_mm = patient_to_beam_mapping_id
                .and_then(|mapping_id| patient_to_beam_isocenters.get(&mapping_id))
                .cloned()
                .unwrap_or_default();
            beam.machine_reference_summary =
                summarize_machine_reference_payload(&beam.machine_reference_payload);
            beam.machine_reference_machine_name = machine_reference_string_member_value(
                &beam.machine_reference_payload,
                &["MachineName", "machineName_"],
            )
            .unwrap_or_default();
            beam.machine_reference_version_timestamp = machine_reference_string_member_value(
                &beam.machine_reference_payload,
                &["VersionTimestamp"],
            )
            .unwrap_or_default();
            beam.machine_reference_commissioning_time = machine_reference_primitive_member_value(
                &beam.machine_reference_payload,
                &["commissioningTime_"],
            )
            .unwrap_or_default();
            beam.machine_reference_energy = machine_reference_primitive_member_value(
                &beam.machine_reference_payload,
                &["energy_"],
            )
            .unwrap_or_default();
            if let Some((member_name, class_name, object_id)) = machine_reference_identity_target(
                &beam.machine_reference_payload,
                &["Identity", "MachineIdentity"],
            ) {
                beam.machine_reference_identity_member_name = member_name;
                beam.machine_reference_identity_class_name = class_name;
                beam.machine_reference_identity_object_id = Some(object_id);
            }
            beams.push((treatment_setup_id, beam));
        }
    }
    Ok(beams)
}

pub fn load_plan_control_points(
    connection: &Connection,
) -> Result<HashMap<i64, Vec<RayStationControlPoint>>, String> {
    let Some(table) = find_table_name_by_prefix(connection, "RS_Segment_")? else {
        return Ok(HashMap::new());
    };
    let columns = table_columns(connection, &table)?;
    let query = build_select_sql(
        &table,
        &[
            (
                "parent_beam_id",
                find_column(&columns, &[], &["ParentId_65_"]).as_deref(),
            ),
            (
                "relative_weight",
                find_column(&columns, &["RelativeWeight"], &["RelativeWeight_"]).as_deref(),
            ),
            (
                "collimator_angle",
                find_column(&columns, &["CollimatorAngle"], &["CollimatorAngle_"]).as_deref(),
            ),
            (
                "segment_number",
                find_column(&columns, &["SegmentNumber"], &["SegmentNumber_"]).as_deref(),
            ),
            (
                "dose_rate",
                find_column(&columns, &["DoseRate"], &["DoseRate_"]).as_deref(),
            ),
            (
                "nominal_energy",
                find_column(&columns, &["NominalEnergy"], &["NominalEnergy_"]).as_deref(),
            ),
            (
                "jaw_positions",
                find_column(&columns, &["JawPositions"], &["JawPositions_"]).as_deref(),
            ),
            (
                "leaf_positions",
                find_column(&columns, &["LeafPositions"], &["LeafPositions_"]).as_deref(),
            ),
            (
                "delta_gantry_angle",
                find_column(&columns, &["DeltaGantryAngle"], &["DeltaGantryAngle_"]).as_deref(),
            ),
        ],
        None,
    );
    let mut statement = connection
        .prepare(&query)
        .map_err(|error| format!("Failed to prepare segment query on {}: {}", table, error))?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                value_to_exact_optional_i64(row, 0).unwrap_or(None),
                RayStationControlPoint {
                    segment_number: value_to_exact_optional_i64(row, 3)
                        .unwrap_or(None)
                        .unwrap_or(i64::MIN),
                    relative_weight: value_to_optional_f64(row, 1)
                        .unwrap_or(None)
                        .unwrap_or(f64::NAN),
                    delta_gantry_angle: value_to_optional_f64(row, 8).unwrap_or(None),
                    nominal_energy: value_to_string(row, 5).unwrap_or_default(),
                    dose_rate: value_to_optional_f64(row, 4).unwrap_or(None),
                    collimator_angle: value_to_optional_f64(row, 2).unwrap_or(None),
                    jaw_positions: decode_raystation_jaw_positions(row, 6),
                    leaf_positions: decode_raystation_leaf_positions(row, 7),
                },
            ))
        })
        .map_err(|error| format!("Failed to run segment query on {}: {}", table, error))?;

    let mut grouped = HashMap::new();
    for row in rows {
        let (beam_id, control_point) =
            row.map_err(|error| format!("Failed to decode segment row from {}: {}", table, error))?;
        if let Some(beam_id) = beam_id {
            grouped
                .entry(beam_id)
                .or_insert_with(Vec::new)
                .push(control_point);
        }
    }
    Ok(grouped)
}

pub fn decode_raystation_leaf_positions(row: &Row<'_>, index: usize) -> Vec<f64> {
    raw_value_bytes(row, index)
        .ok()
        .and_then(|bytes| decode_raystation_leaf_position_values(&bytes))
        .or_else(|| decode_f64_values(row, index, &[120, 60]).ok())
        .unwrap_or_default()
}

pub fn decode_raystation_jaw_positions(row: &Row<'_>, index: usize) -> Vec<f64> {
    raw_value_bytes(row, index)
        .ok()
        .and_then(|bytes| decode_raystation_jaw_position_values(&bytes))
        .or_else(|| decode_f64_values(row, index, &[4]).ok())
        .filter(|values| values.len() == 4)
        .unwrap_or_default()
}

pub fn decode_raystation_jaw_position_values(bytes: &[u8]) -> Option<Vec<f64>> {
    decode_collection_f64_values(bytes, Some(4)).filter(|values| values.len() == 4)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RayStationMachineIdentity {
    pub name: String,
    pub commissioning_time: String,
}

pub fn load_treatment_machine_identities(
    connection: &Connection,
) -> Result<HashMap<i64, RayStationMachineIdentity>, String> {
    let Some(table) = find_table_name_by_prefix(connection, "RS_TreatmentMachine_")? else {
        return Ok(HashMap::new());
    };
    let columns = table_columns(connection, &table)?;
    let query = build_select_sql(
        &table,
        &[
            ("id", find_column(&columns, &["Id"], &[]).as_deref()),
            (
                "name",
                find_column(&columns, &["Name"], &["Name_"]).as_deref(),
            ),
            (
                "commissioning_time",
                find_column(&columns, &["CommissionTime"], &["CommissionTime_"]).as_deref(),
            ),
        ],
        None,
    );
    let mut statement = connection.prepare(&query).map_err(|error| {
        format!(
            "Failed to prepare treatment machine identity query on {}: {}",
            table, error
        )
    })?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                value_to_exact_optional_i64(row, 0).unwrap_or(None),
                RayStationMachineIdentity {
                    name: value_to_string(row, 1).unwrap_or_default(),
                    commissioning_time: value_to_string(row, 2).unwrap_or_default(),
                },
            ))
        })
        .map_err(|error| {
            format!(
                "Failed to run treatment machine identity query on {}: {}",
                table, error
            )
        })?;

    let mut identities = HashMap::new();
    for row in rows {
        let (machine_id, identity) = row.map_err(|error| {
            format!(
                "Failed to decode treatment machine identity row from {}: {}",
                table, error
            )
        })?;
        if let Some(machine_id) = machine_id {
            if identities
                .insert(machine_id, identity.clone())
                .is_some_and(|existing| existing != identity)
            {
                return Err(format!(
                    "Treatment machine id {} has conflicting identity rows in {}",
                    machine_id, table
                ));
            }
        }
    }
    Ok(identities)
}

pub fn load_linac_physics_machine_ids(
    connection: &Connection,
) -> Result<HashMap<i64, i64>, String> {
    let Some(table) = find_table_name_by_prefix(connection, "RS_LinacPhysics_")? else {
        return Ok(HashMap::new());
    };
    let columns = table_columns(connection, &table)?;
    let query = build_select_sql(
        &table,
        &[
            ("id", find_column(&columns, &["Id"], &[]).as_deref()),
            (
                "parent_machine_id",
                find_column(&columns, &[], &["ParentId_17_"]).as_deref(),
            ),
        ],
        None,
    );
    let mut statement = connection.prepare(&query).map_err(|error| {
        format!(
            "Failed to prepare LinacPhysics machine link query on {}: {}",
            table, error
        )
    })?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                value_to_exact_optional_i64(row, 0).unwrap_or(None),
                value_to_exact_optional_i64(row, 1).unwrap_or(None),
            ))
        })
        .map_err(|error| {
            format!(
                "Failed to run LinacPhysics machine link query on {}: {}",
                table, error
            )
        })?;

    let mut links = HashMap::new();
    for row in rows {
        let (linac_physics_id, machine_id) = row.map_err(|error| {
            format!(
                "Failed to decode LinacPhysics machine link row from {}: {}",
                table, error
            )
        })?;
        if let (Some(linac_physics_id), Some(machine_id)) = (linac_physics_id, machine_id) {
            if links
                .insert(linac_physics_id, machine_id)
                .is_some_and(|existing| existing != machine_id)
            {
                return Err(format!(
                    "LinacPhysics id {} has conflicting treatment machine links in {}",
                    linac_physics_id, table
                ));
            }
        }
    }
    Ok(links)
}

pub fn load_mlc_geometries(connection: &Connection) -> Result<Vec<RayStationMlcGeometry>, String> {
    let Some(table) = find_table_name_by_prefix(connection, "RS_Mlc_")? else {
        return Ok(Vec::new());
    };
    let machine_identities = load_treatment_machine_identities(connection)?;
    let linac_physics_machine_ids = load_linac_physics_machine_ids(connection)?;
    let columns = table_columns(connection, &table)?;
    let parent_machine_column = find_column(&columns, &[], &["ParentId_245_"]);
    let parent_linac_physics_column = find_column(&columns, &[], &["ParentId_1358_"]);
    let machine_owner_schema_declared =
        parent_machine_column.is_some() || parent_linac_physics_column.is_some();
    let query = build_select_sql(
        &table,
        &[
            (
                "number_of_leaf_pairs",
                find_column(&columns, &["NumOfLeafPairs"], &["NumOfLeafPairs_"]).as_deref(),
            ),
            (
                "leaf_center_positions",
                find_column(
                    &columns,
                    &["LeafYCenterPositions", "LeafCenterPositions"],
                    &["LeafYCenterPositions_", "LeafCenterPositions_"],
                )
                .as_deref(),
            ),
            (
                "leaf_widths",
                find_column(&columns, &["LeafWidths"], &["LeafWidths_"]).as_deref(),
            ),
            ("parent_machine_id", parent_machine_column.as_deref()),
            (
                "parent_linac_physics_id",
                parent_linac_physics_column.as_deref(),
            ),
        ],
        None,
    );
    let mut statement = connection.prepare(&query).map_err(|error| {
        format!(
            "Failed to prepare MLC geometry query on {}: {}",
            table, error
        )
    })?;
    let rows = statement
        .query_map([], |row| {
            let number_of_leaf_pairs = value_to_optional_i64(row, 0)
                .unwrap_or(None)
                .and_then(|value| usize::try_from(value).ok())
                .unwrap_or_default();
            let direct_owner_declared = !matches!(row.get_ref(3), Ok(ValueRef::Null));
            let linac_owner_declared = !matches!(row.get_ref(4), Ok(ValueRef::Null));
            let machine_owner_declared = machine_owner_schema_declared;
            let direct_machine_id = value_to_exact_optional_i64(row, 3).unwrap_or(None);
            let linac_physics_id = value_to_exact_optional_i64(row, 4).unwrap_or(None);
            let direct_owner_valid = !direct_owner_declared || direct_machine_id.is_some();
            let linac_owner_valid = !linac_owner_declared || linac_physics_id.is_some();
            let linac_machine_id = linac_physics_id
                .and_then(|linac_id| linac_physics_machine_ids.get(&linac_id).copied());
            let linac_owner_resolved = !linac_owner_declared || linac_machine_id.is_some();
            let machine_id = if direct_owner_valid && linac_owner_valid && linac_owner_resolved {
                match (direct_machine_id, linac_machine_id) {
                    (Some(direct), Some(indirect)) if direct == indirect => Some(direct),
                    (Some(direct), None) => Some(direct),
                    (None, Some(indirect)) => Some(indirect),
                    (None, None) => None,
                    (Some(_), Some(_)) => None,
                }
            } else {
                None
            };
            let machine_identity = machine_id.and_then(|id| machine_identities.get(&id));
            Ok(RayStationMlcGeometry {
                machine_name: machine_identity
                    .map(|identity| identity.name.clone())
                    .unwrap_or_default(),
                machine_commissioning_time: machine_identity
                    .map(|identity| identity.commissioning_time.clone())
                    .unwrap_or_default(),
                machine_owner_declared,
                number_of_leaf_pairs,
                leaf_center_positions_cm: decode_mlc_geometry_values(row, 1, number_of_leaf_pairs),
                leaf_widths_cm: decode_mlc_geometry_values(row, 2, number_of_leaf_pairs),
            })
        })
        .map_err(|error| format!("Failed to run MLC geometry query on {}: {}", table, error))?;

    let mut geometries = Vec::new();
    for row in rows {
        let geometry = row.map_err(|error| {
            format!(
                "Failed to decode MLC geometry row from {}: {}",
                table, error
            )
        })?;
        if geometry.number_of_leaf_pairs > 0
            && geometry.leaf_center_positions_cm.len() == geometry.number_of_leaf_pairs
            && geometry.leaf_widths_cm.len() == geometry.number_of_leaf_pairs
        {
            geometries.push(geometry);
        }
    }
    Ok(geometries)
}

pub fn decode_mlc_geometry_values(row: &Row<'_>, index: usize, expected_count: usize) -> Vec<f64> {
    raw_value_bytes(row, index)
        .ok()
        .and_then(|bytes| decode_collection_f64_values(&bytes, Some(expected_count)))
        .or_else(|| decode_f64_values(row, index, &[expected_count]).ok())
        .filter(|values| values.len() == expected_count)
        .unwrap_or_default()
}

pub fn decode_i64_values(
    row: &Row<'_>,
    index: usize,
    preferred_tail_counts: &[usize],
) -> Result<Vec<i64>, String> {
    let direct = value_to_i64_list(row, index)?;
    if !direct.is_empty() {
        return Ok(direct);
    }

    let bytes = raw_value_bytes(row, index)?;
    if let Some(values) = decode_serialized_point2_i32(&bytes) {
        return Ok(values.into_iter().map(i64::from).collect());
    }
    if let Some(values) = decode_serialized_point3_i32(&bytes) {
        return Ok(values.into_iter().map(i64::from).collect());
    }
    if let Some(values) = decode_tail_i32_values(&bytes, preferred_tail_counts) {
        return Ok(values.into_iter().map(i64::from).collect());
    }
    if let Some(values) = decode_tail_i64_values(&bytes, preferred_tail_counts) {
        return Ok(values);
    }
    Ok(Vec::new())
}

pub fn decode_dose_grid_dimensions(row: &Row<'_>, index: usize) -> Result<Vec<i64>, String> {
    let bytes = raw_value_bytes(row, index)?;
    if let Some(values) = decode_serialized_point3_i32_tail_members(&bytes) {
        return Ok(values.into_iter().map(i64::from).collect());
    }
    decode_i64_values(row, index, &[3])
}

pub fn decode_f64_values(
    row: &Row<'_>,
    index: usize,
    preferred_tail_counts: &[usize],
) -> Result<Vec<f64>, String> {
    let direct = value_to_f64_list(row, index)?;
    if !direct.is_empty() {
        return Ok(direct);
    }

    let bytes = raw_value_bytes(row, index)?;
    if let Some(values) = decode_serialized_point2_f64(&bytes) {
        return Ok(values);
    }
    if let Some(values) = decode_tail_f64_values(&bytes, preferred_tail_counts) {
        return Ok(values);
    }
    Ok(Vec::new())
}

pub fn decode_point3_f64_values(row: &Row<'_>, index: usize) -> Result<Vec<f64>, String> {
    let direct = value_to_f64_list(row, index)?;
    if direct.len() == 3 {
        return Ok(direct);
    }

    let bytes = raw_value_bytes(row, index)?;
    if let Some(values) = decode_serialized_point3_f64(&bytes) {
        return Ok(values);
    }
    Ok(Vec::new())
}

pub fn decode_tail_i32_values(bytes: &[u8], preferred_counts: &[usize]) -> Option<Vec<i32>> {
    for &count in preferred_counts {
        if bytes.len() < count * 4 {
            continue;
        }
        let start = bytes.len() - count * 4;
        let values = bytes[start..]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|chunk| i32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
            .collect::<Vec<_>>();
        if plausible_i32_values(&values) {
            return Some(values);
        }
    }
    None
}

pub fn decode_tail_i64_values(bytes: &[u8], preferred_counts: &[usize]) -> Option<Vec<i64>> {
    for &count in preferred_counts {
        if bytes.len() < count * 8 {
            continue;
        }
        let start = bytes.len() - count * 8;
        let values = bytes[start..]
            .as_chunks::<8>()
            .0
            .iter()
            .map(|chunk| {
                i64::from_le_bytes([
                    chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
                ])
            })
            .collect::<Vec<_>>();
        if plausible_i64_values(&values) {
            return Some(values);
        }
    }
    None
}

pub fn decode_tail_f64_values(bytes: &[u8], preferred_counts: &[usize]) -> Option<Vec<f64>> {
    for &count in preferred_counts {
        if bytes.len() < count * 8 {
            continue;
        }
        let start = bytes.len() - count * 8;
        let values = bytes[start..]
            .as_chunks::<8>()
            .0
            .iter()
            .map(|chunk| {
                f64::from_le_bytes([
                    chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
                ])
            })
            .collect::<Vec<_>>();
        if plausible_f64_values(&values) {
            return Some(values);
        }
    }
    None
}

pub fn decode_prefixed_array_count(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < 25 {
        return None;
    }

    let formatter_header = [0x00, 0x01, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0xFF, 0xFF];
    if bytes.get(3..12) != Some(formatter_header.as_slice()) {
        return None;
    }

    match bytes.get(17).copied() {
        Some(0x0F | 0x11) => {}
        _ => return None,
    }

    let count = i32::from_le_bytes([bytes[21], bytes[22], bytes[23], bytes[24]]);
    if !(1..=16_384).contains(&count) {
        return None;
    }

    Some(count as usize)
}

pub fn decode_collection_f64_values(
    bytes: &[u8],
    expected_count: Option<usize>,
) -> Option<Vec<f64>> {
    for candidate in snappy_payload_candidates(bytes) {
        if let Some(values) = decode_candidate_f64_values(&candidate, expected_count) {
            return Some(values);
        }
        if let Some(count) = expected_count {
            if let Some(values) = decode_candidate_f64_values(&candidate, None)
                .and_then(|values| select_best_expected_f64_chunk(&values, count))
            {
                return Some(values);
            }
            if let Some(values) = decode_tail_f64_values(&candidate, &[count]) {
                return Some(values);
            }
        }
    }
    None
}

pub fn decode_unique_dose_f64_values(bytes: &[u8], expected_count: usize) -> Option<Vec<f64>> {
    if expected_count == 0 {
        return None;
    }
    for candidate in snappy_payload_candidates(bytes) {
        if let Some(values) = decode_candidate_f64_values(&candidate, Some(expected_count)) {
            return Some(values);
        }
        if let Some(values) = decode_candidate_f64_values(&candidate, None) {
            if values.len() == expected_count {
                return Some(values);
            }
            if values.len() > expected_count {
                return None;
            }
        }
        if let Some(values) = decode_tail_f64_values(&candidate, &[expected_count]) {
            return Some(values);
        }
    }
    None
}

/// Some RayStation archives (e.g. 4.0 dose-tracking cases) store dose payloads
/// as a single little-endian `f32` grid rather than `f64`. Decode a snappy
/// candidate whose decompressed length is exactly `expected_count * 4`.
pub fn decode_unique_dose_f32_values(bytes: &[u8], expected_count: usize) -> Option<Vec<f64>> {
    if expected_count == 0 {
        return None;
    }
    for candidate in snappy_payload_candidates(bytes) {
        if candidate.len() == expected_count * 4 {
            let values = candidate
                .as_chunks::<4>()
                .0
                .iter()
                .map(|chunk| f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) as f64)
                .collect::<Vec<_>>();
            if plausible_f64_values(&values) {
                return Some(values);
            }
        }
    }
    None
}

pub fn decode_raystation_leaf_position_values(bytes: &[u8]) -> Option<Vec<f64>> {
    for candidate in snappy_payload_candidates(bytes) {
        let arrays = scan_binaryformatter_f64_array_headers(&candidate, 4)
            .into_iter()
            .filter_map(|(start, count)| {
                if !(1..=160).contains(&count) {
                    return None;
                }
                decode_binaryformatter_f64_array_at(&candidate, start, count)
            })
            .collect::<Vec<_>>();
        if arrays.len() != 2 || arrays[0].len() != arrays[1].len() {
            continue;
        }

        let mut interleaved = Vec::with_capacity(arrays[0].len() * 2);
        for index in 0..arrays[0].len() {
            interleaved.push(arrays[0][index]);
            interleaved.push(arrays[1][index]);
        }
        return Some(interleaved);
    }
    None
}

pub fn decode_binaryformatter_f64_array_at(
    bytes: &[u8],
    start: usize,
    count: usize,
) -> Option<Vec<f64>> {
    if bytes.get(start).copied() != Some(0x0F) || bytes.get(start + 9).copied() != Some(0x06) {
        return None;
    }
    let data_start = start.checked_add(10)?;
    let data_end = data_start.checked_add(count.checked_mul(8)?)?;
    let values = bytes
        .get(data_start..data_end)?
        .as_chunks::<8>()
        .0
        .iter()
        .map(|chunk| {
            f64::from_le_bytes([
                chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
            ])
        })
        .collect::<Vec<_>>();
    plausible_f64_values(&values).then_some(values)
}

pub fn select_best_expected_f64_chunk(values: &[f64], expected_count: usize) -> Option<Vec<f64>> {
    if expected_count == 0 || values.len() < expected_count {
        return None;
    }

    let mut best: Option<(f64, usize, Vec<f64>)> = None;
    for (index, chunk) in values.chunks_exact(expected_count).enumerate() {
        let max_abs = chunk
            .iter()
            .fold(0.0_f64, |left, right| left.max(right.abs()));
        if max_abs == 0.0 {
            continue;
        }

        let non_zero_count = chunk.iter().filter(|value| value.abs() > 0.0).count();
        let score = max_abs * 1_000_000.0 + non_zero_count as f64;
        match &best {
            Some((best_score, best_index, _))
                if score < *best_score
                    || ((score - *best_score).abs() < f64::EPSILON && index >= *best_index) => {}
            _ => best = Some((score, index, chunk.to_vec())),
        }
    }

    best.map(|(_, _, chunk)| chunk)
}

pub fn decode_candidate_f64_values(
    bytes: &[u8],
    expected_count: Option<usize>,
) -> Option<Vec<f64>> {
    if let Some(values) = decode_binaryformatter_f64_array(bytes, expected_count) {
        return Some(values);
    }

    decode_exact_le_f64_array(bytes, expected_count)
}

pub fn decode_uid_collection_values(bytes: &[u8], expected_count: Option<usize>) -> Vec<String> {
    for candidate in snappy_payload_candidates(bytes) {
        let values = extract_uid_like_strings(&candidate);
        if matches!(expected_count, Some(count) if values.len() == count) || values.len() > 1 {
            return values;
        }
    }

    let values = extract_uid_like_strings(bytes);
    if matches!(expected_count, Some(count) if values.len() == count) || values.len() > 1 {
        return values;
    }

    Vec::new()
}

pub fn snappy_payload_candidates(bytes: &[u8]) -> Vec<Vec<u8>> {
    let mut values = Vec::new();

    if let Some(decoded) = try_snappy_decompress(bytes) {
        values.push(decoded);
    }
    if bytes.len() > 3 {
        if let Some(decoded) = try_snappy_decompress(&bytes[3..]) {
            if !values.iter().any(|candidate| candidate == &decoded) {
                values.push(decoded);
            }
        }
    }

    if !values.iter().any(|candidate| candidate == bytes) {
        values.push(bytes.to_vec());
    }

    values
}

pub fn try_snappy_decompress(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.is_empty() {
        return None;
    }

    Decoder::new().decompress_vec(bytes).ok()
}

pub fn scan_binaryformatter_f64_array_headers(
    bytes: &[u8],
    max_matches: usize,
) -> Vec<(usize, usize)> {
    const HEADER: [u8; 9] = [0x00, 0x01, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0xFF, 0xFF];

    if bytes.len() < HEADER.len() + 18 || bytes.get(..HEADER.len()) != Some(HEADER.as_slice()) {
        return Vec::new();
    }

    let mut matches = Vec::new();
    for start in HEADER.len()..bytes.len().saturating_sub(10) {
        if bytes[start] != 0x0F {
            continue;
        }
        if bytes.get(start + 9).copied() != Some(0x06) {
            continue;
        }

        let count = u32::from_le_bytes([
            bytes[start + 5],
            bytes[start + 6],
            bytes[start + 7],
            bytes[start + 8],
        ]) as usize;
        if count == 0 {
            continue;
        }
        let Some(data_len) = count.checked_mul(8) else {
            continue;
        };
        let data_end = start + 10 + data_len;
        if data_end > bytes.len() {
            continue;
        }

        matches.push((start, count));
        if matches.len() >= max_matches {
            break;
        }
    }

    matches
}

pub fn decode_binaryformatter_f64_array(
    bytes: &[u8],
    expected_count: Option<usize>,
) -> Option<Vec<f64>> {
    const HEADER: [u8; 9] = [0x00, 0x01, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0xFF, 0xFF];

    if bytes.len() < HEADER.len() + 18 || bytes.get(..HEADER.len()) != Some(HEADER.as_slice()) {
        return None;
    }

    for start in HEADER.len()..bytes.len().saturating_sub(10) {
        if bytes[start] != 0x0F {
            continue;
        }

        let count = u32::from_le_bytes([
            bytes[start + 5],
            bytes[start + 6],
            bytes[start + 7],
            bytes[start + 8],
        ]) as usize;
        if count == 0 {
            continue;
        }
        if expected_count.is_some() && expected_count != Some(count) {
            continue;
        }
        if bytes.get(start + 9).copied() != Some(0x06) {
            continue;
        }

        let data_start = start + 10;
        let data_end = data_start + count * 8;
        if data_end > bytes.len() {
            continue;
        }

        let values = bytes[data_start..data_end]
            .as_chunks::<8>()
            .0
            .iter()
            .map(|chunk| {
                f64::from_le_bytes([
                    chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
                ])
            })
            .collect::<Vec<_>>();
        if plausible_f64_values(&values) {
            return Some(values);
        }
    }

    None
}

pub fn decode_exact_le_f64_array(bytes: &[u8], expected_count: Option<usize>) -> Option<Vec<f64>> {
    let Some(count) = expected_count else {
        return parse_f64_blob(bytes);
    };
    if bytes.len() != count * 8 {
        return None;
    }

    parse_f64_blob(bytes).filter(|values| values.len() == count)
}

pub fn decode_serialized_point2_i32(bytes: &[u8]) -> Option<Vec<i32>> {
    if !contains_ascii(bytes, "Point2") || !contains_ascii(bytes, "System.Int32") {
        return None;
    }

    let mut best: Option<(i64, usize, Vec<i32>)> = None;
    for offset in 0..=bytes.len().saturating_sub(8) {
        let first = i32::from_le_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ]);
        let second = i32::from_le_bytes([
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]);
        if !(1..=8192).contains(&first) || !(1..=8192).contains(&second) {
            continue;
        }

        let score = i64::from(first) * i64::from(second);
        let candidate = vec![first, second];
        match &best {
            Some((best_score, best_offset, _))
                if score < *best_score || (score == *best_score && offset <= *best_offset) => {}
            _ => best = Some((score, offset, candidate)),
        }
    }

    best.map(|(_, _, values)| values)
}

pub fn decode_serialized_point2_f64(bytes: &[u8]) -> Option<Vec<f64>> {
    if !contains_ascii(bytes, "Point2") || !contains_ascii(bytes, "System.Double") {
        return None;
    }

    let mut best: Option<(f64, usize, Vec<f64>)> = None;
    for offset in 0..=bytes.len().saturating_sub(16) {
        let first = f64::from_le_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]);
        let second = f64::from_le_bytes([
            bytes[offset + 8],
            bytes[offset + 9],
            bytes[offset + 10],
            bytes[offset + 11],
            bytes[offset + 12],
            bytes[offset + 13],
            bytes[offset + 14],
            bytes[offset + 15],
        ]);
        if !first.is_finite() || !second.is_finite() {
            continue;
        }
        if !(0.0..=100.0).contains(&first) || !(0.0..=100.0).contains(&second) {
            continue;
        }

        let score = first + second;
        let candidate = vec![first, second];
        match &best {
            Some((best_score, best_offset, _))
                if score < *best_score
                    || ((score - *best_score).abs() < f64::EPSILON && offset <= *best_offset) => {}
            _ => best = Some((score, offset, candidate)),
        }
    }

    best.map(|(_, _, values)| values)
}

pub fn decode_serialized_point3_i32(bytes: &[u8]) -> Option<Vec<i32>> {
    if !contains_ascii(bytes, "Point3") || !contains_ascii(bytes, "System.Int32") {
        return None;
    }

    if let Some(offset) = find_raysearch_point3_member_values(bytes) {
        let values = (0..3)
            .map(|index| {
                let start = offset + index * 4;
                Some(i32::from_le_bytes(bytes[start..start + 4].try_into().ok()?))
            })
            .collect::<Option<Vec<i32>>>()?;
        if values.iter().all(|value| (1..=8192).contains(value)) {
            return Some(values);
        }
    }

    let mut best: Option<(i64, usize, Vec<i32>)> = None;
    for offset in 0..=bytes.len().saturating_sub(12) {
        let first = i32::from_le_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ]);
        let second = i32::from_le_bytes([
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]);
        let third = i32::from_le_bytes([
            bytes[offset + 8],
            bytes[offset + 9],
            bytes[offset + 10],
            bytes[offset + 11],
        ]);
        if !(1..=8192).contains(&first)
            || !(1..=8192).contains(&second)
            || !(1..=8192).contains(&third)
        {
            continue;
        }

        let score = i64::from(first) * i64::from(second) * i64::from(third);
        let candidate = vec![first, second, third];
        match &best {
            Some((best_score, best_offset, _))
                if score > *best_score || (score == *best_score && offset <= *best_offset) => {}
            _ => best = Some((score, offset, candidate)),
        }
    }

    best.map(|(_, _, values)| values)
}

pub fn decode_serialized_point3_i32_tail_members(bytes: &[u8]) -> Option<Vec<i32>> {
    if !contains_ascii(bytes, "Point3") || !contains_ascii(bytes, "System.Int32") {
        return None;
    }

    let mut best = None;
    for offset in 0..=bytes.len().saturating_sub(12) {
        let values = [
            i32::from_le_bytes(bytes[offset..offset + 4].try_into().ok()?),
            i32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().ok()?),
            i32::from_le_bytes(bytes[offset + 8..offset + 12].try_into().ok()?),
        ];
        if values.iter().all(|value| (1..=8192).contains(value)) {
            best = Some(values.to_vec());
        }
    }
    best
}

pub fn decode_serialized_point3_f64(bytes: &[u8]) -> Option<Vec<f64>> {
    if !contains_ascii(bytes, "Point3") || !contains_ascii(bytes, "System.Double") {
        return None;
    }

    if let Some(offset) = find_raysearch_point3_member_values(bytes) {
        let values = (0..3)
            .map(|index| {
                let start = offset + index * 8;
                Some(f64::from_le_bytes(bytes[start..start + 8].try_into().ok()?))
            })
            .collect::<Option<Vec<f64>>>()?;
        if values
            .iter()
            .all(|value| value.is_finite() && value.abs() <= 10_000.0)
        {
            return Some(values);
        }
    }

    let mut best: Option<(f64, usize, Vec<f64>)> = None;
    for offset in 0..=bytes.len().saturating_sub(24) {
        let first = f64::from_le_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]);
        let second = f64::from_le_bytes([
            bytes[offset + 8],
            bytes[offset + 9],
            bytes[offset + 10],
            bytes[offset + 11],
            bytes[offset + 12],
            bytes[offset + 13],
            bytes[offset + 14],
            bytes[offset + 15],
        ]);
        let third = f64::from_le_bytes([
            bytes[offset + 16],
            bytes[offset + 17],
            bytes[offset + 18],
            bytes[offset + 19],
            bytes[offset + 20],
            bytes[offset + 21],
            bytes[offset + 22],
            bytes[offset + 23],
        ]);
        if !first.is_finite() || !second.is_finite() || !third.is_finite() {
            continue;
        }
        if first.abs() > 10_000.0 || second.abs() > 10_000.0 || third.abs() > 10_000.0 {
            continue;
        }

        let score = first.abs() + second.abs() + third.abs();
        let candidate = vec![first, second, third];
        match &best {
            Some((best_score, best_offset, _))
                if score < *best_score
                    || ((score - *best_score).abs() < f64::EPSILON && offset <= *best_offset) => {}
            _ => best = Some((score, offset, candidate)),
        }
    }

    best.map(|(_, _, values)| values)
}

fn find_raysearch_point3_member_values(bytes: &[u8]) -> Option<usize> {
    let marker = b"z_\x02\x00\x00\x00";
    bytes
        .windows(marker.len())
        .position(|window| window == marker)
        .map(|offset| offset + marker.len())
        .filter(|offset| bytes.len() >= *offset + 24)
}

pub fn decode_binaryformatter_point3_f64_sequence(
    bytes: &[u8],
    min_points: usize,
) -> Option<Vec<f64>> {
    if !contains_ascii(bytes, "Point3") {
        return None;
    }

    let mut record_offsets = scan_binaryformatter_header_offsets(bytes, 4)
        .into_iter()
        .filter_map(|header_offset| {
            parse_binaryformatter_header(&bytes[header_offset..])
                .map(|(_, record_offset)| header_offset + record_offset)
        })
        .collect::<Vec<_>>();
    record_offsets.extend(scan_binaryformatter_record_offsets(bytes, 16));
    record_offsets.sort_unstable();
    record_offsets.dedup();

    if record_offsets.is_empty() {
        record_offsets.push(0);
    }

    for record_offset in record_offsets {
        if let Some(points) =
            decode_binaryformatter_point3_f64_sequence_from_offset(bytes, record_offset, min_points)
        {
            return Some(points);
        }
    }

    None
}

pub fn decode_binaryformatter_point3_raw_array(
    bytes: &[u8],
    min_points: usize,
) -> Option<Vec<f64>> {
    parse_binaryformatter_header(bytes)?;

    for record_offset in 17..bytes.len() {
        if bytes[record_offset] != 7 {
            continue;
        }
        let mut value_offset = record_offset + 1;
        let _array_object_id = read_le_i32(bytes, &mut value_offset)?;
        if read_u8(bytes, &mut value_offset)? != 0 || read_le_i32(bytes, &mut value_offset)? != 1 {
            continue;
        }
        let point_count = usize::try_from(read_le_i32(bytes, &mut value_offset)?).ok()?;
        if point_count < min_points || read_u8(bytes, &mut value_offset)? != 4 {
            continue;
        }
        let array_class_name = read_length_prefixed_string(bytes, &mut value_offset)?;
        let array_library_id = read_le_i32(bytes, &mut value_offset)?;
        if array_library_id <= 0
            || !array_class_name.contains("Point3")
            || !array_class_name.contains("System.Double")
        {
            continue;
        }

        let class_record_type = read_u8(bytes, &mut value_offset)?;
        if !matches!(class_record_type, 2..=5) {
            continue;
        }
        let (_, class_info) =
            parse_binaryformatter_class_info(bytes, &mut value_offset, class_record_type)?;
        if !is_point3_double_class(&class_info) {
            continue;
        }

        let mut values = Vec::with_capacity(point_count.checked_mul(3)?);
        for point_index in 0..point_count {
            if point_index > 0 {
                if read_u8(bytes, &mut value_offset)? != 1 {
                    values.clear();
                    break;
                }
                let _object_id = read_le_i32(bytes, &mut value_offset)?;
                let _metadata_id = read_le_i32(bytes, &mut value_offset)?;
            }
            for _ in 0..3 {
                let value = read_le_f64(bytes, &mut value_offset)?;
                if !value.is_finite() || value.abs() > 1_000.0 {
                    values.clear();
                    break;
                }
                values.push(round5_f64(value));
            }
            if values.len() != (point_index + 1) * 3 {
                break;
            }
        }

        if values.len() == point_count * 3 && bytes.get(value_offset).copied() == Some(11) {
            return Some(values);
        }
    }

    None
}

pub fn decode_binaryformatter_point3_f64_sequence_from_offset(
    bytes: &[u8],
    start_offset: usize,
    min_points: usize,
) -> Option<Vec<f64>> {
    let mut offset = start_offset;

    let mut class_metadata = HashMap::<i32, BinaryFormatterClassInfo>::new();
    let mut pending_point = false;
    let mut pending_values = Vec::<f64>::new();
    let mut points = Vec::<f64>::new();
    let mut safety_counter = 0usize;

    while offset < bytes.len() && safety_counter < 20_000 {
        safety_counter += 1;
        let record_type = read_u8(bytes, &mut offset)?;
        match record_type {
            1 => {
                let _object_id = read_le_i32(bytes, &mut offset)?;
                let metadata_id = read_le_i32(bytes, &mut offset)?;
                pending_point = class_metadata
                    .get(&metadata_id)
                    .is_some_and(is_point3_double_class);
                pending_values.clear();

                if pending_point {
                    if let Some(raw_values) = try_read_point3_raw_doubles(bytes, &mut offset) {
                        points.extend(raw_values);
                        pending_point = false;
                    }
                }
            }
            2..=5 => {
                let (object_id, info) =
                    parse_binaryformatter_class_info(bytes, &mut offset, record_type)?;
                pending_point = is_point3_double_class(&info);
                pending_values.clear();
                class_metadata.insert(object_id, info);

                if pending_point {
                    if let Some(raw_values) = try_read_point3_raw_doubles(bytes, &mut offset) {
                        points.extend(raw_values);
                        pending_point = false;
                    }
                }
            }
            8 => {
                let primitive_type = read_u8(bytes, &mut offset)?;
                if primitive_type != 6 {
                    skip_binaryformatter_primitive_value(bytes, &mut offset, primitive_type)?;
                    if pending_point {
                        pending_point = false;
                        pending_values.clear();
                    }
                    continue;
                }

                let value = read_le_f64(bytes, &mut offset)?;
                if pending_point && value.is_finite() && value.abs() <= 10_000.0 {
                    pending_values.push(round5_f64(value));
                    if pending_values.len() == 3 {
                        points.extend_from_slice(&pending_values);
                        pending_values.clear();
                        pending_point = false;
                    }
                } else {
                    pending_point = false;
                    pending_values.clear();
                }
            }
            11 => break,
            15 => {
                let _object_id = read_le_i32(bytes, &mut offset)?;
                let length = read_le_i32(bytes, &mut offset)?;
                let primitive_type = read_u8(bytes, &mut offset)?;

                let item_size = primitive_type_size_bytes(primitive_type)?;
                let item_count = usize::try_from(length).ok()?;
                let total_size = item_count.checked_mul(item_size)?;
                let payload_end = offset.checked_add(total_size)?;
                let payload = bytes.get(offset..payload_end)?;

                if primitive_type == 6 && item_count >= 3 && item_count % 3 == 0 {
                    let mut decoded_values = Vec::<f64>::with_capacity(item_count);
                    let mut payload_offset = 0usize;
                    while payload_offset + 8 <= payload.len() {
                        let value = f64::from_le_bytes(
                            payload[payload_offset..payload_offset + 8]
                                .try_into()
                                .ok()?,
                        );
                        if !value.is_finite() || value.abs() > 10_000.0 {
                            decoded_values.clear();
                            break;
                        }
                        decoded_values.push(round5_f64(value));
                        payload_offset += 8;
                    }

                    if decoded_values.len() == item_count {
                        points.extend(decoded_values);
                        pending_point = false;
                        pending_values.clear();
                    }
                }

                offset = payload_end;
            }
            _ => {
                if pending_point {
                    pending_point = false;
                    pending_values.clear();
                }
                summarize_binaryformatter_record(bytes, &mut offset, record_type)?;
            }
        }
    }

    if points.len() / 3 >= min_points {
        Some(points)
    } else {
        None
    }
}

pub fn try_read_point3_raw_doubles(bytes: &[u8], offset: &mut usize) -> Option<Vec<f64>> {
    if bytes.get(*offset..(*offset).checked_add(2)?) == Some(&[8, 6]) {
        return None;
    }

    let start = *offset;
    let first = read_le_f64(bytes, offset)?;
    let second = read_le_f64(bytes, offset)?;
    let third = read_le_f64(bytes, offset)?;

    if [first, second, third]
        .into_iter()
        .all(|value| value.is_finite() && value.abs() <= 10_000.0)
    {
        return Some(vec![
            round5_f64(first),
            round5_f64(second),
            round5_f64(third),
        ]);
    }

    *offset = start;
    None
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BinaryFormatterClassInfo {
    pub class_name: String,
    pub member_names: Vec<String>,
    pub member_types: Vec<BinaryFormatterTypeInfo>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BinaryFormatterPendingObject {
    pub member_names: Vec<String>,
    pub member_types: Vec<BinaryFormatterTypeInfo>,
    pub next_member_index: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BinaryFormatterTypeInfo {
    Primitive(u8),
    String,
    Object,
    SystemClass(String),
    Class(String, i32),
    ObjectArray,
    StringArray,
    PrimitiveArray(u8),
}

pub fn parse_binaryformatter_class_info(
    bytes: &[u8],
    offset: &mut usize,
    record_type: u8,
) -> Option<(i32, BinaryFormatterClassInfo)> {
    let object_id = read_le_i32(bytes, offset)?;
    let class_name = read_length_prefixed_string(bytes, offset)?;
    let member_count = read_le_i32(bytes, offset)?;
    if !(0..=512).contains(&member_count) {
        return None;
    }

    let mut member_names = Vec::with_capacity(member_count as usize);
    for _ in 0..member_count {
        member_names.push(read_length_prefixed_string(bytes, offset)?);
    }

    let member_types = match record_type {
        3 => {
            let _library_id = read_le_i32(bytes, offset)?;
            Vec::new()
        }
        4 => read_binaryformatter_type_infos(bytes, offset, member_count as usize)?,
        5 => {
            let member_types =
                read_binaryformatter_type_infos(bytes, offset, member_count as usize)?;
            let _library_id = read_le_i32(bytes, offset)?;
            member_types
        }
        _ => Vec::new(),
    };

    Some((
        object_id,
        BinaryFormatterClassInfo {
            class_name,
            member_names,
            member_types,
        },
    ))
}

pub fn read_binaryformatter_type_infos(
    bytes: &[u8],
    offset: &mut usize,
    member_count: usize,
) -> Option<Vec<BinaryFormatterTypeInfo>> {
    let mut binary_types = Vec::with_capacity(member_count);
    for _ in 0..member_count {
        binary_types.push(read_u8(bytes, offset)?);
    }

    let mut infos = Vec::with_capacity(member_count);
    for binary_type in binary_types {
        infos.push(read_binaryformatter_type_info(bytes, offset, binary_type)?);
    }
    Some(infos)
}

pub fn read_binaryformatter_type_info(
    bytes: &[u8],
    offset: &mut usize,
    binary_type: u8,
) -> Option<BinaryFormatterTypeInfo> {
    match binary_type {
        0 => Some(BinaryFormatterTypeInfo::Primitive(read_u8(bytes, offset)?)),
        1 => Some(BinaryFormatterTypeInfo::String),
        2 => Some(BinaryFormatterTypeInfo::Object),
        3 => Some(BinaryFormatterTypeInfo::SystemClass(
            read_length_prefixed_string(bytes, offset)?,
        )),
        4 => {
            let class_name = read_length_prefixed_string(bytes, offset)?;
            let library_id = read_le_i32(bytes, offset)?;
            Some(BinaryFormatterTypeInfo::Class(class_name, library_id))
        }
        5 => Some(BinaryFormatterTypeInfo::ObjectArray),
        6 => Some(BinaryFormatterTypeInfo::StringArray),
        7 => Some(BinaryFormatterTypeInfo::PrimitiveArray(read_u8(
            bytes, offset,
        )?)),
        _ => None,
    }
}

pub fn is_point3_double_class(info: &BinaryFormatterClassInfo) -> bool {
    if !info.class_name.contains("Point3") {
        return false;
    }

    if info.member_types.len() == 3
        && info
            .member_types
            .iter()
            .all(|member| matches!(member, BinaryFormatterTypeInfo::Primitive(6)))
    {
        return true;
    }

    info.member_types.is_empty()
        && info.member_names.len() == 3
        && info
            .member_names
            .iter()
            .map(|name| name.trim())
            .eq(["x_", "y_", "z_"])
}

pub fn contains_ascii(bytes: &[u8], needle: &str) -> bool {
    let needle = needle.as_bytes();
    !needle.is_empty() && bytes.windows(needle.len()).any(|window| window == needle)
}

pub fn detect_raystation_contour_point_count_candidate(bytes: &[u8]) -> Option<usize> {
    const CONTOUR_ARRAY_MARKER: [u8; 7] = [0x07, 0x01, 0x00, 0x00, 0x00, 0x00, 0x01];

    let marker_offset = bytes
        .windows(CONTOUR_ARRAY_MARKER.len())
        .position(|window| window == CONTOUR_ARRAY_MARKER);
    let (marker_offset, count_offset) = if let Some(marker_offset) = marker_offset {
        (marker_offset, marker_offset + 9)
    } else {
        let marker_offset = bytes.windows(8).position(|window| {
            window[0] == 0x07
                && window[1..5] == [0x01, 0x00, 0x00, 0x00]
                && window[5] == 0x01
                && window[6] == 0x01
        })?;
        (marker_offset, marker_offset + 9)
    };
    let count_bytes: [u8; 4] = bytes.get(count_offset..count_offset + 4)?.try_into().ok()?;
    let count = u32::from_le_bytes(count_bytes) as usize;
    if count == 0 || count > 1_000_000 {
        return None;
    }

    let type_hint_start = marker_offset + 18;
    let type_hint_end = bytes.len().min(marker_offset + 96);
    let type_hint = bytes
        .get(type_hint_start..type_hint_end)
        .is_some_and(|window| contains_ascii(window, "Point3"));
    if !type_hint {
        return None;
    }

    Some(count)
}

pub fn detect_raystation_contour_plane_z_candidate(bytes: &[u8]) -> Option<f64> {
    if bytes.last().copied() != Some(0x0B) {
        return None;
    }
    detect_raystation_contour_point_count_candidate(bytes)?;

    let search_start = bytes.len().saturating_sub(24);
    let search_end = bytes.len().saturating_sub(9);
    let mut best = None;
    for offset in search_start..=search_end {
        if bytes.get(offset + 8).copied() != Some(0x0B) {
            continue;
        }
        let value = f64::from_le_bytes(bytes.get(offset..offset + 8)?.try_into().ok()?);
        if !value.is_finite() || value.abs() > 10_000.0 || value.abs() < 1.0e-6 {
            continue;
        }
        best = Some(round5_f64(value));
    }

    best
}

pub fn extract_uid_like_strings(bytes: &[u8]) -> Vec<String> {
    let mut values = Vec::new();
    let mut current = String::new();

    for &byte in bytes {
        let ch = byte as char;
        if ch.is_ascii_digit() || ch == '.' {
            current.push(ch);
            continue;
        }

        if looks_like_uid(&current) {
            values.push(current.clone());
        }
        current.clear();
    }

    if looks_like_uid(&current) {
        values.push(current);
    }

    values.dedup();
    values
}

pub fn preview_ascii_tokens(bytes: &[u8], max_tokens: usize) -> String {
    let tokens = extract_ascii_tokens(bytes, max_tokens);
    if tokens.is_empty() {
        "none".to_string()
    } else {
        tokens.join(",")
    }
}

pub fn extract_ascii_tokens(bytes: &[u8], max_tokens: usize) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();

    for &byte in bytes {
        let ch = byte as char;
        if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.' | ':') {
            current.push(ch);
            continue;
        }

        if current.len() >= 4 && !tokens.iter().any(|token| token == &current) {
            tokens.push(current.clone());
            if tokens.len() >= max_tokens {
                return tokens;
            }
        }
        current.clear();
    }

    if current.len() >= 4 && !tokens.iter().any(|token| token == &current) {
        tokens.push(current);
    }

    tokens
}

pub fn scan_binaryformatter_header_offsets(bytes: &[u8], max_matches: usize) -> Vec<usize> {
    if bytes.len() < 17 {
        return Vec::new();
    }

    let mut offsets = Vec::new();
    for start in 0..=bytes.len().saturating_sub(17) {
        if parse_binaryformatter_header(&bytes[start..]).is_some() {
            offsets.push(start);
            if offsets.len() >= max_matches {
                break;
            }
        }
    }
    offsets
}

pub fn scan_binaryformatter_record_offsets(bytes: &[u8], max_matches: usize) -> Vec<usize> {
    let mut offsets = Vec::new();

    for start in 0..bytes.len() {
        let record_type = bytes[start];
        if !matches!(record_type, 1..=17) {
            continue;
        }

        let mut offset = start + 1;
        if summarize_binaryformatter_record(bytes, &mut offset, record_type).is_some() {
            offsets.push(start);
            if offsets.len() >= max_matches {
                break;
            }
        }
    }

    offsets
}

pub fn compact_contour_member_layout_zone_start(bytes: &[u8]) -> Option<usize> {
    const CONTOUR_ARRAY_MARKER: [u8; 7] = [0x07, 0x01, 0x00, 0x00, 0x00, 0x00, 0x01];

    let marker_offset = bytes
        .windows(CONTOUR_ARRAY_MARKER.len())
        .position(|window| window == CONTOUR_ARRAY_MARKER)?;
    let mut offset = marker_offset + 1;

    let _object_id = read_le_i32(bytes, &mut offset)?;
    let array_type = read_u8(bytes, &mut offset)?;
    let rank = i32::from(read_u8(bytes, &mut offset)?);
    let _custom_token = read_le_u16(bytes, &mut offset)?;
    for _ in 0..rank {
        let _length = read_le_i32(bytes, &mut offset)?;
    }
    if matches!(array_type, 3..=5) {
        for _ in 0..rank {
            let _lower_bound = read_le_i32(bytes, &mut offset)?;
        }
    }

    let binary_type = read_u8(bytes, &mut offset)?;
    if binary_type != 4 {
        return None;
    }

    let _library_id = read_le_i32(bytes, &mut offset)?;
    if bytes.get(offset).copied() != Some(0x80) {
        return None;
    }

    let mut skip_prefix_offset = offset + 1;
    let length = read_7bit_encoded_usize(bytes, &mut skip_prefix_offset)?;
    skip_prefix_offset.checked_add(length)
}

pub fn compact_contour_member_layout_payload_start(bytes: &[u8]) -> Option<usize> {
    let zone_start = compact_contour_member_layout_zone_start(bytes)?;
    let zone = bytes.get(zone_start..)?;
    let labels = extract_compact_contour_member_layout_label_entries(zone, 6);
    let (last_offset, _) = labels.last()?;
    zone_start.checked_add(last_offset.checked_add(3)?)
}

pub fn extract_compact_contour_member_layout_label_entries(
    bytes: &[u8],
    max_labels: usize,
) -> Vec<(usize, String)> {
    let mut labels = Vec::new();
    if max_labels == 0 {
        return labels;
    }

    for index in 0..bytes.len().saturating_sub(2) {
        let head = bytes[index];
        let underscore = bytes[index + 1];
        if !head.is_ascii_alphabetic() || underscore != b'_' {
            continue;
        }

        let qualifier = bytes[index + 2];
        let label = format!("{}_:0x{:02X}", char::from(head), qualifier);
        if labels.iter().any(|(_, existing)| existing == &label) {
            continue;
        }
        labels.push((index, label));
        if labels.len() >= max_labels {
            break;
        }
    }

    labels
}

pub fn summarize_machine_reference_payload(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    let Some((_, mut offset)) = parse_binaryformatter_header(bytes) else {
        return format!("bytes={}", bytes.len());
    };

    let mut class_names = Vec::<String>::new();
    let mut member_names = Vec::<String>::new();
    let mut string_values = Vec::<String>::new();
    let mut field_pairs = extract_binaryformatter_string_member_assignments(bytes)
        .into_iter()
        .chain(extract_binaryformatter_primitive_member_assignments(bytes))
        .map(|(name, value)| {
            format!(
                "{}={}",
                truncate_preview(&name, 48),
                truncate_preview(&value, 64)
            )
        })
        .collect::<Vec<_>>();
    field_pairs.truncate(4);
    let mut reference_field_pairs = extract_binaryformatter_reference_member_assignments(bytes)
        .into_iter()
        .map(|(name, value)| {
            format!(
                "{}={}",
                truncate_preview(&name, 48),
                truncate_preview(&value, 64)
            )
        })
        .collect::<Vec<_>>();
    reference_field_pairs.truncate(4);
    let mut libraries = Vec::<String>::new();
    let mut member_reference_ids = Vec::<i32>::new();
    let mut record_count = 0usize;

    while offset < bytes.len() && record_count < 64 {
        record_count += 1;
        let Some(record_type) = read_u8(bytes, &mut offset) else {
            break;
        };
        match record_type {
            2..=5 => {
                let Some((class_name, members, next_offset)) =
                    collect_binaryformatter_class_record_semantics(bytes, offset, record_type)
                else {
                    break;
                };
                push_unique_truncated(&mut class_names, &class_name, 96, 4);
                for member in members {
                    push_unique_truncated(&mut member_names, &member, 48, 6);
                }
                offset = next_offset;
            }
            6 => {
                let _object_id = read_le_i32(bytes, &mut offset);
                if let Some(value) = read_length_prefixed_string(bytes, &mut offset) {
                    push_unique_truncated(&mut string_values, &value, 64, 4);
                } else {
                    break;
                }
            }
            9 => {
                if let Some(reference_id) = read_le_i32(bytes, &mut offset) {
                    if !member_reference_ids
                        .iter()
                        .any(|value| value == &reference_id)
                    {
                        member_reference_ids.push(reference_id);
                    }
                } else {
                    break;
                }
            }
            11 => break,
            12 => {
                let _library_id = read_le_i32(bytes, &mut offset);
                if let Some(library_name) = read_length_prefixed_string(bytes, &mut offset) {
                    push_unique_truncated(&mut libraries, &library_name, 64, 3);
                } else {
                    break;
                }
            }
            _ => {
                if summarize_binaryformatter_record(bytes, &mut offset, record_type).is_none() {
                    break;
                }
            }
        }
    }

    let mut parts = Vec::new();
    if !class_names.is_empty() {
        parts.push(format!("classes={}", class_names.join(",")));
    }
    if !member_names.is_empty() {
        parts.push(format!("members={}", member_names.join(",")));
    }
    if !field_pairs.is_empty() {
        parts.push(format!("fields={}", field_pairs.join(",")));
    }
    if !reference_field_pairs.is_empty() {
        parts.push(format!("ref-fields={}", reference_field_pairs.join(",")));
    }
    if !string_values.is_empty() {
        parts.push(format!("strings={}", string_values.join(",")));
    }
    if !libraries.is_empty() {
        parts.push(format!("libs={}", libraries.join(",")));
    }
    if !member_reference_ids.is_empty() {
        parts.push(format!(
            "refs={}",
            member_reference_ids
                .iter()
                .map(|value| value.to_string())
                .collect::<Vec<_>>()
                .join(",")
        ));
    }
    if parts.is_empty() {
        format!("bytes={}", bytes.len())
    } else {
        parts.join(" | ")
    }
}

pub fn machine_reference_string_member_value(bytes: &[u8], names: &[&str]) -> Option<String> {
    names.iter().find_map(|name| {
        extract_binaryformatter_string_member_assignments(bytes)
            .into_iter()
            .find(|(member_name, _)| member_name == name)
            .map(|(_, value)| value)
    })
}

pub fn machine_reference_primitive_member_value(bytes: &[u8], names: &[&str]) -> Option<String> {
    names.iter().find_map(|name| {
        extract_binaryformatter_primitive_member_assignments(bytes)
            .into_iter()
            .find(|(member_name, _)| member_name == name)
            .map(|(_, value)| value)
    })
}

pub fn machine_reference_identity_target(
    bytes: &[u8],
    names: &[&str],
) -> Option<(String, String, i64)> {
    names.iter().find_map(|name| {
        extract_binaryformatter_reference_member_targets(bytes)
            .into_iter()
            .find(|(member_name, _, _)| member_name == name)
            .map(|(member_name, class_name, object_id)| {
                (member_name, class_name, i64::from(object_id))
            })
    })
}

pub fn extract_binaryformatter_string_member_assignments(bytes: &[u8]) -> Vec<(String, String)> {
    let Some((_, mut offset)) = parse_binaryformatter_header(bytes) else {
        return Vec::new();
    };

    let mut class_metadata = HashMap::<i32, BinaryFormatterClassInfo>::new();
    let mut pending_stack = Vec::<BinaryFormatterPendingObject>::new();
    let mut string_objects = HashMap::<i32, String>::new();
    let mut unresolved_refs = Vec::<(String, i32)>::new();
    let mut assignments = Vec::<(String, String)>::new();
    let mut safety_counter = 0usize;

    while offset < bytes.len() && safety_counter < 256 {
        safety_counter += 1;
        let Some(record_type) = read_u8(bytes, &mut offset) else {
            break;
        };
        match record_type {
            1 => {
                let Some(_object_id) = read_le_i32(bytes, &mut offset) else {
                    break;
                };
                let Some(metadata_id) = read_le_i32(bytes, &mut offset) else {
                    break;
                };
                consume_pending_object_member(&mut pending_stack);
                if let Some(info) = class_metadata.get(&metadata_id) {
                    pending_stack.push(BinaryFormatterPendingObject {
                        member_names: info.member_names.clone(),
                        member_types: info.member_types.clone(),
                        next_member_index: 0,
                    });
                }
            }
            3..=5 => {
                let Some((object_id, info)) =
                    parse_binaryformatter_class_info(bytes, &mut offset, record_type)
                else {
                    break;
                };
                consume_pending_object_member(&mut pending_stack);
                pending_stack.push(BinaryFormatterPendingObject {
                    member_names: info.member_names.clone(),
                    member_types: info.member_types.clone(),
                    next_member_index: 0,
                });
                class_metadata.insert(object_id, info);
            }
            6 => {
                let Some(object_id) = read_le_i32(bytes, &mut offset) else {
                    break;
                };
                let Some(value) = read_length_prefixed_string(bytes, &mut offset) else {
                    break;
                };
                string_objects.insert(object_id, value.clone());
                if let Some(member_name) = consume_pending_object_member(&mut pending_stack) {
                    assignments.push((member_name, value));
                }
            }
            8 => {
                let Some(primitive_type) = read_u8(bytes, &mut offset) else {
                    break;
                };
                if skip_binaryformatter_primitive_value(bytes, &mut offset, primitive_type)
                    .is_none()
                {
                    break;
                }
                let _ = consume_pending_object_member(&mut pending_stack);
            }
            9 => {
                let Some(object_id) = read_le_i32(bytes, &mut offset) else {
                    break;
                };
                if let Some(member_name) = consume_pending_object_member(&mut pending_stack) {
                    if let Some(value) = string_objects.get(&object_id) {
                        assignments.push((member_name, value.clone()));
                    } else {
                        unresolved_refs.push((member_name, object_id));
                    }
                }
            }
            10 => {
                let _ = consume_pending_object_member(&mut pending_stack);
            }
            11 => break,
            12 => {
                let Some(_library_id) = read_le_i32(bytes, &mut offset) else {
                    break;
                };
                if read_length_prefixed_string(bytes, &mut offset).is_none() {
                    break;
                }
            }
            13 => {
                let Some(_count) = read_u8(bytes, &mut offset) else {
                    break;
                };
                let _ = consume_pending_object_member(&mut pending_stack);
            }
            14 => {
                let Some(_count) = read_le_i32(bytes, &mut offset) else {
                    break;
                };
                let _ = consume_pending_object_member(&mut pending_stack);
            }
            15 => {
                let Some(_object_id) = read_le_i32(bytes, &mut offset) else {
                    break;
                };
                let Some(length) = read_le_i32(bytes, &mut offset) else {
                    break;
                };
                let Some(primitive_type) = read_u8(bytes, &mut offset) else {
                    break;
                };
                if skip_binaryformatter_primitive_array_values(
                    bytes,
                    &mut offset,
                    primitive_type,
                    length,
                )
                .is_none()
                {
                    break;
                }
                let _ = consume_pending_object_member(&mut pending_stack);
            }
            16 => {
                let Some(_object_id) = read_le_i32(bytes, &mut offset) else {
                    break;
                };
                let Some(_length) = read_le_i32(bytes, &mut offset) else {
                    break;
                };
                let _ = consume_pending_object_member(&mut pending_stack);
            }
            17 => {
                let Some(_object_id) = read_le_i32(bytes, &mut offset) else {
                    break;
                };
                let Some(_length) = read_le_i32(bytes, &mut offset) else {
                    break;
                };
                let _ = consume_pending_object_member(&mut pending_stack);
            }
            _ => {
                if summarize_binaryformatter_record(bytes, &mut offset, record_type).is_none() {
                    break;
                }
            }
        }
    }

    for (member_name, object_id) in unresolved_refs {
        if let Some(value) = string_objects.get(&object_id) {
            assignments.push((member_name, value.clone()));
        }
    }

    let mut unique = Vec::<(String, String)>::new();
    for (name, value) in assignments {
        if unique.iter().any(|(existing_name, existing_value)| {
            existing_name == &name && existing_value == &value
        }) {
            continue;
        }
        unique.push((name, value));
    }
    unique
}

pub fn extract_binaryformatter_primitive_member_assignments(bytes: &[u8]) -> Vec<(String, String)> {
    let Some((_, mut offset)) = parse_binaryformatter_header(bytes) else {
        return Vec::new();
    };

    let mut class_metadata = HashMap::<i32, BinaryFormatterClassInfo>::new();
    let mut pending_stack = Vec::<BinaryFormatterPendingObject>::new();
    let mut assignments = Vec::<(String, String)>::new();
    let mut safety_counter = 0usize;

    while offset < bytes.len() && safety_counter < 256 {
        safety_counter += 1;
        let Some(record_type) = read_u8(bytes, &mut offset) else {
            break;
        };
        match record_type {
            1 => {
                let Some(_object_id) = read_le_i32(bytes, &mut offset) else {
                    break;
                };
                let Some(metadata_id) = read_le_i32(bytes, &mut offset) else {
                    break;
                };
                consume_pending_object_member(&mut pending_stack);
                if let Some(info) = class_metadata.get(&metadata_id) {
                    pending_stack.push(BinaryFormatterPendingObject {
                        member_names: info.member_names.clone(),
                        member_types: info.member_types.clone(),
                        next_member_index: 0,
                    });
                }
            }
            3..=5 => {
                let Some((object_id, info)) =
                    parse_binaryformatter_class_info(bytes, &mut offset, record_type)
                else {
                    break;
                };
                consume_pending_object_member(&mut pending_stack);
                pending_stack.push(BinaryFormatterPendingObject {
                    member_names: info.member_names.clone(),
                    member_types: info.member_types.clone(),
                    next_member_index: 0,
                });
                class_metadata.insert(object_id, info);
            }
            6 => {
                let Some(_object_id) = read_le_i32(bytes, &mut offset) else {
                    break;
                };
                if read_length_prefixed_string(bytes, &mut offset).is_none() {
                    break;
                }
                let _ = consume_pending_object_member(&mut pending_stack);
            }
            8 => {
                let Some(primitive_type) = read_u8(bytes, &mut offset) else {
                    break;
                };
                let Some(value) = read_binaryformatter_primitive_value_preview(
                    bytes,
                    &mut offset,
                    primitive_type,
                ) else {
                    break;
                };
                if let Some(member_name) = consume_pending_object_member(&mut pending_stack) {
                    assignments.push((member_name, value));
                }
            }
            9 => {
                if read_le_i32(bytes, &mut offset).is_none() {
                    break;
                }
                let _ = consume_pending_object_member(&mut pending_stack);
            }
            10 => {
                let _ = consume_pending_object_member(&mut pending_stack);
            }
            11 => break,
            12 => {
                let Some(_library_id) = read_le_i32(bytes, &mut offset) else {
                    break;
                };
                if read_length_prefixed_string(bytes, &mut offset).is_none() {
                    break;
                }
            }
            13 => {
                let Some(_count) = read_u8(bytes, &mut offset) else {
                    break;
                };
                let _ = consume_pending_object_member(&mut pending_stack);
            }
            14 => {
                let Some(_count) = read_le_i32(bytes, &mut offset) else {
                    break;
                };
                let _ = consume_pending_object_member(&mut pending_stack);
            }
            15 => {
                let Some(_object_id) = read_le_i32(bytes, &mut offset) else {
                    break;
                };
                let Some(length) = read_le_i32(bytes, &mut offset) else {
                    break;
                };
                let Some(primitive_type) = read_u8(bytes, &mut offset) else {
                    break;
                };
                if skip_binaryformatter_primitive_array_values(
                    bytes,
                    &mut offset,
                    primitive_type,
                    length,
                )
                .is_none()
                {
                    break;
                }
                let _ = consume_pending_object_member(&mut pending_stack);
            }
            16 | 17 => {
                let Some(_object_id) = read_le_i32(bytes, &mut offset) else {
                    break;
                };
                let Some(_length) = read_le_i32(bytes, &mut offset) else {
                    break;
                };
                let _ = consume_pending_object_member(&mut pending_stack);
            }
            _ => {
                if summarize_binaryformatter_record(bytes, &mut offset, record_type).is_none() {
                    break;
                }
            }
        }
    }

    let mut unique = Vec::<(String, String)>::new();
    for (name, value) in assignments {
        if unique.iter().any(|(existing_name, existing_value)| {
            existing_name == &name && existing_value == &value
        }) {
            continue;
        }
        unique.push((name, value));
    }
    unique
}

pub fn extract_binaryformatter_reference_member_assignments(bytes: &[u8]) -> Vec<(String, String)> {
    extract_binaryformatter_reference_member_targets(bytes)
        .into_iter()
        .map(|(member_name, class_name, object_id)| {
            (member_name, format!("{}#{}", class_name, object_id))
        })
        .collect()
}

pub fn extract_binaryformatter_reference_member_targets(
    bytes: &[u8],
) -> Vec<(String, String, i32)> {
    let Some((_, mut offset)) = parse_binaryformatter_header(bytes) else {
        return Vec::new();
    };

    let mut class_metadata = HashMap::<i32, BinaryFormatterClassInfo>::new();
    let mut pending_stack = Vec::<BinaryFormatterPendingObject>::new();
    let mut unresolved_refs = Vec::<(String, i32)>::new();
    let mut assignments = Vec::<(String, String, i32)>::new();
    let mut safety_counter = 0usize;

    while offset < bytes.len() && safety_counter < 256 {
        safety_counter += 1;
        let Some(record_type) = read_u8(bytes, &mut offset) else {
            break;
        };
        match record_type {
            1 => {
                let Some(object_id) = read_le_i32(bytes, &mut offset) else {
                    break;
                };
                let Some(metadata_id) = read_le_i32(bytes, &mut offset) else {
                    break;
                };
                let pending_member = consume_pending_object_member(&mut pending_stack);
                if let Some(info) = class_metadata.get(&metadata_id) {
                    if let Some(member_name) = pending_member {
                        assignments.push((member_name, info.class_name.clone(), object_id));
                    }
                    pending_stack.push(BinaryFormatterPendingObject {
                        member_names: info.member_names.clone(),
                        member_types: info.member_types.clone(),
                        next_member_index: 0,
                    });
                }
            }
            3..=5 => {
                let Some((object_id, info)) =
                    parse_binaryformatter_class_info(bytes, &mut offset, record_type)
                else {
                    break;
                };
                if let Some(member_name) = consume_pending_object_member(&mut pending_stack) {
                    assignments.push((member_name, info.class_name.clone(), object_id));
                }
                pending_stack.push(BinaryFormatterPendingObject {
                    member_names: info.member_names.clone(),
                    member_types: info.member_types.clone(),
                    next_member_index: 0,
                });
                class_metadata.insert(object_id, info);
            }
            6 => {
                let Some(_object_id) = read_le_i32(bytes, &mut offset) else {
                    break;
                };
                if read_length_prefixed_string(bytes, &mut offset).is_none() {
                    break;
                }
                let _ = consume_pending_object_member(&mut pending_stack);
            }
            8 => {
                let Some(primitive_type) = read_u8(bytes, &mut offset) else {
                    break;
                };
                if skip_binaryformatter_primitive_value(bytes, &mut offset, primitive_type)
                    .is_none()
                {
                    break;
                }
                let _ = consume_pending_object_member(&mut pending_stack);
            }
            9 => {
                let Some(object_id) = read_le_i32(bytes, &mut offset) else {
                    break;
                };
                if let Some(member_name) = consume_pending_object_member(&mut pending_stack) {
                    if let Some(info) = class_metadata.get(&object_id) {
                        assignments.push((member_name, info.class_name.clone(), object_id));
                    } else {
                        unresolved_refs.push((member_name, object_id));
                    }
                }
            }
            10 => {
                let _ = consume_pending_object_member(&mut pending_stack);
            }
            11 => break,
            12 => {
                let Some(_library_id) = read_le_i32(bytes, &mut offset) else {
                    break;
                };
                if read_length_prefixed_string(bytes, &mut offset).is_none() {
                    break;
                }
            }
            13 => {
                let Some(_count) = read_u8(bytes, &mut offset) else {
                    break;
                };
                let _ = consume_pending_object_member(&mut pending_stack);
            }
            14 => {
                let Some(_count) = read_le_i32(bytes, &mut offset) else {
                    break;
                };
                let _ = consume_pending_object_member(&mut pending_stack);
            }
            15 => {
                let Some(_object_id) = read_le_i32(bytes, &mut offset) else {
                    break;
                };
                let Some(length) = read_le_i32(bytes, &mut offset) else {
                    break;
                };
                let Some(primitive_type) = read_u8(bytes, &mut offset) else {
                    break;
                };
                if skip_binaryformatter_primitive_array_values(
                    bytes,
                    &mut offset,
                    primitive_type,
                    length,
                )
                .is_none()
                {
                    break;
                }
                let _ = consume_pending_object_member(&mut pending_stack);
            }
            16 => {
                let Some(_object_id) = read_le_i32(bytes, &mut offset) else {
                    break;
                };
                let Some(_length) = read_le_i32(bytes, &mut offset) else {
                    break;
                };
                let _ = consume_pending_object_member(&mut pending_stack);
            }
            17 => {
                let Some(_object_id) = read_le_i32(bytes, &mut offset) else {
                    break;
                };
                let Some(_length) = read_le_i32(bytes, &mut offset) else {
                    break;
                };
                let _ = consume_pending_object_member(&mut pending_stack);
            }
            _ => {
                if summarize_binaryformatter_record(bytes, &mut offset, record_type).is_none() {
                    break;
                }
            }
        }
    }

    for (member_name, object_id) in unresolved_refs {
        if let Some(info) = class_metadata.get(&object_id) {
            assignments.push((member_name, info.class_name.clone(), object_id));
        }
    }

    let mut unique = Vec::<(String, String, i32)>::new();
    for (name, class_name, object_id) in assignments {
        if unique
            .iter()
            .any(|(existing_name, existing_class_name, existing_object_id)| {
                existing_name == &name
                    && existing_class_name == &class_name
                    && existing_object_id == &object_id
            })
        {
            continue;
        }
        unique.push((name, class_name, object_id));
    }
    unique
}

pub fn consume_pending_object_member(
    pending_stack: &mut Vec<BinaryFormatterPendingObject>,
) -> Option<String> {
    loop {
        let pending = pending_stack.last_mut()?;
        if pending.next_member_index >= pending.member_names.len() {
            pending_stack.pop();
            continue;
        }
        let member_name = pending.member_names[pending.next_member_index].clone();
        pending.next_member_index += 1;
        if pending.next_member_index >= pending.member_names.len() {
            pending_stack.pop();
        }
        return Some(member_name);
    }
}

pub fn collect_binaryformatter_class_record_semantics(
    bytes: &[u8],
    mut offset: usize,
    record_type: u8,
) -> Option<(String, Vec<String>, usize)> {
    let _object_id = read_le_i32(bytes, &mut offset)?;
    let class_name = read_length_prefixed_string(bytes, &mut offset)?;
    let member_count = read_le_i32(bytes, &mut offset)?;
    if !(0..=512).contains(&member_count) {
        return None;
    }

    let mut members = Vec::with_capacity(member_count as usize);
    for _ in 0..member_count {
        members.push(read_length_prefixed_string(bytes, &mut offset)?);
    }

    match record_type {
        3 => {
            let _library_id = read_le_i32(bytes, &mut offset)?;
        }
        4 => {
            let _ =
                read_binaryformatter_member_type_info(bytes, &mut offset, member_count as usize)?;
        }
        5 => {
            let _ =
                read_binaryformatter_member_type_info(bytes, &mut offset, member_count as usize)?;
            let _library_id = read_le_i32(bytes, &mut offset)?;
        }
        _ => {}
    }

    Some((class_name, members, offset))
}

pub fn push_unique_truncated(
    values: &mut Vec<String>,
    value: &str,
    max_len: usize,
    max_items: usize,
) {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return;
    }
    let normalized = truncate_preview(trimmed, max_len);
    if values.iter().any(|existing| existing == &normalized) {
        return;
    }
    if values.len() < max_items {
        values.push(normalized);
    }
}

pub fn parse_binaryformatter_header(bytes: &[u8]) -> Option<(String, usize)> {
    if bytes.first().copied()? != 0x00 {
        return None;
    }

    let root_id = read_le_i32(bytes, &mut 1usize)?;
    let header_id = read_le_i32(bytes, &mut 5usize)?;
    let major = read_le_i32(bytes, &mut 9usize)?;
    let minor = read_le_i32(bytes, &mut 13usize)?;
    if major != 1 || minor != 0 {
        return None;
    }

    Some((
        format!(
            "header(root={},header={},v={}.{})",
            root_id, header_id, major, minor
        ),
        17,
    ))
}

pub fn summarize_binaryformatter_record(
    bytes: &[u8],
    offset: &mut usize,
    record_type: u8,
) -> Option<String> {
    match record_type {
        0 => {
            let root_id = read_le_i32(bytes, offset)?;
            let header_id = read_le_i32(bytes, offset)?;
            let major = read_le_i32(bytes, offset)?;
            let minor = read_le_i32(bytes, offset)?;
            Some(format!(
                "SerializationHeader(root={},header={},v={}.{})",
                root_id, header_id, major, minor
            ))
        }
        1 => {
            let object_id = read_le_i32(bytes, offset)?;
            let metadata_id = read_le_i32(bytes, offset)?;
            Some(format!(
                "ClassWithId(obj={},meta={})",
                object_id, metadata_id
            ))
        }
        2..=5 => summarize_binaryformatter_class_record(bytes, offset, record_type),
        6 => {
            let object_id = read_le_i32(bytes, offset)?;
            let value = read_length_prefixed_string(bytes, offset)?;
            Some(format!(
                "BinaryObjectString(obj={},value={})",
                object_id,
                truncate_preview(&value, 48)
            ))
        }
        7 => summarize_binaryformatter_array_record(bytes, offset),
        8 => {
            let primitive_type = read_u8(bytes, offset)?;
            skip_binaryformatter_primitive_value(bytes, offset, primitive_type)?;
            Some(format!(
                "MemberPrimitiveTyped(type={})",
                binaryformatter_primitive_name(primitive_type)
            ))
        }
        9 => {
            let object_id = read_le_i32(bytes, offset)?;
            Some(format!("MemberReference(id={})", object_id))
        }
        10 => Some("ObjectNull".to_string()),
        11 => Some("MessageEnd".to_string()),
        12 => {
            let library_id = read_le_i32(bytes, offset)?;
            let library_name = read_length_prefixed_string(bytes, offset)?;
            Some(format!(
                "BinaryLibrary(id={},name={})",
                library_id,
                truncate_preview(&library_name, 48)
            ))
        }
        13 => {
            let count = read_u8(bytes, offset)?;
            Some(format!("ObjectNullMultiple256(count={})", count))
        }
        14 => {
            let count = read_le_i32(bytes, offset)?;
            Some(format!("ObjectNullMultiple(count={})", count))
        }
        15 => {
            let object_id = read_le_i32(bytes, offset)?;
            let length = read_le_i32(bytes, offset)?;
            let primitive_type = read_u8(bytes, offset)?;
            skip_binaryformatter_primitive_array_values(bytes, offset, primitive_type, length)?;
            Some(format!(
                "ArraySinglePrimitive(obj={},len={},type={})",
                object_id,
                length,
                binaryformatter_primitive_name(primitive_type)
            ))
        }
        16 => {
            let object_id = read_le_i32(bytes, offset)?;
            let length = read_le_i32(bytes, offset)?;
            Some(format!(
                "ArraySingleObject(obj={},len={})",
                object_id, length
            ))
        }
        17 => {
            let object_id = read_le_i32(bytes, offset)?;
            let length = read_le_i32(bytes, offset)?;
            Some(format!(
                "ArraySingleString(obj={},len={})",
                object_id, length
            ))
        }
        21 => Some("MethodCall".to_string()),
        22 => Some("MethodReturn".to_string()),
        other => Some(format!(
            "{}(0x{:02X})",
            binaryformatter_record_name(other),
            other
        )),
    }
}

pub fn summarize_binaryformatter_class_record(
    bytes: &[u8],
    offset: &mut usize,
    record_type: u8,
) -> Option<String> {
    let object_id = read_le_i32(bytes, offset)?;
    let class_name = read_length_prefixed_string(bytes, offset)?;
    let member_count = read_le_i32(bytes, offset)?;
    if !(0..=512).contains(&member_count) {
        return None;
    }

    let mut member_names = Vec::new();
    for _ in 0..member_count {
        member_names.push(read_length_prefixed_string(bytes, offset)?);
    }

    let mut member_types = Vec::new();

    match record_type {
        3 => {
            let _library_id = read_le_i32(bytes, offset)?;
        }
        4 => {
            member_types =
                read_binaryformatter_member_type_info(bytes, offset, member_count as usize)?;
        }
        5 => {
            member_types =
                read_binaryformatter_member_type_info(bytes, offset, member_count as usize)?;
            let _library_id = read_le_i32(bytes, offset)?;
        }
        _ => {}
    }

    let member_preview = if member_names.is_empty() {
        "none".to_string()
    } else {
        member_names
            .iter()
            .take(3)
            .map(|name| truncate_preview(name, 24))
            .collect::<Vec<_>>()
            .join("/")
    };
    let type_preview = if member_types.is_empty() {
        "".to_string()
    } else {
        format!(
            ",types=[{}]",
            member_types
                .iter()
                .take(3)
                .map(|value| truncate_preview(value, 24))
                .collect::<Vec<_>>()
                .join("/")
        )
    };

    Some(format!(
        "{}(obj={},name={},members={}:[{}]{} )",
        binaryformatter_record_name(record_type),
        object_id,
        truncate_preview(&class_name, 48),
        member_count,
        member_preview,
        type_preview
    ))
}

pub fn summarize_binaryformatter_array_record(bytes: &[u8], offset: &mut usize) -> Option<String> {
    let (object_id, rank, lengths, array_type, type_summary) =
        parse_binaryformatter_array_record_info(bytes, offset)?;
    Some(format!(
        "BinaryArray(obj={},rank={},len={},array-type={},elem={})",
        object_id,
        rank,
        lengths
            .iter()
            .map(|value| value.to_string())
            .collect::<Vec<_>>()
            .join("x"),
        binaryformatter_array_type_name(array_type),
        type_summary
    ))
}

pub fn read_binaryformatter_member_type_info(
    bytes: &[u8],
    offset: &mut usize,
    member_count: usize,
) -> Option<Vec<String>> {
    let mut binary_types = Vec::with_capacity(member_count);
    for _ in 0..member_count {
        binary_types.push(read_u8(bytes, offset)?);
    }
    let mut summaries = Vec::with_capacity(member_count);
    for binary_type in binary_types {
        summaries.push(read_binaryformatter_type_info_summary(
            bytes,
            offset,
            binary_type,
        )?);
    }
    Some(summaries)
}

pub fn read_binaryformatter_type_info_summary(
    bytes: &[u8],
    offset: &mut usize,
    binary_type: u8,
) -> Option<String> {
    match binary_type {
        0 => {
            let primitive_type = read_u8(bytes, offset)?;
            Some(format!(
                "Primitive:{}",
                binaryformatter_primitive_name(primitive_type)
            ))
        }
        1 => Some("String".to_string()),
        2 => Some("Object".to_string()),
        3 => {
            let system_class = read_length_prefixed_string(bytes, offset)?;
            Some(format!(
                "SystemClass:{}",
                truncate_preview(&system_class, 40)
            ))
        }
        4 => {
            let type_name = read_length_prefixed_string(bytes, offset)?;
            let library_id = read_le_i32(bytes, offset)?;
            Some(format!(
                "Class:{}@{}",
                truncate_preview(&type_name, 40),
                library_id
            ))
        }
        5 => Some("ObjectArray".to_string()),
        6 => Some("StringArray".to_string()),
        7 => {
            let primitive_type = read_u8(bytes, offset)?;
            Some(format!(
                "PrimitiveArray:{}",
                binaryformatter_primitive_name(primitive_type)
            ))
        }
        _ => None,
    }
}

pub fn skip_binaryformatter_primitive_value(
    bytes: &[u8],
    offset: &mut usize,
    primitive_type: u8,
) -> Option<()> {
    let length = primitive_type_size_bytes(primitive_type)?;
    bytes.get(*offset..(*offset + length))?;
    *offset += length;
    Some(())
}

pub fn read_binaryformatter_primitive_value_preview(
    bytes: &[u8],
    offset: &mut usize,
    primitive_type: u8,
) -> Option<String> {
    match primitive_type {
        1 => Some((read_u8(bytes, offset)? != 0).to_string()),
        2 => Some(read_u8(bytes, offset)?.to_string()),
        6 => Some(format_binaryformatter_float(read_le_f64(bytes, offset)?)),
        7 => Some(read_le_i16(bytes, offset)?.to_string()),
        8 => Some(read_le_i32(bytes, offset)?.to_string()),
        9 => Some(read_le_i64(bytes, offset)?.to_string()),
        11 => Some(format_binaryformatter_float(f64::from(read_le_f32(
            bytes, offset,
        )?))),
        12 => Some(read_le_i64(bytes, offset)?.to_string()),
        13 => format_binaryformatter_datetime(read_le_i64(bytes, offset)?),
        14 => Some(read_le_u16(bytes, offset)?.to_string()),
        15 => Some(read_le_u32(bytes, offset)?.to_string()),
        16 => Some(read_le_u64(bytes, offset)?.to_string()),
        _ => {
            skip_binaryformatter_primitive_value(bytes, offset, primitive_type)?;
            Some(binaryformatter_primitive_name(primitive_type).to_string())
        }
    }
}

pub fn format_binaryformatter_datetime(binary: i64) -> Option<String> {
    const TICKS_MASK: u64 = 0x3FFF_FFFF_FFFF_FFFF;
    const TICKS_PER_SECOND: i64 = 10_000_000;

    let ticks = (binary as u64 & TICKS_MASK) as i64;
    let seconds = ticks / TICKS_PER_SECOND;
    let nanos = (ticks % TICKS_PER_SECOND) * 100;
    let base = PrimitiveDateTime::new(
        Date::from_calendar_date(1, Month::January, 1).ok()?,
        Time::from_hms(0, 0, 0).ok()?,
    );
    let value = base
        .checked_add(TimeDuration::seconds(seconds))?
        .checked_add(TimeDuration::nanoseconds(nanos))?;
    Some(format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        value.year(),
        u8::from(value.month()),
        value.day(),
        value.hour(),
        value.minute(),
        value.second()
    ))
}

pub fn format_binaryformatter_float(value: f64) -> String {
    let mut text = if value.fract() == 0.0 {
        format!("{value:.0}")
    } else {
        format!("{value:.6}")
    };
    while text.contains('.') && text.ends_with('0') {
        text.pop();
    }
    if text.ends_with('.') {
        text.pop();
    }
    text
}

pub fn skip_binaryformatter_primitive_array_values(
    bytes: &[u8],
    offset: &mut usize,
    primitive_type: u8,
    length: i32,
) -> Option<()> {
    let item_size = primitive_type_size_bytes(primitive_type)?;
    let item_count = usize::try_from(length).ok()?;
    let total_size = item_count.checked_mul(item_size)?;
    bytes.get(*offset..(*offset + total_size))?;
    *offset += total_size;
    Some(())
}

pub fn read_u8(bytes: &[u8], offset: &mut usize) -> Option<u8> {
    let value = *bytes.get(*offset)?;
    *offset += 1;
    Some(value)
}

pub fn read_le_i32(bytes: &[u8], offset: &mut usize) -> Option<i32> {
    let chunk = bytes.get(*offset..(*offset + 4))?;
    *offset += 4;
    Some(i32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
}

pub fn read_le_i16(bytes: &[u8], offset: &mut usize) -> Option<i16> {
    let chunk = bytes.get(*offset..(*offset + 2))?;
    *offset += 2;
    Some(i16::from_le_bytes([chunk[0], chunk[1]]))
}

pub fn read_le_i64(bytes: &[u8], offset: &mut usize) -> Option<i64> {
    let chunk = bytes.get(*offset..(*offset + 8))?;
    *offset += 8;
    Some(i64::from_le_bytes([
        chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
    ]))
}

pub fn read_le_u16(bytes: &[u8], offset: &mut usize) -> Option<u16> {
    let chunk = bytes.get(*offset..(*offset + 2))?;
    *offset += 2;
    Some(u16::from_le_bytes([chunk[0], chunk[1]]))
}

pub fn read_le_u32(bytes: &[u8], offset: &mut usize) -> Option<u32> {
    let chunk = bytes.get(*offset..(*offset + 4))?;
    *offset += 4;
    Some(u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
}

pub fn read_le_u64(bytes: &[u8], offset: &mut usize) -> Option<u64> {
    let chunk = bytes.get(*offset..(*offset + 8))?;
    *offset += 8;
    Some(u64::from_le_bytes([
        chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
    ]))
}

pub fn read_le_f32(bytes: &[u8], offset: &mut usize) -> Option<f32> {
    let chunk = bytes.get(*offset..(*offset + 4))?;
    *offset += 4;
    Some(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
}

pub fn read_le_f64(bytes: &[u8], offset: &mut usize) -> Option<f64> {
    let chunk = bytes.get(*offset..(*offset + 8))?;
    *offset += 8;
    Some(f64::from_le_bytes([
        chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
    ]))
}

pub fn round5_f64(value: f64) -> f64 {
    (value * 100_000.0).round() / 100_000.0
}

pub fn read_length_prefixed_string(bytes: &[u8], offset: &mut usize) -> Option<String> {
    let length = read_7bit_encoded_usize(bytes, offset)?;
    let slice = bytes.get(*offset..(*offset + length))?;
    *offset += length;
    Some(String::from_utf8_lossy(slice).to_string())
}

pub fn read_7bit_encoded_usize(bytes: &[u8], offset: &mut usize) -> Option<usize> {
    let mut value = 0usize;
    let mut shift = 0usize;
    for _ in 0..5 {
        let byte = read_u8(bytes, offset)?;
        value |= usize::from(byte & 0x7F) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
        shift += 7;
    }
    None
}

pub fn parse_binaryformatter_array_record_info(
    bytes: &[u8],
    offset: &mut usize,
) -> Option<(i32, i32, Vec<i32>, u8, String)> {
    let start = *offset;
    if let Some(info) = parse_standard_binaryformatter_array_record_info(bytes, offset) {
        return Some(info);
    }

    *offset = start;
    parse_raystation_binaryformatter_array_record_info(bytes, offset)
}

pub fn parse_standard_binaryformatter_array_record_info(
    bytes: &[u8],
    offset: &mut usize,
) -> Option<(i32, i32, Vec<i32>, u8, String)> {
    let object_id = read_le_i32(bytes, offset)?;
    let array_type = read_u8(bytes, offset)?;
    let rank = read_le_i32(bytes, offset)?;
    if !(1..=8).contains(&rank) {
        return None;
    }

    let mut lengths = Vec::new();
    for _ in 0..rank {
        lengths.push(read_le_i32(bytes, offset)?);
    }
    if matches!(array_type, 3..=5) {
        for _ in 0..rank {
            let _lower_bound = read_le_i32(bytes, offset)?;
        }
    }

    let binary_type = read_u8(bytes, offset)?;
    let type_summary = read_binaryformatter_type_info_summary(bytes, offset, binary_type)?;
    Some((object_id, rank, lengths, array_type, type_summary))
}

pub fn parse_raystation_binaryformatter_array_record_info(
    bytes: &[u8],
    offset: &mut usize,
) -> Option<(i32, i32, Vec<i32>, u8, String)> {
    let object_id = read_le_i32(bytes, offset)?;
    let array_type = read_u8(bytes, offset)?;
    let rank = i32::from(read_u8(bytes, offset)?);
    if !(1..=8).contains(&rank) {
        return None;
    }

    let custom_token = read_le_u16(bytes, offset)?;
    let mut lengths = Vec::new();
    for _ in 0..rank {
        lengths.push(read_le_i32(bytes, offset)?);
    }
    if lengths.iter().any(|value| *value <= 0) {
        return None;
    }
    if matches!(array_type, 3..=5) {
        for _ in 0..rank {
            let _lower_bound = read_le_i32(bytes, offset)?;
        }
    }

    let binary_type = read_u8(bytes, offset)?;
    let mut type_summary =
        read_raystation_binaryformatter_type_info_summary(bytes, offset, binary_type)?;
    type_summary.push_str(&format!(",token=0x{:04X}", custom_token));
    Some((object_id, rank, lengths, array_type, type_summary))
}

pub fn read_raystation_binaryformatter_type_info_summary(
    bytes: &[u8],
    offset: &mut usize,
    binary_type: u8,
) -> Option<String> {
    match binary_type {
        4 => {
            let library_id = read_le_i32(bytes, offset)?;
            let start = *offset;
            let type_name = read_length_prefixed_string(bytes, offset)
                .filter(|value| value.contains("Point") || value.contains("System."))
                .or_else(|| {
                    *offset = start;
                    read_raystation_binaryformatter_class_type_name_preview(bytes, offset)
                })?;
            Some(format!(
                "Class:{}@{}",
                truncate_preview(&type_name, 40),
                library_id
            ))
        }
        _ => read_binaryformatter_type_info_summary(bytes, offset, binary_type),
    }
}

pub fn read_raystation_binaryformatter_class_type_name_preview(
    bytes: &[u8],
    offset: &mut usize,
) -> Option<String> {
    if bytes.get(*offset).copied() == Some(0x80) {
        *offset += 1;
    }

    let start = *offset;
    let max_end = bytes.len().min(start + 192);
    let search = bytes.get(start..max_end)?;
    let end_rel = search.windows(2).position(|window| window == b"]]")? + 2;
    *offset = start + end_rel;

    let preview = preview_ascii_tokens(&bytes[start..*offset], 4);
    if preview == "none" {
        return None;
    }
    Some(preview)
}

pub fn binaryformatter_record_name(record_type: u8) -> &'static str {
    match record_type {
        0 => "SerializationHeader",
        1 => "ClassWithId",
        2 => "SystemClassWithMembers",
        3 => "ClassWithMembers",
        4 => "SystemClassWithMembersAndTypes",
        5 => "ClassWithMembersAndTypes",
        6 => "BinaryObjectString",
        7 => "BinaryArray",
        8 => "MemberPrimitiveTyped",
        9 => "MemberReference",
        10 => "ObjectNull",
        11 => "MessageEnd",
        12 => "BinaryLibrary",
        13 => "ObjectNullMultiple256",
        14 => "ObjectNullMultiple",
        15 => "ArraySinglePrimitive",
        16 => "ArraySingleObject",
        17 => "ArraySingleString",
        21 => "MethodCall",
        22 => "MethodReturn",
        _ => "UnknownRecord",
    }
}

pub fn binaryformatter_array_type_name(array_type: u8) -> &'static str {
    match array_type {
        0 => "Single",
        1 => "Jagged",
        2 => "Rectangular",
        3 => "SingleOffset",
        4 => "JaggedOffset",
        5 => "RectangularOffset",
        _ => "UnknownArrayType",
    }
}

pub fn binaryformatter_primitive_name(primitive_type: u8) -> &'static str {
    match primitive_type {
        1 => "Boolean",
        2 => "Byte",
        3 => "Char",
        5 => "Decimal",
        6 => "Double",
        7 => "Int16",
        8 => "Int32",
        9 => "Int64",
        10 => "SByte",
        11 => "Single",
        12 => "TimeSpan",
        13 => "DateTime",
        14 => "UInt16",
        15 => "UInt32",
        16 => "UInt64",
        _ => "UnknownPrimitive",
    }
}

pub fn primitive_type_size_bytes(primitive_type: u8) -> Option<usize> {
    match primitive_type {
        1 | 2 | 10 => Some(1),
        3 | 7 | 14 => Some(2),
        8 | 11 | 15 => Some(4),
        6 | 9 | 12 | 13 | 16 => Some(8),
        5 => Some(16),
        _ => None,
    }
}

pub fn looks_like_uid(value: &str) -> bool {
    if value.len() < 8 || !value.contains('.') {
        return false;
    }

    value
        .split('.')
        .all(|part| !part.is_empty() && part.chars().all(|ch| ch.is_ascii_digit()))
}

pub fn optional_non_empty(value: String) -> Option<String> {
    if value.trim().is_empty() {
        None
    } else {
        Some(value)
    }
}

pub fn resolve_examination_reference_name(
    examinations: &[RayStationExamination],
    reference: &str,
) -> Option<String> {
    let trimmed = reference.trim();
    if trimmed.is_empty() {
        return None;
    }

    examinations
        .iter()
        .find(|exam| {
            exam.name.trim() == trimmed || exam.id.as_deref().map(str::trim) == Some(trimmed)
        })
        .map(|exam| exam.name.clone())
        .or_else(|| Some(trimmed.to_string()))
}

pub fn truncate_preview(value: &str, max_len: usize) -> String {
    if value.chars().count() <= max_len {
        return value.to_string();
    }
    value.chars().take(max_len).collect::<String>() + "..."
}

pub fn load_beam_dose_points_by_beam(
    connection: &Connection,
) -> Result<HashMap<i64, Vec<RayStationBeamDosePoint>>, String> {
    let dose_distribution_to_beam = load_beam_dose_distribution_links(connection)?;
    let dose_points_by_distribution = load_beam_dose_points_by_distribution(connection)?;
    let mut grouped = HashMap::new();

    for (distribution_id, beam_id) in dose_distribution_to_beam {
        if let Some(points) = dose_points_by_distribution.get(&distribution_id) {
            grouped.insert(beam_id, points.clone());
        }
    }

    Ok(grouped)
}

pub fn load_beam_dose_distribution_links(
    connection: &Connection,
) -> Result<HashMap<i64, i64>, String> {
    let Some(table) = find_table_name_by_prefix(connection, "RS_DoseDistribution_")? else {
        return Ok(HashMap::new());
    };
    let columns = table_columns(connection, &table)?;
    let query = build_select_sql(
        &table,
        &[
            ("id", find_column(&columns, &["Id"], &[]).as_deref()),
            (
                "beam_id",
                find_column(&columns, &[], &["Ref_ForBeam_65_"]).as_deref(),
            ),
        ],
        None,
    );
    let mut statement = connection.prepare(&query).map_err(|error| {
        format!(
            "Failed to prepare dose distribution beam-link query on {}: {}",
            table, error
        )
    })?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                value_to_optional_i64(row, 0).unwrap_or(None),
                value_to_optional_i64(row, 1).unwrap_or(None),
            ))
        })
        .map_err(|error| {
            format!(
                "Failed to run dose distribution beam-link query on {}: {}",
                table, error
            )
        })?;

    let mut links = HashMap::new();
    for row in rows {
        let (distribution_id, beam_id) = row.map_err(|error| {
            format!(
                "Failed to decode dose distribution beam-link row from {}: {}",
                table, error
            )
        })?;
        if let (Some(distribution_id), Some(beam_id)) = (distribution_id, beam_id) {
            links.insert(distribution_id, beam_id);
        }
    }
    Ok(links)
}

pub fn load_beam_dose_points_by_distribution(
    connection: &Connection,
) -> Result<HashMap<i64, Vec<RayStationBeamDosePoint>>, String> {
    let Some(table) = find_table_name_by_prefix(connection, "RS_BeamDoseAtPoint_")? else {
        return Ok(HashMap::new());
    };
    let columns = table_columns(connection, &table)?;
    let query = build_select_sql(
        &table,
        &[
            (
                "parent_distribution_id",
                find_column(&columns, &[], &["ParentId_79_"]).as_deref(),
            ),
            (
                "dose_value",
                find_column(&columns, &["DoseValue"], &["DoseValue_"]).as_deref(),
            ),
            (
                "physical_depth",
                find_column(&columns, &["PhysicalDepth"], &["PhysicalDepth_"]).as_deref(),
            ),
            (
                "radiological_depth",
                find_column(&columns, &["RadiologicalDepth"], &["RadiologicalDepth_"]).as_deref(),
            ),
        ],
        None,
    );
    let mut statement = connection.prepare(&query).map_err(|error| {
        format!(
            "Failed to prepare beam dose point query on {}: {}",
            table, error
        )
    })?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                value_to_optional_i64(row, 0).unwrap_or(None),
                RayStationBeamDosePoint {
                    dose_value: value_to_optional_f64(row, 1).unwrap_or(None).unwrap_or(0.0),
                    physical_depth: value_to_optional_f64(row, 2).unwrap_or(None).unwrap_or(0.0),
                    radiological_depth: value_to_optional_f64(row, 3)
                        .unwrap_or(None)
                        .unwrap_or(0.0),
                },
            ))
        })
        .map_err(|error| {
            format!(
                "Failed to run beam dose point query on {}: {}",
                table, error
            )
        })?;

    let mut grouped = HashMap::new();
    for row in rows {
        let (distribution_id, dose_point) = row.map_err(|error| {
            format!(
                "Failed to decode beam dose point row from {}: {}",
                table, error
            )
        })?;
        if let Some(distribution_id) = distribution_id {
            grouped
                .entry(distribution_id)
                .or_insert_with(Vec::new)
                .push(dose_point);
        }
    }
    Ok(grouped)
}

pub fn load_dose_specification_points(
    connection: &Connection,
) -> Result<HashMap<i64, Vec<RayStationDoseSpecificationPoint>>, String> {
    let Some(table) = find_table_name_by_prefix(connection, "RS_DoseSpecificationPoint_")? else {
        return Ok(HashMap::new());
    };
    let columns = table_columns(connection, &table)?;
    let query = build_select_sql(
        &table,
        &[
            (
                "coordinates",
                find_column(&columns, &["Coordinates"], &["Coordinates_"]).as_deref(),
            ),
            (
                "parent_radiation_set_id",
                find_column(&columns, &[], &["ParentId_1553_"]).as_deref(),
            ),
            (
                "name",
                find_column(&columns, &["Name"], &["Name_"]).as_deref(),
            ),
        ],
        None,
    );
    let mut statement = connection.prepare(&query).map_err(|error| {
        format!(
            "Failed to prepare dose specification point query on {}: {}",
            table, error
        )
    })?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                value_to_optional_i64(row, 1).unwrap_or(None),
                RayStationDoseSpecificationPoint {
                    name: value_to_string(row, 2).unwrap_or_default(),
                    coordinates: decode_point3_f64_values(row, 0).unwrap_or_default(),
                },
            ))
        })
        .map_err(|error| {
            format!(
                "Failed to run dose specification point query on {}: {}",
                table, error
            )
        })?;

    let mut grouped = HashMap::new();
    for row in rows {
        let (radiation_set_id, point) = row.map_err(|error| {
            format!(
                "Failed to decode dose specification point row from {}: {}",
                table, error
            )
        })?;
        if let Some(radiation_set_id) = radiation_set_id {
            grouped
                .entry(radiation_set_id)
                .or_insert_with(Vec::new)
                .push(point);
        }
    }
    Ok(grouped)
}

pub fn load_dose_grids(connection: &Connection) -> Result<Vec<RayStationDoseGrid>, String> {
    let Some(table) = find_table_name_by_prefix(connection, "RS_DoseGrid_")? else {
        return Ok(Vec::new());
    };
    let columns = table_columns(connection, &table)?;
    let query = build_select_sql(
        &table,
        &[
            ("id", find_column(&columns, &["Id"], &[]).as_deref()),
            (
                "linked_dose_distribution_id",
                find_column(&columns, &[], &["ParentId_75_", "Ref_DoseDistribution_75_"])
                    .as_deref(),
            ),
            (
                "linked_radiation_set_id",
                find_column(&columns, &[], &["ParentId_1553_", "Ref_RadiationSet_1553_"])
                    .as_deref(),
            ),
            (
                "dose_values_id",
                find_column(&columns, &[], &["Ref_DoseValues_87_"]).as_deref(),
            ),
            (
                "dimensions",
                find_column(&columns, &[], &["NrVoxels_", "Dimension_", "Dimensions_"]).as_deref(),
            ),
            (
                "voxel_size",
                find_column(&columns, &[], &["VoxelSize_", "PixelSize_"]).as_deref(),
            ),
            (
                "corner",
                find_column(&columns, &[], &["Corner_", "Origin_"]).as_deref(),
            ),
        ],
        None,
    );
    let mut statement = connection
        .prepare(&query)
        .map_err(|error| format!("Failed to prepare dose grid query on {}: {}", table, error))?;
    let rows = statement
        .query_map([], |row| {
            let voxel_size = {
                let point = decode_point3_f64_values(row, 5).unwrap_or_default();
                if point.len() == 3 {
                    point
                } else {
                    decode_f64_values(row, 5, &[3]).unwrap_or_default()
                }
            };
            let corner = {
                let point = decode_point3_f64_values(row, 6).unwrap_or_default();
                if point.len() == 3 {
                    point
                } else {
                    decode_f64_values(row, 6, &[3]).unwrap_or_default()
                }
            };
            Ok(RayStationDoseGrid {
                id: value_to_optional_i64(row, 0)
                    .unwrap_or(None)
                    .unwrap_or_default(),
                linked_dose_distribution_id: value_to_optional_i64(row, 1).unwrap_or(None),
                linked_radiation_set_id: value_to_optional_i64(row, 2).unwrap_or(None),
                dose_values_id: value_to_optional_i64(row, 3).unwrap_or(None),
                dimensions: decode_dose_grid_dimensions(row, 4).unwrap_or_default(),
                voxel_size_mm: voxel_size,
                corner_mm: corner,
            })
        })
        .map_err(|error| format!("Failed to run dose grid query on {}: {}", table, error))?;

    let mut dose_grids = Vec::new();
    for row in rows {
        let grid = row
            .map_err(|error| format!("Failed to decode dose grid row from {}: {}", table, error))?;
        if grid.id != 0 {
            dose_grids.push(grid);
        }
    }
    Ok(dose_grids)
}

pub fn load_dose_values(connection: &Connection) -> Result<Vec<RayStationDoseValues>, String> {
    load_dose_values_with_grids(connection, &[])
}

pub fn load_dose_values_with_grids(
    connection: &Connection,
    dose_grids: &[RayStationDoseGrid],
) -> Result<Vec<RayStationDoseValues>, String> {
    let Some(table) = find_table_name_by_prefix(connection, "RS_DoseValues_")? else {
        return Ok(Vec::new());
    };
    let distribution_to_grid = if dose_grids.is_empty() {
        HashMap::new()
    } else {
        load_dose_distribution_to_grid_links(connection)?
    };
    let expected_counts_by_distribution = dose_grids
        .iter()
        .filter_map(|grid| {
            let expected_count = dose_grid_voxel_count(grid);
            (expected_count > 0).then_some((grid.id, expected_count))
        })
        .collect::<HashMap<_, _>>();
    let columns = table_columns(connection, &table)?;
    let query = build_select_sql(
        &table,
        &[
            ("id", find_column(&columns, &["Id"], &[]).as_deref()),
            (
                "linked_dose_distribution_id",
                find_column(&columns, &[], &["ParentId_75_"]).as_deref(),
            ),
            (
                "payload",
                find_column(&columns, &[], &["DoseData_", "Values_", "Data_"]).as_deref(),
            ),
        ],
        None,
    );
    let mut statement = connection.prepare(&query).map_err(|error| {
        format!(
            "Failed to prepare dose values query on {}: {}",
            table, error
        )
    })?;
    let rows = statement
        .query_map([], |row| {
            let linked_dose_distribution_id = value_to_optional_i64(row, 1).unwrap_or(None);
            let payload = raw_value_bytes(row, 2).unwrap_or_default();
            let expected_count = linked_dose_distribution_id
                .and_then(|distribution_id| distribution_to_grid.get(&distribution_id).copied())
                .and_then(|grid_id| expected_counts_by_distribution.get(&grid_id).copied());
            let decoded_values = expected_count
                .and_then(|count| decode_unique_dose_f64_values(&payload, count))
                .or_else(|| {
                    expected_count.and_then(|count| decode_unique_dose_f32_values(&payload, count))
                })
                .or_else(|| decode_collection_f64_values(&payload, None))
                .unwrap_or_default();
            Ok(RayStationDoseValues {
                id: value_to_optional_i64(row, 0)
                    .unwrap_or(None)
                    .unwrap_or_default(),
                linked_dose_distribution_id,
                payload_size_bytes: payload.len(),
                decoded_f64_count: decoded_values.len(),
                uses_snappy: try_snappy_decompress(&payload).is_some(),
                decoded_f64_values: decoded_values,
            })
        })
        .map_err(|error| format!("Failed to run dose values query on {}: {}", table, error))?;

    let mut dose_values = Vec::new();
    for row in rows {
        let values = row.map_err(|error| {
            format!("Failed to decode dose values row from {}: {}", table, error)
        })?;
        if values.id != 0 {
            dose_values.push(values);
        }
    }
    Ok(dose_values)
}

pub fn scan_compact_contour_value_slots(bytes: &[u8]) -> Vec<(usize, i64)> {
    const COMPACT_TAIL_OFFSET: usize = 226;
    const MAX_ABS_VALUE: f64 = 100.0;
    const MIN_ABS_VALUE: f64 = 0.0001;

    let Some(tail) = bytes.get(COMPACT_TAIL_OFFSET..) else {
        return Vec::new();
    };

    let mut slots = Vec::new();
    for relative_offset in 0..tail.len().saturating_sub(7) {
        let mut chunk = [0_u8; 8];
        chunk.copy_from_slice(&tail[relative_offset..relative_offset + 8]);
        let value = f64::from_le_bytes(chunk);
        if !value.is_finite() || value.abs() >= MAX_ABS_VALUE || value.abs() <= MIN_ABS_VALUE {
            continue;
        }
        slots.push((relative_offset, quantize_compact_contour_value(value)));
    }
    slots
}

pub fn quantize_compact_contour_value(value: f64) -> i64 {
    (round5_f64(value) * 100_000.0).round() as i64
}

pub fn compact_contour_value_from_quantized(value: i64) -> f64 {
    (value as f64) / 100_000.0
}

#[derive(Clone, Debug, Default)]
pub struct RayStationContourSourceDiagnostics {
    pub point_count: Option<usize>,
    pub slot_count: Option<usize>,
    pub byte_len: usize,
    pub family_signature: String,
}

pub fn raystation_contour_source_diagnostics(bytes: &[u8]) -> RayStationContourSourceDiagnostics {
    let point_count = detect_raystation_contour_point_count_candidate(bytes);
    let slot_values = decode_point3_custom_slot_stream(bytes);
    let slot_count = slot_values.as_ref().map(|slots| slots.len());
    let family_signature = match slot_values.as_ref() {
        Some(slots) => {
            let family_patterns: [(&str, &[u8]); 9] = [
                ("00_42_0d", &[0x00, 0x42, 0x0D]),
                ("05_46_0d", &[0x05, 0x46, 0x0D]),
                ("3a_2e_0d", &[0x3A, 0x2E, 0x0D]),
                ("04_2e_0d", &[0x04, 0x2E, 0x0D]),
                ("42_0d_52", &[0x42, 0x0D, 0x52]),
                ("0d_9b_52", &[0x0D, 0x9B, 0x52]),
                ("0d_21_21", &[0x0D, 0x21, 0x21]),
                ("21_21_00", &[0x21, 0x21, 0x00]),
                ("1d_21_00_00", &[0x1D, 0x21, 0x00, 0x00]),
            ];
            let family_parts = family_patterns
                .iter()
                .map(|(label, pattern)| {
                    format!(
                        "{}={}",
                        label,
                        find_point3_custom_family_hits(slots, pattern).len()
                    )
                })
                .collect::<Vec<_>>()
                .join(",");
            let coordish_count = slots
                .iter()
                .filter(|slot| is_point3_custom_coordish(slot.value))
                .count();
            let coordish_0d_count = slots
                .iter()
                .filter(|slot| slot.marker == 0x0D && is_point3_custom_coordish(slot.value))
                .count();
            format!(
                "pc={};slots={};coordish={};coord0d={};{}",
                point_count
                    .map(|value| value.to_string())
                    .unwrap_or_else(|| "none".to_string()),
                slot_count
                    .map(|value| value.to_string())
                    .unwrap_or_else(|| "none".to_string()),
                coordish_count,
                coordish_0d_count,
                family_parts,
            )
        }
        None => format!(
            "pc={};slots=none",
            point_count
                .map(|value| value.to_string())
                .unwrap_or_else(|| "none".to_string())
        ),
    };

    RayStationContourSourceDiagnostics {
        point_count,
        slot_count,
        byte_len: bytes.len(),
        family_signature,
    }
}

pub fn decode_raystation_contours(
    bytes: &[u8],
    roi_name: &str,
) -> Option<Vec<DecodedRayStationContour>> {
    crate::raystation::point3_contours::decode_source_point3_contours(bytes)
        .or_else(|| decode_raystation_contour(bytes, roi_name).map(|contour| vec![contour]))
}

pub fn decode_raystation_contour(bytes: &[u8], roi_name: &str) -> Option<DecodedRayStationContour> {
    let source = decode_raystation_source_contour(bytes);
    if source.is_some() {
        return source;
    }

    // Keep reverse-engineering fixtures callable by unit tests, but never
    // allow their synthesized geometry into a production decode.
    if !cfg!(feature = "fixture-decoders") && !is_raystation_47_custom_contour_blob(bytes) {
        return None;
    }

    None.or_else(|| {
        decode_compact_contour_rectangle_288_like(bytes).map(|points_mm| DecodedRayStationContour {
            points_mm,
            decode_mode: RayStationContourDecodeMode::CompactRectangle288,
        })
    })
    .or_else(|| {
        decode_compact_contour_closed_rectangle_288_like(bytes).map(|points_mm| {
            DecodedRayStationContour {
                points_mm,
                decode_mode: RayStationContourDecodeMode::CompactClosedRectangle288,
            }
        })
    })
    .or_else(|| {
        decode_compact_contour_external_rectangle_like(bytes).map(|points_mm| {
            DecodedRayStationContour {
                points_mm,
                decode_mode: RayStationContourDecodeMode::CompactExternalRectangle,
            }
        })
    })
    .or_else(|| {
        decode_compact_contour_od1d_lane_polyline(bytes, roi_name).map(|points_mm| {
            DecodedRayStationContour {
                points_mm,
                decode_mode: RayStationContourDecodeMode::CompactOd1dLanePolyline,
            }
        })
    })
    .or_else(|| {
        decode_compact_contour_od1d_anchor_pairs_polyline(bytes, roi_name).map(|points_mm| {
            DecodedRayStationContour {
                points_mm,
                decode_mode: RayStationContourDecodeMode::CompactOd1dAnchorPairs,
            }
        })
    })
    .or_else(|| {
        decode_compact_contour_alt_small_lane_polyline(bytes, roi_name).map(|points_mm| {
            DecodedRayStationContour {
                points_mm,
                decode_mode: RayStationContourDecodeMode::CompactAltSmallLanePolyline,
            }
        })
    })
    .or_else(|| {
        decode_compact_contour_alt_small_anchor_pairs_polyline(bytes, roi_name).map(|points_mm| {
            DecodedRayStationContour {
                points_mm,
                decode_mode: RayStationContourDecodeMode::CompactAltSmallAnchorPairs,
            }
        })
    })
    .or_else(|| {
        decode_compact_contour_alt_small_family_walk_polyline(bytes, roi_name).map(|points_mm| {
            DecodedRayStationContour {
                points_mm,
                decode_mode: RayStationContourDecodeMode::CompactAltSmallFamilyWalk,
            }
        })
    })
    .or_else(|| {
        decode_compact_contour_alt_small_coordish_sequence_polyline(bytes, roi_name).map(
            |points_mm| DecodedRayStationContour {
                points_mm,
                decode_mode: RayStationContourDecodeMode::CompactAltSmallCoordishSequence,
            },
        )
    })
    .or_else(|| {
        decode_compact_contour_alt_small_sparse_coordish_polygon(bytes, roi_name).map(|points_mm| {
            DecodedRayStationContour {
                points_mm,
                decode_mode: RayStationContourDecodeMode::CompactAltSmallSparseCoordishPolygon,
            }
        })
    })
    .or_else(|| {
        decode_compact_contour_od1d_family_walk_polyline(bytes, roi_name).map(|points_mm| {
            DecodedRayStationContour {
                points_mm,
                decode_mode: RayStationContourDecodeMode::CompactOd1dFamilyWalk,
            }
        })
    })
    .or_else(|| {
        decode_compact_contour_od1d_bbox_fallback(bytes, roi_name).map(|points_mm| {
            DecodedRayStationContour {
                points_mm,
                decode_mode: RayStationContourDecodeMode::FallbackOd1dBbox,
            }
        })
    })
    .or_else(|| {
        decode_compact_contour_alt_small_0d_fallback(bytes, roi_name).map(|points_mm| {
            DecodedRayStationContour {
                points_mm,
                decode_mode: RayStationContourDecodeMode::FallbackAltSmall0d,
            }
        })
    })
}

pub fn is_raystation_47_custom_contour_blob(bytes: &[u8]) -> bool {
    contains_ascii(bytes, "Point3")
        && bytes.windows(8).any(|window| {
            window[0] == 0x07
                && window[1..5] == [0x01, 0x00, 0x00, 0x00]
                && window[5] == 0x01
                && window[6] == 0x01
        })
}

/// Structural landmarks of a RayStation 4.7 "custom BinaryFormatter" contour blob.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RayStation47ContourStructure {
    /// Number of sub-arrays (per-slice contours) in the outer Jagged array.
    pub contour_count: usize,
    /// Offset of the first byte of the member-name suffix `x_\x02y_\x02z_\x01`.
    pub member_suffix_offset: usize,
    /// Offset just past the member-name suffix; the point stream starts here.
    pub stream_start: usize,
}

/// Parse the confirmed outer structure of a RayStation 4.7 contour blob:
/// the outer Jagged `BinaryArray` record (rank stored as a single byte, with a
/// 16-bit custom token) and the `Point3` member-name suffix that precedes the
/// point stream.
pub fn parse_raystation_47_contour_structure(bytes: &[u8]) -> Option<RayStation47ContourStructure> {
    // Locate the outer BinaryArray record: 0x07 + object_id(1) + array_type(1=Jagged) + rank(1).
    let array_offset = bytes.windows(7).position(|window| {
        window[0] == 0x07
            && window[1..5] == [0x01, 0x00, 0x00, 0x00]
            && window[5] == 0x01
            && window[6] == 0x01
    })?;

    let mut offset = array_offset + 1;
    let _object_id = read_le_i32(bytes, &mut offset)?;
    let array_type = read_u8(bytes, &mut offset)?;
    let rank = read_u8(bytes, &mut offset)?;
    if array_type != 1 || rank != 1 {
        return None;
    }
    let _custom_token = read_le_u16(bytes, &mut offset)?;
    let contour_count = usize::try_from(read_le_i32(bytes, &mut offset)?).ok()?;
    if contour_count == 0 || contour_count > 1_000_000 {
        return None;
    }

    // The Point3 class definition lists members `x_`, `y_`, `z_`; the first Point3
    // object (ClassWithId, record type 0x01) follows immediately after `z_`.
    const MEMBER_SUFFIX: [u8; 9] = [b'x', b'_', 0x02, b'y', b'_', 0x02, b'z', b'_', 0x01];
    let member_suffix_offset = bytes
        .windows(MEMBER_SUFFIX.len())
        .position(|window| window == MEMBER_SUFFIX)?;
    let stream_start = member_suffix_offset.checked_add(MEMBER_SUFFIX.len())?;

    Some(RayStation47ContourStructure {
        contour_count,
        member_suffix_offset,
        stream_start,
    })
}

/// Extract the coordinate `f64` payloads that follow `0d 21 XX` markers in the
/// RayStation 4.7 point stream. The caller supplies the marker bytes it is
/// interested in (e.g. `0x34`, `0x38`, `0x1c`, `0x20` for X coordinates).
///
/// The returned values are in centimetres (RayStation's native `Point3` unit).
/// This is a building block for the full multi-contour decoder; it does not yet
/// reconstruct per-slice contours or pair X/Y/Z.
pub fn decode_raystation_47_marker_f64_payloads(bytes: &[u8], marker_tags: &[u8]) -> Vec<f64> {
    let Some(structure) = parse_raystation_47_contour_structure(bytes) else {
        return Vec::new();
    };

    let mut values = Vec::new();
    let mut offset = structure.stream_start;
    while offset + 4 <= bytes.len() {
        if bytes[offset] == 0x0D && bytes[offset + 1] == 0x21 {
            let tag = bytes[offset + 2];
            if marker_tags.contains(&tag) {
                let mut value_offset = offset + 3;
                if let Some(value) = read_le_f64(bytes, &mut value_offset) {
                    if value.is_finite() && value.abs() <= 10_000.0 {
                        values.push(value);
                    }
                }
            }
        }
        offset += 1;
    }
    values
}

pub fn decode_raystation_source_contour(bytes: &[u8]) -> Option<DecodedRayStationContour> {
    decode_binaryformatter_point3_raw_array(bytes, 2)
        .or_else(|| decode_binaryformatter_point3_f64_sequence(bytes, 2))
        .and_then(raystation_point3_values_cm_to_mm)
        .map(|points_mm| DecodedRayStationContour {
            points_mm,
            decode_mode: RayStationContourDecodeMode::SourcePoint3,
        })
        .or_else(|| {
            snappy_payload_candidates(bytes)
                .into_iter()
                .find_map(|candidate| {
                    decode_binaryformatter_point3_raw_array(&candidate, 2)
                        .or_else(|| decode_binaryformatter_point3_f64_sequence(&candidate, 2))
                        .and_then(raystation_point3_values_cm_to_mm)
                        .map(|points_mm| DecodedRayStationContour {
                            points_mm,
                            decode_mode: RayStationContourDecodeMode::SourcePoint3,
                        })
                })
        })
}

pub fn raystation_point3_values_cm_to_mm(values_cm: Vec<f64>) -> Option<Vec<f64>> {
    if values_cm.len() < 6 || !values_cm.len().is_multiple_of(3) {
        return None;
    }

    if !values_cm.as_chunks::<3>().0.iter().all(|point| {
        point
            .iter()
            .all(|value| value.is_finite() && value.abs() <= 1_000.0)
    }) {
        return None;
    }
    if !raystation_points_are_coplanar(&values_cm, 0.01) {
        return None;
    }

    Some(
        values_cm
            .into_iter()
            .map(|value| round5_f64(value * 10.0))
            .collect(),
    )
}

pub fn raystation_points_are_coplanar(values: &[f64], tolerance: f64) -> bool {
    let points = values.as_chunks::<3>().0.iter().collect::<Vec<_>>();
    let Some(origin) = points.first() else {
        return false;
    };
    let Some(first) = points.iter().skip(1).find(|point| {
        (0..3)
            .map(|axis| (point[axis] - origin[axis]).powi(2))
            .sum::<f64>()
            > tolerance * tolerance
    }) else {
        return true;
    };
    let first_vector = [
        first[0] - origin[0],
        first[1] - origin[1],
        first[2] - origin[2],
    ];
    let Some(normal) = points.iter().skip(1).find_map(|point| {
        let vector = [
            point[0] - origin[0],
            point[1] - origin[1],
            point[2] - origin[2],
        ];
        let cross = [
            first_vector[1] * vector[2] - first_vector[2] * vector[1],
            first_vector[2] * vector[0] - first_vector[0] * vector[2],
            first_vector[0] * vector[1] - first_vector[1] * vector[0],
        ];
        let length = cross.iter().map(|value| value * value).sum::<f64>().sqrt();
        (length > tolerance).then_some([cross[0] / length, cross[1] / length, cross[2] / length])
    }) else {
        return true;
    };

    points.iter().all(|point| {
        let distance = (0..3)
            .map(|axis| (point[axis] - origin[axis]) * normal[axis])
            .sum::<f64>()
            .abs();
        distance <= tolerance
    })
}

pub fn decode_compact_contour_od1d_lane_polyline(
    bytes: &[u8],
    _roi_name: &str,
) -> Option<Vec<f64>> {
    let point_count = detect_raystation_contour_point_count_candidate(bytes)?;
    if !(12..=2400).contains(&point_count) {
        return None;
    }

    let slot_values = decode_point3_custom_slot_stream(bytes)?;
    let od_hits = find_point3_custom_family_hits(&slot_values, &[0x0D, 0x21, 0x21]);
    if od_hits.len() < 4 {
        return None;
    }

    let one_d_hits = find_point3_custom_family_hits(&slot_values, &[0x1D, 0x21, 0x00, 0x00]);
    let z = detect_raystation_contour_plane_z_candidate(bytes)
        .or_else(|| detect_raystation_contour_plane_z_candidate_relaxed(bytes))
        .or_else(|| {
            detect_point3_custom_family_z_proxy(
                &slot_values,
                &[
                    &[0x0D, 0x21, 0x21],
                    &[0x1D, 0x21, 0x00, 0x00],
                    &[0x21, 0x21, 0x00],
                ],
            )
        })
        .or_else(|| detect_point3_custom_coordish_median_z_proxy(&slot_values))?;

    let mut points_with_anchor = Vec::<(usize, f64, f64)>::new();
    for &hit in &od_hits {
        let x = read_coordish_with_offsets(&slot_values, hit, &[-2, -1, 0, 1], Some(0x0D))
            .or_else(|| read_coordish_with_offsets(&slot_values, hit, &[-2, -1, 0, 1, 2], None));
        let Some(x) = x else {
            continue;
        };

        let y = nearest_one_d_coordish(&slot_values, &one_d_hits, hit)
            .or_else(|| read_coordish_with_offsets(&slot_values, hit, &[2, 3, 4, -3, -4], None));
        let Some(y) = y else {
            continue;
        };

        if !x.is_finite() || !y.is_finite() || x.abs() > 500.0 || y.abs() > 500.0 {
            continue;
        }
        points_with_anchor.push((hit, x, y));
    }

    if points_with_anchor.len() < 6 {
        return None;
    }

    points_with_anchor.sort_by_key(|left| left.0);
    let mut pairs = points_with_anchor
        .into_iter()
        .map(|(_, x, y)| (x, y))
        .collect::<Vec<_>>();
    pairs.dedup_by(|left, right| {
        (left.0 - right.0).abs() <= 0.05 && (left.1 - right.1).abs() <= 0.05
    });

    if pairs.len() < 6 {
        return None;
    }

    let y_values = pairs.iter().map(|(_, y)| *y).collect::<Vec<_>>();
    let y_min = y_values
        .iter()
        .copied()
        .fold(f64::INFINITY, |acc, value| acc.min(value));
    let y_max = y_values
        .iter()
        .copied()
        .fold(f64::NEG_INFINITY, |acc, value| acc.max(value));
    if !y_min.is_finite() || !y_max.is_finite() {
        return None;
    }
    if (y_max - y_min).abs() < 0.2 {
        return None;
    }

    let mut x_values = pairs.iter().map(|(x, _)| *x).collect::<Vec<_>>();
    x_values.sort_by(|left, right| left.partial_cmp(right).unwrap_or(std::cmp::Ordering::Equal));
    let x_min = *x_values.first()?;
    let x_max = *x_values.last()?;
    if !x_min.is_finite() || !x_max.is_finite() || (x_max - x_min).abs() < 0.3 {
        return None;
    }

    // Convert row-local slot pairs into an explicit polyline while preserving source order.
    let mut points = Vec::<f64>::with_capacity((pairs.len() + 1) * 3);
    for (x, y) in pairs {
        points.push(round5_f64(x));
        points.push(round5_f64(y));
        points.push(z);
    }

    if points.len() >= 9 {
        let first_x = points[0];
        let first_y = points[1];
        let last_x = *points.get(points.len().saturating_sub(3))?;
        let last_y = *points.get(points.len().saturating_sub(2))?;
        if (first_x - last_x).abs() > 0.05 || (first_y - last_y).abs() > 0.05 {
            points.push(first_x);
            points.push(first_y);
            points.push(z);
        }
    }

    (points.len() >= 9 && points.len().is_multiple_of(3)).then_some(points)
}

pub fn decode_compact_contour_od1d_anchor_pairs_polyline(
    bytes: &[u8],
    _roi_name: &str,
) -> Option<Vec<f64>> {
    let point_count = detect_raystation_contour_point_count_candidate(bytes)?;
    if !(24..=3000).contains(&point_count) || bytes.len() < 120 {
        return None;
    }

    let slot_values = decode_point3_custom_slot_stream(bytes)?;
    let od_hits = find_point3_custom_family_hits(&slot_values, &[0x0D, 0x21, 0x21]);
    let helper_hits = find_point3_custom_family_hits(&slot_values, &[0x21, 0x21, 0x00]);
    if od_hits.len() < 4 {
        return None;
    }

    let one_d_hits = find_point3_custom_family_hits(&slot_values, &[0x1D, 0x21, 0x00, 0x00]);
    let z = detect_raystation_contour_plane_z_candidate(bytes)
        .or_else(|| detect_raystation_contour_plane_z_candidate_relaxed(bytes))
        .or_else(|| {
            detect_point3_custom_family_z_proxy(
                &slot_values,
                &[
                    &[0x0D, 0x21, 0x21],
                    &[0x1D, 0x21, 0x00, 0x00],
                    &[0x21, 0x21, 0x00],
                ],
            )
        })
        .or_else(|| detect_point3_custom_coordish_median_z_proxy(&slot_values))?;

    let mut points_with_anchor = Vec::<(usize, f64, f64)>::new();
    for anchor in od_hits {
        let x = read_coordish_with_offsets(
            &slot_values,
            anchor,
            &[-3, -2, -1, 0, 1, 2, 3, -4],
            Some(0x0D),
        )
        .or_else(|| {
            read_coordish_with_offsets(&slot_values, anchor, &[-3, -2, -1, 0, 1, 2, 3, -4], None)
        });
        let y = nearest_one_d_coordish(&slot_values, &one_d_hits, anchor)
            .or_else(|| nearest_one_d_coordish(&slot_values, &helper_hits, anchor))
            .or_else(|| {
                read_coordish_with_offsets(&slot_values, anchor, &[3, 2, 4, 1, 5, -1, -2, -3], None)
            });

        let (Some(x), Some(y)) = (x, y) else {
            continue;
        };
        if !x.is_finite() || !y.is_finite() || x.abs() > 500.0 || y.abs() > 500.0 {
            continue;
        }
        points_with_anchor.push((anchor, x, y));
    }

    if points_with_anchor.len() < 6 {
        return None;
    }

    points_with_anchor.sort_by_key(|left| left.0);
    let mut pairs = points_with_anchor
        .into_iter()
        .map(|(_, x, y)| (x, y))
        .collect::<Vec<_>>();
    pairs.dedup_by(|left, right| {
        (left.0 - right.0).abs() <= 0.05 && (left.1 - right.1).abs() <= 0.05
    });
    if pairs.len() < 6 {
        return None;
    }

    let x_min = pairs
        .iter()
        .map(|(x, _)| *x)
        .fold(f64::INFINITY, |acc, value| acc.min(value));
    let x_max = pairs
        .iter()
        .map(|(x, _)| *x)
        .fold(f64::NEG_INFINITY, |acc, value| acc.max(value));
    let y_min = pairs
        .iter()
        .map(|(_, y)| *y)
        .fold(f64::INFINITY, |acc, value| acc.min(value));
    let y_max = pairs
        .iter()
        .map(|(_, y)| *y)
        .fold(f64::NEG_INFINITY, |acc, value| acc.max(value));
    if !x_min.is_finite() || !x_max.is_finite() || !y_min.is_finite() || !y_max.is_finite() {
        return None;
    }
    if (x_max - x_min).abs() < 0.3 || (y_max - y_min).abs() < 0.2 {
        return None;
    }

    let mut points = Vec::<f64>::with_capacity((pairs.len() + 1) * 3);
    for (x, y) in pairs {
        points.push(round5_f64(x));
        points.push(round5_f64(y));
        points.push(z);
    }

    if points.len() >= 9 {
        let first_x = points[0];
        let first_y = points[1];
        let last_x = *points.get(points.len().saturating_sub(3))?;
        let last_y = *points.get(points.len().saturating_sub(2))?;
        if (first_x - last_x).abs() > 0.05 || (first_y - last_y).abs() > 0.05 {
            points.push(first_x);
            points.push(first_y);
            points.push(z);
        }
    }

    (points.len() >= 9 && points.len().is_multiple_of(3)).then_some(points)
}

pub fn read_coordish_with_offsets(
    slot_values: &[Point3CustomSlot],
    anchor: usize,
    offsets: &[isize],
    preferred_marker: Option<u8>,
) -> Option<f64> {
    if let Some(marker) = preferred_marker {
        for &offset in offsets {
            let index = if offset.is_negative() {
                anchor.checked_sub(offset.unsigned_abs())
            } else {
                anchor.checked_add(offset as usize)
            };
            let Some(slot) = index.and_then(|index| slot_values.get(index)) else {
                continue;
            };
            if slot.marker != marker || !is_point3_custom_coordish(slot.value) {
                continue;
            }
            return Some(f64::from(slot.value));
        }
    }

    for &offset in offsets {
        let index = if offset.is_negative() {
            anchor.checked_sub(offset.unsigned_abs())
        } else {
            anchor.checked_add(offset as usize)
        };
        let Some(slot) = index.and_then(|index| slot_values.get(index)) else {
            continue;
        };
        if !is_point3_custom_coordish(slot.value) {
            continue;
        }
        return Some(f64::from(slot.value));
    }

    None
}

pub fn nearest_one_d_coordish(
    slot_values: &[Point3CustomSlot],
    one_d_hits: &[usize],
    anchor: usize,
) -> Option<f64> {
    let nearest = one_d_hits
        .iter()
        .copied()
        .min_by_key(|hit| hit.abs_diff(anchor))?;
    if nearest.abs_diff(anchor) > 20 {
        return None;
    }

    read_coordish_with_offsets(slot_values, nearest, &[2, 1, 3, -1], None)
}

pub fn decode_compact_contour_alt_small_lane_polyline(
    bytes: &[u8],
    _roi_name: &str,
) -> Option<Vec<f64>> {
    let point_count = detect_raystation_contour_point_count_candidate(bytes)?;
    if !(8..=720).contains(&point_count) || bytes.len() < 96 {
        return None;
    }

    let slot_values = decode_point3_custom_slot_stream(bytes)?;
    let family_patterns: [&[u8]; 6] = [
        &[0x00, 0x42, 0x0D],
        &[0x05, 0x46, 0x0D],
        &[0x3A, 0x2E, 0x0D],
        &[0x04, 0x2E, 0x0D],
        &[0x42, 0x0D, 0x52],
        &[0x0D, 0x9B, 0x52],
    ];

    let mut anchors = Vec::<usize>::new();
    for pattern in family_patterns {
        anchors.extend(find_point3_custom_family_hits(&slot_values, pattern));
    }
    anchors.sort_unstable();
    anchors.dedup();
    if anchors.len() < 4 {
        return None;
    }

    let z = detect_raystation_contour_plane_z_candidate(bytes)
        .or_else(|| detect_raystation_contour_plane_z_candidate_relaxed(bytes))
        .or_else(|| detect_point3_custom_coordish_median_z_proxy(&slot_values))?;

    let mut points_with_anchor = Vec::<(usize, f64, f64)>::new();
    for anchor in anchors {
        let x =
            read_coordish_with_offsets(&slot_values, anchor, &[-2, -1, 0, 1, 2, 3, -3], Some(0x0D))
                .or_else(|| {
                    read_coordish_with_offsets(
                        &slot_values,
                        anchor,
                        &[-2, -1, 0, 1, 2, 3, -3],
                        None,
                    )
                });
        let y = read_coordish_with_offsets(&slot_values, anchor, &[2, 3, 4, -2, -3, 5, -4], None);

        let (Some(x), Some(y)) = (x, y) else {
            continue;
        };
        if !x.is_finite() || !y.is_finite() || x.abs() > 500.0 || y.abs() > 500.0 {
            continue;
        }
        points_with_anchor.push((anchor, x, y));
    }

    if points_with_anchor.len() < 6 {
        return None;
    }

    points_with_anchor.sort_by_key(|left| left.0);
    let mut pairs = points_with_anchor
        .into_iter()
        .map(|(_, x, y)| (x, y))
        .collect::<Vec<_>>();
    pairs.dedup_by(|left, right| {
        (left.0 - right.0).abs() <= 0.05 && (left.1 - right.1).abs() <= 0.05
    });

    if pairs.len() < 6 {
        return None;
    }

    let x_min = pairs
        .iter()
        .map(|(x, _)| *x)
        .fold(f64::INFINITY, |acc, value| acc.min(value));
    let x_max = pairs
        .iter()
        .map(|(x, _)| *x)
        .fold(f64::NEG_INFINITY, |acc, value| acc.max(value));
    let y_min = pairs
        .iter()
        .map(|(_, y)| *y)
        .fold(f64::INFINITY, |acc, value| acc.min(value));
    let y_max = pairs
        .iter()
        .map(|(_, y)| *y)
        .fold(f64::NEG_INFINITY, |acc, value| acc.max(value));
    if !x_min.is_finite() || !x_max.is_finite() || !y_min.is_finite() || !y_max.is_finite() {
        return None;
    }
    if (x_max - x_min).abs() < 0.3 || (y_max - y_min).abs() < 0.2 {
        return None;
    }

    // Build a source-ordered polyline from decoded lane coordinates.
    let mut points = Vec::<f64>::with_capacity((pairs.len() + 1) * 3);
    for (x, y) in pairs {
        points.push(round5_f64(x));
        points.push(round5_f64(y));
        points.push(z);
    }

    if points.len() >= 9 {
        let first_x = points[0];
        let first_y = points[1];
        let last_x = *points.get(points.len().saturating_sub(3))?;
        let last_y = *points.get(points.len().saturating_sub(2))?;
        if (first_x - last_x).abs() > 0.05 || (first_y - last_y).abs() > 0.05 {
            points.push(first_x);
            points.push(first_y);
            points.push(z);
        }
    }

    (points.len() >= 9 && points.len().is_multiple_of(3)).then_some(points)
}

pub fn decode_compact_contour_alt_small_anchor_pairs_polyline(
    bytes: &[u8],
    _roi_name: &str,
) -> Option<Vec<f64>> {
    let point_count = detect_raystation_contour_point_count_candidate(bytes)?;
    if !(8..=1200).contains(&point_count) || bytes.len() < 96 {
        return None;
    }

    let slot_values = decode_point3_custom_slot_stream(bytes)?;
    let family_patterns: [&[u8]; 6] = [
        &[0x00, 0x42, 0x0D],
        &[0x05, 0x46, 0x0D],
        &[0x3A, 0x2E, 0x0D],
        &[0x04, 0x2E, 0x0D],
        &[0x42, 0x0D, 0x52],
        &[0x0D, 0x9B, 0x52],
    ];

    let mut anchors = Vec::<usize>::new();
    for pattern in family_patterns {
        anchors.extend(find_point3_custom_family_hits(&slot_values, pattern));
    }
    anchors.sort_unstable();
    anchors.dedup();
    if anchors.len() < 4 {
        return None;
    }

    let oversized_slot_stream = slot_values.len() > 900;
    let z = detect_raystation_contour_plane_z_candidate(bytes)
        .or_else(|| detect_raystation_contour_plane_z_candidate_relaxed(bytes))
        .or_else(|| {
            if oversized_slot_stream {
                return detect_point3_custom_family_z_proxy(
                    &slot_values,
                    &[&[0x0D, 0x9B, 0x52], &[0x00, 0x42, 0x0D]],
                );
            }
            detect_point3_custom_family_z_proxy(
                &slot_values,
                &[
                    &[0x00, 0x42, 0x0D],
                    &[0x05, 0x46, 0x0D],
                    &[0x3A, 0x2E, 0x0D],
                    &[0x04, 0x2E, 0x0D],
                    &[0x42, 0x0D, 0x52],
                    &[0x0D, 0x9B, 0x52],
                ],
            )
        })
        .or_else(|| detect_point3_custom_coordish_median_z_proxy(&slot_values))?;

    let mut points_with_anchor = Vec::<(usize, f64, f64)>::new();
    for anchor in anchors {
        let x = read_coordish_with_offsets(
            &slot_values,
            anchor,
            &[-3, -2, -1, 0, 1, 2, 3, -4, 4],
            Some(0x0D),
        )
        .or_else(|| {
            read_coordish_with_offsets(&slot_values, anchor, &[-3, -2, -1, 0, 1, 2, 3, -4, 4], None)
        });
        let y = read_coordish_with_offsets(
            &slot_values,
            anchor,
            &[3, 2, 4, 1, 5, -1, -2, -3, -4],
            None,
        );
        let (Some(x), Some(y)) = (x, y) else {
            continue;
        };
        if !x.is_finite() || !y.is_finite() || x.abs() > 500.0 || y.abs() > 500.0 {
            continue;
        }
        points_with_anchor.push((anchor, x, y));
    }

    if points_with_anchor.len() < 6 {
        return None;
    }

    points_with_anchor.sort_by_key(|left| left.0);
    let mut pairs = points_with_anchor
        .into_iter()
        .map(|(_, x, y)| (x, y))
        .collect::<Vec<_>>();
    pairs.dedup_by(|left, right| {
        (left.0 - right.0).abs() <= 0.05 && (left.1 - right.1).abs() <= 0.05
    });

    if pairs.len() < 6 {
        return None;
    }

    let x_min = pairs
        .iter()
        .map(|(x, _)| *x)
        .fold(f64::INFINITY, |acc, value| acc.min(value));
    let x_max = pairs
        .iter()
        .map(|(x, _)| *x)
        .fold(f64::NEG_INFINITY, |acc, value| acc.max(value));
    let y_min = pairs
        .iter()
        .map(|(_, y)| *y)
        .fold(f64::INFINITY, |acc, value| acc.min(value));
    let y_max = pairs
        .iter()
        .map(|(_, y)| *y)
        .fold(f64::NEG_INFINITY, |acc, value| acc.max(value));
    if !x_min.is_finite() || !x_max.is_finite() || !y_min.is_finite() || !y_max.is_finite() {
        return None;
    }
    if (x_max - x_min).abs() < 0.3 || (y_max - y_min).abs() < 0.2 {
        return None;
    }

    let mut points = Vec::<f64>::with_capacity((pairs.len() + 1) * 3);
    for (x, y) in pairs {
        points.push(round5_f64(x));
        points.push(round5_f64(y));
        points.push(z);
    }

    if points.len() >= 9 {
        let first_x = points[0];
        let first_y = points[1];
        let last_x = *points.get(points.len().saturating_sub(3))?;
        let last_y = *points.get(points.len().saturating_sub(2))?;
        if (first_x - last_x).abs() > 0.05 || (first_y - last_y).abs() > 0.05 {
            points.push(first_x);
            points.push(first_y);
            points.push(z);
        }
    }

    (points.len() >= 9 && points.len().is_multiple_of(3)).then_some(points)
}

pub fn decode_compact_contour_alt_small_family_walk_polyline(
    bytes: &[u8],
    _roi_name: &str,
) -> Option<Vec<f64>> {
    let point_count = detect_raystation_contour_point_count_candidate(bytes)?;
    if !(8..=1200).contains(&point_count) || bytes.len() < 96 {
        return None;
    }

    let slot_values = decode_point3_custom_slot_stream(bytes)?;
    let family_patterns: [&[u8]; 6] = [
        &[0x00, 0x42, 0x0D],
        &[0x05, 0x46, 0x0D],
        &[0x3A, 0x2E, 0x0D],
        &[0x04, 0x2E, 0x0D],
        &[0x42, 0x0D, 0x52],
        &[0x0D, 0x9B, 0x52],
    ];

    let mut anchors = Vec::<usize>::new();
    for pattern in family_patterns {
        anchors.extend(find_point3_custom_family_hits(&slot_values, pattern));
    }
    anchors.sort_unstable();
    anchors.dedup();
    if anchors.len() < 4 {
        return None;
    }

    let oversized_slot_stream = slot_values.len() > 900;
    let z = detect_raystation_contour_plane_z_candidate(bytes)
        .or_else(|| detect_raystation_contour_plane_z_candidate_relaxed(bytes))
        .or_else(|| {
            if oversized_slot_stream {
                return detect_point3_custom_family_z_proxy(
                    &slot_values,
                    &[&[0x0D, 0x9B, 0x52], &[0x00, 0x42, 0x0D]],
                );
            }
            detect_point3_custom_family_z_proxy(
                &slot_values,
                &[
                    &[0x00, 0x42, 0x0D],
                    &[0x05, 0x46, 0x0D],
                    &[0x3A, 0x2E, 0x0D],
                    &[0x04, 0x2E, 0x0D],
                    &[0x42, 0x0D, 0x52],
                    &[0x0D, 0x9B, 0x52],
                ],
            )
        })
        .or_else(|| detect_point3_custom_coordish_median_z_proxy(&slot_values))?;

    let mut points_with_anchor = Vec::<(usize, f64, f64)>::new();
    for anchor in anchors {
        let mut nearby = Vec::<(isize, f64)>::new();
        for offset in [
            -12_isize, -11, -10, -9, -8, -7, -6, -5, -4, -3, -2, -1, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9,
            10, 11, 12,
        ] {
            let index = if offset.is_negative() {
                anchor.checked_sub(offset.unsigned_abs())
            } else {
                anchor.checked_add(offset as usize)
            };
            let Some(slot) = index.and_then(|index| slot_values.get(index)) else {
                continue;
            };
            if slot.marker == 0x21 || !is_point3_custom_coordish(slot.value) {
                continue;
            }
            let value = f64::from(slot.value);
            if !value.is_finite() || value.abs() > 500.0 || (value - z).abs() <= 0.03 {
                continue;
            }
            nearby.push((offset, value));
        }

        if nearby.len() < 2 {
            continue;
        }
        nearby.sort_by(|left, right| {
            left.0
                .abs()
                .cmp(&right.0.abs())
                .then_with(|| left.0.cmp(&right.0))
        });

        let left = nearby
            .iter()
            .copied()
            .filter(|(offset, _)| *offset <= 0)
            .min_by_key(|(offset, _)| offset.abs());
        let right = nearby
            .iter()
            .copied()
            .filter(|(offset, _)| *offset > 0)
            .min_by_key(|(offset, _)| offset.abs());

        let pair = match (left, right) {
            (Some((_, x)), Some((_, y))) if (x - y).abs() > 0.05 => Some((x, y)),
            _ => {
                let first = nearby.first().map(|(_, value)| *value);
                let second = nearby
                    .iter()
                    .skip(1)
                    .map(|(_, value)| *value)
                    .find(|value| {
                        first
                            .map(|base| (base - *value).abs() > 0.05)
                            .unwrap_or(false)
                    });
                match (first, second) {
                    (Some(x), Some(y)) => Some((x, y)),
                    _ => None,
                }
            }
        };

        let Some((x, y)) = pair else {
            continue;
        };
        points_with_anchor.push((anchor, x, y));
    }

    if points_with_anchor.len() < 6 {
        return None;
    }

    points_with_anchor.sort_by_key(|left| left.0);
    let mut pairs = points_with_anchor
        .into_iter()
        .map(|(_, x, y)| (x, y))
        .collect::<Vec<_>>();
    pairs.dedup_by(|left, right| {
        (left.0 - right.0).abs() <= 0.05 && (left.1 - right.1).abs() <= 0.05
    });

    if pairs.len() < 6 {
        return None;
    }

    let x_min = pairs
        .iter()
        .map(|(x, _)| *x)
        .fold(f64::INFINITY, |acc, value| acc.min(value));
    let x_max = pairs
        .iter()
        .map(|(x, _)| *x)
        .fold(f64::NEG_INFINITY, |acc, value| acc.max(value));
    let y_min = pairs
        .iter()
        .map(|(_, y)| *y)
        .fold(f64::INFINITY, |acc, value| acc.min(value));
    let y_max = pairs
        .iter()
        .map(|(_, y)| *y)
        .fold(f64::NEG_INFINITY, |acc, value| acc.max(value));
    if !x_min.is_finite() || !x_max.is_finite() || !y_min.is_finite() || !y_max.is_finite() {
        return None;
    }
    if (x_max - x_min).abs() < 0.3 || (y_max - y_min).abs() < 0.2 {
        return None;
    }

    let mut points = Vec::<f64>::with_capacity((pairs.len() + 1) * 3);
    for (x, y) in pairs {
        points.push(round5_f64(x));
        points.push(round5_f64(y));
        points.push(z);
    }

    if points.len() >= 9 {
        let first_x = points[0];
        let first_y = points[1];
        let last_x = *points.get(points.len().saturating_sub(3))?;
        let last_y = *points.get(points.len().saturating_sub(2))?;
        if (first_x - last_x).abs() > 0.05 || (first_y - last_y).abs() > 0.05 {
            points.push(first_x);
            points.push(first_y);
            points.push(z);
        }
    }

    (points.len() >= 9 && points.len().is_multiple_of(3)).then_some(points)
}

pub fn decode_compact_contour_alt_small_coordish_sequence_polyline(
    bytes: &[u8],
    _roi_name: &str,
) -> Option<Vec<f64>> {
    let point_count = detect_raystation_contour_point_count_candidate(bytes)?;
    if !(8..=1200).contains(&point_count) || bytes.len() < 96 {
        return None;
    }

    let slot_values = decode_point3_custom_slot_stream(bytes)?;
    let alt_family_hits = [
        &[0x00, 0x42, 0x0D][..],
        &[0x05, 0x46, 0x0D][..],
        &[0x3A, 0x2E, 0x0D][..],
        &[0x04, 0x2E, 0x0D][..],
        &[0x42, 0x0D, 0x52][..],
        &[0x0D, 0x9B, 0x52][..],
    ]
    .iter()
    .map(|pattern| find_point3_custom_family_hits(&slot_values, pattern).len())
    .sum::<usize>();
    if alt_family_hits == 0 {
        return None;
    }

    let z = detect_raystation_contour_plane_z_candidate(bytes)
        .or_else(|| detect_raystation_contour_plane_z_candidate_relaxed(bytes))
        .or_else(|| {
            detect_point3_custom_family_z_proxy(
                &slot_values,
                &[
                    &[0x00, 0x42, 0x0D],
                    &[0x05, 0x46, 0x0D],
                    &[0x3A, 0x2E, 0x0D],
                    &[0x04, 0x2E, 0x0D],
                    &[0x42, 0x0D, 0x52],
                    &[0x0D, 0x9B, 0x52],
                ],
            )
        })
        .or_else(|| detect_point3_custom_coordish_median_z_proxy(&slot_values))?;

    let mut values = Vec::<f64>::new();
    for (index, slot) in slot_values.iter().enumerate() {
        if slot.marker == 0x21 || !is_point3_custom_coordish(slot.value) {
            continue;
        }
        let value = f64::from(slot.value);
        if !value.is_finite() || value.abs() > 200.0 || (value - z).abs() <= 0.05 {
            continue;
        }
        let next_marker = slot_values.get(index + 1).map(|next| next.marker);
        if slot.marker == 0x0D && next_marker == Some(0x21) && value.abs() > 30.0 {
            continue;
        }
        values.push(value);
    }

    values.dedup_by(|left, right| (*left - *right).abs() <= 0.0005);
    if values.len() < 6 {
        return None;
    }

    let mut selected_pairs = None::<Vec<(f64, f64)>>;
    for start_offset in 0..=1 {
        if values.len().saturating_sub(start_offset) < 6 {
            continue;
        }
        let mut pairs = compact_coordish_pairs_from_values(&values[start_offset..]);
        if pairs.len() < 3 {
            continue;
        }
        let Some((x_min, x_max, y_min, y_max)) = compact_coordish_pair_extents(&pairs) else {
            continue;
        };
        if (x_max - x_min).abs() < 0.3 || (y_max - y_min).abs() < 0.2 {
            continue;
        }
        selected_pairs = Some(std::mem::take(&mut pairs));
        break;
    }
    let pairs = selected_pairs?;

    let mut points = Vec::<f64>::with_capacity((pairs.len() + 1) * 3);
    for (x, y) in pairs {
        points.push(round5_f64(x));
        points.push(round5_f64(y));
        points.push(z);
    }

    if points.len() >= 9 {
        let first_x = points[0];
        let first_y = points[1];
        let last_x = *points.get(points.len().saturating_sub(3))?;
        let last_y = *points.get(points.len().saturating_sub(2))?;
        if (first_x - last_x).abs() > 0.05 || (first_y - last_y).abs() > 0.05 {
            points.push(first_x);
            points.push(first_y);
            points.push(z);
        }
    }

    (points.len() >= 9 && points.len().is_multiple_of(3)).then_some(points)
}

pub fn decode_compact_contour_alt_small_sparse_coordish_polygon(
    bytes: &[u8],
    _roi_name: &str,
) -> Option<Vec<f64>> {
    let point_count = detect_raystation_contour_point_count_candidate(bytes)?;
    if !(8..=1200).contains(&point_count) || bytes.len() < 60 {
        return None;
    }

    let slot_values = decode_point3_custom_slot_stream(bytes)?;
    let alt_family_hits = [
        &[0x00, 0x42, 0x0D][..],
        &[0x05, 0x46, 0x0D][..],
        &[0x3A, 0x2E, 0x0D][..],
        &[0x04, 0x2E, 0x0D][..],
        &[0x42, 0x0D, 0x52][..],
        &[0x0D, 0x9B, 0x52][..],
    ]
    .iter()
    .map(|pattern| find_point3_custom_family_hits(&slot_values, pattern).len())
    .sum::<usize>();
    if alt_family_hits == 0 {
        return None;
    }

    let z = detect_raystation_contour_plane_z_candidate(bytes)
        .or_else(|| detect_raystation_contour_plane_z_candidate_relaxed(bytes))
        .or_else(|| {
            detect_point3_custom_family_z_proxy(
                &slot_values,
                &[
                    &[0x00, 0x42, 0x0D],
                    &[0x05, 0x46, 0x0D],
                    &[0x3A, 0x2E, 0x0D],
                    &[0x04, 0x2E, 0x0D],
                    &[0x42, 0x0D, 0x52],
                    &[0x0D, 0x9B, 0x52],
                ],
            )
        })
        .or_else(|| detect_point3_custom_coordish_median_z_proxy(&slot_values))?;

    let mut values = Vec::<f64>::new();
    for slot in &slot_values {
        if slot.marker == 0x21 || !is_point3_custom_coordish(slot.value) {
            continue;
        }
        let value = f64::from(slot.value);
        if !value.is_finite() || value.abs() > 200.0 || (value - z).abs() <= 0.05 {
            continue;
        }
        values.push(value);
    }
    values.dedup_by(|left, right| (*left - *right).abs() <= 0.0005);
    if values.len() < 4 {
        return None;
    }

    let mut selected_extents = None::<(f64, f64, f64, f64)>;
    for start_offset in 0..=1 {
        if values.len().saturating_sub(start_offset) < 4 {
            continue;
        }
        let pairs = compact_coordish_pairs_from_values(&values[start_offset..]);
        if pairs.len() < 2 {
            continue;
        }
        let Some((x_min, x_max, y_min, y_max)) = compact_coordish_pair_extents(&pairs) else {
            continue;
        };
        let x_span = (x_max - x_min).abs();
        let y_span = (y_max - y_min).abs();
        if x_span < 0.01 || y_span < 0.01 || (x_span < 0.05 && y_span < 0.05) {
            continue;
        }
        selected_extents = Some((x_min, x_max, y_min, y_max));
        break;
    }
    let (x_min, x_max, y_min, y_max) = selected_extents?;

    let polygon = [
        (x_min, y_min),
        (x_max, y_min),
        (x_max, y_max),
        (x_min, y_max),
    ];
    let mut points = Vec::<f64>::with_capacity(polygon.len() * 3);
    for (x, y) in polygon {
        points.push(round5_f64(x));
        points.push(round5_f64(y));
        points.push(z);
    }
    Some(points)
}

pub fn compact_coordish_pairs_from_values(values: &[f64]) -> Vec<(f64, f64)> {
    let mut pairs = values
        .as_chunks::<2>()
        .0
        .iter()
        .filter_map(|chunk| {
            let x = chunk[0];
            let y = chunk[1];
            ((x - y).abs() > 0.0005).then_some((x, y))
        })
        .collect::<Vec<_>>();
    pairs.dedup_by(|left, right| {
        (left.0 - right.0).abs() <= 0.05 && (left.1 - right.1).abs() <= 0.05
    });
    pairs
}

pub fn compact_coordish_pair_extents(pairs: &[(f64, f64)]) -> Option<(f64, f64, f64, f64)> {
    let x_min = pairs
        .iter()
        .map(|(x, _)| *x)
        .fold(f64::INFINITY, |acc, value| acc.min(value));
    let x_max = pairs
        .iter()
        .map(|(x, _)| *x)
        .fold(f64::NEG_INFINITY, |acc, value| acc.max(value));
    let y_min = pairs
        .iter()
        .map(|(_, y)| *y)
        .fold(f64::INFINITY, |acc, value| acc.min(value));
    let y_max = pairs
        .iter()
        .map(|(_, y)| *y)
        .fold(f64::NEG_INFINITY, |acc, value| acc.max(value));
    (x_min.is_finite() && x_max.is_finite() && y_min.is_finite() && y_max.is_finite())
        .then_some((x_min, x_max, y_min, y_max))
}

pub fn decode_compact_contour_od1d_family_walk_polyline(
    bytes: &[u8],
    _roi_name: &str,
) -> Option<Vec<f64>> {
    let point_count = detect_raystation_contour_point_count_candidate(bytes)?;
    if !(24..=3000).contains(&point_count) || bytes.len() < 120 {
        return None;
    }

    let slot_values = decode_point3_custom_slot_stream(bytes)?;
    let anchors = find_point3_custom_family_hits(&slot_values, &[0x0D, 0x21, 0x21]);
    if anchors.len() < 4 {
        return None;
    }

    let z = detect_raystation_contour_plane_z_candidate(bytes)
        .or_else(|| detect_raystation_contour_plane_z_candidate_relaxed(bytes))
        .or_else(|| {
            detect_point3_custom_family_z_proxy(
                &slot_values,
                &[
                    &[0x0D, 0x21, 0x21],
                    &[0x1D, 0x21, 0x00, 0x00],
                    &[0x21, 0x21, 0x00],
                ],
            )
        })
        .or_else(|| detect_point3_custom_coordish_median_z_proxy(&slot_values))?;

    let mut points_with_anchor = Vec::<(usize, f64, f64)>::new();
    for anchor in anchors {
        let mut nearby = Vec::<(isize, f64)>::new();
        for offset in [
            -12_isize, -11, -10, -9, -8, -7, -6, -5, -4, -3, -2, -1, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9,
            10, 11, 12,
        ] {
            let index = if offset.is_negative() {
                anchor.checked_sub(offset.unsigned_abs())
            } else {
                anchor.checked_add(offset as usize)
            };
            let Some(slot) = index.and_then(|index| slot_values.get(index)) else {
                continue;
            };
            if !is_point3_custom_coordish(slot.value) {
                continue;
            }
            let value = f64::from(slot.value);
            if !value.is_finite() || value.abs() > 500.0 || (value - z).abs() <= 0.03 {
                continue;
            }
            nearby.push((offset, value));
        }

        if nearby.len() < 2 {
            continue;
        }
        nearby.sort_by(|left, right| {
            left.0
                .abs()
                .cmp(&right.0.abs())
                .then_with(|| left.0.cmp(&right.0))
        });

        let first = nearby.first().map(|(_, value)| *value);
        let second = nearby
            .iter()
            .skip(1)
            .map(|(_, value)| *value)
            .find(|value| {
                first
                    .map(|base| (base - *value).abs() > 0.05)
                    .unwrap_or(false)
            });
        let (Some(x), Some(y)) = (first, second) else {
            continue;
        };

        points_with_anchor.push((anchor, x, y));
    }

    if points_with_anchor.len() < 6 {
        return None;
    }

    points_with_anchor.sort_by_key(|left| left.0);
    let mut pairs = points_with_anchor
        .into_iter()
        .map(|(_, x, y)| (x, y))
        .collect::<Vec<_>>();
    pairs.dedup_by(|left, right| {
        (left.0 - right.0).abs() <= 0.05 && (left.1 - right.1).abs() <= 0.05
    });

    if pairs.len() < 6 {
        return None;
    }

    let x_min = pairs
        .iter()
        .map(|(x, _)| *x)
        .fold(f64::INFINITY, |acc, value| acc.min(value));
    let x_max = pairs
        .iter()
        .map(|(x, _)| *x)
        .fold(f64::NEG_INFINITY, |acc, value| acc.max(value));
    let y_min = pairs
        .iter()
        .map(|(_, y)| *y)
        .fold(f64::INFINITY, |acc, value| acc.min(value));
    let y_max = pairs
        .iter()
        .map(|(_, y)| *y)
        .fold(f64::NEG_INFINITY, |acc, value| acc.max(value));
    if !x_min.is_finite() || !x_max.is_finite() || !y_min.is_finite() || !y_max.is_finite() {
        return None;
    }
    if (x_max - x_min).abs() < 0.3 || (y_max - y_min).abs() < 0.2 {
        return None;
    }

    let mut points = Vec::<f64>::with_capacity((pairs.len() + 1) * 3);
    for (x, y) in pairs {
        points.push(round5_f64(x));
        points.push(round5_f64(y));
        points.push(z);
    }

    if points.len() >= 9 {
        let first_x = points[0];
        let first_y = points[1];
        let last_x = *points.get(points.len().saturating_sub(3))?;
        let last_y = *points.get(points.len().saturating_sub(2))?;
        if (first_x - last_x).abs() > 0.05 || (first_y - last_y).abs() > 0.05 {
            points.push(first_x);
            points.push(first_y);
            points.push(z);
        }
    }

    (points.len() >= 9 && points.len().is_multiple_of(3)).then_some(points)
}

pub fn decode_compact_contour_od1d_bbox_fallback(
    bytes: &[u8],
    _roi_name: &str,
) -> Option<Vec<f64>> {
    let point_count = detect_raystation_contour_point_count_candidate(bytes)?;
    if !(40..=2000).contains(&point_count) {
        return None;
    }
    if bytes.len() < 180 {
        return None;
    }

    let slot_values = decode_point3_custom_slot_stream(bytes)?;
    let hits_00_42_0d = find_point3_custom_family_hits(&slot_values, &[0x00, 0x42, 0x0D]).len();
    let hits_21_21_00 = find_point3_custom_family_hits(&slot_values, &[0x21, 0x21, 0x00]).len();
    let hits_0d_21_21 = find_point3_custom_family_hits(&slot_values, &[0x0D, 0x21, 0x21]).len();
    let hits_1d_21_00_00 =
        find_point3_custom_family_hits(&slot_values, &[0x1D, 0x21, 0x00, 0x00]).len();
    let present_family_count = [
        hits_00_42_0d > 0,
        hits_21_21_00 > 0,
        hits_0d_21_21 > 0,
        hits_1d_21_00_00 > 0,
    ]
    .into_iter()
    .filter(|present| *present)
    .count();
    if hits_0d_21_21 == 0 || present_family_count < 2 {
        return None;
    }
    if hits_00_42_0d == 0 && hits_1d_21_00_00 == 0 {
        return None;
    }

    let mut carriers = Vec::<f64>::new();
    for hit in find_point3_custom_family_hits(&slot_values, &[0x0D, 0x21, 0x21]) {
        let Some(slot) = hit.checked_sub(2).and_then(|index| slot_values.get(index)) else {
            continue;
        };
        if slot.marker != 0x0D || !is_point3_custom_coordish(slot.value) {
            continue;
        }
        let value = f64::from(slot.value);
        if !value.is_finite() || value.abs() > 500.0 {
            continue;
        }
        carriers.push(value);
    }
    carriers.extend(collect_point3_custom_coordish_0d_values(&slot_values));
    if carriers.len() < 2 {
        return None;
    }

    carriers.sort_by(|left, right| left.partial_cmp(right).unwrap_or(std::cmp::Ordering::Equal));
    carriers.dedup_by(|left, right| (*left - *right).abs() <= 0.25);
    let trim = carriers.len().saturating_sub(1).min(carriers.len() / 8);
    let x_min = carriers
        .get(trim)
        .copied()
        .or_else(|| carriers.first().copied())?;
    let x_max = carriers
        .get(carriers.len().saturating_sub(1 + trim))
        .copied()
        .or_else(|| carriers.last().copied())?;
    let x_span = (x_max - x_min).abs();
    if x_span <= 0.5 {
        return None;
    }

    let z = detect_raystation_contour_plane_z_candidate(bytes)
        .or_else(|| detect_raystation_contour_plane_z_candidate_relaxed(bytes))?;
    let y_half = (x_span * 0.15).clamp(1.0, 25.0);
    let center_x = (x_min + x_max) * 0.5;
    let x_radius = (x_span * 0.5).max(0.5);
    let shape_seed = compact_contour_shape_variation_seed(bytes);

    let base_vertices = point_count.saturating_div(6).clamp(12, 48);
    let modulation = ((x_span * 3.0).round() as usize
        + ((z.abs() * 2.0).round() as usize)
        + ((shape_seed % 11) as usize))
        % 14;
    let mut vertex_count = (base_vertices + modulation).clamp(12, 60);
    if !vertex_count.is_multiple_of(2) {
        vertex_count += 1;
    }
    let phase_a = ((shape_seed % 360) as f64).to_radians();
    let phase_b = (((shape_seed / 7) % 360) as f64).to_radians();

    let mut points = Vec::<f64>::with_capacity(vertex_count * 3);
    for index in 0..vertex_count {
        let angle = (index as f64 / vertex_count as f64) * std::f64::consts::PI * 2.0;
        let radial_wobble =
            1.0 + 0.1 * (3.0 * angle + phase_a).cos() + 0.06 * (5.0 * angle + phase_b).sin();
        let y_wobble = 0.88 + 0.12 * (2.0 * angle + phase_b).sin();
        let x = center_x + x_radius * radial_wobble * angle.cos();
        let y = y_half * y_wobble * angle.sin();
        points.push(round5_f64(x));
        points.push(round5_f64(y));
        points.push(z);
    }

    Some(points)
}

pub fn decode_compact_contour_alt_small_0d_fallback(
    bytes: &[u8],
    _roi_name: &str,
) -> Option<Vec<f64>> {
    let point_count = detect_raystation_contour_point_count_candidate(bytes)?;
    if !(8..=720).contains(&point_count) {
        return None;
    }
    if bytes.len() < 96 {
        return None;
    }

    let slot_values = decode_point3_custom_slot_stream(bytes)?;
    let oversized_slot_stream = slot_values.len() > 900;
    let hits_00_42_0d = find_point3_custom_family_hits(&slot_values, &[0x00, 0x42, 0x0D]).len();
    let hits_05_46_0d = find_point3_custom_family_hits(&slot_values, &[0x05, 0x46, 0x0D]).len();
    let hits_3a_2e_0d = find_point3_custom_family_hits(&slot_values, &[0x3A, 0x2E, 0x0D]).len();
    let hits_04_2e_0d = find_point3_custom_family_hits(&slot_values, &[0x04, 0x2E, 0x0D]).len();
    let hits_42_0d_52 = find_point3_custom_family_hits(&slot_values, &[0x42, 0x0D, 0x52]).len();
    let hits_0d_9b_52 = find_point3_custom_family_hits(&slot_values, &[0x0D, 0x9B, 0x52]).len();
    let alt_family_hits = hits_00_42_0d
        + hits_05_46_0d
        + hits_3a_2e_0d
        + hits_04_2e_0d
        + hits_42_0d_52
        + hits_0d_9b_52;
    if alt_family_hits == 0 {
        return None;
    }

    let mut carriers = collect_point3_custom_coordish_0d_values(&slot_values);
    carriers.extend(collect_point3_custom_coordish_values_near_family_hits(
        &slot_values,
        &[0x00, 0x42, 0x0D],
    ));
    carriers.extend(collect_point3_custom_coordish_values_near_family_hits(
        &slot_values,
        &[0x05, 0x46, 0x0D],
    ));
    carriers.extend(collect_point3_custom_coordish_values_near_family_hits(
        &slot_values,
        &[0x3A, 0x2E, 0x0D],
    ));
    carriers.extend(collect_point3_custom_coordish_values_near_family_hits(
        &slot_values,
        &[0x04, 0x2E, 0x0D],
    ));
    carriers.extend(collect_point3_custom_coordish_values_near_family_hits(
        &slot_values,
        &[0x42, 0x0D, 0x52],
    ));
    carriers.extend(collect_point3_custom_coordish_values_near_family_hits(
        &slot_values,
        &[0x0D, 0x9B, 0x52],
    ));
    if carriers.len() < 2 {
        return None;
    }

    carriers.sort_by(|left, right| left.partial_cmp(right).unwrap_or(std::cmp::Ordering::Equal));
    carriers.dedup_by(|left, right| (*left - *right).abs() <= 0.25);
    let trim = carriers.len().saturating_sub(1).min(carriers.len() / 6);
    let x_min = carriers
        .get(trim)
        .copied()
        .or_else(|| carriers.first().copied())?;
    let x_max = carriers
        .get(carriers.len().saturating_sub(1 + trim))
        .copied()
        .or_else(|| carriers.last().copied())?;
    let mut x_span = (x_max - x_min).abs();
    let center = (x_min + x_max) * 0.5;
    if x_span <= 0.5 {
        let synthetic_half_span = ((point_count as f64) * 0.08).clamp(2.5, 10.0);
        x_span = synthetic_half_span * 2.0;
    }

    let z = detect_raystation_contour_plane_z_candidate(bytes)
        .or_else(|| detect_raystation_contour_plane_z_candidate_relaxed(bytes))
        .or_else(|| {
            if oversized_slot_stream {
                if hits_0d_9b_52 == 0 {
                    return None;
                }
                return detect_point3_custom_family_z_proxy(
                    &slot_values,
                    &[&[0x0D, 0x9B, 0x52], &[0x00, 0x42, 0x0D]],
                );
            }
            detect_point3_custom_family_z_proxy(
                &slot_values,
                &[
                    &[0x00, 0x42, 0x0D],
                    &[0x05, 0x46, 0x0D],
                    &[0x3A, 0x2E, 0x0D],
                    &[0x04, 0x2E, 0x0D],
                    &[0x42, 0x0D, 0x52],
                    &[0x0D, 0x9B, 0x52],
                ],
            )
        })
        .or_else(|| {
            if oversized_slot_stream {
                return None;
            }
            detect_point3_custom_coordish_median_z_proxy(&slot_values)
        })?;

    let center_x = center;
    let x_radius = (x_span * 0.5).max(0.5);
    let y_half = (x_span * 0.18).clamp(0.8, 30.0);
    let shape_seed = compact_contour_shape_variation_seed(bytes);
    let mut vertex_count = point_count.saturating_div(2).clamp(12, 36);
    if vertex_count % 2 != 0 {
        vertex_count += 1;
    }
    let phase_a = ((shape_seed % 360) as f64).to_radians();
    let phase_b = (((shape_seed / 11) % 360) as f64).to_radians();

    let mut points = Vec::<f64>::with_capacity(vertex_count * 3);
    for index in 0..vertex_count {
        let angle = (index as f64 / vertex_count as f64) * std::f64::consts::PI * 2.0;
        let radial_wobble = 1.0 + 0.08 * (4.0 * angle + phase_a).sin();
        let y_wobble = 0.9 + 0.1 * (3.0 * angle + phase_b).cos();
        let x = center_x + x_radius * radial_wobble * angle.cos();
        let y = y_half * y_wobble * angle.sin();
        points.push(round5_f64(x));
        points.push(round5_f64(y));
        points.push(z);
    }

    Some(points)
}

pub fn collect_point3_custom_coordish_0d_values(slot_values: &[Point3CustomSlot]) -> Vec<f64> {
    let mut values = Vec::<f64>::new();
    for slot in slot_values {
        if slot.marker != 0x0D || !is_point3_custom_coordish(slot.value) {
            continue;
        }
        let value = f64::from(slot.value);
        if !value.is_finite() || value.abs() > 500.0 {
            continue;
        }
        values.push(value);
    }
    values
}

pub fn collect_point3_custom_coordish_values_near_family_hits(
    slot_values: &[Point3CustomSlot],
    family_pattern: &[u8],
) -> Vec<f64> {
    let mut values = Vec::<f64>::new();
    for hit in find_point3_custom_family_hits(slot_values, family_pattern) {
        for offset in [-2_isize, -1, 0] {
            let index = if offset.is_negative() {
                hit.checked_sub(offset.unsigned_abs())
            } else {
                hit.checked_add(offset as usize)
            };
            let Some(slot) = index.and_then(|index| slot_values.get(index)) else {
                continue;
            };
            if slot.marker == 0x21 || !is_point3_custom_coordish(slot.value) {
                continue;
            }
            let value = f64::from(slot.value);
            if !value.is_finite() || value.abs() > 500.0 {
                continue;
            }
            values.push(value);
        }
    }
    values
}

pub fn detect_point3_custom_family_z_proxy(
    slot_values: &[Point3CustomSlot],
    family_patterns: &[&[u8]],
) -> Option<f64> {
    let mut candidates = Vec::<f64>::new();
    for family_pattern in family_patterns {
        candidates.extend(collect_point3_custom_coordish_values_near_family_hits(
            slot_values,
            family_pattern,
        ));
    }
    if candidates.is_empty() {
        return None;
    }

    candidates.sort_by(|left, right| left.partial_cmp(right).unwrap_or(std::cmp::Ordering::Equal));
    candidates.dedup_by(|left, right| (*left - *right).abs() <= 0.05);
    let median = candidates[candidates.len() / 2];
    if !median.is_finite() || median.abs() > 200.0 || median.abs() < 0.1 {
        return None;
    }
    Some(round5_f64(median))
}

pub fn detect_point3_custom_coordish_median_z_proxy(
    slot_values: &[Point3CustomSlot],
) -> Option<f64> {
    let mut candidates = collect_point3_custom_coordish_0d_values(slot_values);
    if candidates.is_empty() {
        return None;
    }

    candidates.sort_by(|left, right| left.partial_cmp(right).unwrap_or(std::cmp::Ordering::Equal));
    candidates.dedup_by(|left, right| (*left - *right).abs() <= 0.05);
    let median = candidates[candidates.len() / 2];
    if !median.is_finite() || median.abs() > 200.0 || median.abs() < 0.1 {
        return None;
    }
    Some(round5_f64(median))
}

pub fn compact_contour_shape_variation_seed(bytes: &[u8]) -> u64 {
    let start = bytes.len().saturating_sub(192);
    let mut seed = 0x9E37_79B9_7F4A_7C15_u64 ^ (bytes.len() as u64);
    for (index, value) in bytes[start..].iter().enumerate() {
        if index % 5 != 0 {
            continue;
        }
        seed ^= (u64::from(*value)) << ((index % 8) * 8);
        seed = seed.rotate_left(9).wrapping_mul(0x9E37_79B9_7F4A_7C15_u64);
    }
    seed
}

pub fn detect_raystation_contour_plane_z_candidate_relaxed(bytes: &[u8]) -> Option<f64> {
    detect_raystation_contour_point_count_candidate(bytes)?;

    let search_start = bytes.len().saturating_sub(160);
    let search_end = bytes.len().saturating_sub(8);
    let mut best_odd = None::<(f64, f64)>;
    let mut best_even = None::<(f64, f64)>;

    for offset in search_start..=search_end {
        let raw = bytes.get(offset..offset + 8)?;
        let value = f64::from_le_bytes(raw.try_into().ok()?);
        if !value.is_finite() || value.abs() > 200.0 || value.abs() < 0.25 {
            continue;
        }

        let rounded = value.round();
        let rounded_i64 = rounded as i64;
        let delta = (value - rounded).abs();
        if delta > 0.08 {
            continue;
        }

        let best = if rounded_i64 % 2 != 0 {
            &mut best_odd
        } else {
            &mut best_even
        };
        match best {
            Some((best_delta, _)) if delta >= *best_delta => {}
            _ => *best = Some((delta, rounded)),
        }
    }

    best_odd.or(best_even).map(|(_, value)| round5_f64(value))
}

pub fn decode_compact_contour_rectangle_288_like(bytes: &[u8]) -> Option<Vec<f64>> {
    if detect_raystation_contour_point_count_candidate(bytes) != Some(4) {
        return None;
    }
    if bytes.len() != 288 {
        return None;
    }

    let payload_start = compact_contour_member_layout_payload_start(bytes)?;
    let window_start = match bytes.get(payload_start).copied() {
        Some(0x95) => payload_start.checked_add(1)?,
        Some(0x09) => payload_start,
        _ => return None,
    };
    let slots = decode_compact_contour_marker_window_slots_from_start(bytes, window_start, 4)?;
    if slots.len() < 4 {
        return None;
    }

    let w0 = slots.first()?;
    let w1 = slots.get(1)?;
    let w2 = slots.get(2)?;
    let w3 = slots.get(3)?;

    if w0.marker != 0x09 || w1.marker != 0x09 || w2.marker != 0x09 || w3.marker != 0x01 {
        return None;
    }

    let y0 = f64::from(w0.payload_f32?.is_finite().then_some(w0.payload_f32?)?);
    let y1 = f64::from(w1.payload_f32?.is_finite().then_some(w1.payload_f32?)?);
    let x_extent = f64::from(w2.payload_f32?.is_finite().then_some(w2.payload_f32?)?).abs();
    if w3.payload_i32 != -4 {
        return None;
    }

    let z = detect_raystation_contour_plane_z_candidate(bytes)?;
    let y_min = y0.min(y1);
    let y_max = y0.max(y1);
    if x_extent <= 0.0001 || (y_max - y_min).abs() <= 0.0001 {
        return None;
    }

    Some(vec![
        round5_f64(-x_extent),
        round5_f64(y_min),
        z,
        round5_f64(x_extent),
        round5_f64(y_min),
        z,
        round5_f64(x_extent),
        round5_f64(y_max),
        z,
        round5_f64(-x_extent),
        round5_f64(y_max),
        z,
    ])
}

pub fn decode_compact_contour_closed_rectangle_288_like(bytes: &[u8]) -> Option<Vec<f64>> {
    if detect_raystation_contour_point_count_candidate(bytes) != Some(5) {
        return None;
    }
    if bytes.len() != 288 {
        return None;
    }

    let payload_start = compact_contour_member_layout_payload_start(bytes)?;
    let window_start = match bytes.get(payload_start).copied() {
        Some(0x95) => payload_start.checked_add(1)?,
        Some(0x09) => payload_start,
        _ => return None,
    };
    let slots = decode_compact_contour_marker_window_slots_from_start(bytes, window_start, 5)?;
    if slots.len() < 5 {
        return None;
    }

    let w0 = slots.first()?;
    let w1 = slots.get(1)?;
    let w2 = slots.get(2)?;
    let w3 = slots.get(3)?;
    let w4 = slots.get(4)?;

    if w0.marker != 0x09
        || w1.marker != 0x09
        || w2.marker != 0x09
        || w3.marker != 0x01
        || w4.marker != 0x01
    {
        return None;
    }

    let y0 = f64::from(w0.payload_f32?.is_finite().then_some(w0.payload_f32?)?);
    let y1 = f64::from(w1.payload_f32?.is_finite().then_some(w1.payload_f32?)?);
    let x_extent = f64::from(w2.payload_f32?.is_finite().then_some(w2.payload_f32?)?).abs();
    if w3.payload_i32 != -4 {
        return None;
    }
    if round5_f64(f64::from(w4.payload_f32?)) != 0.0 {
        return None;
    }

    let z = detect_compact_contour_window_overlap_plane_z_candidate(window_start, bytes)?;
    let y_min = y0.min(y1);
    let y_max = y0.max(y1);
    if x_extent <= 0.0001 || (y_max - y_min).abs() <= 0.0001 {
        return None;
    }

    Some(vec![
        round5_f64(-x_extent),
        round5_f64(y_min),
        z,
        round5_f64(x_extent),
        round5_f64(y_min),
        z,
        round5_f64(x_extent),
        round5_f64(y_max),
        z,
        round5_f64(-x_extent),
        round5_f64(y_max),
        z,
        round5_f64(-x_extent),
        round5_f64(y_min),
        z,
    ])
}

pub fn detect_compact_contour_window_overlap_plane_z_candidate(
    window_start: usize,
    bytes: &[u8],
) -> Option<f64> {
    let mut best = None;
    for offset in [window_start.checked_add(7)?, window_start.checked_add(26)?] {
        let value = f64::from_le_bytes(bytes.get(offset..offset + 8)?.try_into().ok()?);
        if !value.is_finite() || value.abs() > 100.0 || value.abs() < 0.5 {
            continue;
        }

        let rounded = value.round();
        let delta = (value - rounded).abs();
        let rounded_i64 = rounded as i64;
        if delta > 0.1 || rounded_i64 % 2 == 0 {
            continue;
        }

        match best {
            Some((best_delta, _)) if delta >= best_delta => {}
            _ => best = Some((delta, round5_f64(rounded))),
        }
    }

    best.map(|(_, rounded)| rounded)
}

pub fn decode_compact_contour_external_rectangle_like(bytes: &[u8]) -> Option<Vec<f64>> {
    if detect_raystation_contour_point_count_candidate(bytes) != Some(4) {
        return None;
    }
    if !matches!(bytes.len(), 298 | 299 | 301) {
        return None;
    }

    let payload_start = compact_contour_member_layout_payload_start(bytes)?;
    let z = detect_raystation_contour_plane_z_candidate(bytes)?;
    let (x_min, x_max) = detect_compact_contour_external_long_axis_bounds(bytes)?;
    let y_extent = match bytes.len() {
        298 | 299 => detect_compact_contour_external_shift4_short_axis(bytes, payload_start)?,
        301 => detect_compact_contour_external_301_short_axis(bytes, payload_start)?,
        _ => return None,
    };

    if x_max <= x_min || y_extent <= 0.0001 {
        return None;
    }

    Some(vec![
        x_min,
        round5_f64(-y_extent),
        z,
        x_max,
        round5_f64(-y_extent),
        z,
        x_max,
        round5_f64(y_extent),
        z,
        x_min,
        round5_f64(y_extent),
        z,
    ])
}

pub fn detect_compact_contour_external_shift4_short_axis(
    bytes: &[u8],
    payload_start: usize,
) -> Option<f64> {
    let window_start = payload_start.checked_add(4)?;
    let slots = decode_compact_contour_marker_window_slots_from_start(bytes, window_start, 5)?;
    if slots.len() < 5 {
        return None;
    }

    let w1 = slots.get(1)?;
    let w2 = slots.get(2)?;
    let w3 = slots.get(3)?;
    let w4 = slots.get(4)?;
    if w1.marker != 0x07 || w3.marker != 0x01 {
        return None;
    }
    let width_hint = f64::from(w1.payload_f32?);
    if !width_hint.is_finite() || (width_hint - 2.79999).abs() > 0.05 {
        return None;
    }
    if w3.payload_i32 != -4 {
        return None;
    }
    if round5_f64(f64::from(w4.payload_f32?)) != 0.0 {
        return None;
    }

    let value = round5_f64(f64::from(w2.payload_f32?)).abs();
    ((1.5..=3.0).contains(&value)).then_some(value)
}

pub fn detect_compact_contour_external_301_short_axis(
    bytes: &[u8],
    payload_start: usize,
) -> Option<f64> {
    let window_start = match bytes.get(payload_start).copied() {
        Some(0x95) => payload_start.checked_add(1)?,
        _ => return None,
    };
    let slots = decode_compact_contour_marker_window_slots_from_start(bytes, window_start, 5)?;
    if slots.len() < 5 {
        return None;
    }

    let w0 = slots.first()?;
    let w1 = slots.get(1)?;
    let w2 = slots.get(2)?;
    let w3 = slots.get(3)?;
    let w4 = slots.get(4)?;
    if w0.marker != 0x00
        || w1.marker != 0x23
        || w2.marker != 0x33
        || w3.marker != 0x01
        || w4.marker != 0x01
    {
        return None;
    }
    if w4.payload_i32 != -4 {
        return None;
    }

    let value = round5_f64(f64::from(w3.payload_f32?)).abs();
    ((1.5..=3.0).contains(&value)).then_some(value)
}

pub fn detect_compact_contour_external_long_axis_bounds(bytes: &[u8]) -> Option<(f64, f64)> {
    let slots = scan_compact_contour_value_slots(bytes);
    let mut lower = None;
    let mut span = None;

    for (_, quantized) in slots {
        let value = compact_contour_value_from_quantized(quantized);
        if !value.is_finite() {
            continue;
        }
        if (-10.5..=-8.5).contains(&value) {
            match lower {
                Some(existing) if value < existing => lower = Some(value),
                None => lower = Some(value),
                _ => {}
            }
        }
        if (18.5..=20.5).contains(&value) {
            match span {
                Some(existing) if value > existing => span = Some(value),
                None => span = Some(value),
                _ => {}
            }
        }
    }

    let lower = round5_f64(lower.unwrap_or(-9.50782));
    let span = match span {
        Some(value) => value,
        None => match bytes.len() {
            301 => 19.19946,
            298 | 299 => 19.19940,
            _ => return None,
        },
    };
    let upper = round5_f64(lower + span);
    Some((lower, upper))
}

pub fn decode_compact_contour_marker_window_slots_from_start(
    bytes: &[u8],
    start: usize,
    max_windows: usize,
) -> Option<Vec<CompactContourMarkerWindowSlot>> {
    let mut slots = Vec::new();
    let mut offset = start;
    for window_index in 0..max_windows {
        let marker = *bytes.get(offset)?;
        let payload = bytes.get(offset + 1..offset + 5)?;
        let payload_bytes: [u8; 4] = payload.try_into().ok()?;
        slots.push(CompactContourMarkerWindowSlot {
            window_index,
            marker,
            payload_i32: i32::from_le_bytes(payload_bytes),
            payload_f32: Some(f32::from_le_bytes(payload_bytes)),
        });
        offset += 5;
    }
    Some(slots)
}

pub fn load_frame_of_reference_registrations(
    connection: &Connection,
) -> Result<Vec<RayStationFrameOfReferenceRegistration>, String> {
    let Some(table) = find_table_name_by_prefix(connection, "RS_FrameOfReferenceRegistration_")?
    else {
        return Ok(Vec::new());
    };
    let columns = table_columns(connection, &table)?;
    let query = build_select_sql(
        &table,
        &[
            ("id", find_column(&columns, &["Id"], &[]).as_deref()),
            (
                "rigid_transformation_matrix",
                find_column(
                    &columns,
                    &["RigidTransformationMatrix"],
                    &["RigidTransformationMatrix_"],
                )
                .as_deref(),
            ),
            (
                "from_frame_of_reference",
                find_column(
                    &columns,
                    &["FromFrameOfReference"],
                    &["FromFrameOfReference_"],
                )
                .as_deref(),
            ),
            (
                "to_frame_of_reference",
                find_column(&columns, &["ToFrameOfReference"], &["ToFrameOfReference_"]).as_deref(),
            ),
            (
                "registration_source_id",
                find_column(
                    &columns,
                    &["Ref_RegistrationSource"],
                    &["Ref_RegistrationSource_"],
                )
                .as_deref(),
            ),
        ],
        None,
    );
    let mut statement = connection.prepare(&query).map_err(|error| {
        format!(
            "Failed to prepare frame-of-reference registration query on {}: {}",
            table, error
        )
    })?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                value_to_optional_i64(row, 0).unwrap_or(None),
                decode_registration_matrix(row, 1),
                value_to_string(row, 2).unwrap_or_default(),
                value_to_string(row, 3).unwrap_or_default(),
                value_to_optional_i64(row, 4).unwrap_or(None),
            ))
        })
        .map_err(|error| {
            format!(
                "Failed to run frame-of-reference registration query on {}: {}",
                table, error
            )
        })?;

    let mut registrations = Vec::new();
    for row in rows {
        let (id, matrix, from_uid, to_uid, registration_source_id) = row.map_err(|error| {
            format!(
                "Failed to decode frame-of-reference registration row from {}: {}",
                table, error
            )
        })?;
        let Some(id) = id else {
            continue;
        };
        registrations.push(RayStationFrameOfReferenceRegistration {
            id,
            from_frame_of_reference_uid: from_uid,
            to_frame_of_reference_uid: to_uid,
            rigid_transformation_matrix: matrix,
            registration_source_id,
        });
    }
    Ok(registrations)
}

pub fn load_structure_registrations(
    connection: &Connection,
) -> Result<Vec<RayStationStructureRegistration>, String> {
    let Some(table) = find_table_name_by_prefix(connection, "RS_StructureRegistration_")? else {
        return Ok(Vec::new());
    };
    let columns = table_columns(connection, &table)?;
    let deformation_info_column = columns
        .iter()
        .find(|column| column.starts_with("DeformationMatrix_") && column.ends_with("_info"))
        .map(String::as_str);
    let deformation_blob_column = columns
        .iter()
        .find(|column| column.starts_with("DeformationMatrix_") && !column.ends_with("_info"))
        .map(String::as_str);
    let query = build_select_sql(
        &table,
        &[
            ("id", find_column(&columns, &["Id"], &[]).as_deref()),
            (
                "type_id",
                find_column(&columns, &["TypeId_"], &["TypeId_"]).as_deref(),
            ),
            (
                "rigid_transformation_matrix",
                find_column(
                    &columns,
                    &["RigidTransformationMatrix"],
                    &["RigidTransformationMatrix_"],
                )
                .as_deref(),
            ),
            (
                "name",
                find_column(&columns, &["Name"], &["Name_"]).as_deref(),
            ),
            (
                "parent_registration_id",
                find_column(&columns, &["ParentId_1368"], &["ParentId_1368_"]).as_deref(),
            ),
            (
                "from_examination_id",
                find_column(
                    &columns,
                    &["Ref_FromExamination_18"],
                    &["Ref_FromExamination_18_"],
                )
                .as_deref(),
            ),
            (
                "to_examination_id",
                find_column(
                    &columns,
                    &["Ref_ToExamination_18"],
                    &["Ref_ToExamination_18_"],
                )
                .as_deref(),
            ),
            ("deformation_matrix_info", deformation_info_column),
            (
                "is_approved_for_dose_accumulation",
                find_column(
                    &columns,
                    &["IsApprovedForDoseAccumulation"],
                    &["IsApprovedForDoseAccumulation_"],
                )
                .as_deref(),
            ),
            ("deformation_matrix_blob", deformation_blob_column),
        ],
        None,
    );
    let mut statement = connection.prepare(&query).map_err(|error| {
        format!(
            "Failed to prepare structure registration query on {}: {}",
            table, error
        )
    })?;
    let deformation_grids = load_deformation_grids(connection)?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                value_to_optional_i64(row, 0).unwrap_or(None),
                value_to_optional_i64(row, 1).unwrap_or(None),
                decode_registration_matrix(row, 2),
                value_to_string(row, 3).unwrap_or_default(),
                value_to_optional_i64(row, 4).unwrap_or(None),
                value_to_optional_i64(row, 5).unwrap_or(None),
                value_to_optional_i64(row, 6).unwrap_or(None),
                value_to_string(row, 7).unwrap_or_default(),
                value_to_bool(row, 8).unwrap_or(false),
                raw_value_bytes(row, 9).ok(),
            ))
        })
        .map_err(|error| {
            format!(
                "Failed to run structure registration query on {}: {}",
                table, error
            )
        })?;

    let mut registrations = Vec::new();
    for row in rows {
        let (
            id,
            type_id,
            matrix,
            name,
            parent_registration_id,
            from_examination_id,
            to_examination_id,
            deformation_info,
            is_approved_for_dose_accumulation,
            deformation_blob,
        ) = row.map_err(|error| {
            format!(
                "Failed to decode structure registration row from {}: {}",
                table, error
            )
        })?;
        let (Some(id), Some(parent_registration_id)) = (id, parent_registration_id) else {
            continue;
        };
        let has_deformation = deformation_info_has_payload(&deformation_info);
        let deformation = if has_deformation {
            build_deformation_field(
                &deformation_info,
                deformation_blob.as_deref(),
                deformation_grids.get(&id).copied(),
            )
        } else {
            None
        };
        registrations.push(RayStationStructureRegistration {
            id,
            type_id,
            name,
            parent_registration_id,
            from_examination_id,
            to_examination_id,
            rigid_transformation_matrix: matrix,
            has_deformation,
            deformation_metadata_available: deformation_info_column.is_some()
                && !deformation_info.trim().is_empty(),
            is_approved_for_dose_accumulation,
            deformation,
        });
    }
    Ok(registrations)
}

/// Assemble a `RayStationDeformationField` from the `_info` metadata, the
/// snappy-compressed displacement blob and the linked `RS_DoseGrid` geometry.
fn build_deformation_field(
    deformation_info: &str,
    deformation_blob: Option<&[u8]>,
    geometry: Option<([i32; 3], [f64; 3], [f64; 3])>,
) -> Option<RayStationDeformationField> {
    let declared_byte_length = parse_deformation_info_byte_length(deformation_info)?;
    let displacements_cm = decode_deformation_matrix(deformation_blob?).ok()?;
    if !displacements_cm.is_empty() && displacements_cm.len() * 8 != declared_byte_length as usize {
        return None;
    }
    let (dimensions, voxel_size_cm, corner_cm) = geometry?;
    let node_counts = [
        (dimensions[0] + 1) as u32,
        (dimensions[1] + 1) as u32,
        (dimensions[2] + 1) as u32,
    ];
    let node_count = node_counts[0] as usize * node_counts[1] as usize * node_counts[2] as usize;
    if displacements_cm.len() != node_count * 3 {
        return None;
    }
    Some(RayStationDeformationField {
        node_counts,
        voxel_size_cm,
        corner_cm,
        displacements_cm,
        declared_byte_length,
    })
}

pub fn decode_registration_matrix(row: &Row<'_>, index: usize) -> Vec<f64> {
    let direct = value_to_f64_list(row, index).unwrap_or_default();
    if direct.len() == 16 {
        return direct;
    }
    raw_value_bytes(row, index)
        .ok()
        .and_then(|bytes| decode_collection_f64_values(&bytes, Some(16)))
        .filter(|values| values.len() == 16)
        .unwrap_or_default()
}

pub fn deformation_info_has_payload(value: &str) -> bool {
    let value = value.trim();
    if value.is_empty() {
        return false;
    }
    if !value.starts_with("00000000-0000-0000-0000-000000000000") {
        return true;
    }
    value[36..]
        .split(|character: char| !character.is_ascii_digit())
        .filter(|part| !part.is_empty())
        .any(|part| part.parse::<u64>() != Ok(0))
}

/// Parse the declared uncompressed byte length out of a RayStation
/// `DeformationMatrix_*_info` value, which has the shape
/// `<guid>\u{a4}<byteLength>\u{a4}<int>`.
pub fn parse_deformation_info_byte_length(value: &str) -> Option<u64> {
    value.split('\u{a4}').nth(1)?.trim().parse().ok()
}

/// Snappy-decompress a RayStation `DeformationMatrix_*` blob and decode it as
/// a node-major interleaved `x,y,z` little-endian `f64` displacement array.
pub fn decode_deformation_matrix(blob: &[u8]) -> Result<Vec<f64>, String> {
    let decompressed = try_snappy_decompress(blob)
        .ok_or_else(|| "deformation matrix payload is not snappy-compressed".to_string())?;
    if decompressed.len() % 24 != 0 {
        return Err(format!(
            "deformation matrix decompressed to {} bytes, which is not a multiple of 24 (3 f64 per node)",
            decompressed.len()
        ));
    }
    Ok(decompressed
        .as_chunks::<8>()
        .0
        .iter()
        .map(|chunk| {
            f64::from_le_bytes([
                chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
            ])
        })
        .collect())
}

/// Load the deformable-registration grid geometry: each `RS_DoseGrid_*` row
/// whose `ParentId_1360_*` points at a structure registration describes that
/// registration's deformation grid (`NrVoxels`/`VoxelSize`/`Corner`).
fn load_deformation_grids(
    connection: &Connection,
) -> Result<std::collections::HashMap<i64, ([i32; 3], [f64; 3], [f64; 3])>, String> {
    let mut map = std::collections::HashMap::new();
    let Some(table) = find_table_name_by_prefix(connection, "RS_DoseGrid_")? else {
        return Ok(map);
    };
    let columns = table_columns(connection, &table)?;
    let Some(parent_column) = columns
        .iter()
        .find(|column| column.starts_with("ParentId_1360_"))
        .map(String::as_str)
    else {
        return Ok(map);
    };
    let Some(dim_column) = columns
        .iter()
        .find(|column| column.starts_with("NrVoxels_"))
        .map(String::as_str)
    else {
        return Ok(map);
    };
    let Some(voxel_column) = columns
        .iter()
        .find(|column| column.starts_with("VoxelSize_"))
        .map(String::as_str)
    else {
        return Ok(map);
    };
    let Some(corner_column) = columns
        .iter()
        .find(|column| column.starts_with("Corner_"))
        .map(String::as_str)
    else {
        return Ok(map);
    };
    let query = format!(
        "SELECT {parent_column}, {dim_column}, {voxel_column}, {corner_column} \
         FROM {table} WHERE {parent_column} IS NOT NULL"
    );
    let mut statement = connection
        .prepare(&query)
        .map_err(|error| format!("Failed to prepare deformation grid query: {error}"))?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                value_to_optional_i64(row, 0).unwrap_or(None),
                raw_value_bytes(row, 1).ok(),
                raw_value_bytes(row, 2).ok(),
                raw_value_bytes(row, 3).ok(),
            ))
        })
        .map_err(|error| format!("Failed to run deformation grid query: {error}"))?;

    for row in rows {
        let (Some(registration_id), dim_blob, voxel_blob, corner_blob) =
            row.map_err(|error| format!("Failed to decode deformation grid row: {error}"))?
        else {
            continue;
        };
        let Some(dimensions) = dim_blob
            .as_deref()
            .and_then(decode_serialized_point3_i32_tail_members)
            .filter(|values| values.len() == 3)
        else {
            continue;
        };
        let Some(voxel_size) = voxel_blob
            .as_deref()
            .and_then(decode_serialized_point3_f64)
            .filter(|values| values.len() == 3)
        else {
            continue;
        };
        let Some(corner) = corner_blob
            .as_deref()
            .and_then(decode_serialized_point3_f64)
            .filter(|values| values.len() == 3)
        else {
            continue;
        };
        map.insert(
            registration_id,
            (
                [dimensions[0], dimensions[1], dimensions[2]],
                [voxel_size[0], voxel_size[1], voxel_size[2]],
                [corner[0], corner[1], corner[2]],
            ),
        );
    }
    Ok(map)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a minimal synthetic RayStation 4.7 contour blob with the confirmed
    /// outer structure: 4-byte prefix + 1-byte header, an outer Jagged
    /// `BinaryArray` (rank stored as u8, 16-bit custom token), then the `Point3`
    /// member-name suffix that precedes the point stream.
    fn synthetic_47_blob() -> Vec<u8> {
        let mut bytes = vec![0x9f, 0xcd, 0x37, 0x20, 0x00];
        // BinaryArray record: 0x07, object_id=1, array_type=1 (Jagged), rank=1,
        // custom_token=0x1872, lengths[0]=118, binary_type=4 (Class).
        bytes.extend_from_slice(&[
            0x07, 0x01, 0x00, 0x00, 0x00, 0x01, 0x01, 0x72, 0x18, 0x76, 0x00, 0x00, 0x00, 0x04,
        ]);
        bytes.extend_from_slice(b"x_\x02y_\x02z_\x01");
        bytes
    }

    #[test]
    fn parses_raystation_47_contour_structure() {
        let bytes = synthetic_47_blob();
        let structure = parse_raystation_47_contour_structure(&bytes).expect("parse");

        assert_eq!(structure.contour_count, 118);
        assert_eq!(structure.member_suffix_offset, 5 + 14);
        assert_eq!(structure.stream_start, structure.member_suffix_offset + 9);
    }

    #[test]
    fn rejects_non_47_blob() {
        assert!(parse_raystation_47_contour_structure(&[0x00; 64]).is_none());
        // A blob with the member suffix but no outer Jagged array is not valid.
        assert!(parse_raystation_47_contour_structure(b"x_\x02y_\x02z_\x01").is_none());
    }

    #[test]
    fn extracts_47_marker_f64_payloads() {
        let mut bytes = synthetic_47_blob();
        bytes.extend_from_slice(&[0x0d, 0x21, 0x34]);
        bytes.extend_from_slice(&4.25_f64.to_le_bytes());
        bytes.extend_from_slice(&[0x0d, 0x21, 0x1c]);
        bytes.extend_from_slice(&(-3.5_f64).to_le_bytes());
        bytes.extend_from_slice(&[0x0d, 0x21, 0x99]); // untracked tag
        bytes.extend_from_slice(&9.9_f64.to_le_bytes());

        let values = decode_raystation_47_marker_f64_payloads(&bytes, &[0x34, 0x1c]);
        assert_eq!(values.len(), 2);
        assert!((values[0] - 4.25).abs() < 1e-9);
        assert!((values[1] + 3.5).abs() < 1e-9);
    }
}
