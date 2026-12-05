//! Read-only scan of the opaque `PatientData.dat` object graph.
//!
//! The decompressed payload is a vendor serializer stream. Its type table is
//! unpublished, so this module does not walk the complete graph. It recovers the
//! printable UTF-16 strings the graph carries - UIDs, volume/ROI names, plan
//! and beam names, property names, user event messages. Names may occur in
//! history or templates and do not establish current object membership.
//! Independently validated ROI geometry, image metadata, frame links and point
//! markers and sequential model collection membership are reported separately.
//! The counted graph-prefix audit and patient record also have a sequential
//! parser; audit text is historical evidence, not current model approval.
//! Counted arc collections retain control points, raw weights and source image
//! result references without treating them as a complete clinical RTPLAN.
//! Sequential plan metadata links headers/constraints to their counted beams
//! and same-plan fractions without inferring current model approval.
//! Counted document settings expose saved display state, not clinical selection.
//! The sequential model list joins grids/plans/beams/deliveries/ROI collections
//! from the audit patient boundary. Counted image/series groups then reach the
//! document settings and EOF; unresolved scalar/buffer meanings remain raw.
//!
//! Strings are stored little-endian and are recovered from both byte parities,
//! because the surrounding binary records do not always keep them 2-byte
//! aligned. A run must be at least [`MIN_RUN_CHARS`] printable ASCII-range
//! characters; CJK text is out of reach for this heuristic.

use serde::Serialize;

/// Shortest accepted run, in characters.
pub const MIN_RUN_CHARS: usize = 4;

/// Upper bound on retained distinct strings, so probe output stays bounded.
pub const MAX_RETAINED_STRINGS: usize = 20_000;

/// What a recovered string looks like.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TaichiStringKind {
    /// DICOM style dotted numeric identifier, e.g. `1.2.840.113729.1.…
    Uid,
    /// Free text: names, property names, event messages.
    Text,
}

/// One distinct string recovered from the object graph.
#[derive(Clone, Debug, Serialize)]
pub struct TaichiPatientDataString {
    pub text: String,
    pub kind: TaichiStringKind,
    /// Byte offset of the first occurrence in the decompressed payload.
    pub first_offset: usize,
    pub occurrences: usize,
}

/// Result of scanning the decompressed `PatientData.dat` payload.
#[derive(Clone, Debug, Default, Serialize)]
pub struct TaichiPatientDataScan {
    pub decompressed_bytes: usize,
    /// Number of string runs found, including duplicates.
    pub runs: usize,
    /// Number of distinct strings kept.
    pub distinct: usize,
    /// True when [`MAX_RETAINED_STRINGS`] was reached and the list is partial.
    pub truncated: bool,
    pub strings: Vec<TaichiPatientDataString>,
    pub roi_geometry: crate::roi_geometry::TaichiRoiGeometryInventory,
    pub image_geometry: crate::image_geometry::TaichiImageGeometryScan,
    pub model_collections: crate::model_collections::TaichiModelCollectionScan,
    pub graph_identity: Option<crate::series::TaichiGraphIdentity>,
    pub graph_identity_error: Option<String>,
    pub graph_audit: Option<crate::graph_audit::TaichiGraphAudit>,
    pub graph_audit_error: Option<String>,
    pub series_metadata: crate::series::TaichiSeriesScan,
    pub beam_collections: crate::beam::TaichiBeamCollectionScan,
    pub plan_metadata: crate::plan::TaichiPlanMetadataScan,
    pub document_settings: Option<crate::document_settings::TaichiDocumentSettings>,
    pub document_settings_error: Option<String>,
    pub model_list: Option<crate::model_list::TaichiModelList>,
    pub model_list_error: Option<String>,
    pub image_list: Option<crate::image_list::TaichiImageList>,
    pub image_list_error: Option<String>,
}

