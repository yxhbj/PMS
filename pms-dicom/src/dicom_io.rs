//! Shared DICOM object read/open/write primitives used by TPS image and
//! geometry processing across crates.
//!
//! Pure DICOM parsing only — no viewer dependency. CLI layers that need the
//! viewer-lenient retry wrap [`open_dicom_file_lossy`] themselves.

use dicom_core::{DataElement, PrimitiveValue, Tag, VR};
use dicom_dictionary_std::{tags, uids};
use dicom_object::file::ReadPreamble;
use dicom_object::{
    open_file, DefaultDicomObject, DicomCollectorOptions, FileMetaTableBuilder, InMemDicomObject,
};

const G_IMPLEMENTATION_CLASS_UID: &str = "1.2.826.0.1.3680043.8.498.75006884747854523615841001";

/// Explicit opt-in metadata for a newly authored RT object, separate from CT
/// acquisition metadata. Defaults do not alter any existing vendor writer.
#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct RtObjectWriteMetadata {
    pub study_description: String,
    pub physicians_of_record: String,
    pub referenced_study_uid: Option<String>,
    pub series_instance_uid: Option<String>,
    pub instance_number: Option<usize>,
}

impl RtObjectWriteMetadata {
    pub fn write_to(&self, object: &mut InMemDicomObject) {
        for (tag, vr, value) in [
            (tags::STUDY_DESCRIPTION, VR::LO, &self.study_description),
            (
                tags::PHYSICIANS_OF_RECORD,
                VR::PN,
                &self.physicians_of_record,
            ),
        ] {
            if value.trim().is_empty() {
                object.remove_element(tag);
            } else {
                put_string_inmem(object, tag, vr, value.clone());
            }
        }
        // Type 3 strings: absence is intentional when no actual source value.
        for tag in [tags::OPERATORS_NAME, Tag(0x300A, 0x0004)] {
            let empty = object
                .element(tag)
                .ok()
                .and_then(|e| e.to_str().ok())
                .is_some_and(|text| text.trim().is_empty());
            if empty {
                object.remove_element(tag);
            }
        }
        put_string_inmem(
            object,
            tags::MANUFACTURER_MODEL_NAME,
            VR::LO,
            "PMS Rust".to_string(),
        );
        put_string_inmem(
            object,
            tags::SOFTWARE_VERSIONS,
            VR::LO,
            format!("pms-dicom {}", env!("CARGO_PKG_VERSION")),
        );
        if let Some(uid) = self
            .referenced_study_uid
            .as_ref()
            .filter(|uid| !uid.is_empty())
        {
            let mut item = InMemDicomObject::new_empty();
            put_string_inmem(
                &mut item,
                tags::REFERENCED_SOP_CLASS_UID,
                VR::UI,
                "1.2.840.10008.3.1.2.3.2".to_string(),
            );
            put_string_inmem(
                &mut item,
                tags::REFERENCED_SOP_INSTANCE_UID,
                VR::UI,
                uid.clone(),
            );
            object.put(DataElement::new(
                tags::REFERENCED_STUDY_SEQUENCE,
                VR::SQ,
                dicom_core::value::DataSetSequence::from(vec![item]),
            ));
        }
        if let Some(uid) = &self.series_instance_uid {
            put_string_inmem(object, tags::SERIES_INSTANCE_UID, VR::UI, uid.clone());
        }
        put_string_inmem(object, tags::SERIES_NUMBER, VR::IS, "1".to_string());
        if let Some(number) = self.instance_number {
            put_string_inmem(object, tags::INSTANCE_NUMBER, VR::IS, number.to_string());
        }
    }
}

/// General Study values copied from the original image, including empty Type 2 values.
#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct SourceStudyMetadata {
    pub study_date: String,
    pub study_time: String,
    pub study_id: String,
    pub accession_number: String,
    pub referring_physician_name: String,
}

impl SourceStudyMetadata {
    pub fn from_dicom(object: &DefaultDicomObject) -> Self {
        let text = |tag| {
            object
                .element(tag)
                .ok()
                .and_then(|value| value.to_str().ok().map(|text| text.trim().to_string()))
                .unwrap_or_default()
        };
        Self {
            study_date: text(tags::STUDY_DATE),
            study_time: text(tags::STUDY_TIME),
            study_id: text(tags::STUDY_ID),
            accession_number: text(tags::ACCESSION_NUMBER),
            referring_physician_name: text(tags::REFERRING_PHYSICIAN_NAME),
        }
    }

