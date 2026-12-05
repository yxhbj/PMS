//! RayStation ROI contour loading and decoding orchestration.

use std::collections::HashMap;

use rusqlite::Connection;

use crate::model::{RayStationContourDecodeMode, RayStationRoiContour};
use crate::sqlite::{
    build_select_sql, find_column, find_table_name_by_prefix, raw_value_bytes, table_columns,
    value_to_bool, value_to_optional_i64, value_to_string,
};
use crate::sqlite_load::{decode_raystation_contours, raystation_contour_source_diagnostics};

pub(crate) struct PoiGeometry {
    pub structure_set_reference: String,
    pub roi_reference: String,
    pub contour: RayStationRoiContour,
}

fn append_decoded_raystation_contour(
    contours_by_roi: &mut HashMap<String, Vec<(i64, RayStationRoiContour)>>,
    roi_id: &str,
    contour_id: i64,
    contour_bytes: Vec<u8>,
    line_type: String,
    is_closed: bool,
) {
    if contour_bytes.is_empty() {
        return;
    }
    let Some(decoded_contours) = decode_raystation_contours(&contour_bytes, roi_id) else {
        return;
    };
    let source_diagnostics = raystation_contour_source_diagnostics(&contour_bytes);
    for decoded in decoded_contours {
        let points_mm = decoded.points_mm;
        if points_mm.len() < 3 || points_mm.len() % 3 != 0 {
            continue;
        }
        let contour_is_closed = is_closed && points_mm.len() > 3;
        let source_point_count = if decoded.decode_mode == RayStationContourDecodeMode::SourcePoint3
        {
            Some(points_mm.len() / 3)
        } else {
            source_diagnostics.point_count
        };
        contours_by_roi
            .entry(roi_id.to_string())
            .or_default()
            .push((
                contour_id,
                RayStationRoiContour {
                    points_mm,
                    line_type: line_type.clone(),
                    is_closed: contour_is_closed,
                    decode_mode: decoded.decode_mode,
                    source_point_count,
                    source_slot_count: source_diagnostics.slot_count,
                    source_byte_len: source_diagnostics.byte_len,
                    source_family_signature: source_diagnostics.family_signature.clone(),
                },
            ));
    }
}

pub(crate) fn load_poi_geometries(connection: &Connection) -> Result<Vec<PoiGeometry>, String> {
    let Some(table) = find_table_name_by_prefix(connection, "RS_PoiGeometry_")? else {
        return Ok(Vec::new());
    };
    let columns = table_columns(connection, &table)?;
    let query = build_select_sql(
        &table,
        &[
            (
                "structure_set_reference",
                find_column(&columns, &[], &["ParentId_33_"]).as_deref(),
            ),
            (
                "roi_reference",
                find_column(&columns, &[], &["Ref_OfPoi_"]).as_deref(),
            ),
            (
                "point",
                find_column(&columns, &["Point"], &["Point_"]).as_deref(),
            ),
        ],
        None,
    );
    let mut statement = connection
        .prepare(&query)
        .map_err(|error| format!("Failed to prepare POI geometry query on {table}: {error}"))?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                value_to_string(row, 0).unwrap_or_default(),
                value_to_string(row, 1).unwrap_or_default(),
                raw_value_bytes(row, 2).unwrap_or_default(),
            ))
        })
        .map_err(|error| format!("Failed to run POI geometry query on {table}: {error}"))?;
    let mut geometries = Vec::new();
    for row in rows {
        let (structure_set_reference, roi_reference, point_bytes) = row
            .map_err(|error| format!("Failed to decode POI geometry row from {table}: {error}"))?;
        if structure_set_reference.is_empty() || roi_reference.is_empty() {
            continue;
        }
        let Some(mut points) = super::point3_contours::decode_source_point3_contours(&point_bytes)
        else {
            continue;
        };
        if points.len() != 1 || points[0].points_mm.len() != 3 {
            continue;
        }
        let point = points.pop().unwrap();
        geometries.push(PoiGeometry {
            structure_set_reference,
            roi_reference,
            contour: RayStationRoiContour {
                points_mm: point.points_mm,
                line_type: "Point".to_string(),
                is_closed: false,
                decode_mode: point.decode_mode,
                source_point_count: Some(1),
                source_slot_count: None,
                source_byte_len: point_bytes.len(),
                source_family_signature: "source-point3-point".to_string(),
            },
        });
    }
    Ok(geometries)
}

