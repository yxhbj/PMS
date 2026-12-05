//! Observed model collections: ordered volume records, markers and image masks.
//! These fragments establish membership, not which model is clinically active.

use std::collections::{HashMap, HashSet};

use serde::Serialize;

use crate::image_geometry::{TaichiImageGeometryScan, TaichiPointMarker};
use crate::roi_geometry::{parse_roi_record_at, TaichiGeometryFailure, TaichiRoiGeometryScan};
use crate::serialization::Reader;

const MAX_MODELS: usize = 128;
const MAX_VOLUMES: usize = 1024;
const MAX_MARKERS: usize = 1024;
const MAX_IMAGES: usize = 10_000;
const MAX_MASK_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone, Debug, Serialize)]
pub struct TaichiModelVolume {
    pub offset: usize,
    pub uid: String,
    pub name: String,
    pub contour_count: usize,
    pub properties: crate::roi_properties::TaichiVolumeProperties,
}

#[derive(Clone, Debug, Serialize)]
pub struct TaichiModelCollection {
    pub offset: usize,
    /// Exclusive end of the model name; `controls` continues the sequential walk.
    pub end_offset: usize,
    pub uid: String,
    pub name: String,
    pub series_uid: String,
    /// First UID after the model position; its graph semantics are not yet resolved.
    pub related_uid: String,
    pub source_position: [f64; 3],
    pub volumes: Vec<TaichiModelVolume>,
    pub image_uids: Vec<String>,
    pub markers: Vec<TaichiPointMarker>,
    pub marker_slots: Vec<TaichiPointMarker>,
    pub controls: crate::model_controls::TaichiModelControls,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct TaichiModelCollectionScan {
    pub models: Vec<TaichiModelCollection>,
    pub rejected_candidates: Vec<TaichiGeometryFailure>,
    pub truncated: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct TaichiModelSelection {
    pub model_uid: String,
    pub model_name: String,
    pub image_uids: Vec<String>,
    /// Nonempty volume members explicitly declared by the selected collection.
    pub member_roi_uids: Vec<String>,
    pub control_roi_uids: Vec<String>,
    /// Fragments outside the volume arrays linked uniquely by source image references.
    /// This is not proof that they are declared volume members.
    pub image_linked_roi_uids: Vec<String>,
    pub marker_offsets: Vec<usize>,
}

/// Discovers collections whose first volume has a decoded, nonempty ROI fragment.
/// Leading-empty volume layouts and the enclosing model-list schema remain out of scope.
pub fn scan_model_collections(
    data: &[u8],
    rois: &TaichiRoiGeometryScan,
    geometry: &TaichiImageGeometryScan,
) -> TaichiModelCollectionScan {
    let mut scan = TaichiModelCollectionScan::default();
    let mut end = 0;
    for roi in &rois.rois {
        let Some(offset) = roi.offset.checked_sub(6) else {
            continue;
        };
        if offset < end || data.get(offset..offset + 2) != Some(&[0, 4]) {
            continue;
        }
        // Require the preceding source series UID boundary to avoid confusing
        // scalars before other ROIs with arrays.
        let Some(boundary) = offset.checked_sub(1) else {
            continue;
        };
        if data.get(boundary) != Some(&0)
            || !(boundary.saturating_sub(136)..boundary).any(|start| {
                let mut reader = Reader {
                    data,
                    offset: start,
                };
                reader.uid().is_ok_and(|_| reader.offset == boundary)
            })
        {
            continue;
        }
        if scan.models.len() >= MAX_MODELS || scan.rejected_candidates.len() >= MAX_MODELS {
            scan.truncated = true;
            break;
        }
        match parse_model_collection_at(data, offset, rois, geometry) {
            Ok(model) => {
                end = model.controls.end_offset;
                scan.models.push(model);
            }
            Err(error) => scan
                .rejected_candidates
                .push(TaichiGeometryFailure { offset, error }),
        }
    }
    scan
}

pub fn parse_model_collection_at(
    data: &[u8],
    offset: usize,
    rois: &TaichiRoiGeometryScan,
    geometry: &TaichiImageGeometryScan,
) -> Result<TaichiModelCollection, String> {
    let boundary = offset
        .checked_sub(1)
        .ok_or("Missing model series UID boundary")?;
    if data.get(boundary) != Some(&0) {
        return Err(format!("Missing model series marker at {boundary}"));
    }
    let mut series = Vec::new();
    for start in boundary.saturating_sub(136)..boundary {
        let mut reader = Reader {
            data,
            offset: start,
        };
        if let Ok(uid) = reader.uid() {
            if reader.offset == boundary {
                series.push(uid);
            }
        }
    }
    if series.len() != 1 {
        return Err(format!(
            "Unresolved or ambiguous model series UID at {offset}"
        ));
    }
    let series_uid = series.remove(0);
    let known = rois
        .rois
        .iter()
        .map(|roi| (roi.offset, roi))
        .collect::<HashMap<_, _>>();
    let mut reader = Reader { data, offset };
    let count = reader.count(MAX_VOLUMES, "model volumes")?;
    if count == 0 {
        return Err(format!("Empty volume collection at offset {offset}"));
    }
    let mut volumes = Vec::new();
    let mut seen = HashSet::new();
    for _ in 0..count {
        let start = reader.offset;
        let empty;
        let roi = if let Some(roi) = known.get(&start) {
            *roi
        } else {
            // Never recover a missing nonempty member by searching ahead.
            if data.get(start..start.saturating_add(8)) != Some(&[0, 0, 0, 4, 0, 0, 0, 0]) {
                return Err(format!("Unresolved volume record at offset {start}"));
            }
            empty = parse_roi_record_at(data, start)?;
            &empty
        };
        reader.offset = roi.end_offset;
        if !seen.insert(roi.uid.clone()) {
            return Err(format!("Duplicate model volume UID {}", roi.uid));
        }
        let properties = crate::roi_properties::parse_volume_properties_at(data, reader.offset)?;
        reader.offset = properties.end_offset;
        volumes.push(TaichiModelVolume {
            offset: start,
            uid: roi.uid.clone(),
            name: roi.name.clone(),
            contour_count: roi.contours.len(),
            properties,
        });
    }
    let marker_slot_count = reader.count(MAX_MARKERS, "model marker slots")?;
    let mut marker_slots = Vec::new();
    for _ in 0..marker_slot_count {
        marker_slots.push(marker_record(&mut reader)?);
    }
    let marker_count = reader.count(MAX_MARKERS, "model point markers")?;
    let mut markers = Vec::new();
    for _ in 0..marker_count {
        markers.push(marker_record(&mut reader)?);
    }
    reader.zero()?;
    let extra_count = reader.u32()?;
    if extra_count != 0 {
        return Err(format!(
            "Unsupported model collection between markers and images at {}",
            reader.offset
        ));
    }
    reader.zero()?;
    let image_count = reader.count(MAX_IMAGES, "model images")?;
    if image_count == 0 {
        return Err(format!("Model has no image anchor at offset {offset}"));
    }
    let mut image_uids = Vec::new();
    let mut images_seen = HashSet::new();
    for _ in 0..image_count {
        reader.zero()?;
        let uid = reader.uid()?;
        let dimensions = [reader.u32()?, reader.u32()?];
        let image = geometry.image(&uid)?;
        if !images_seen.insert(uid.clone()) {
            return Err(format!("Duplicate model image UID {uid}"));
        }
        if dimensions != image.dimensions {
            return Err(format!("Model mask/image dimensions disagree for {uid}"));
        }
        if flag(&mut reader)? != 1 {
            return Err(format!("Unsupported model image mask flag for {uid}"));
        }
        reader.zero()?;
        let size = reader.count(MAX_MASK_BYTES, "model mask bytes")?;
        reader.buffer(size)?;
        image_uids.push(uid);
    }
    for marker in markers.iter_mut().chain(marker_slots.iter_mut()) {
        marker.image_uid = image_uids[0].clone();
        marker.following_image_count = image_uids.len();
    }
    let source_position = [reader.f64()?, reader.f64()?, reader.f64()?];
    let related_uid = reader.uid()?;
    let uid = reader.uid()?;
    let name = reader.string()?;
    if name.is_empty() || name.chars().any(char::is_control) {
        return Err(format!("Invalid model name at offset {}", reader.offset));
    }
    let controls = crate::model_controls::parse_model_controls_at(data, reader.offset, rois)?;
    Ok(TaichiModelCollection {
        offset,
        end_offset: reader.offset,
        uid,
        name,
        series_uid,
        related_uid,
        source_position,
        volumes,
        image_uids,
        markers,
        marker_slots,
        controls,
    })
}

fn flag(reader: &mut Reader<'_>) -> Result<u8, String> {
    let value = reader.buffer(1)?[0];
    if value > 1 {
        return Err(format!("Invalid model flag at {}", reader.offset - 1));
    }
    Ok(value)
}

fn marker_record(reader: &mut Reader<'_>) -> Result<TaichiPointMarker, String> {
    let offset = reader.offset;
    let point = [reader.f64()?, reader.f64()?, reader.f64()?];
    let name = reader.string()?;
    let scale = reader.f64()?;
    let properties = [reader.u32()?, reader.u32()?, reader.u32()?];
    if name.chars().any(char::is_control) {
        return Err(format!("Invalid model marker name at {offset}"));
    }
    Ok(TaichiPointMarker {
        offset,
        end_offset: reader.offset,
        name,
        point,
        scale,
        properties,
        image_uid: String::new(),
        following_image_count: 0,
    })
}

impl TaichiModelCollectionScan {
    /// Selection is explicit: no first-model, name, export-count or image-size heuristic.
    pub fn select(
        &self,
        uid: &str,
        rois: &TaichiRoiGeometryScan,
        geometry: &TaichiImageGeometryScan,
    ) -> Result<TaichiModelSelection, String> {
        if self.truncated
            || rois.truncated
            || geometry.truncated
            || !self.rejected_candidates.is_empty()
            || !rois.rejected_candidates.is_empty()
            || !geometry.rejected_candidates.is_empty()
        {
            return Err("Source discovery is incomplete; inspect diagnostics".to_string());
        }

        let mut matching = self.models.iter().filter(|model| model.uid == uid);
        let model = matching
            .next()
            .ok_or_else(|| format!("Unresolved model UID {uid}"))?;
        if matching.next().is_some() {
            return Err(format!("Ambiguous model UID {uid}"));
        }
        if model.marker_slots.iter().any(|slot| !slot.name.is_empty()) {
            return Err(
                "Named model marker slots are not yet mapped to exported point objects".to_string(),
            );
        }
        let images = model
            .image_uids
            .iter()
            .map(String::as_str)
            .collect::<HashSet<_>>();
        let owned = self
            .models
            .iter()
            .flat_map(|m| {
                m.volumes
                    .iter()
                    .map(|v| v.offset)
                    .chain(m.controls.rois.iter().map(|r| r.offset))
            })
            .collect::<HashSet<_>>();
        let members = model
            .volumes
            .iter()
            .filter(|v| v.contour_count > 0)
            .map(|v| v.uid.as_str())
            .collect::<HashSet<_>>();
        let mut member_roi_uids = Vec::new();
        let controls = model
            .controls
            .rois
            .iter()
            .filter(|r| r.contour_count > 0)
            .map(|r| r.uid.as_str())
            .collect::<HashSet<_>>();
        if members.iter().any(|uid| controls.contains(uid)) {
            return Err("ROI belongs to both volume and control arrays".into());
        }
        let mut control_roi_uids = Vec::new();
        let mut image_linked_roi_uids = Vec::new();
        let mut roi_uids = HashSet::new();
        for roi in &rois.rois {
            if !roi_uids.insert(roi.uid.as_str()) {
                return Err(format!("Ambiguous ROI UID {}", roi.uid));
            }
            if owned.contains(&roi.offset)
                && !members.contains(roi.uid.as_str())
                && !controls.contains(roi.uid.as_str())
            {
                continue;
            }
            let mut referenced = HashSet::new();
            for contour in &roi.contours {
                match contour.reference_kind {
                    0 => {
                        let frame = geometry.frame(&contour.primary_uid)?;
                        geometry.image(&frame.image_uid)?;
                        referenced.insert(frame.image_uid.as_str());
                    }
                    1 => (),
                    _ => return Err("Unknown source contour reference discriminator".to_string()),
                }
            }
            let in_model = referenced.iter().any(|uid| images.contains(uid));
            if members.contains(roi.uid.as_str()) || controls.contains(roi.uid.as_str()) || in_model
            {
                if referenced.is_empty() || !referenced.iter().all(|uid| images.contains(uid)) {
                    return Err(format!("ROI {} has no unique model image scope", roi.uid));
                }
                if members.contains(roi.uid.as_str()) {
                    member_roi_uids.push(roi.uid.clone());
                } else if controls.contains(roi.uid.as_str()) {
                    control_roi_uids.push(roi.uid.clone());
                } else {
                    let owners = self
                        .models
                        .iter()
                        .filter(|m| {
                            referenced
                                .iter()
                                .all(|uid| m.image_uids.iter().any(|i| i == uid))
                        })
                        .count();
                    if owners != 1 {
                        return Err(format!("Ambiguous image-linked ROI model for {}", roi.uid));
                    }
                    image_linked_roi_uids.push(roi.uid.clone());
                }
            }
        }
        if member_roi_uids.len() != members.len() {
            return Err("Selected model contains unresolved volume members".to_string());
        }
        if control_roi_uids.len() != controls.len() {
            return Err("Selected model contains unresolved control ROI members".into());
        }
        Ok(TaichiModelSelection {
            model_uid: model.uid.clone(),
            model_name: model.name.clone(),
            image_uids: model.image_uids.clone(),
            member_roi_uids,
            control_roi_uids,
            image_linked_roi_uids,
            marker_offsets: model.markers.iter().map(|m| m.offset).collect(),
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::image_geometry::{TaichiImageFrame, TaichiImageGeometry};
    use crate::roi_geometry::scan_roi_geometry;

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
    fn integer(data: &mut Vec<u8>, value: u32) {
        buffer(data, &value.to_le_bytes());
    }
    fn scalar(data: &mut Vec<u8>, value: f64) {
        buffer(data, &value.to_le_bytes());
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

    fn roi(data: &mut Vec<u8>, uid: &str, frame: &str, nonempty: bool) {
        data.extend([0, 0]);
        integer(data, u32::from(nonempty));
        if nonempty {
            data.extend([0, 0]);
            integer(data, 1);
            data.push(0);
            for value in [1.0, 2.0, 0.0] {
                scalar(data, value);
            }
            data.push(0);
            integer(data, 4);
            integer(data, 4);
            data.push(0);
            integer(data, 16);
            buffer(data, &[0; 128]);
            for _ in 0..4 {
                scalar(data, 0.0);
            }
            data.push(0);
            text(data, frame);
            text(data, "1.2.999");
            scalar(data, 3.0);
        }
        for _ in 0..3 {
            buffer(data, &[0; 2]);
        }
        text(data, uid);
        text(
            data,
            if nonempty {
                "same ROI name"
            } else {
                "<<_empty_>>"
            },
        );
    }

    fn volume_tail(data: &mut Vec<u8>) {
        integer(data, 0);
        scalar(data, 0.0);
        scalar(data, 0.0);
        integer(data, 6);
        text(data, "description");
        for _ in 0..3 {
            integer(data, 0);
        }
        scalar(data, 0.0);
        scalar(data, 0.0);
        text(data, "cGy");
        buffer(data, &[0]);
    }

    fn marker(data: &mut Vec<u8>, index: u32, name: &str) {
        for value in [1.0, 2.0, 3.0] {
            scalar(data, value);
        }
        text(data, name);
        scalar(data, 1.0);
        for value in [index, index, 0] {
            integer(data, value);
        }
    }

    fn control_tail(data: &mut Vec<u8>) {
        integer(data, 0);
        scalar(data, 0.0);
        scalar(data, 0.0);
        for value in [3, 0, 0] {
            integer(data, value);
        }
        buffer(data, &[1]);
        buffer(data, &415_u16.to_le_bytes());
        buffer(data, &[0]);
        for _ in 0..5 {
            integer(data, 0);
        }
    }

    pub(crate) fn fixture() -> (Vec<u8>, TaichiRoiGeometryScan, TaichiImageGeometryScan) {
        let mut data = vec![0xff];
        let mut geometry = TaichiImageGeometryScan::default();
        for index in 1..=2 {
            let image_uid = format!("1.2.{index}0");
            let frame_uid = format!("1.2.{index}1");
            let mut matrix = [0.0; 16];
            for i in [0, 5, 10, 15] {
                matrix[i] = 1.0;
            }
            matrix[14] = -3.0;
            geometry.images.push(TaichiImageGeometry {
                offset: 0,
                end_offset: 0,
                uid: image_uid.clone(),
                original_sop_uid: format!("1.2.{index}2"),
                matrix,
                spacing: [1.0; 2],
                dimensions: [2; 2],
                plane_position: 3.0,
                slice_thickness: 1.0,
            });
            let mut frame_matrix = [0_f32; 16];
            for i in [0, 5, 10, 15] {
                frame_matrix[i] = 1.0;
            }
            frame_matrix[14] = 3.0;
            geometry.frames.push(TaichiImageFrame {
                end_offset: 0,
                offset: 0,
                uid: frame_uid.clone(),
                image_uid: image_uid.clone(),
                matrix: frame_matrix,
                auxiliary: [0.0; 2],
                values: [0, 0, 1],
            });
            text(&mut data, &image_uid);
            data.push(0);
            integer(&mut data, 2);
            roi(&mut data, &format!("1.2.{index}10"), &frame_uid, true);
            volume_tail(&mut data);
            roi(&mut data, &format!("1.2.{index}11"), &frame_uid, false);
            volume_tail(&mut data);
            integer(&mut data, 2);
            marker(&mut data, 0, "");
            marker(&mut data, 5, "");
            integer(&mut data, 3);
            for i in 0..3 {
                marker(&mut data, i, &format!("marker {i}"));
            }
            data.push(0);
            integer(&mut data, 0);
            data.push(0);
            integer(&mut data, 1);
            data.push(0);
            text(&mut data, &image_uid);
            integer(&mut data, 2);
            integer(&mut data, 2);
            buffer(&mut data, &[1]);
            data.push(0);
            integer(&mut data, 3);
            buffer(&mut data, &[0x12, 0x34, 0x56]);
            for _ in 0..3 {
                scalar(&mut data, 0.0);
            }
            text(&mut data, &format!("1.2.{index}12"));
            text(&mut data, &format!("1.2.{index}13"));
            text(&mut data, "same model name");
            crate::model_controls::append_empty_fixture(&mut data);
            let count_offset = data.len() - 4;
            data[count_offset..].copy_from_slice(&2_u32.to_le_bytes());
            roi(&mut data, &format!("1.2.{index}50"), &frame_uid, true);
            control_tail(&mut data);
            roi(&mut data, &format!("1.2.{index}51"), &frame_uid, false);
            control_tail(&mut data);
        }
        // This is a linked fragment, not a declared volume-array member.
        roi(&mut data, "1.2.888", "1.2.11", true);
        let rois = scan_roi_geometry(&data);
        assert!(rois.rejected_candidates.is_empty());
        assert_eq!(rois.rois.len(), 5);
        (data, rois, geometry)
    }

    #[test]
    fn walks_both_collections_empty_slots_and_multiple_markers_without_reference() {
        let (data, rois, geometry) = fixture();
        let scan = scan_model_collections(&data, &rois, &geometry);
        assert!(
            scan.rejected_candidates.is_empty(),
            "{:?}",
            scan.rejected_candidates
        );
        assert_eq!(scan.models.len(), 2);
        for model in &scan.models {
            assert_eq!(model.volumes.len(), 2);
            assert_eq!(model.volumes[1].contour_count, 0);
            assert_eq!(model.marker_slots.len(), 2);
            assert_eq!(model.markers.len(), 3);
            assert_eq!(model.controls.rois.len(), 2);
            assert_eq!(model.controls.rois[1].contour_count, 0);
            assert_eq!(
                model.controls.rois[0]
                    .properties
                    .interpreted_type()
                    .unwrap(),
                "SUPPORT"
            );
            for marker in &model.markers {
                assert_eq!(marker.image_uid, model.image_uids[0]);
                assert_eq!(marker.following_image_count, 1);
                assert!(geometry.project_marker(marker).is_ok());
            }
        }
        let selected = scan.select("1.2.113", &rois, &geometry).unwrap();
        assert_eq!(selected.image_uids, ["1.2.10"]);
        assert_eq!(selected.member_roi_uids, ["1.2.110"]);
        assert_eq!(selected.control_roi_uids, ["1.2.150"]);
        assert_eq!(selected.image_linked_roi_uids, ["1.2.888"]);
        assert_eq!(selected.marker_offsets.len(), 3);
        let selected = scan.select("1.2.213", &rois, &geometry).unwrap();
        assert_eq!(selected.member_roi_uids, ["1.2.210"]);
        assert_eq!(selected.control_roi_uids, ["1.2.250"]);
        assert!(selected.image_linked_roi_uids.is_empty());
        assert!(scan
            .select("", &rois, &geometry)
            .unwrap_err()
            .contains("Unresolved"));
    }

    #[test]
    fn every_collection_truncation_is_an_error_not_a_partial_success() {
        let (data, rois, geometry) = fixture();
        let scan = scan_model_collections(&data, &rois, &geometry);
        let model = &scan.models[0];
        for end in 0..model.controls.end_offset {
            assert!(
                parse_model_collection_at(&data[..end], model.offset, &rois, &geometry).is_err(),
                "{end}"
            );
        }
        assert!(parse_model_collection_at(&data, usize::MAX, &rois, &geometry).is_err());
    }

    #[test]
    fn corrupt_counts_and_nonfinite_markers_have_explicit_diagnostics() {
        let (mut data, rois, geometry) = fixture();
        let scan = scan_model_collections(&data, &rois, &geometry);
        let model = &scan.models[0];
        let marker_offset = model.markers[0].offset;
        data[marker_offset + 2..marker_offset + 10].copy_from_slice(&f64::NAN.to_le_bytes());
        let broken = scan_model_collections(&data, &rois, &geometry);
        assert_eq!(broken.rejected_candidates.len(), 1);
        assert!(broken.select("1.2.113", &rois, &geometry).is_err());
        let (mut data, rois, geometry) = fixture();
        data[model.offset + 2..model.offset + 6].copy_from_slice(&1025_u32.to_le_bytes());
        assert!(
            parse_model_collection_at(&data, model.offset, &rois, &geometry)
                .unwrap_err()
                .contains("limit")
        );
    }

    #[test]
    fn dangling_images_wrong_dimensions_and_duplicate_volume_ids_fail() {
        let (data, rois, mut geometry) = fixture();
        let start = rois.rois[0].offset - 6;
        geometry.images[0].dimensions[0] = 3;
        assert!(parse_model_collection_at(&data, start, &rois, &geometry)
            .unwrap_err()
            .contains("dimensions"));
        geometry.images.remove(0);
        assert!(parse_model_collection_at(&data, start, &rois, &geometry)
            .unwrap_err()
            .contains("Unresolved"));
        let (mut data, rois, geometry) = fixture();
        let needle = "1.2.111"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        let p = data
            .windows(needle.len())
            .position(|bytes| bytes == needle)
            .unwrap();
        data[p..p + needle.len()].copy_from_slice(
            &"1.2.110"
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>(),
        );
        assert!(parse_model_collection_at(&data, start, &rois, &geometry)
            .unwrap_err()
            .contains("Duplicate"));
    }

    #[test]
    fn ambiguous_model_and_linked_roi_ownership_is_never_guessed() {
        let (data, mut rois, geometry) = fixture();
        let mut scan = scan_model_collections(&data, &rois, &geometry);
        scan.models.push(scan.models[0].clone());
        assert!(scan
            .select("1.2.113", &rois, &geometry)
            .unwrap_err()
            .contains("Ambiguous model"));
        scan.models.pop();
        scan.models[1].image_uids = scan.models[0].image_uids.clone();
        assert!(scan
            .select("1.2.113", &rois, &geometry)
            .unwrap_err()
            .contains("Ambiguous image-linked"));
        let scan = scan_model_collections(&data, &rois, &geometry);
        let mut contour = rois.rois[0].contours[0].clone();
        contour.primary_uid = "1.2.21".into();
        rois.rois[0].contours.push(contour);
        assert!(scan
            .select("1.2.113", &rois, &geometry)
            .unwrap_err()
            .contains("unique model image scope"));
    }

    #[test]
    fn same_name_or_point_counts_do_not_choose_the_other_model() {
        let (data, mut rois, mut geometry) = fixture();
        let scan = scan_model_collections(&data, &rois, &geometry);
        assert_eq!(scan.models[0].name, scan.models[1].name);
        let chosen = scan.select("1.2.213", &rois, &geometry).unwrap();
        assert_eq!(chosen.image_uids, ["1.2.20"]);
        geometry.frames[0].image_uid = "1.2.404".into();
        assert!(scan
            .select("1.2.113", &rois, &geometry)
            .unwrap_err()
            .contains("Unresolved"));
        rois.truncated = true;
        assert!(scan
            .select("1.2.213", &rois, &geometry)
            .unwrap_err()
            .contains("incomplete"));
    }

    #[test]
    fn preceding_boundary_uid_is_not_assumed_to_identify_an_image() {
        let (mut data, rois, geometry) = fixture();
        let needle = "1.2.10"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        let p = data
            .windows(needle.len())
            .position(|bytes| bytes == needle)
            .unwrap();
        data[p..p + needle.len()].copy_from_slice(
            &"1.2.99"
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>(),
        );
        let scan = scan_model_collections(&data, &rois, &geometry);
        assert_eq!(scan.models.len(), 2);
        assert!(scan.rejected_candidates.is_empty());
    }

    #[test]
    fn named_marker_slots_are_retained_but_not_silently_dropped_from_selection() {
        let (data, rois, geometry) = fixture();
        let mut scan = scan_model_collections(&data, &rois, &geometry);
        scan.models[0].marker_slots[0].name = "unobserved named slot".into();
        assert!(scan
            .select("1.2.113", &rois, &geometry)
            .unwrap_err()
            .contains("marker slots"));
        let json = serde_json::to_value(&scan).unwrap();
        assert_eq!(
            json["models"][0]["marker_slots"][0]["name"],
            "unobserved named slot"
        );
    }

    #[test]
    fn counted_control_membership_does_not_depend_on_unique_image_ownership() {
        let (data, mut rois, geometry) = fixture();
        let mut scan = scan_model_collections(&data, &rois, &geometry);
        scan.models[1].image_uids = scan.models[0].image_uids.clone();
        rois.rois.retain(|r| r.uid != "1.2.888");
        let selected = scan.select("1.2.113", &rois, &geometry).unwrap();
        assert_eq!(selected.control_roi_uids, ["1.2.150"]);
        assert!(selected.image_linked_roi_uids.is_empty());
    }

    #[test]
    fn control_count_duplicate_slots_and_unresolved_members_are_errors() {
        let (mut data, rois, geometry) = fixture();
        let scan = scan_model_collections(&data, &rois, &geometry);
        let first = &scan.models[0];
        let count = first.controls.control_count_offset;
        data[count + 2..count + 6].copy_from_slice(&1025_u32.to_le_bytes());
        assert!(
            parse_model_collection_at(&data, first.offset, &rois, &geometry)
                .unwrap_err()
                .contains("limit")
        );
        let (mut data, rois, geometry) = fixture();
        let old = "1.2.151"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        let offset = data.windows(old.len()).position(|b| b == old).unwrap();
        let duplicate = "1.2.150"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        data[offset..offset + old.len()].copy_from_slice(&duplicate);
        assert!(
            parse_model_collection_at(&data, first.offset, &rois, &geometry)
                .unwrap_err()
                .contains("Duplicate control")
        );
        let (data, mut rois, geometry) = fixture();
        rois.rois.retain(|r| r.uid != "1.2.150");
        assert!(
            parse_model_collection_at(&data, first.offset, &rois, &geometry)
                .unwrap_err()
                .contains("Unresolved control")
        );
    }
}
