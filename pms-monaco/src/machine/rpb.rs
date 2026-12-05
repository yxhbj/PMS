use std::collections::BTreeMap;

use super::common::{
    decode_text, finite_count, parse_finite, parse_key_value, require_suffix,
    single_metadata_value, ResultContext,
};
use super::{
    LoadedMonacoMachineArchive, MonacoPencilBeamNamedTable, MonacoPencilBeamOffsetTable,
    MonacoPencilBeamReference, MonacoPencilBeamSection, RPB_FORMAT,
};

pub(super) fn parse_pencil_beam_reference(
    archive: &LoadedMonacoMachineArchive,
) -> Result<MonacoPencilBeamReference, String> {
    let (path, bytes) = require_suffix(archive, "/MonPB/linac.RPB")?;
    let text = decode_text(path, bytes)?;
    let lines = text.lines().map(str::trim).collect::<Vec<_>>();
    ensure!(
        lines.first().copied() == Some(RPB_FORMAT),
        "Monaco RPB member {path} has an unsupported format marker"
    );
    let first_section = lines
        .iter()
        .position(|line| line.starts_with("SectionFieldSize="))
        .ctx(|| "Monaco RPB member has no field-size sections".to_string())?;
    let mut metadata = BTreeMap::new();
    for line in &lines[1..first_section] {
        if line.is_empty() {
            continue;
        }
        let (key, value) = line
            .split_once('=')
            .ctx(|| format!("Monaco RPB member {path} has invalid metadata line"))?;
        ensure!(
            metadata
                .insert(
                    key.to_string(),
                    value
                        .split(',')
                        .map(|token| parse_finite(token.trim(), path))
                        .collect::<Result<Vec<_>, String>>()?,
                )
                .is_none(),
            "Monaco RPB member {path} repeats metadata {key}"
        );
    }
    let table_length = finite_count(single_metadata_value(&metadata, "TableLength", path)?, path)?;
    let declared_fields = metadata
        .get("FieldSizes")
        .ctx(|| "Monaco RPB metadata requires FieldSizes".to_string())?;
    let declared_offsets = metadata
        .get("Offsets")
        .ctx(|| "Monaco RPB metadata requires Offsets".to_string())?;
    let named_table_order = [
        "PrimaryX",
        "PrimaryY",
        "SecondaryX",
        "SecondaryY",
        "PrimarySecondaryRatio",
    ];
    let mut cursor = first_section;
    let mut sections = Vec::with_capacity(declared_fields.len());
    for declared_field_size in declared_fields {
        skip_empty_lines(&lines, &mut cursor);
        ensure!(
            cursor < lines.len(),
            "Monaco RPB member {path} is missing a declared field section"
        );
        let field_size_native = parse_key_value(lines[cursor], "SectionFieldSize", path)?;
        ensure!(
            field_size_native == *declared_field_size,
            "Monaco RPB member {path} expected field section {declared_field_size}, found {field_size_native}"
        );
        cursor += 1;
        let expected_offsets = declared_offsets
            .iter()
            .copied()
            .filter(|offset| *offset * 2.0 < field_size_native)
            .collect::<Vec<_>>();
        let mut offset_tables = Vec::with_capacity(expected_offsets.len());
        for expected_offset in &expected_offsets {
            skip_empty_lines(&lines, &mut cursor);
            ensure!(
                cursor < lines.len(),
                "Monaco RPB member {path} field {field_size_native} is missing offset table {expected_offset}"
            );
            let offset_native = parse_key_value(lines[cursor], "TPRListOffset", path)?;
            ensure!(
                offset_native == *expected_offset,
                "Monaco RPB member {path} field {field_size_native} expected offset {expected_offset}, found {offset_native}"
            );
            cursor += 1;
            let values_native = parse_table_values(
                &lines,
                &mut cursor,
                table_length,
                path,
                &format!("field {field_size_native} offset {offset_native}"),
            )?;
            offset_tables.push(MonacoPencilBeamOffsetTable {
                offset_native,
                values_native,
            });
        }
        let mut named_tables = Vec::with_capacity(named_table_order.len());
        for expected_name in named_table_order {
            skip_empty_lines(&lines, &mut cursor);
            ensure!(
                lines.get(cursor).copied() == Some(expected_name),
                "Monaco RPB member {path} field {field_size_native} expected named table {expected_name}"
            );
            cursor += 1;
            let values_native = parse_table_values(
                &lines,
                &mut cursor,
                table_length,
                path,
                &format!("field {field_size_native} named table {expected_name}"),
            )?;
            named_tables.push(MonacoPencilBeamNamedTable {
                name: expected_name.to_string(),
                values_native,
            });
        }
        skip_empty_lines(&lines, &mut cursor);
        ensure!(
            lines.get(cursor).copied() == Some("EndSection"),
            "Monaco RPB member {path} field {field_size_native} is missing EndSection"
        );
        cursor += 1;
        sections.push(MonacoPencilBeamSection {
            field_size_native,
            offset_tables,
            named_tables,
        });
    }
    skip_empty_lines(&lines, &mut cursor);
    ensure!(
        cursor == lines.len(),
        "Monaco RPB member {path} contains unparsed data after its declared sections"
    );
    Ok(MonacoPencilBeamReference {
        member_path: path.to_string(),
        format_marker: RPB_FORMAT.to_string(),
        metadata_native: metadata,
        table_length,
        sections,
        role: "monaco-pencil-beam-reference-dose-table".to_string(),
        monte_carlo_source_input: false,
    })
}

fn parse_table_values(
    lines: &[&str],
    cursor: &mut usize,
    table_length: usize,
    path: &str,
    label: &str,
) -> Result<Vec<f64>, String> {
    let mut values = Vec::with_capacity(table_length);
    while values.len() < table_length && *cursor < lines.len() {
        let line = lines[*cursor];
        ensure!(
            !line.contains('=') && !line.chars().any(char::is_alphabetic),
            "Monaco RPB member {path} {label} ended before {table_length} values"
        );
        for token in line
            .split(|character: char| character == ',' || character.is_ascii_whitespace())
            .filter(|token| !token.is_empty())
        {
            values.push(parse_finite(token, path)?);
        }
        *cursor += 1;
    }
    ensure!(
        values.len() == table_length,
        "Monaco RPB member {path} {label} has {} values; expected {table_length}",
        values.len()
    );
    Ok(values)
}

fn skip_empty_lines(lines: &[&str], cursor: &mut usize) {
    while *cursor < lines.len() && lines[*cursor].is_empty() {
        *cursor += 1;
    }
}
