//! Schema-guided decoding of nonempty ROI geometry fragments in PatientData.
//!
//! This is not a walker for the whole object graph: fragment discovery cannot
//! establish which volume collection is active. Coordinates remain in the
//! source frame and must not be sent directly to a DICOM writer.

use serde::Serialize;

use crate::serialization::{finite_f64, Reader};

const MAX_ROIS: usize = 1024;
const MAX_FAILURES: usize = 128;
const MAX_CONTOURS: usize = 10_000;
const MAX_POINTS: usize = 1_000_000;

#[derive(Clone, Debug, Serialize)]
pub struct TaichiSourceContour {
    pub points: Vec<[f64; 3]>,
    pub matrix: [f64; 16],
    pub auxiliary: [f64; 4],
    /// Observed 0: two UID strings; observed 1: one UID string.
    pub reference_kind: u8,
    pub primary_uid: String,
    pub secondary_uid: Option<String>,
    pub plane_position: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct TaichiRoiGeometry {
    pub offset: usize,
    /// Exclusive end of the name; properties are read separately by collection schema.
    pub end_offset: usize,
    pub uid: String,
    pub name: String,
    pub suffix_values: [u16; 3],
    pub contours: Vec<TaichiSourceContour>,
}

#[derive(Clone, Debug, Serialize)]
pub struct TaichiGeometryFailure {
    pub offset: usize,
    pub error: String,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct TaichiRoiGeometryScan {
    pub rois: Vec<TaichiRoiGeometry>,
    pub rejected_candidates: Vec<TaichiGeometryFailure>,
    /// A result or diagnostic limit was reached; the scan is incomplete.
    pub truncated: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct TaichiRoiGeometrySummary {
    pub offset: usize,
    pub end_offset: usize,
    pub uid: String,
    pub name: String,
    pub contour_count: usize,
    pub point_count: usize,
    pub plane_range: [f64; 2],
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct TaichiRoiGeometryInventory {
    pub rois: Vec<TaichiRoiGeometrySummary>,
    pub rejected_candidates: Vec<TaichiGeometryFailure>,
    pub truncated: bool,
}

impl TaichiRoiGeometryScan {
    pub fn into_inventory(self) -> TaichiRoiGeometryInventory {
        TaichiRoiGeometryInventory {
            rois: self
                .rois
                .into_iter()
                .map(|roi| TaichiRoiGeometrySummary {
                    offset: roi.offset,
                    end_offset: roi.end_offset,
                    uid: roi.uid,
                    name: roi.name,
                    contour_count: roi.contours.len(),
                    point_count: roi.contours.iter().map(|c| c.points.len()).sum(),
                    plane_range: roi.contours.iter().fold(
                        [f64::INFINITY, f64::NEG_INFINITY],
                        |range, contour| {
                            [
                                range[0].min(contour.plane_position),
                                range[1].max(contour.plane_position),
                            ]
                        },
                    ),
                })
                .collect(),
            rejected_candidates: self.rejected_candidates,
            truncated: self.truncated,
        }
    }
}

/// Finds nonempty geometry fragments, retaining rejected offsets explicitly.
/// Discovery resumes after failures, but does not imply complete graph parsing.
pub fn scan_roi_geometry(data: &[u8]) -> TaichiRoiGeometryScan {
    let mut scan = TaichiRoiGeometryScan::default();
    let mut offset = 0usize;
    while let Some(header) = data.get(offset..offset.saturating_add(19)) {
        if header[..4] != [0, 0, 0, 4]
            || header[8..12] != [0, 0, 0, 4]
            || header[16..19] != [0, 0, 8]
        {
            offset += 1;
            continue;
        }
        if scan.rois.len() == MAX_ROIS || scan.rejected_candidates.len() == MAX_FAILURES {
            scan.truncated = true;
            break;
        }
        match parse_roi_geometry_at(data, offset) {
            Ok(roi) => {
                offset = roi.end_offset;
                scan.rois.push(roi);
            }
            Err(error) => {
                scan.rejected_candidates
                    .push(TaichiGeometryFailure { offset, error });
                offset += 1;
            }
        }
    }
    scan
}

/// Reads one observed geometry schema at an explicit byte offset.
/// Unknown markers, corrupt lengths, and truncated records fail at that offset.
pub fn parse_roi_geometry_at(data: &[u8], offset: usize) -> Result<TaichiRoiGeometry, String> {
    let roi = parse_roi_record_at(data, offset)?;
    if roi.contours.is_empty() {
        return Err(format!("Empty geometry fragment at offset {offset}"));
    }
    Ok(roi)
}

pub(crate) fn parse_roi_record_at(data: &[u8], offset: usize) -> Result<TaichiRoiGeometry, String> {
    let mut reader = Reader { data, offset };
    reader.zero()?;
    reader.zero()?;
    let count = reader.count(MAX_CONTOURS, "contours")?;
    let mut contours = Vec::new();
    for _ in 0..count {
        reader.zero()?;
        reader.zero()?;
        let point_count = reader.count(MAX_POINTS, "points")?;
        if point_count == 0 || point_count > reader.remaining() / 31 {
            return Err(format!(
                "Invalid point count {point_count} at offset {}",
                reader.offset
            ));
        }
        let mut points = Vec::with_capacity(point_count);
        for _ in 0..point_count {
            reader.zero()?;
            points.push([reader.f64()?, reader.f64()?, reader.f64()?]);
        }
        reader.zero()?;
        let rows = reader.u32()?;
        let columns = reader.u32()?;
        reader.zero()?;
        let elements = reader.u32()?;
        if (rows, columns, elements) != (4, 4, 16) {
            return Err(format!(
                "Unsupported geometry matrix {rows}x{columns}/{elements} at offset {}",
                reader.offset
            ));
        }
        let mut matrix = [0.0; 16];
        let matrix_offset = reader.offset + 2;
        for (index, (target, bytes)) in matrix
            .iter_mut()
            .zip(reader.buffer(128)?.as_chunks::<8>().0)
            .enumerate()
        {
            *target = finite_f64(bytes, matrix_offset + index * 8)?;
        }
        let auxiliary = [reader.f64()?, reader.f64()?, reader.f64()?, reader.f64()?];
        let reference_kind = reader.byte()?;
        if reference_kind > 1 {
            return Err(format!(
                "Unknown contour reference kind {reference_kind} at offset {}",
                reader.offset - 1
            ));
        }
        let primary_uid = reader.uid()?;
        let secondary_uid = if reference_kind == 0 {
            Some(reader.uid()?)
        } else {
            None
        };
        let plane_position = reader.f64()?;
        contours.push(TaichiSourceContour {
            points,
            matrix,
            auxiliary,
            reference_kind,
            primary_uid,
            secondary_uid,
            plane_position,
        });
    }
    let suffix_values = [reader.u16()?, reader.u16()?, reader.u16()?];
    let uid = reader.uid()?;
    let name = reader.string()?;
    if name.is_empty() || name.chars().any(char::is_control) {
        return Err(format!("Invalid ROI name at offset {}", reader.offset));
    }
    Ok(TaichiRoiGeometry {
        offset,
        end_offset: reader.offset,
        uid,
        name,
        suffix_values,
        contours,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buffer(data: &mut Vec<u8>, bytes: &[u8]) {
        data.extend_from_slice(&[
            0,
            if bytes.len() < 256 {
                bytes.len() as u8
            } else {
                0
            },
        ]);
        data.extend_from_slice(bytes);
    }

    fn integer(data: &mut Vec<u8>, value: u32) {
        buffer(data, &value.to_le_bytes());
    }

    fn string(data: &mut Vec<u8>, value: &str) {
        let units = value.encode_utf16().collect::<Vec<_>>();
        integer(data, units.len() as u32);
        if !units.is_empty() {
            buffer(
                data,
                &units
                    .iter()
                    .flat_map(|value| value.to_le_bytes())
                    .collect::<Vec<_>>(),
            );
        }
    }

    fn fixture(kind: u8, name: &str) -> Vec<u8> {
        let mut data = vec![0, 0];
        integer(&mut data, 1);
        data.extend_from_slice(&[0, 0]);
        integer(&mut data, 2);
        for point in [[257.03_f64, 298.168, 0.0], [258.0, 297.0, 0.0]] {
            data.push(0);
            for value in point {
                buffer(&mut data, &value.to_le_bytes());
            }
        }
        data.push(0);
        integer(&mut data, 4);
        integer(&mut data, 4);
        data.push(0);
        integer(&mut data, 16);
        buffer(&mut data, &[0; 128]);
        for _ in 0..4 {
            buffer(&mut data, &0_f64.to_le_bytes());
        }
        data.push(kind);
        string(&mut data, "1.2.3");
        if kind == 0 {
            string(&mut data, "1.2.4");
        }
        buffer(&mut data, &582.1_f64.to_le_bytes());
        for _ in 0..3 {
            buffer(&mut data, &0_u16.to_le_bytes());
        }
        string(&mut data, "1.2.5");
        string(&mut data, name);
        data
    }

    #[test]
    fn decodes_points_references_and_suffix_identity() {
        let data = fixture(0, "ROI with spaces");
        let roi = parse_roi_geometry_at(&data, 0).unwrap();
        assert_eq!(roi.name, "ROI with spaces");
        assert_eq!(roi.uid, "1.2.5");
        assert_eq!(roi.end_offset, data.len());
        assert_eq!(roi.contours[0].points[0], [257.03, 298.168, 0.0]);
        assert_eq!(roi.contours[0].secondary_uid.as_deref(), Some("1.2.4"));
        assert_eq!(roi.contours[0].plane_position, 582.1);
    }

    #[test]
    fn supports_one_reference_unicode_and_long_names_at_odd_offsets() {
        let name = "\u{80ba}\u{5de6}".repeat(70);
        let mut data = vec![0xff];
        data.extend(fixture(1, &name));
        let scan = scan_roi_geometry(&data);
        assert!(scan.rejected_candidates.is_empty());
        assert_eq!(scan.rois.len(), 1);
        assert_eq!(scan.rois[0].offset, 1);
        assert_eq!(scan.rois[0].name, name);
        assert!(scan.rois[0].contours[0].secondary_uid.is_none());
    }

    #[test]
    fn every_truncation_fails_without_panicking() {
        let data = fixture(0, "test");
        for end in 0..data.len() {
            assert!(parse_roi_geometry_at(&data[..end], 0).is_err(), "{end}");
        }
        assert!(parse_roi_geometry_at(&data, usize::MAX).is_err());
    }

    #[test]
    fn rejects_corrupt_counts_unknown_markers_and_nonfinite_coordinates() {
        let original = fixture(0, "test");
        let mut count = original.clone();
        count[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(parse_roi_geometry_at(&count, 0)
            .unwrap_err()
            .contains("count"));
        let mut marker = original.clone();
        marker[16] = 2;
        assert!(parse_roi_geometry_at(&marker, 0)
            .unwrap_err()
            .contains("marker"));
        let mut prefix = original.clone();
        prefix[18] = 4;
        assert!(parse_roi_geometry_at(&prefix, 0)
            .unwrap_err()
            .contains("prefix"));
        let mut nan = original;
        nan[19..27].copy_from_slice(&f64::NAN.to_le_bytes());
        assert!(parse_roi_geometry_at(&nan, 0)
            .unwrap_err()
            .contains("Non-finite"));
    }

    #[test]
    fn rejected_fragment_is_reported_not_promoted_to_a_parsed_graph() {
        let mut data = fixture(0, "invalid");
        data[28] = 0x40;
        data.extend(fixture(0, "valid"));
        let scan = scan_roi_geometry(&data);
        assert_eq!(scan.rejected_candidates.len(), 1);
        assert_eq!(scan.rois.len(), 1);
        assert_eq!(scan.rois[0].name, "valid");
        assert!(!scan.truncated);
        let inventory = scan.into_inventory();
        assert_eq!(inventory.rois[0].point_count, 2);
        assert_eq!(inventory.rois[0].plane_range, [582.1, 582.1]);
    }

    #[test]
    fn rejects_unknown_reference_kind_and_invalid_utf16() {
        let data = fixture(2, "test");
        assert!(parse_roi_geometry_at(&data, 0)
            .unwrap_err()
            .contains("reference kind"));
        let mut data = fixture(0, "test");
        let end = data.len();
        data[end - 2..].copy_from_slice(&0xd800_u16.to_le_bytes());
        assert!(parse_roi_geometry_at(&data, 0)
            .unwrap_err()
            .contains("UTF-16"));
    }

    #[test]
    fn result_and_diagnostic_limits_are_explicit() {
        let valid = fixture(0, "test");
        let scan = scan_roi_geometry(&valid.repeat(MAX_ROIS + 1));
        assert!(scan.truncated);
        assert_eq!(scan.rois.len(), MAX_ROIS);
        let mut invalid = valid;
        invalid[28] = 0x40;
        let scan = scan_roi_geometry(&invalid.repeat(MAX_FAILURES + 1));
        assert!(scan.truncated);
        assert_eq!(scan.rejected_candidates.len(), MAX_FAILURES);
    }

    #[test]
    fn patient_data_inventory_keeps_summaries_without_vertex_arrays() {
        let data = fixture(0, "ROI with spaces");
        let scan = crate::patient_data::scan_patient_data(&data);
        assert_eq!(scan.roi_geometry.rois[0].name, "ROI with spaces");
        assert_eq!(scan.roi_geometry.rois[0].point_count, 2);
        let json = serde_json::to_value(scan).unwrap();
        assert!(json["roi_geometry"]["rois"][0].get("contours").is_none());
        assert_eq!(json["roi_geometry"]["rois"][0]["contour_count"], 1);
    }
}