impl TaichiPatientDataScan {
    /// Returns whitespace-free name candidates, not an active object inventory.
    pub fn named_objects(&self) -> Vec<&str> {
        self.strings
            .iter()
            .filter(|entry| entry.kind == TaichiStringKind::Text)
            .filter(|entry| !entry.text.contains(' '))
            .map(|entry| entry.text.as_str())
            .collect()
    }

    /// Returns the distinct strings that look like DICOM identifiers.
    pub fn uids(&self) -> Vec<&str> {
        self.strings
            .iter()
            .filter(|entry| entry.kind == TaichiStringKind::Uid)
            .map(|entry| entry.text.as_str())
            .collect()
    }
}

/// Scans a decompressed payload for strings and bounded geometry/model schemas.
pub fn scan_patient_data(data: &[u8]) -> TaichiPatientDataScan {
    let rois = crate::roi_geometry::scan_roi_geometry(data);
    let image_geometry = crate::image_geometry::scan_image_geometry(data);
    let model_collections =
        crate::model_collections::scan_model_collections(data, &rois, &image_geometry);
    let series_metadata = crate::series::scan_series_metadata(data, &model_collections);
    let beam_collections = crate::beam::scan_beam_collections(data);
    let plan_metadata = crate::plan::scan_plan_metadata(data, &beam_collections.collections);
    let (graph_identity, graph_identity_error) = match crate::series::parse_graph_identity(data) {
        Ok(identity) => (Some(identity), None),
        Err(error) => (None, Some(error)),
    };
    let (graph_audit, graph_audit_error) = match crate::graph_audit::parse_graph_audit(data) {
        Ok(audit) => (Some(audit), None),
        Err(error) => (None, Some(error)),
    };
    let (document_settings, document_settings_error) =
        match crate::document_settings::parse_document_settings(data) {
            Ok(settings) => (Some(settings), None),
            Err(error) => (None, Some(error)),
        };
    let (model_list, model_list_error) = match &graph_audit {
        Some(audit) => match crate::model_list::parse_model_list_at(
            data,
            audit.patient_record.end_offset,
            &rois,
            &image_geometry,
        ) {
            Ok(list) => (Some(list), None),
            Err(error) => (None, Some(error)),
        },
        None => (
            None,
            Some("Missing audit/patient prefix for model list".into()),
        ),
    };
    let (image_list, image_list_error) = match &model_list {
        Some(models) => {
            let result =
                crate::image_list::parse_image_list_at(data, models.end_offset).and_then(|list| {
                    list.validate_models(models, &image_geometry)?;
                    Ok(list)
                });
            match result {
                Ok(list) => (Some(list), None),
                Err(error) => (None, Some(error)),
            }
        }
        None => (
            None,
            Some("Missing counted models for source image list".into()),
        ),
    };
    let mut scan = TaichiPatientDataScan {
        decompressed_bytes: data.len(),
        roi_geometry: rois.into_inventory(),
        image_geometry,
        model_collections,
        series_metadata,
        beam_collections,
        plan_metadata,
        graph_identity,
        graph_identity_error,
        graph_audit,
        graph_audit_error,
        document_settings,
        document_settings_error,
        model_list,
        model_list_error,
        image_list,
        image_list_error,
        ..TaichiPatientDataScan::default()
    };
    let mut seen: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for parity in [0usize, 1usize] {
        let mut cursor = parity;
        while cursor + MIN_RUN_CHARS * 2 <= data.len() {
            let Some((start, text, next)) = read_run(data, cursor) else {
                cursor += 2;
                continue;
            };
            scan.runs += 1;
            cursor = next;
            match seen.get(&text) {
                Some(index) => {
                    let entry: &mut TaichiPatientDataString = &mut scan.strings[*index];
                    entry.occurrences += 1;
                }
                None => {
                    if scan.strings.len() >= MAX_RETAINED_STRINGS {
                        scan.truncated = true;
                        continue;
                    }
                    seen.insert(text.clone(), scan.strings.len());
                    scan.strings.push(TaichiPatientDataString {
                        kind: classify(&text),
                        text,
                        first_offset: start,
                        occurrences: 1,
                    });
                }
            }
        }
    }
    scan.distinct = scan.strings.len();
    scan
}

