//! RayStation SQLite row-value and SQL-string helpers.
//!
//! Pure rusqlite row/value decoding primitives shared by the RayStation SQLite
//! payload parsers. No snappy, binary-formatter, DICOM, or CLI dependency.

use rusqlite::types::ValueRef;
use rusqlite::{Connection, Row};

use crate::model::trim_float;

pub fn list_table_names(connection: &Connection) -> Result<Vec<String>, String> {
    let mut statement = connection
        .prepare(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
        )
        .map_err(|error| format!("Failed to prepare sqlite_master table listing: {}", error))?;
    let rows = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(|error| format!("Failed to query sqlite_master table listing: {}", error))?;
    let mut tables = Vec::new();
    for row in rows {
        tables.push(
            row.map_err(|error| {
                format!("Failed to decode sqlite_master table listing: {}", error)
            })?,
        );
    }
    Ok(tables)
}

pub fn find_table_name_by_prefix(
    connection: &Connection,
    prefix: &str,
) -> Result<Option<String>, String> {
    let tables = list_table_names(connection)?;
    Ok(tables.into_iter().find(|table| table.starts_with(prefix)))
}

pub fn table_columns(connection: &Connection, table: &str) -> Result<Vec<String>, String> {
    let query = format!(
        "SELECT name FROM pragma_table_info({})",
        sql_text_literal(table)
    );
    let mut statement = connection.prepare(&query).map_err(|error| {
        format!(
            "Failed to prepare pragma_table_info for {}: {}",
            table, error
        )
    })?;
    let rows = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(|error| format!("Failed to query pragma_table_info for {}: {}", table, error))?;
    let mut columns = Vec::new();
    for row in rows {
        columns.push(row.map_err(|error| {
            format!(
                "Failed to decode pragma_table_info row for {}: {}",
                table, error
            )
        })?);
    }
    Ok(columns)
}

pub fn find_column(columns: &[String], exact: &[&str], prefixes: &[&str]) -> Option<String> {
    for name in columns {
        if exact
            .iter()
            .any(|candidate| name.eq_ignore_ascii_case(candidate))
        {
            return Some(name.clone());
        }
    }

    for name in columns {
        let lower_name = name.to_ascii_lowercase();
        if lower_name.ends_with("_info") {
            continue;
        }
        if prefixes
            .iter()
            .any(|prefix| lower_name.starts_with(&prefix.to_ascii_lowercase()))
        {
            return Some(name.clone());
        }
    }

    for name in columns {
        if prefixes.iter().any(|prefix| {
            name.to_ascii_lowercase()
                .starts_with(&prefix.to_ascii_lowercase())
        }) {
            return Some(name.clone());
        }
    }

    None
}

pub fn build_select_sql(
    table: &str,
    columns: &[(&str, Option<&str>)],
    limit: Option<usize>,
) -> String {
    let select_columns = columns
        .iter()
        .map(|(alias, column)| match column {
            Some(column) => format!("{} AS {}", sql_identifier(column), sql_identifier(alias)),
            None => format!("NULL AS {}", sql_identifier(alias)),
        })
        .collect::<Vec<_>>()
        .join(", ");
    match limit {
        Some(limit) => format!(
            "SELECT {} FROM {} LIMIT {}",
            select_columns,
            sql_identifier(table),
            limit
        ),
        None => format!("SELECT {} FROM {}", select_columns, sql_identifier(table)),
    }
}

pub fn sql_identifier(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "\"\""))
}

fn sql_text_literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

pub fn value_to_string(row: &Row<'_>, index: usize) -> Result<String, String> {
    let value = row
        .get_ref(index)
        .map_err(|error| format!("Failed to read SQLite value at column {}: {}", index, error))?;
    Ok(match value {
        ValueRef::Null => String::new(),
        ValueRef::Integer(number) => number.to_string(),
        ValueRef::Real(number) => trim_float(number),
        ValueRef::Text(bytes) => String::from_utf8_lossy(bytes).trim().to_string(),
        ValueRef::Blob(_) => String::new(),
    })
}

pub fn value_to_optional_i64(row: &Row<'_>, index: usize) -> Result<Option<i64>, String> {
    let value = row
        .get_ref(index)
        .map_err(|error| format!("Failed to read SQLite value at column {}: {}", index, error))?;
    Ok(match value {
        ValueRef::Null => None,
        ValueRef::Integer(number) => Some(number),
        ValueRef::Real(number) => Some(number.round() as i64),
        ValueRef::Text(bytes) => String::from_utf8_lossy(bytes).trim().parse::<i64>().ok(),
        ValueRef::Blob(_) => None,
    })
}

pub fn value_to_exact_optional_i64(row: &Row<'_>, index: usize) -> Result<Option<i64>, String> {
    const MAX_EXACT_F64_INTEGER: f64 = 9_007_199_254_740_991.0;

    let value = row
        .get_ref(index)
        .map_err(|error| format!("Failed to read SQLite value at column {}: {}", index, error))?;
    Ok(match value {
        ValueRef::Null => None,
        ValueRef::Integer(number) => Some(number),
        ValueRef::Real(number)
            if number.is_finite()
                && number.fract() == 0.0
                && number.abs() <= MAX_EXACT_F64_INTEGER =>
        {
            Some(number as i64)
        }
        ValueRef::Text(bytes) => String::from_utf8_lossy(bytes).trim().parse::<i64>().ok(),
        ValueRef::Real(_) | ValueRef::Blob(_) => None,
    })
}

