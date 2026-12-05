//! Source graph identities and observed image-series metadata fragments.

use std::collections::HashSet;

use serde::Serialize;

use crate::model_collections::TaichiModelCollectionScan;
use crate::roi_geometry::TaichiGeometryFailure;
use crate::serialization::Reader;

#[derive(Clone, Debug, Serialize)]
pub struct TaichiGraphIdentity {
    pub patient_uid: String,
    pub study_uid: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct TaichiSeriesMetadata {
    pub offset: usize,
    pub end_offset: usize,
    pub uid: String,
    /// Retained without assigning unverified imported study/series semantics.
    pub imported_uid_fields: [String; 2],
    pub frame_of_reference_uid: String,
    pub reserved_values: [u32; 3],
    pub description: String,
    pub patient_position: String,
    pub label: String,
    pub secondary_position: String,
    pub institution: String,
    /// Observed Julian day; research export validates the calendar conversion.
    pub date_value: u32,
    pub time_value: u64,
    /// Inclusive source-plane min/max, not CT window center/width.
    pub source_plane_range: [f64; 2],
    pub flags: [u8; 6],
    pub manufacturer: String,
    pub manufacturer_model: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct TaichiSeriesPatient {
    pub offset: usize,
    pub end_offset: usize,
    pub name: String,
    pub id: String,
    pub birth_julian_day: u32,
    pub sex_code: u32,
    pub timestamp_value: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TaichiPlanKind {
    Clinical,
    Qa,
    Unknown,
}

/// Classification by source image identity, not model names or approval flags.
pub fn classify_plan_kind(archive_patient_id: &str, image_patient_id: &str) -> TaichiPlanKind {
    let archive_id = archive_patient_id.trim();
    let image_id = image_patient_id.trim();
    if archive_id.is_empty() || image_id.is_empty() {
        TaichiPlanKind::Unknown
    } else if archive_id == image_id {
        TaichiPlanKind::Clinical
    } else {
        TaichiPlanKind::Qa
    }
}

/// The observed patient-properties schema immediately preceding a series fragment.
pub fn parse_series_patient_before(data: &[u8], end: usize) -> Result<TaichiSeriesPatient, String> {
    if end > data.len() {
        return Err("Source series patient boundary exceeds payload".into());
    }
    let mut candidates = Vec::new();
    for offset in end.saturating_sub(4096)..end {
        if data.get(offset..offset.saturating_add(2)) != Some(&[0, 4]) {
            continue;
        }
        if let Ok(patient) = parse_series_patient_at(&data[..end], offset) {
            if patient.end_offset == end {
                candidates.push(patient);
            }
        }
    }
    if candidates.len() != 1 {
        return Err(format!(
            "Unresolved or ambiguous source patient metadata before series at {end}"
        ));
    }
    Ok(candidates.remove(0))
}

pub fn parse_series_patient_at(data: &[u8], offset: usize) -> Result<TaichiSeriesPatient, String> {
    let mut reader = Reader { data, offset };
    let name = reader.string()?;
    let id = reader.string()?;
    let birth_julian_day = reader.u32()?;
    let sex_code = reader.u32()?;
    if name.is_empty()
        || id.is_empty()
        || name.chars().chain(id.chars()).any(char::is_control)
        || reader.u32()? != 0
        || reader.buffer(1)? != [1]
    {
        return Err("Unsupported source patient properties".into());
    }
    reader.string()?;
    for _ in 0..5 {
        if reader.u32()? != 0 {
            return Err("Unsupported source patient fields".into());
        }
    }
    let timestamp_value = reader.u64()?;
    for value in [0, 1, 0, 1, u32::MAX] {
        if reader.u32()? != value {
            return Err("Unsupported source patient suffix".into());
        }
    }
    Ok(TaichiSeriesPatient {
        offset,
        end_offset: reader.offset,
        name,
        id,
        birth_julian_day,
        sex_code,
        timestamp_value,
    })
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct TaichiSeriesScan {
    pub series: Vec<TaichiSeriesMetadata>,
    pub rejected_candidates: Vec<TaichiGeometryFailure>,
    pub truncated: bool,
}

pub fn parse_graph_identity(data: &[u8]) -> Result<TaichiGraphIdentity, String> {
    let mut reader = Reader { data, offset: 0 };
    Ok(TaichiGraphIdentity {
        patient_uid: reader.uid()?,
        study_uid: reader.uid()?,
    })
}

pub fn parse_graph_producer(data: &[u8]) -> Result<String, String> {
    let mut reader = Reader { data, offset: 0 };
    reader.uid()?;
    reader.uid()?;
    if reader.buffer(1)? != [1] {
        return Err("Unsupported source graph producer flag".into());
    }
    reader.string()?;
    reader.string()
}

pub fn parse_series_metadata_at(
    data: &[u8],
    offset: usize,
) -> Result<TaichiSeriesMetadata, String> {
    let mut reader = Reader { data, offset };
    let uid = reader.uid()?;
    let imported_uid_fields = [reader.uid()?, reader.uid()?];
    let frame_of_reference_uid = reader.uid()?;
    let a = reader.u32()?;
    let b = reader.u32()?;
    let description = reader.string()?;
    let c = reader.u32()?;
    let patient_position = reader.string()?;
    let label = reader.string()?;
    let secondary_position = reader.string()?;
    let institution = reader.string()?;
    let date_value = reader.u32()?;
    let time_value = reader.u64()?;
    let source_plane_range = [reader.f64()?, reader.f64()?];
    if source_plane_range[0] > source_plane_range[1] {
        return Err(format!("Reversed source series plane range at {offset}"));
    }
    let mut flags = [0; 6];
    for flag in &mut flags {
        *flag = reader.buffer(1)?[0];
        if *flag > 1 {
            return Err(format!("Invalid series flag at {}", reader.offset - 1));
        }
    }
    let manufacturer = reader.string()?;
    let manufacturer_model = reader.string()?;
    if [a, b, c] != [0; 3]
        || label.is_empty()
        || [
            &description,
            &patient_position,
            &label,
            &secondary_position,
            &institution,
            &manufacturer,
            &manufacturer_model,
        ]
        .iter()
        .any(|value| value.chars().any(char::is_control))
    {
        return Err(format!("Unsupported source series properties at {offset}"));
    }
    Ok(TaichiSeriesMetadata {
        offset,
        end_offset: reader.offset,
        uid,
        imported_uid_fields,
        frame_of_reference_uid,
        reserved_values: [a, b, c],
        description,
        patient_position,
        label,
        secondary_position,
        institution,
        date_value,
        time_value,
        source_plane_range,
        flags,
        manufacturer,
        manufacturer_model,
    })
}

impl TaichiSeriesMetadata {
    pub fn validate_image_planes(
        &self,
        images: &[&crate::TaichiImageGeometry],
    ) -> Result<(), String> {
        if images.is_empty() {
            return Err("Cannot validate series plane range without source images".into());
        }
        if !self.source_plane_range.iter().all(|v| v.is_finite())
            || self.source_plane_range[0] > self.source_plane_range[1]
        {
            return Err("Invalid source series plane range".into());
        }
        let mut range = [f64::INFINITY, f64::NEG_INFINITY];
        for image in images {
            if !image.plane_position.is_finite() {
                return Err(format!("Non-finite source image plane for {}", image.uid));
            }
            range[0] = range[0].min(image.plane_position);
            range[1] = range[1].max(image.plane_position);
        }
        if range
            .iter()
            .zip(self.source_plane_range)
            .any(|(actual, expected)| (actual - expected).abs() > 0.0001)
        {
            return Err(format!(
                "Source series plane range {:?} differs from selected image bounds {range:?}",
                self.source_plane_range
            ));
        }
        Ok(())
    }
}

pub fn scan_series_metadata(data: &[u8], models: &TaichiModelCollectionScan) -> TaichiSeriesScan {
    let uids = models
        .models
        .iter()
        .map(|model| model.series_uid.as_str())
        .collect::<HashSet<_>>();
    let mut scan = TaichiSeriesScan::default();
    for offset in 0..data.len() {
        if data.get(offset..offset.saturating_add(2)) != Some(&[0, 4]) {
            continue;
        }
        let mut reader = Reader { data, offset };
        let Ok(uid) = reader.uid() else {
            continue;
        };
        if !uids.contains(uid.as_str()) {
            continue;
        }
        if reader.uid().is_err()
            || reader.uid().is_err()
            || reader.uid().is_err()
            || data.get(reader.offset..reader.offset.saturating_add(2)) != Some(&[0, 4])
        {
            continue;
        }
        match parse_series_metadata_at(data, offset) {
            Ok(series) => scan.series.push(series),
            Err(error) => scan
                .rejected_candidates
                .push(TaichiGeometryFailure { offset, error }),
        }
        if scan.series.len() >= 128 || scan.rejected_candidates.len() >= 128 {
            scan.truncated = true;
            break;
        }
    }
    scan
}

impl TaichiSeriesScan {
    pub fn series(&self, uid: &str) -> Result<&TaichiSeriesMetadata, String> {
        if self.truncated || !self.rejected_candidates.is_empty() {
            return Err("Source series discovery is incomplete; inspect diagnostics".into());
        }
        let mut matches = self.series.iter().filter(|series| series.uid == uid);
        let series = matches
            .next()
            .ok_or_else(|| format!("Unresolved source series UID {uid}"))?;
        if matches.next().is_some() {
            return Err(format!("Ambiguous source series UID {uid}"));
        }
        Ok(series)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn classifies_plan_by_source_image_patient_id() {
        use super::{classify_plan_kind, TaichiPlanKind};
        assert_eq!(
            classify_plan_kind(" MRN001 ", "MRN001"),
            TaichiPlanKind::Clinical
        );
        assert_eq!(classify_plan_kind("MRN001", "PHANTOM"), TaichiPlanKind::Qa);
        assert_eq!(classify_plan_kind("", "PHANTOM"), TaichiPlanKind::Unknown);
        assert_eq!(classify_plan_kind("MRN001", " "), TaichiPlanKind::Unknown);
        assert_eq!(classify_plan_kind("001", "1"), TaichiPlanKind::Qa);
    }

    use super::*;

    fn buffer(data: &mut Vec<u8>, bytes: &[u8]) {
        data.extend([
            0,
            if bytes.len() < 256 {
                bytes.len() as u8
            } else {
                0
            },
        ]);
        data.extend(bytes);
    }
    fn integer(data: &mut Vec<u8>, v: u32) {
        buffer(data, &v.to_le_bytes());
    }
    fn text(data: &mut Vec<u8>, value: &str) {
        let bytes = value
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        integer(data, (bytes.len() / 2) as u32);
        if !bytes.is_empty() {
            buffer(data, &bytes);
        }
    }
    fn fixture() -> Vec<u8> {
        let mut data = Vec::new();
        for uid in ["1.2.3", "1.2.4", "1.2.5", "1.2.6"] {
            text(&mut data, uid);
        }
        integer(&mut data, 0);
        integer(&mut data, 0);
        text(&mut data, "source CT");
        integer(&mut data, 0);
        for text_value in ["HFS", "series label", "HFS", "institution"] {
            text(&mut data, text_value);
        }
        integer(&mut data, 2460000);
        buffer(&mut data, &1234567890_u64.to_le_bytes());
        for scalar in [40_f64, 400_f64] {
            buffer(&mut data, &scalar.to_le_bytes());
        }
        for _ in 0..6 {
            buffer(&mut data, &[0]);
        }
        text(&mut data, "source manufacturer");
        text(&mut data, "source model");
        data
    }
    #[test]
    fn preserves_identities_without_interpreting_timestamp_or_imported_uids() {
        let data = fixture();
        let series = parse_series_metadata_at(&data, 0).unwrap();
        assert_eq!(series.uid, "1.2.3");
        assert_eq!(series.imported_uid_fields, ["1.2.4", "1.2.5"]);
        assert_eq!(series.frame_of_reference_uid, "1.2.6");
        assert_eq!(series.time_value, 1234567890);
        assert_eq!(series.source_plane_range, [40.0, 400.0]);
        assert_eq!(series.patient_position, "HFS");
        assert_eq!(parse_graph_identity(&data).unwrap().study_uid, "1.2.4");
        let mut shifted = vec![255];
        shifted.extend(&data);
        assert_eq!(
            parse_series_metadata_at(&shifted, 1).unwrap().description,
            "source CT"
        );
    }

    #[test]
    fn graph_identity_keeps_patient_and_study_distinct_and_requires_both() {
        let mut data = Vec::new();
        text(&mut data, "1.2.3");
        let first_end = data.len();
        text(&mut data, "1.2.4");
        let identity = parse_graph_identity(&data).unwrap();
        assert_eq!(identity.patient_uid, "1.2.3");
        assert_eq!(identity.study_uid, "1.2.4");
        for end in 0..data.len() {
            assert!(parse_graph_identity(&data[..end]).is_err(), "{end}");
        }
        data[first_end] = 255;
        assert!(parse_graph_identity(&data).is_err());
    }

    #[test]
    fn series_discovery_uses_source_model_uid_and_retains_rejected_candidates() {
        let mut models = TaichiModelCollectionScan::default();
        models.models.push(crate::TaichiModelCollection {
            offset: 0,
            end_offset: 0,
            uid: "1.2.9".into(),
            name: "source model".into(),
            series_uid: "1.2.3".into(),
            related_uid: "1.2.8".into(),
            source_position: [0.0; 3],
            volumes: vec![],
            image_uids: vec![],
            markers: vec![],
            marker_slots: vec![],
            controls: {
                let mut bytes = Vec::new();
                crate::model_controls::append_empty_fixture(&mut bytes);
                crate::model_controls::parse_model_controls_at(&bytes, 0, &Default::default())
                    .unwrap()
            },
        });
        let mut data = vec![255];
        // A UID reference without the series schema is not a series.
        text(&mut data, "1.2.3");
        data.extend([255; 4]);
        let offset = data.len();
        data.extend(fixture());
        let scan = scan_series_metadata(&data, &models);
        assert!(scan.rejected_candidates.is_empty());
        assert_eq!(scan.series("1.2.3").unwrap().offset, offset);
        assert!(
            scan_series_metadata(&data, &TaichiModelCollectionScan::default())
                .series
                .is_empty()
        );
        data.pop();
        let scan = scan_series_metadata(&data, &models);
        assert_eq!(scan.rejected_candidates.len(), 1);
        assert!(scan.series("1.2.3").is_err());
    }
    #[test]
    fn truncation_and_invalid_values_do_not_pass() {
        let data = fixture();
        for end in 0..data.len() {
            assert!(parse_series_metadata_at(&data[..end], 0).is_err(), "{end}");
        }
        assert!(parse_series_metadata_at(&data, usize::MAX).is_err());
        let mut data = fixture();
        let index = data
            .windows(10)
            .position(|v| v == [0, 8, 0, 0, 0, 0, 0, 0, 68, 64])
            .unwrap();
        data[index + 2..index + 10].copy_from_slice(&f64::NAN.to_le_bytes());
        assert!(parse_series_metadata_at(&data, 0)
            .unwrap_err()
            .contains("Non-finite"));
    }
    #[test]
    fn missing_duplicate_or_partial_series_cannot_be_selected() {
        let series = parse_series_metadata_at(&fixture(), 0).unwrap();
        let mut scan = TaichiSeriesScan::default();
        assert!(scan.series("1.2.3").is_err());
        scan.series.push(series.clone());
        assert!(scan.series("1.2.3").is_ok());
        scan.series.push(series);
        assert!(scan.series("1.2.3").unwrap_err().contains("Ambiguous"));
        scan.series.pop();
        scan.truncated = true;
        assert!(scan.series("1.2.3").unwrap_err().contains("incomplete"));
    }

    #[test]
    fn parses_only_patient_properties_ending_at_exact_series_boundary() {
        let mut data = vec![255];
        text(&mut data, "Source^Patient");
        text(&mut data, "P-001");
        integer(&mut data, 2440588);
        integer(&mut data, 1);
        integer(&mut data, 0);
        buffer(&mut data, &[1]);
        text(&mut data, "UNKNOWN");
        for _ in 0..5 {
            integer(&mut data, 0);
        }
        buffer(&mut data, &123_u64.to_le_bytes());
        for v in [0, 1, 0, 1, u32::MAX] {
            integer(&mut data, v);
        }
        let end = data.len();
        let identity = parse_series_patient_before(&data, end).unwrap();
        assert_eq!(identity.offset, 1);
        assert_eq!(identity.id, "P-001");
        assert_eq!(identity.birth_julian_day, 2440588);
        assert_eq!(identity.sex_code, 1);
        assert!(parse_series_patient_before(&data, end - 1).is_err());
        assert!(parse_series_patient_before(&data, usize::MAX).is_err());
    }

    #[test]
    fn plane_bounds_are_checked_against_source_images_not_window_values() {
        let mut series = parse_series_metadata_at(&fixture(), 0).unwrap();
        let mut first = crate::TaichiImageGeometry {
            offset: 0,
            end_offset: 0,
            uid: "1.2.10".into(),
            original_sop_uid: "1.2.11".into(),
            matrix: [0.0; 16],
            spacing: [1.0; 2],
            dimensions: [2; 2],
            plane_position: 40.0,
            slice_thickness: 1.0,
        };
        let mut last = first.clone();
        last.uid = "1.2.20".into();
        last.plane_position = 400.0;
        series.validate_image_planes(&[&last, &first]).unwrap();
        assert!(series.validate_image_planes(&[]).is_err());
        last.plane_position += 0.00011;
        assert!(series
            .validate_image_planes(&[&first, &last])
            .unwrap_err()
            .contains("bounds"));
        last.plane_position = 400.0;
        first.plane_position = f64::NAN;
        assert!(series
            .validate_image_planes(&[&first, &last])
            .unwrap_err()
            .contains("Non-finite"));
        series.source_plane_range = [400.0, 40.0];
        assert!(series.validate_image_planes(&[&last]).is_err());
        series.source_plane_range = [f64::INFINITY, f64::INFINITY];
        assert!(series.validate_image_planes(&[&last]).is_err());
        let mut data = fixture();
        let index = data
            .windows(10)
            .position(|v| v == [0, 8, 0, 0, 0, 0, 0, 0, 68, 64])
            .unwrap();
        data[index + 2..index + 10].copy_from_slice(&401_f64.to_le_bytes());
        assert!(parse_series_metadata_at(&data, 0)
            .unwrap_err()
            .contains("Reversed"));
    }
}
