//! Counted display settings at the end of the observed PatientData stream.
//! Persisted UI state is not clinical model selection or approval.

use std::collections::HashSet;

use serde::Serialize;

use crate::serialization::Reader;

const MAX_CHILDREN: usize = 1024;
const MAX_ENTRIES: usize = 4096;
const MAX_DEPTH: usize = 16;
const ROOT_KEY: &str = "Document Settings";
const CURRENT_MODEL_KEY: &str = "Current Patient Model";

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum TaichiSettingValue {
    Text(String),
    Group(Vec<TaichiSettingEntry>),
}

#[derive(Clone, Debug, Serialize)]
pub struct TaichiSettingEntry {
    pub offset: usize,
    pub end_offset: usize,
    pub key: String,
    pub source_type: u32,
    pub value: TaichiSettingValue,
}

#[derive(Clone, Debug, Serialize)]
pub struct TaichiDocumentSettings {
    pub offset: usize,
    pub end_offset: usize,
    pub entry_count: usize,
    pub entries: Vec<TaichiSettingEntry>,
}

impl TaichiDocumentSettings {
    /// Returns the saved textual value without assigning index or UID semantics.
    pub fn current_patient_model_value(&self) -> Result<&str, String> {
        let group = self
            .entries
            .iter()
            .find(|entry| entry.key == CURRENT_MODEL_KEY)
            .ok_or("Missing saved Current Patient Model group")?;
        let TaichiSettingValue::Group(entries) = &group.value else {
            return Err("Saved Current Patient Model is not a group".into());
        };
        if entries.len() != 1 || entries[0].key != CURRENT_MODEL_KEY {
            return Err("Unsupported saved Current Patient Model group".into());
        }
        match &entries[0].value {
            TaichiSettingValue::Text(value) if entries[0].source_type == 1 => Ok(value),
            _ => Err("Unsupported saved Current Patient Model value".into()),
        }
    }
}

/// Discovers the unique framed root key, then walks the counted tree to EOF.
/// The final empty collection's semantics remain unknown.
pub fn parse_document_settings(data: &[u8]) -> Result<TaichiDocumentSettings, String> {
    let units = ROOT_KEY.encode_utf16().collect::<Vec<_>>();
    let mut anchor = vec![0, 4];
    anchor.extend_from_slice(&(units.len() as u32).to_le_bytes());
    anchor.extend_from_slice(&[0, (units.len() * 2) as u8]);
    for unit in units {
        anchor.extend_from_slice(&unit.to_le_bytes());
    }
    let mut matches = data
        .windows(anchor.len())
        .enumerate()
        .filter_map(|(offset, bytes)| (bytes == anchor).then_some(offset));
    let first = matches
        .next()
        .ok_or("Missing framed Document Settings root")?;
    if matches.next().is_some() {
        return Err("Ambiguous framed Document Settings root".into());
    }
    // Six-byte framed count followed by the first entry's zero marker.
    let offset = first
        .checked_sub(7)
        .ok_or("Missing Document Settings root count")?;
    parse_document_settings_at(data, offset)
}

/// Walks the tree from an exact source boundary, without searching for its root.
pub fn parse_document_settings_at(
    data: &[u8],
    offset: usize,
) -> Result<TaichiDocumentSettings, String> {
    let mut reader = Reader { data, offset };
    let mut entry_count = 0;
    let entries = read_group(&mut reader, 0, &mut entry_count)?;
    if entries.first().is_none_or(|entry| {
        entry.key != ROOT_KEY || !matches!(entry.value, TaichiSettingValue::Group(_))
    }) {
        return Err("Unsupported Document Settings root layout".into());
    }
    if reader.u32()? != 0 {
        return Err(format!(
            "Nonempty trailing Document Settings collection at {}",
            reader.offset - 6
        ));
    }
    if reader.offset != data.len() {
        return Err(format!(
            "Unparsed bytes after Document Settings at {}",
            reader.offset
        ));
    }
    Ok(TaichiDocumentSettings {
        offset,
        end_offset: reader.offset,
        entry_count,
        entries,
    })
}