pub fn value_to_optional_f64(row: &Row<'_>, index: usize) -> Result<Option<f64>, String> {
    let value = row
        .get_ref(index)
        .map_err(|error| format!("Failed to read SQLite value at column {}: {}", index, error))?;
    Ok(match value {
        ValueRef::Null => None,
        ValueRef::Integer(number) => Some(number as f64),
        ValueRef::Real(number) => Some(number),
        ValueRef::Text(bytes) => String::from_utf8_lossy(bytes).trim().parse::<f64>().ok(),
        ValueRef::Blob(_) => None,
    })
}

pub fn value_to_bool(row: &Row<'_>, index: usize) -> Result<bool, String> {
    let value = row
        .get_ref(index)
        .map_err(|error| format!("Failed to read SQLite value at column {}: {}", index, error))?;
    Ok(match value {
        ValueRef::Null => false,
        ValueRef::Integer(number) => number != 0,
        ValueRef::Real(number) => number != 0.0,
        ValueRef::Text(bytes) => {
            let text = String::from_utf8_lossy(bytes);
            let trimmed = text.trim();
            trimmed == "1" || trimmed.eq_ignore_ascii_case("true")
        }
        ValueRef::Blob(_) => false,
    })
}

pub fn value_to_i64_list(row: &Row<'_>, index: usize) -> Result<Vec<i64>, String> {
    let value = row
        .get_ref(index)
        .map_err(|error| format!("Failed to read SQLite value at column {}: {}", index, error))?;
    Ok(match value {
        ValueRef::Null => Vec::new(),
        ValueRef::Integer(number) => vec![number],
        ValueRef::Real(number) => vec![number.round() as i64],
        ValueRef::Text(bytes) => parse_numeric_tokens(&String::from_utf8_lossy(bytes))
            .into_iter()
            .map(|value| value.round() as i64)
            .collect(),
        ValueRef::Blob(bytes) => parse_i64_blob(bytes).unwrap_or_default(),
    })
}

pub fn value_to_f64_list(row: &Row<'_>, index: usize) -> Result<Vec<f64>, String> {
    let value = row
        .get_ref(index)
        .map_err(|error| format!("Failed to read SQLite value at column {}: {}", index, error))?;
    Ok(match value {
        ValueRef::Null => Vec::new(),
        ValueRef::Integer(number) => vec![number as f64],
        ValueRef::Real(number) => vec![number],
        ValueRef::Text(bytes) => parse_numeric_tokens(&String::from_utf8_lossy(bytes)),
        ValueRef::Blob(bytes) => parse_f64_blob(bytes).unwrap_or_default(),
    })
}

pub fn raw_value_bytes(row: &Row<'_>, index: usize) -> Result<Vec<u8>, String> {
    let value = row
        .get_ref(index)
        .map_err(|error| format!("Failed to read SQLite value at column {}: {}", index, error))?;
    Ok(match value {
        ValueRef::Null => Vec::new(),
        ValueRef::Integer(number) => number.to_le_bytes().to_vec(),
        ValueRef::Real(number) => number.to_le_bytes().to_vec(),
        ValueRef::Text(bytes) => bytes.to_vec(),
        ValueRef::Blob(bytes) => bytes.to_vec(),
    })
}

pub fn parse_numeric_tokens(text: &str) -> Vec<f64> {
    text.chars()
        .map(|ch| match ch {
            '0'..='9' | '.' | '-' | '+' | 'e' | 'E' => ch,
            _ => ' ',
        })
        .collect::<String>()
        .split_whitespace()
        .filter_map(|token| token.parse::<f64>().ok())
        .collect()
}

pub fn parse_i64_blob(bytes: &[u8]) -> Option<Vec<i64>> {
    if bytes.is_empty() {
        return Some(Vec::new());
    }
    if bytes.len().is_multiple_of(4) {
        let values = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|chunk| i32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) as i64)
            .collect::<Vec<_>>();
        if plausible_i64_values(&values) {
            return Some(values);
        }
    }
    if bytes.len().is_multiple_of(8) {
        let values = bytes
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

pub fn parse_f64_blob(bytes: &[u8]) -> Option<Vec<f64>> {
    if bytes.is_empty() {
        return Some(Vec::new());
    }
    if bytes.len().is_multiple_of(8) {
        let little_endian = bytes
            .as_chunks::<8>()
            .0
            .iter()
            .map(|chunk| {
                f64::from_le_bytes([
                    chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
                ])
            })
            .collect::<Vec<_>>();
        if plausible_f64_values(&little_endian) {
            return Some(little_endian);
        }

        let big_endian = bytes
            .as_chunks::<8>()
            .0
            .iter()
            .map(|chunk| {
                f64::from_be_bytes([
                    chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
                ])
            })
            .collect::<Vec<_>>();
        if plausible_f64_values(&big_endian) {
            return Some(big_endian);
        }
    }
    if bytes.len().is_multiple_of(4) {
        let float32 = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|chunk| f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) as f64)
            .collect::<Vec<_>>();
        if plausible_f64_values(&float32) {
            return Some(float32);
        }
    }
    None
}

pub fn plausible_i64_values(values: &[i64]) -> bool {
    !values.is_empty() && values.iter().all(|value| (0..=1_000_000).contains(value))
}

pub fn plausible_i32_values(values: &[i32]) -> bool {
    !values.is_empty() && values.iter().all(|value| (0..=1_000_000).contains(value))
}

pub fn plausible_f64_values(values: &[f64]) -> bool {
    !values.is_empty()
        && values
            .iter()
            .all(|value| value.is_finite() && value.abs() <= 1_000_000.0)
}