    pub fn write_to(&self, object: &mut InMemDicomObject) {
        for (tag, vr, value) in [
            (tags::STUDY_DATE, VR::DA, &self.study_date),
            (tags::STUDY_TIME, VR::TM, &self.study_time),
            (tags::STUDY_ID, VR::SH, &self.study_id),
            (tags::ACCESSION_NUMBER, VR::SH, &self.accession_number),
            (
                tags::REFERRING_PHYSICIAN_NAME,
                VR::PN,
                &self.referring_physician_name,
            ),
        ] {
            put_string_inmem(object, tag, vr, value.clone());
        }
    }
}

/// Guess a preamble-less DICOM's transfer syntax from its first element.
///
/// Explicit VR little endian stores the two-letter VR right after the element
/// tag (`08 00 18 00 'U' 'I' ...`), implicit VR stores a 32-bit length there.
/// Both bytes have to be ASCII letters for the explicit reading to be possible,
/// which cannot happen for a plausible first-element length.
fn sniff_transfer_syntax(path: &std::path::Path) -> Option<&'static str> {
    use std::io::Read;

    let mut head = [0u8; 140];
    let mut filled = 0usize;
    {
        let mut file = std::fs::File::open(path).ok()?;
        while filled < head.len() {
            match file.read(&mut head[filled..]) {
                Ok(0) => break,
                Ok(count) => filled += count,
                Err(_) => return None,
            }
        }
    }
    let start = if filled >= 132 && &head[128..132] == b"DICM" {
        132
    } else {
        0
    };
    if filled < start + 6 {
        return None;
    }
    let vr = &head[start + 4..start + 6];
    if vr.iter().all(|byte| byte.is_ascii_uppercase()) {
        Some(uids::EXPLICIT_VR_LITTLE_ENDIAN)
    } else {
        Some(uids::IMPLICIT_VR_LITTLE_ENDIAN)
    }
}

