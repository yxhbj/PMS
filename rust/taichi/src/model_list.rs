//! Sequential counted model envelopes following the patient/audit prefix.
//! This establishes structural ownership, not clinical activity or approval.

use std::collections::HashSet;

use serde::Serialize;

use crate::image_geometry::TaichiImageGeometryScan;
use crate::model_collections::TaichiModelCollectionScan;
use crate::roi_geometry::TaichiRoiGeometryScan;
use crate::serialization::Reader;

#[derive(Clone, Debug, Serialize)]
pub struct TaichiModelLevel {
    pub color_code: u32,
    pub value: f32,
    pub flags: [u8; 2],
}

#[derive(Clone, Debug, Serialize)]
pub struct TaichiModelPrefix {
    pub offset: usize,
    pub end_offset: usize,
    pub levels: Vec<TaichiModelLevel>,
    pub scalar: f32,
    pub integer_arrays: [Vec<u32>; 2],
    /// Framing and exact size are known; internal meanings remain unresolved.
    pub opaque_properties: Vec<u8>,
    pub repeated_scalar: f32,
    pub grid_offset: usize,
    pub packet_uid: String,
    pub image_uids: Vec<String>,
    pub image_properties: Vec<u8>,
    pub plane_values: [f64; 2],
}

#[derive(Clone, Debug, Serialize)]
pub struct TaichiModelTail {
    pub offset: usize,
    pub end_offset: usize,
    pub uid_fields: [String; 3],
    pub matrix: [f32; 16],
    pub point: [f64; 3],
    pub scalar: f64,
    pub flags: [u8; 5],
    pub imported_uid_text: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct TaichiModelEnvelope {
    pub offset: usize,
    pub end_offset: usize,
    pub prefix: TaichiModelPrefix,
    pub plan_offset: usize,
    pub beam_collection_offset: usize,
    pub delivery_offset: usize,
    pub model_collection_offset: usize,
    pub bridge_uid: String,
    pub series_uid: String,
    pub bridge_points: [[f32; 3]; 2],
    pub model_uid: String,
    pub model_name: String,
    pub fractions: u32,
    pub beam_count: usize,
    pub control_point_count: usize,
    pub tail: TaichiModelTail,
}

#[derive(Clone, Debug, Serialize)]
pub struct TaichiModelList {
    pub offset: usize,
    /// Exact start for the following counted image/series list.
    pub end_offset: usize,
    pub group_uid: String,
    /// Source serialized order, not clinical priority.
    pub models: Vec<TaichiModelEnvelope>,
}

impl TaichiModelList {
    pub fn envelope_for_collection(&self, offset: usize) -> Result<&TaichiModelEnvelope, String> {
        let mut matching = self
            .models
            .iter()
            .filter(|model| model.beam_collection_offset == offset);
        let model = matching
            .next()
            .ok_or("Beam collection is outside the counted model list")?;
        if matching.next().is_some() {
            return Err("Ambiguous beam ownership in counted model list".into());
        }
        Ok(model)
    }
}

/// Starts at the audit patient record's exact end. No forward search or
/// reference-export values select any record or establish its end.
pub fn parse_model_list_at(
    data: &[u8],
    offset: usize,
    rois: &TaichiRoiGeometryScan,
    images: &TaichiImageGeometryScan,
) -> Result<TaichiModelList, String> {
    if rois.truncated
        || images.truncated
        || !rois.rejected_candidates.is_empty()
        || !images.rejected_candidates.is_empty()
    {
        return Err("Incomplete source geometry for counted model list".into());
    }
    let mut r = Reader { data, offset };
    r.zero()?;
    expect(&mut r, 1)?;
    r.zero()?;
    let group_uid = r.uid()?;
    r.zero()?;
    let count = r.count(128, "model envelopes")?;
    if count == 0 {
        return Err("Empty TaiChi counted model list".into());
    }
    let mut models = Vec::new();
    let mut uids = HashSet::new();
    let mut packets = HashSet::new();
    for _ in 0..count {
        let model = model_envelope(&mut r, rois, images)?;
        if !uids.insert(model.model_uid.clone()) || !packets.insert(model.prefix.packet_uid.clone())
        {
            return Err("Duplicate model/packet identity in counted model list".into());
        }
        models.push(model);
    }
    Ok(TaichiModelList {
        offset,
        end_offset: r.offset,
        group_uid,
        models,
    })
}

fn model_envelope(
    r: &mut Reader<'_>,
    rois: &TaichiRoiGeometryScan,
    images: &TaichiImageGeometryScan,
) -> Result<TaichiModelEnvelope, String> {
    let offset = r.offset;
    let prefix = prefix(r)?;
    let plan = crate::plan::parse_plan_metadata_at(r.data, r.offset)?;
    let beams = crate::beam::parse_beam_collection_at(r.data, plan.beam_collection_offset)?;
    let delivery = crate::plan::parse_plan_delivery_at(r.data, beams.end_offset)?;
    plan.session_dose_cgy(&beams, &delivery)?;
    r.offset = delivery.end_offset;
    r.zero()?;
    let bridge_uid = r.uid()?;
    expect(r, 0)?;
    expect(r, 1)?;
    r.zero()?;
    let series_uid = r.uid()?;
    r.zero()?;
    let bridge_points = [
        [r.f32()?, r.f32()?, r.f32()?],
        [r.f32()?, r.f32()?, r.f32()?],
    ];
    r.zero()?;
    if r.uid()? != series_uid {
        return Err("Inconsistent repeated model bridge series UID".into());
    }
    r.zero()?;
    let model_collection_offset = r.offset;
    let model =
        crate::model_collections::parse_model_collection_at(r.data, r.offset, rois, images)?;
    r.offset = model.controls.end_offset;
    let singleton = TaichiModelCollectionScan {
        models: vec![model],
        ..TaichiModelCollectionScan::default()
    };
    let model = delivery.model(&singleton)?;
    let prefix_images = prefix.image_uids.iter().collect::<HashSet<_>>();
    let model_images = model.image_uids.iter().collect::<HashSet<_>>();
    if prefix.packet_uid != delivery.packet_uid
        || prefix_images != model_images
        || prefix_images.is_empty()
        || model.series_uid != series_uid
    {
        return Err("Counted model envelope packet/image/series links disagree".into());
    }
    let tail = tail(r)?;
    Ok(TaichiModelEnvelope {
        offset,
        end_offset: r.offset,
        prefix,
        plan_offset: plan.offset,
        beam_collection_offset: beams.offset,
        delivery_offset: delivery.offset,
        model_collection_offset,
        bridge_uid,
        series_uid,
        bridge_points,
        model_uid: model.uid.clone(),
        model_name: model.name.clone(),
        fractions: delivery.fractions,
        beam_count: beams.beams.len(),
        control_point_count: beams.beams.iter().map(|b| b.control_points.len()).sum(),
        tail,
    })
}

fn prefix(r: &mut Reader<'_>) -> Result<TaichiModelPrefix, String> {
    let offset = r.offset;
    r.zero()?;
    expect(r, 1)?;
    expect(r, 6)?;
    r.zero()?;
    let count = r.count(256, "model levels")?;
    let mut levels = Vec::new();
    for _ in 0..count {
        r.zero()?;
        levels.push(TaichiModelLevel {
            color_code: r.u32()?,
            value: r.f32()?,
            flags: [flag(r)?, flag(r)?],
        });
    }
    r.zero()?;
    for _ in 0..3 {
        expect(r, 0)?;
    }
    let scalar = r.f32()?;
    let mut integer_arrays = [Vec::new(), Vec::new()];
    for array in &mut integer_arrays {
        let count = r.count(1024, "model integer array")?;
        *array = r
            .buffer(count * 4)?
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .collect();
    }
    expect(r, 0)?;
    let opaque_properties = r.buffer(120)?.to_vec();
    expect(r, 1)?;
    let repeated_scalar = r.f32()?;
    if scalar != repeated_scalar {
        return Err("Repeated model prefix scalar differs".into());
    }
    let grid_offset = r.offset;
    let grid = crate::packet::parse_packet_grid_at(r.data, r.offset)?;
    r.offset = grid.end_offset;
    if [flag(r)?, flag(r)?] != [1, 0] {
        return Err("Unsupported model prefix grid flags".into());
    }
    let results = crate::beam::image_results(r)?;
    if r.byte()? != 1 {
        return Err("Unsupported model prefix image property marker".into());
    }
    let image_properties = r.buffer(84)?.to_vec();
    let first = r.f64()?;
    expect(r, 0)?;
    let last = r.f64()?;
    expect(r, 0)?;
    // Only the observed single-plan envelope is supported.
    expect(r, 1)?;
    Ok(TaichiModelPrefix {
        offset,
        end_offset: r.offset,
        levels,
        scalar,
        integer_arrays,
        opaque_properties,
        repeated_scalar,
        grid_offset,
        packet_uid: grid.packet_uid,
        image_uids: results.into_iter().map(|result| result.image_uid).collect(),
        image_properties,
        plane_values: [first, last],
    })
}

fn tail(r: &mut Reader<'_>) -> Result<TaichiModelTail, String> {
    let offset = r.offset;
    expect(r, 0)?;
    let a = r.uid()?;
    let b = r.uid()?;
    let mut matrix = [0.0f32; 16];
    for (value, bytes) in matrix.iter_mut().zip(r.buffer(64)?.as_chunks::<4>().0) {
        *value = f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        if !value.is_finite() {
            return Err("Nonfinite model tail matrix".into());
        }
    }
    let f0 = flag(r)?;
    let c = r.uid()?;
    expect(r, u32::MAX)?;
    let f1 = flag(r)?;
    expect(r, 0)?;
    let point = [r.f64()?, r.f64()?, r.f64()?];
    expect(r, 0)?;
    expect(r, 0)?;
    marker(r)?;
    let f2 = flag(r)?;
    expect(r, 0)?;
    let scalar = r.f64()?;
    for _ in 0..3 {
        expect(r, 0)?;
    }
    let f3 = flag(r)?;
    marker(r)?;
    let f4 = flag(r)?;
    for _ in 0..4 {
        expect(r, 0)?;
    }
    let imported_offset = r.offset;
    let imported_uid_text = r.string()?;
    if !imported_uid_text.is_empty() {
        let mut uid_reader = Reader {
            data: r.data,
            offset: imported_offset,
        };
        uid_reader.uid()?;
    }
    Ok(TaichiModelTail {
        offset,
        end_offset: r.offset,
        uid_fields: [a, b, c],
        matrix,
        point,
        scalar,
        flags: [f0, f1, f2, f3, f4],
        imported_uid_text,
    })
}

fn marker(r: &mut Reader<'_>) -> Result<(), String> {
    let offset = r.offset;
    if r.byte()? != 1 {
        return Err(format!("Unsupported model marker at {offset}"));
    }
    Ok(())
}

fn flag(r: &mut Reader<'_>) -> Result<u8, String> {
    let offset = r.offset;
    let value = r.buffer(1)?[0];
    if value > 1 {
        return Err(format!("Invalid model envelope flag at {offset}"));
    }
    Ok(value)
}

fn expect(r: &mut Reader<'_>, expected: u32) -> Result<(), String> {
    let offset = r.offset;
    let actual = r.u32()?;
    if actual != expected {
        return Err(format!(
            "Unsupported model envelope code {actual} at {offset}, expected {expected}"
        ));
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn buffer(out: &mut Vec<u8>, bytes: &[u8]) {
        out.extend([
            0,
            if bytes.len() < 256 {
                bytes.len() as u8
            } else {
                0
            },
        ]);
        out.extend(bytes);
    }

    fn integer(out: &mut Vec<u8>, value: u32) {
        buffer(out, &value.to_le_bytes());
    }

    fn text(out: &mut Vec<u8>, value: &str) {
        integer(out, value.encode_utf16().count() as u32);
        if !value.is_empty() {
            buffer(
                out,
                &value
                    .encode_utf16()
                    .flat_map(u16::to_le_bytes)
                    .collect::<Vec<_>>(),
            );
        }
    }

    fn double(out: &mut Vec<u8>, value: f64) {
        buffer(out, &value.to_le_bytes());
    }

    fn float(out: &mut Vec<u8>, value: f32) {
        buffer(out, &value.to_le_bytes());
    }

    fn replace_text(bytes: &mut Vec<u8>, old: &str, new: &str) {
        let mut old_bytes = Vec::new();
        let mut new_bytes = Vec::new();
        text(&mut old_bytes, old);
        text(&mut new_bytes, new);
        let offset = bytes
            .windows(old_bytes.len())
            .position(|b| b == old_bytes)
            .unwrap();
        bytes.splice(offset..offset + old_bytes.len(), new_bytes);
    }

    fn prefix_fixture() -> Vec<u8> {
        let mut out = vec![0];
        integer(&mut out, 1);
        integer(&mut out, 6);
        out.push(0);
        integer(&mut out, 1);
        out.push(0);
        integer(&mut out, 0x00ff00);
        float(&mut out, 95.0);
        buffer(&mut out, &[1]);
        buffer(&mut out, &[0]);
        out.push(0);
        for _ in 0..3 {
            integer(&mut out, 0);
        }
        float(&mut out, 500.0);
        for _ in 0..2 {
            integer(&mut out, 3);
            buffer(&mut out, &[1; 12]);
        }
        integer(&mut out, 0);
        buffer(&mut out, &[2; 120]);
        integer(&mut out, 1);
        float(&mut out, 500.0);
        let mut grid = crate::packet::tests::grid();
        replace_text(&mut grid, "1.2.3", "1.2.7");
        out.extend(grid);
        buffer(&mut out, &[1]);
        buffer(&mut out, &[0]);
        out.push(0);
        integer(&mut out, 1);
        for _ in 0..3 {
            double(&mut out, 1.0);
        }
        float(&mut out, 1.0);
        float(&mut out, 2.0);
        buffer(&mut out, &[1]);
        out.push(0);
        text(&mut out, "1.2.10");
        integer(&mut out, 1);
        out.push(1);
        buffer(&mut out, &[3; 84]);
        for value in [5.0, 10.0] {
            double(&mut out, value);
            integer(&mut out, 0);
        }
        integer(&mut out, 1);
        out
    }

    fn tail_fixture(imported: &str) -> Vec<u8> {
        let mut out = Vec::new();
        integer(&mut out, 0);
        text(&mut out, "1.2.200");
        text(&mut out, "1.2.201");
        buffer(&mut out, &[0; 64]);
        buffer(&mut out, &[0]);
        text(&mut out, "1.2.202");
        integer(&mut out, u32::MAX);
        buffer(&mut out, &[0]);
        integer(&mut out, 0);
        for _ in 0..3 {
            double(&mut out, 0.0);
        }
        for _ in 0..2 {
            integer(&mut out, 0);
        }
        out.push(1);
        buffer(&mut out, &[1]);
        integer(&mut out, 0);
        double(&mut out, 890.0);
        for _ in 0..3 {
            integer(&mut out, 0);
        }
        buffer(&mut out, &[0]);
        out.push(1);
        buffer(&mut out, &[0]);
        for _ in 0..4 {
            integer(&mut out, 0);
        }
        text(&mut out, imported);
        out
    }

    pub(crate) fn fixture() -> (Vec<u8>, TaichiRoiGeometryScan, TaichiImageGeometryScan) {
        let (old, rois, images) = crate::model_collections::tests::fixture();
        let models = crate::model_collections::scan_model_collections(&old, &rois, &images);
        let model = &models.models[0];
        let mut out = vec![0];
        integer(&mut out, 1);
        out.push(0);
        text(&mut out, "1.2.999");
        out.push(0);
        integer(&mut out, 1);
        out.extend(prefix_fixture());
        out.extend(crate::plan::tests::fixture());
        let (mut beams, _) = crate::beam::tests::fixture();
        replace_text(&mut beams, "1.2.3.4", "1.2.10");
        out.extend(beams);
        let mut delivery = crate::plan::tests::delivery_fixture(28, false);
        replace_text(&mut delivery, "1.2.3.4", "1.2.10");
        out.extend(delivery);
        out.push(0);
        text(&mut out, "1.2.500");
        integer(&mut out, 0);
        integer(&mut out, 1);
        out.push(0);
        text(&mut out, &model.series_uid);
        out.push(0);
        for _ in 0..6 {
            float(&mut out, 0.0);
        }
        out.push(0);
        text(&mut out, &model.series_uid);
        out.push(0);
        out.extend_from_slice(&old[model.offset..model.controls.end_offset]);
        out.extend(tail_fixture("1.2.10"));
        let rois = crate::roi_geometry::scan_roi_geometry(&out);
        assert!(rois.rejected_candidates.is_empty());
        (out, rois, images)
    }

    #[test]
    fn parses_contiguous_envelope_and_declared_membership() {
        let (mut data, rois, images) = fixture();
        let expected_end = data.len();
        data.extend([0xff; 10]);
        let list = parse_model_list_at(&data, 0, &rois, &images).unwrap();
        assert_eq!(list.end_offset, expected_end);
        assert_eq!(list.models.len(), 1);
        let model = &list.models[0];
        assert_eq!(model.prefix.end_offset, model.plan_offset);
        assert_eq!(model.tail.end_offset, model.end_offset);
        assert_eq!(model.model_uid, "1.2.113");
        assert_eq!(model.series_uid, "1.2.10");
        assert_eq!(model.prefix.packet_uid, "1.2.7");
        assert_eq!(model.prefix.image_uids, ["1.2.10"]);
        assert_eq!(model.fractions, 28);
        assert_eq!(model.beam_count, 1);
        assert_eq!(model.control_point_count, 2);
        assert_eq!(model.prefix.opaque_properties, [2; 120]);
        assert_eq!(model.prefix.image_properties, [3; 84]);
        assert_eq!(model.tail.flags, [0, 0, 1, 0, 0]);
        assert!(list
            .envelope_for_collection(model.beam_collection_offset)
            .is_ok());
        assert!(list.envelope_for_collection(usize::MAX).is_err());
        let mut duplicate = list.clone();
        duplicate.models.push(model.clone());
        assert!(duplicate
            .envelope_for_collection(model.beam_collection_offset)
            .is_err());
    }

    #[test]
    fn rejects_every_truncation_instead_of_resynchronizing() {
        let (data, rois, images) = fixture();
        for end in 0..data.len() {
            assert!(
                parse_model_list_at(&data[..end], 0, &rois, &images).is_err(),
                "{end}"
            );
        }
        let list = parse_model_list_at(&data, 0, &rois, &images).unwrap();
        let mut inserted = data;
        inserted.insert(list.models[0].plan_offset, 0xff);
        assert!(parse_model_list_at(&inserted, 0, &rois, &images).is_err());
    }

    #[test]
    fn rejects_packet_image_and_series_crosslinks() {
        let (data, rois, images) = fixture();
        let list = parse_model_list_at(&data, 0, &rois, &images).unwrap();
        for (old, new) in [("1.2.7", "1.2.8"), ("1.2.10", "1.2.20")] {
            let mut bad = data.clone();
            replace_text(&mut bad, old, new);
            assert!(parse_model_list_at(&bad, 0, &rois, &images)
                .unwrap_err()
                .contains("links disagree"));
        }
        let start = list.models[0].delivery_offset;
        let mut bad = data.clone();
        let mut suffix = bad.split_off(start);
        replace_text(&mut suffix, "1.2.10", "1.2.20");
        bad.extend(suffix);
        assert!(parse_model_list_at(&bad, 0, &rois, &images).is_err());
    }

    #[test]
    fn rejects_wrong_repeated_scalar_counts_and_flags() {
        let prefix_data = prefix_fixture();
        let parsed = prefix(&mut Reader {
            data: &prefix_data,
            offset: 0,
        })
        .unwrap();
        let mut bad = prefix_data.clone();
        bad[parsed.grid_offset - 4..parsed.grid_offset].copy_from_slice(&400.0f32.to_le_bytes());
        assert!(prefix(&mut Reader {
            data: &bad,
            offset: 0
        })
        .unwrap_err()
        .contains("scalar"));
        bad = prefix_data.clone();
        bad[16..20].copy_from_slice(&257u32.to_le_bytes());
        assert!(prefix(&mut Reader {
            data: &bad,
            offset: 0
        })
        .is_err());
        bad = prefix_data;
        bad[35] = 2;
        assert!(prefix(&mut Reader {
            data: &bad,
            offset: 0
        })
        .is_err());
    }

    #[test]
    fn rejects_invalid_imported_uid_and_nonfinite_tail_values() {
        for imported in ["", "1.2.3"] {
            let data = tail_fixture(imported);
            assert_eq!(
                tail(&mut Reader {
                    data: &data,
                    offset: 0
                })
                .unwrap()
                .imported_uid_text,
                imported
            );
        }
        let bad = tail_fixture("not-a-uid");
        assert!(tail(&mut Reader {
            data: &bad,
            offset: 0
        })
        .is_err());
        let mut data = tail_fixture("");
        let matrix_at = 6 + 2 * (8 + "1.2.200".len() * 2);
        data[matrix_at + 2..matrix_at + 6].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(tail(&mut Reader {
            data: &data,
            offset: 0
        })
        .unwrap_err()
        .contains("Nonfinite"));
    }

    #[test]
    fn rejects_incomplete_discovery_and_duplicate_model_identities() {
        let (data, rois, mut images) = fixture();
        images.truncated = true;
        assert!(parse_model_list_at(&data, 0, &rois, &images).is_err());
        images.truncated = false;
        let list = parse_model_list_at(&data, 0, &rois, &images).unwrap();
        let mut repeated = data.clone();
        let count_at = list.models[0].offset - 4;
        repeated[count_at..count_at + 4].copy_from_slice(&2u32.to_le_bytes());
        repeated.extend_from_slice(&data[list.models[0].offset..]);
        let rois = crate::roi_geometry::scan_roi_geometry(&repeated);
        assert!(parse_model_list_at(&repeated, 0, &rois, &images)
            .unwrap_err()
            .contains("Duplicate model/packet"));
    }
}
