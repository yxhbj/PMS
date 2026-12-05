use dicom_core::Tag;
use dicom_object::DefaultDicomObject;
use rusqlite::types::ValueRef;
use rusqlite::Row;

pub fn read_dicom_string(object: &DefaultDicomObject, tag: Tag) -> Option<String> {
    object
        .element(tag)
        .ok()
        .and_then(|value| value.to_str().ok().map(|text| text.trim().to_string()))
        .filter(|value| !value.is_empty())
}

pub fn probe_dicom_string(object: &DefaultDicomObject, tag: Tag) -> String {
    read_dicom_string(object, tag).unwrap_or_else(|| "n/a".to_string())
}

pub fn probe_dicom_usize(object: &DefaultDicomObject, tag: Tag) -> Option<usize> {
    object
        .element(tag)
        .ok()
        .and_then(|value| value.to_int::<i64>().ok())
        .and_then(|value| usize::try_from(value).ok())
}

pub fn read_dicom_multi_float(object: &DefaultDicomObject, tag: Tag) -> Option<Vec<f64>> {
    let value = read_dicom_string(object, tag)?;
    let parsed = value
        .split('\\')
        .filter_map(|item| item.trim().parse::<f64>().ok())
        .collect::<Vec<_>>();
    if parsed.is_empty() {
        return None;
    }
    Some(parsed)
}

pub fn read_row_bytes(row: &Row<'_>, index: usize) -> Result<Option<Vec<u8>>, String> {
    let value = row
        .get_ref(index)
        .map_err(|error| format!("Failed to read SQLite bytes at column {}: {}", index, error))?;
    match value {
        ValueRef::Null => Ok(None),
        ValueRef::Blob(bytes) => Ok(Some(bytes.to_vec())),
        ValueRef::Text(bytes) => Ok(Some(bytes.to_vec())),
        ValueRef::Integer(number) => Ok(Some(number.to_le_bytes().to_vec())),
        ValueRef::Real(number) => Ok(Some(number.to_le_bytes().to_vec())),
    }
}