fn read_group(
    reader: &mut Reader<'_>,
    depth: usize,
    entry_count: &mut usize,
) -> Result<Vec<TaichiSettingEntry>, String> {
    if depth > MAX_DEPTH {
        return Err("Document Settings nesting exceeds limit".into());
    }
    let count = reader.count(MAX_CHILDREN, "document setting children")?;
    if count > MAX_ENTRIES - *entry_count {
        return Err("Document Settings entry count exceeds limit".into());
    }
    *entry_count += count;
    let mut entries = Vec::new();
    let mut keys = HashSet::new();
    for _ in 0..count {
        let offset = reader.offset;
        reader.zero()?;
        let key = reader.string()?;
        if key.is_empty() || key.chars().any(char::is_control) || !keys.insert(key.clone()) {
            return Err(format!(
                "Empty, invalid or duplicate Document Settings key at {offset}"
            ));
        }
        let source_type = reader.u32()?;
        let value = match source_type {
            0..=2 => TaichiSettingValue::Text(reader.string()?),
            4 => {
                reader.zero()?;
                TaichiSettingValue::Group(read_group(reader, depth + 1, entry_count)?)
            }
            _ => {
                return Err(format!(
                    "Unsupported Document Settings type {source_type} at {offset}"
                ));
            }
        };
        entries.push(TaichiSettingEntry {
            offset,
            end_offset: reader.offset,
            key,
            source_type,
            value,
        });
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u32_value(out: &mut Vec<u8>, value: u32) {
        out.extend_from_slice(&[0, 4]);
        out.extend_from_slice(&value.to_le_bytes());
    }

    fn string(out: &mut Vec<u8>, value: &str) {
        let units = value.encode_utf16().collect::<Vec<_>>();
        u32_value(out, units.len() as u32);
        if !units.is_empty() {
            out.extend_from_slice(&[
                0,
                if units.len() < 128 {
                    (units.len() * 2) as u8
                } else {
                    0
                },
            ]);
            for unit in units {
                out.extend_from_slice(&unit.to_le_bytes());
            }
        }
    }

    fn text(out: &mut Vec<u8>, key: &str, source_type: u32, value: &str) {
        out.push(0);
        string(out, key);
        u32_value(out, source_type);
        string(out, value);
    }

    fn group_header(out: &mut Vec<u8>, key: &str, count: u32) {
        out.push(0);
        string(out, key);
        u32_value(out, 4);
        out.push(0);
        u32_value(out, count);
    }

    fn fixture(current: &str) -> Vec<u8> {
        let mut out = vec![0xaa, 0xbb];
        u32_value(&mut out, 3);
        group_header(&mut out, ROOT_KEY, 1);
        text(&mut out, "DisplayDose", 1, "1");
        group_header(&mut out, CURRENT_MODEL_KEY, 1);
        text(&mut out, CURRENT_MODEL_KEY, 1, current);
        group_header(&mut out, "View", 3);
        text(&mut out, "Label", 0, "\u{6d4b}\u{8bd5}");
        text(&mut out, "PanOffsetX", 2, "-0.000001");
        text(&mut out, "Empty", 0, "");
        u32_value(&mut out, 0);
        out
    }

    #[test]
    fn walks_counted_groups_to_eof_and_preserves_raw_values() {
        let bytes = fixture("1");
        let settings = parse_document_settings(&bytes).unwrap();
        assert_eq!(settings.offset, 2);
        assert_eq!(settings.end_offset, bytes.len());
        assert_eq!(settings.entry_count, 8);
        assert_eq!(settings.entries.len(), 3);
        assert_eq!(settings.current_patient_model_value().unwrap(), "1");
        let TaichiSettingValue::Group(view) = &settings.entries[2].value else {
            panic!("Expected group");
        };
        assert!(
            matches!(&view[0].value, TaichiSettingValue::Text(text) if text == "\u{6d4b}\u{8bd5}")
        );
        assert!(matches!(&view[1].value, TaichiSettingValue::Text(text) if text == "-0.000001"));
        assert_eq!(view[0].source_type, 0);
        assert_eq!(view[1].source_type, 2);
    }

    #[test]
    fn does_not_turn_saved_text_into_model_selection() {
        for value in ["0", "1", "99", "not-an-index"] {
            let settings = parse_document_settings(&fixture(value)).unwrap();
            assert_eq!(settings.current_patient_model_value().unwrap(), value);
        }
    }

    #[test]
    fn rejects_every_truncation_and_trailing_bytes() {
        let bytes = fixture("0");
        for end in 0..bytes.len() {
            assert!(parse_document_settings(&bytes[..end]).is_err(), "{end}");
        }
        let mut extra = bytes.clone();
        extra.push(0);
        assert!(parse_document_settings(&extra).is_err());
        let mut nonempty = bytes;
        let end = nonempty.len();
        nonempty[end - 4] = 1;
        assert!(parse_document_settings(&nonempty).is_err());
    }

    #[test]
    fn rejects_duplicate_keys_in_each_scope() {
        for duplicate_root in [false, true] {
            let mut bytes = Vec::new();
            u32_value(&mut bytes, if duplicate_root { 3 } else { 1 });
            group_header(&mut bytes, ROOT_KEY, if duplicate_root { 0 } else { 2 });
            text(&mut bytes, "Duplicate", 1, "0");
            text(&mut bytes, "Duplicate", 1, "1");
            u32_value(&mut bytes, 0);
            assert!(parse_document_settings(&bytes)
                .unwrap_err()
                .contains("duplicate"));
        }
    }

    #[test]
    fn rejects_unsupported_types_and_invalid_keys() {
        for (key, source_type) in [("Unknown", 3), ("Unknown", 5), ("", 1), ("bad\nkey", 1)] {
            let mut bytes = Vec::new();
            u32_value(&mut bytes, 1);
            group_header(&mut bytes, ROOT_KEY, 1);
            text(&mut bytes, key, source_type, "1");
            u32_value(&mut bytes, 0);
            assert!(parse_document_settings(&bytes).is_err());
        }
    }

    #[test]
    fn rejects_ambiguous_anchor_and_broken_framing() {
        let mut ambiguous = fixture("0");
        string(&mut ambiguous, ROOT_KEY);
        assert!(parse_document_settings(&ambiguous)
            .unwrap_err()
            .contains("Ambiguous"));
        let mut broken = fixture("0");
        broken[8] = 1;
        assert!(parse_document_settings(&broken).is_err());
    }

    #[test]
    fn rejects_unbounded_children_depth_and_total_entries() {
        let mut bytes = Vec::new();
        u32_value(&mut bytes, (MAX_CHILDREN + 1) as u32);
        group_header(&mut bytes, ROOT_KEY, 0);
        assert!(parse_document_settings(&bytes)
            .unwrap_err()
            .contains("exceeds limit"));
        bytes.clear();
        u32_value(&mut bytes, 1);
        group_header(&mut bytes, ROOT_KEY, 1);
        for _ in 0..MAX_DEPTH + 1 {
            group_header(&mut bytes, "Nested", 1);
        }
        assert!(parse_document_settings(&bytes)
            .unwrap_err()
            .contains("nesting"));
        let mut reader = Reader {
            data: &[0, 4, 2, 0, 0, 0],
            offset: 0,
        };
        let mut count = MAX_ENTRIES - 1;
        assert!(read_group(&mut reader, 0, &mut count)
            .unwrap_err()
            .contains("entry count"));
    }

    #[test]
    fn requires_observed_current_model_group_without_fallback() {
        let mut settings = parse_document_settings(&fixture("0")).unwrap();
        let TaichiSettingValue::Group(entries) = &mut settings.entries[1].value else {
            panic!("Expected group");
        };
        entries[0].source_type = 2;
        assert!(settings.current_patient_model_value().is_err());
        let TaichiSettingValue::Group(entries) = &mut settings.entries[1].value else {
            panic!("Expected group");
        };
        entries[0].source_type = 1;
        entries[0].key = "Other".into();
        assert!(settings.current_patient_model_value().is_err());
        settings.entries[1].key = "Other".into();
        assert!(settings.current_patient_model_value().is_err());
        settings.entries[1].key = CURRENT_MODEL_KEY.into();
        settings.entries[1].value = TaichiSettingValue::Text("0".into());
        assert!(settings.current_patient_model_value().is_err());
        settings.entries[1].value = TaichiSettingValue::Group(vec![]);
        assert!(settings.current_patient_model_value().is_err());
    }
}