/// Open a DICOM file, tolerating common transfer-syntax / preamble
/// mismatches. Pure parser fallback; no viewer-lenient retry.
pub fn open_dicom_file_lossy(path: &std::path::Path) -> Result<DefaultDicomObject, String> {
    if let Ok(object) = open_file(path) {
        return Ok(object);
    }

    // Reading a file with the wrong transfer syntax does not fail fast: the
    // parser walks the whole dataset before rejecting it (~400 ms for a 528 KB
    // slice). Sniffing the VR first and trying that syntax first turns a
    // preamble-less Pinnacle slice from ~850 ms into ~1 ms.
    let transfer_syntaxes = match sniff_transfer_syntax(path) {
        Some(uids::IMPLICIT_VR_LITTLE_ENDIAN) => [
            uids::IMPLICIT_VR_LITTLE_ENDIAN,
            uids::EXPLICIT_VR_LITTLE_ENDIAN,
        ],
        _ => [
            uids::EXPLICIT_VR_LITTLE_ENDIAN,
            uids::IMPLICIT_VR_LITTLE_ENDIAN,
        ],
    };
    for transfer_syntax in transfer_syntaxes {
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

    Err(format!(
        "Failed to open embedded DICOM {} with lossy fallback",
        path.display()
    ))
}

pub fn put_string_inmem(object: &mut InMemDicomObject, tag: Tag, vr: VR, value: String) {
    object.put(DataElement::new(tag, vr, PrimitiveValue::from(value)));
}

pub fn put_u16_inmem(object: &mut InMemDicomObject, tag: Tag, vr: VR, value: u16) {
    object.put(DataElement::new(tag, vr, PrimitiveValue::from(value)));
}

pub fn put_bytes_inmem(object: &mut InMemDicomObject, tag: Tag, vr: VR, value: Vec<u8>) {
    object.put(DataElement::new(tag, vr, PrimitiveValue::from(value)));
}

pub fn read_required_string(object: &DefaultDicomObject, tag: Tag) -> Result<String, String> {
    read_optional_string(object, tag)?
        .ok_or_else(|| format!("Missing required DICOM tag {:?}", tag))
}

pub fn read_optional_string(
    object: &DefaultDicomObject,
    tag: Tag,
) -> Result<Option<String>, String> {
    let element = match object.element(tag) {
        Ok(value) => value,
        Err(_) => return Ok(None),
    };
    let value = element
        .to_str()
        .map_err(|error| format!("Failed to decode DICOM tag {:?}: {}", tag, error))?;
    Ok(Some(value.trim().to_string()))
}

pub fn is_scout_or_localizer(object: &DefaultDicomObject) -> Result<bool, String> {
    for tag in [tags::IMAGE_TYPE, tags::SERIES_DESCRIPTION] {
        let Some(value) = read_optional_string(object, tag)? else {
            continue;
        };
        let value = value.to_ascii_uppercase();
        if value.contains("SCOUT") || value.contains("LOCALIZER") {
            return Ok(true);
        }
    }
    Ok(false)
}

pub fn read_multi_float(object: &DefaultDicomObject, tag: Tag) -> Result<Option<Vec<f64>>, String> {
    let Some(value) = read_optional_string(object, tag)? else {
        return Ok(None);
    };
    let parsed = value
        .split('\\')
        .filter_map(|item| item.trim().parse::<f64>().ok())
        .collect::<Vec<_>>();
    if parsed.is_empty() {
        return Ok(None);
    }
    Ok(Some(parsed))
}

pub fn read_optional_float(object: &DefaultDicomObject, tag: Tag) -> Result<Option<f64>, String> {
    let Some(value) = read_optional_string(object, tag)? else {
        return Ok(None);
    };
    Ok(value.trim().parse::<f64>().ok())
}

pub fn read_optional_int(object: &DefaultDicomObject, tag: Tag) -> Result<Option<i64>, String> {
    let Some(value) = read_optional_string(object, tag)? else {
        return Ok(None);
    };
    Ok(value.trim().parse::<i64>().ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_raw_slice(path: &std::path::Path, explicit_vr: bool) {
        let mut bytes = Vec::new();
        // (0008,0016) SOP Class UID
        bytes.extend_from_slice(&[0x08, 0x00, 0x16, 0x00]);
        if explicit_vr {
            bytes.extend_from_slice(b"UI");
            bytes.extend_from_slice(&26u16.to_le_bytes());
        } else {
            bytes.extend_from_slice(&26u32.to_le_bytes());
        }
        bytes.extend_from_slice(b"1.2.840.10008.5.1.4.1.1.2\0");
        // (0008,0018) SOP Instance UID
        bytes.extend_from_slice(&[0x08, 0x00, 0x18, 0x00]);
        if explicit_vr {
            bytes.extend_from_slice(b"UI");
            bytes.extend_from_slice(&6u16.to_le_bytes());
        } else {
            bytes.extend_from_slice(&6u32.to_le_bytes());
        }
        bytes.extend_from_slice(b"1.2.3\0");
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    fn sniffs_transfer_syntax_before_the_lossy_fallback() {
        let root = std::env::temp_dir().join(format!(
            "pms-dicom-io-sniff-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();

        let implicit_path = root.join("implicit.img");
        write_raw_slice(&implicit_path, false);
        assert_eq!(
            sniff_transfer_syntax(&implicit_path),
            Some(uids::IMPLICIT_VR_LITTLE_ENDIAN)
        );
        let object = open_dicom_file_lossy(&implicit_path).unwrap();
        assert_eq!(
            read_optional_string(&object, tags::SOP_INSTANCE_UID)
                .unwrap()
                .as_deref(),
            Some("1.2.3")
        );

        let explicit_path = root.join("explicit.dcm");
        write_raw_slice(&explicit_path, true);
        assert_eq!(
            sniff_transfer_syntax(&explicit_path),
            Some(uids::EXPLICIT_VR_LITTLE_ENDIAN)
        );
        let object = open_dicom_file_lossy(&explicit_path).unwrap();
        assert_eq!(
            read_optional_string(&object, tags::SOP_INSTANCE_UID)
                .unwrap()
                .as_deref(),
            Some("1.2.3")
        );

        // A Part 10 preamble is skipped before sniffing the VR.
        let part10_path = root.join("part10.dcm");
        let mut part10 = vec![0u8; 128];
        part10.extend_from_slice(b"DICM");
        part10.extend_from_slice(&std::fs::read(&implicit_path).unwrap());
        std::fs::write(&part10_path, part10).unwrap();
        assert_eq!(
            sniff_transfer_syntax(&part10_path),
            Some(uids::IMPLICIT_VR_LITTLE_ENDIAN)
        );

        std::fs::remove_dir_all(&root).unwrap();
    }
}