fn classify(text: &str) -> TaichiStringKind {
    let looks_like_uid = text.len() >= 5
        && text.contains('.')
        && text
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()));
    if looks_like_uid {
        TaichiStringKind::Uid
    } else {
        TaichiStringKind::Text
    }
}

/// Reads one UTF-16LE printable run starting at `cursor`.
fn read_run(data: &[u8], cursor: usize) -> Option<(usize, String, usize)> {
    let mut text = String::new();
    let mut index = cursor;
    while index + 1 < data.len() {
        let low = data[index];
        let high = data[index + 1];
        if high != 0 || !(0x20..0x7f).contains(&low) {
            break;
        }
        text.push(char::from(low));
        index += 2;
        if text.len() > MAX_STRING_CHARS {
            break;
        }
    }
    if text.chars().count() < MIN_RUN_CHARS {
        return None;
    }
    Some((cursor, text, index))
}

/// Longest retained string, in characters.
const MAX_STRING_CHARS: usize = 512;

#[cfg(test)]
mod tests {
    use super::*;

    fn utf16(text: &str) -> Vec<u8> {
        text.encode_utf16()
            .flat_map(|unit| unit.to_le_bytes())
            .collect()
    }

    #[test]
    fn recovers_strings_and_classifies_identifiers() {
        let mut data = vec![0xFF, 0x00, 0xAA];
        data.extend_from_slice(&utf16("1.2.840.113729.1.1"));
        data.extend_from_slice(&[0x00, 0x00, 0xFF, 0xFF]);
        data.extend_from_slice(&utf16("Lung_L"));
        let scan = scan_patient_data(&data);
        let texts: Vec<&str> = scan
            .strings
            .iter()
            .map(|entry| entry.text.as_str())
            .collect();
        assert!(texts.contains(&"1.2.840.113729.1.1"));
        assert!(texts.contains(&"Lung_L"));
        let uid = scan
            .strings
            .iter()
            .find(|entry| entry.text == "1.2.840.113729.1.1")
            .unwrap();
        assert_eq!(uid.kind, TaichiStringKind::Uid);
        assert_eq!(scan.uids(), vec!["1.2.840.113729.1.1"]);
        assert!(scan.named_objects().contains(&"Lung_L"));
    }

    #[test]
    fn counts_duplicates_and_keeps_the_first_offset() {
        let mut data = Vec::new();
        data.extend_from_slice(&utf16("Esophagus"));
        data.extend_from_slice(&[0x00, 0x00, 0x00, 0x00]);
        data.extend_from_slice(&utf16("Esophagus"));
        let scan = scan_patient_data(&data);
        let entry = scan
            .strings
            .iter()
            .find(|entry| entry.text == "Esophagus")
            .unwrap();
        assert_eq!(entry.occurrences, 2);
        assert_eq!(entry.first_offset, 0);
        assert_eq!(scan.distinct, 1);
    }

    #[test]
    fn findings_are_bounded_and_do_not_loop() {
        let mut data = Vec::new();
        for index in 0..(MAX_RETAINED_STRINGS + 20) {
            data.extend_from_slice(&utf16(&format!("s{:06}", index)));
            data.extend_from_slice(&[0x00, 0x00]);
        }
        let scan = scan_patient_data(&data);
        assert_eq!(scan.strings.len(), MAX_RETAINED_STRINGS);
        assert!(scan.truncated);
    }

    #[test]
    fn rejects_runs_shorter_than_the_minimum() {
        let data = utf16("abc");
        assert!(scan_patient_data(&data).strings.is_empty());
    }

    #[test]
    fn finds_runs_on_both_byte_parities() {
        let mut data = vec![0x00];
        data.extend_from_slice(&utf16("Heart_L"));
        let scan = scan_patient_data(&data);
        assert!(scan.strings.iter().any(|entry| entry.text == "Heart_L"));
    }
}