pub fn load_roi_contours(
    connection: &Connection,
    roi_geometry_to_roi: &HashMap<String, String>,
) -> Result<HashMap<String, Vec<RayStationRoiContour>>, String> {
    if roi_geometry_to_roi.is_empty() {
        return Ok(HashMap::new());
    }

    let Some(shape_table) = find_table_name_by_prefix(connection, "RS_Shape_")? else {
        return Ok(HashMap::new());
    };
    let shape_columns = table_columns(connection, &shape_table)?;
    let shape_query = build_select_sql(
        &shape_table,
        &[
            ("id", find_column(&shape_columns, &["Id"], &[]).as_deref()),
            (
                "roi_geometry_parent",
                find_column(&shape_columns, &[], &["ParentId_35_"]).as_deref(),
            ),
            (
                "inline_contours",
                find_column(&shape_columns, &[], &["Contours_617_"]).as_deref(),
            ),
            (
                "inline_line_type",
                find_column(&shape_columns, &[], &["LineType_617_"]).as_deref(),
            ),
            (
                "inline_is_closed",
                find_column(&shape_columns, &[], &["IsClosed_617_"]).as_deref(),
            ),
        ],
        None,
    );
    let mut shape_statement = connection.prepare(&shape_query).map_err(|error| {
        format!(
            "Failed to prepare shape query on {}: {}",
            shape_table, error
        )
    })?;
    let shape_rows = shape_statement
        .query_map([], |row| {
            Ok((
                value_to_string(row, 0).unwrap_or_default(),
                value_to_string(row, 1).unwrap_or_default(),
                raw_value_bytes(row, 2).unwrap_or_default(),
                value_to_string(row, 3).unwrap_or_default(),
                value_to_bool(row, 4).unwrap_or(false),
            ))
        })
        .map_err(|error| format!("Failed to run shape query on {}: {}", shape_table, error))?;

    let mut shape_to_roi = HashMap::new();
    let mut inline_contours = Vec::new();
    for row in shape_rows {
        let (shape_id, roi_geometry_parent, contour_bytes, line_type, is_closed) =
            row.map_err(|error| {
                format!("Failed to decode shape row from {}: {}", shape_table, error)
            })?;
        if shape_id.trim().is_empty() || roi_geometry_parent.trim().is_empty() {
            continue;
        }
        let Some(roi_id) = roi_geometry_to_roi.get(&roi_geometry_parent) else {
            continue;
        };
        shape_to_roi.insert(shape_id, roi_id.clone());
        if !contour_bytes.is_empty() {
            inline_contours.push((roi_id.clone(), contour_bytes, line_type, is_closed));
        }
    }
    if shape_to_roi.is_empty() {
        return Ok(HashMap::new());
    }

    let mut contours_by_roi = HashMap::<String, Vec<(i64, RayStationRoiContour)>>::new();
    for (inline_index, (roi_id, contour_bytes, line_type, is_closed)) in
        inline_contours.into_iter().enumerate()
    {
        append_decoded_raystation_contour(
            &mut contours_by_roi,
            &roi_id,
            -(inline_index as i64 + 1),
            contour_bytes,
            line_type,
            is_closed,
        );
    }

    if let Some(contour_table) = find_table_name_by_prefix(connection, "RS_Contour_")? {
        let contour_columns = table_columns(connection, &contour_table)?;
        let contour_query = build_select_sql(
            &contour_table,
            &[
                ("id", find_column(&contour_columns, &["Id"], &[]).as_deref()),
                (
                    "contour_data",
                    find_column(&contour_columns, &[], &["ContourData_"]).as_deref(),
                ),
                (
                    "line_type",
                    find_column(&contour_columns, &[], &["LineType_"]).as_deref(),
                ),
                (
                    "is_closed",
                    find_column(&contour_columns, &[], &["IsClosed_"]).as_deref(),
                ),
                (
                    "shape_parent",
                    find_column(&contour_columns, &[], &["ParentId_617_"]).as_deref(),
                ),
            ],
            None,
        );
        let mut contour_statement = connection.prepare(&contour_query).map_err(|error| {
            format!(
                "Failed to prepare contour query on {}: {}",
                contour_table, error
            )
        })?;
        let contour_rows = contour_statement
            .query_map([], |row| {
                Ok((
                    value_to_optional_i64(row, 0)
                        .unwrap_or(None)
                        .unwrap_or_default(),
                    raw_value_bytes(row, 1).unwrap_or_default(),
                    value_to_string(row, 2).unwrap_or_default(),
                    value_to_bool(row, 3).unwrap_or(false),
                    value_to_string(row, 4).unwrap_or_default(),
                ))
            })
            .map_err(|error| {
                format!(
                    "Failed to run contour query on {}: {}",
                    contour_table, error
                )
            })?;

        for row in contour_rows {
            let (contour_id, contour_bytes, line_type, is_closed, shape_parent) =
                row.map_err(|error| {
                    format!(
                        "Failed to decode contour row from {}: {}",
                        contour_table, error
                    )
                })?;
            if contour_bytes.is_empty() || shape_parent.trim().is_empty() {
                continue;
            }
            let Some(roi_id) = shape_to_roi.get(&shape_parent) else {
                continue;
            };
            append_decoded_raystation_contour(
                &mut contours_by_roi,
                roi_id,
                contour_id,
                contour_bytes,
                line_type,
                is_closed,
            );
        }
    }

    Ok(contours_by_roi
        .into_iter()
        .map(|(roi_id, mut contours)| {
            contours.sort_by(|left, right| left.0.cmp(&right.0));
            (
                roi_id,
                contours.into_iter().map(|(_, contour)| contour).collect(),
            )
        })
        .collect())
}
