//! Sequential, sample-scoped model tail and counted control ROI membership.
//! Settings fields remain uninterpreted; no flag is treated as clinical approval.

use std::collections::{HashMap, HashSet};

use serde::Serialize;

use crate::roi_geometry::{parse_roi_record_at, TaichiRoiGeometryScan};
use crate::roi_properties::{parse_control_roi_properties_at, TaichiControlRoiProperties};
use crate::serialization::Reader;

#[derive(Clone, Debug, Serialize)]
pub struct TaichiAuxiliaryPoint {
    pub point: [f64; 3],
    pub value: u32,
    pub scalar: f64,
    pub trailing_values: [u32; 3],
}

#[derive(Clone, Debug, Serialize)]
pub struct TaichiAuxiliaryRecord {
    pub uid: String,
    pub points: Vec<TaichiAuxiliaryPoint>,
}

#[derive(Clone, Debug, Serialize)]
pub struct TaichiControlRoiMember {
    pub offset: usize,
    pub uid: String,
    pub name: String,
    pub contour_count: usize,
    pub properties: TaichiControlRoiProperties,
}

#[derive(Clone, Debug, Serialize)]
pub struct TaichiModelControls {
    pub offset: usize,
    pub end_offset: usize,
    pub description: String,
    pub user_fields: [String; 2],
    pub flags: [u8; 3],
    pub auxiliary_records: Vec<TaichiAuxiliaryRecord>,
    pub settings_offset: usize,
    pub control_count_offset: usize,
    pub rois: Vec<TaichiControlRoiMember>,
}

pub fn parse_model_controls_at(
    data: &[u8],
    offset: usize,
    rois: &TaichiRoiGeometryScan,
) -> Result<TaichiModelControls, String> {
    let mut reader = Reader { data, offset };
    let description = reader.string()?;
    let user_fields = [reader.string()?, reader.string()?];
    let flags = [flag(&mut reader)?, flag(&mut reader)?, flag(&mut reader)?];
    expect_u32(&mut reader, 1)?;
    reader.f64()?;
    expect_u32(&mut reader, 0)?;
    let record_count = reader.count(4096, "model auxiliary records")?;
    let mut auxiliary_records = Vec::new();
    let mut record_uids = HashSet::new();
    for _ in 0..record_count {
        let uid = reader.uid()?;
        if !record_uids.insert(uid.clone()) {
            return Err(format!("Duplicate auxiliary record UID {uid}"));
        }
        let count = reader.count(4096, "auxiliary record points")?;
        let mut points = Vec::new();
        for _ in 0..count {
            points.push(TaichiAuxiliaryPoint {
                point: [reader.f64()?, reader.f64()?, reader.f64()?],
                value: reader.u32()?,
                scalar: reader.f64()?,
                trailing_values: [reader.u32()?, reader.u32()?, reader.u32()?],
            });
        }
        auxiliary_records.push(TaichiAuxiliaryRecord { uid, points });
    }
    let settings_offset = reader.offset;
    parse_observed_settings(&mut reader)?;
    let control_count_offset = reader.offset;
    let count = reader.count(1024, "model control ROIs")?;
    let known = rois
        .rois
        .iter()
        .map(|roi| (roi.offset, roi))
        .collect::<HashMap<_, _>>();
    let mut members = Vec::new();
    let mut uids = HashSet::new();
    for _ in 0..count {
        let empty;
        let roi = if let Some(roi) = known.get(&reader.offset) {
            *roi
        } else {
            if data.get(reader.offset..reader.offset.saturating_add(8))
                != Some(&[0, 0, 0, 4, 0, 0, 0, 0])
            {
                return Err(format!("Unresolved control ROI at {}", reader.offset));
            }
            empty = parse_roi_record_at(data, reader.offset)?;
            &empty
        };
        if !uids.insert(roi.uid.clone()) {
            return Err(format!("Duplicate control ROI UID {}", roi.uid));
        }
        let properties = parse_control_roi_properties_at(data, roi.end_offset)?;
        reader.offset = properties.end_offset;
        members.push(TaichiControlRoiMember {
            offset: roi.offset,
            uid: roi.uid.clone(),
            name: roi.name.clone(),
            contour_count: roi.contours.len(),
            properties,
        });
    }
    Ok(TaichiModelControls {
        offset,
        end_offset: reader.offset,
        description,
        user_fields,
        flags,
        auxiliary_records,
        settings_offset,
        control_count_offset,
        rois: members,
    })
}

fn flag(reader: &mut Reader<'_>) -> Result<u8, String> {
    let value = reader.buffer(1)?[0];
    if value > 1 {
        return Err("Invalid model control flag".into());
    }
    Ok(value)
}

fn expect_u32(reader: &mut Reader<'_>, expected: u32) -> Result<(), String> {
    let offset = reader.offset;
    let value = reader.u32()?;
    if value != expected {
        return Err(format!(
            "Unsupported model setting {value} at {offset}, expected {expected}"
        ));
    }
    Ok(())
}

fn doubles(reader: &mut Reader<'_>, count: usize) -> Result<(), String> {
    for _ in 0..count {
        reader.f64()?;
    }
    Ok(())
}

fn zeros(reader: &mut Reader<'_>, count: usize) -> Result<(), String> {
    for _ in 0..count {
        expect_u32(reader, 0)?;
    }
    Ok(())
}

fn parse_observed_settings(reader: &mut Reader<'_>) -> Result<(), String> {
    doubles(reader, 3)?;
    zeros(reader, 1)?;
    doubles(reader, 1)?;
    zeros(reader, 3)?;
    expect_u32(reader, 5)?;
    flag(reader)?;
    doubles(reader, 6)?;
    flag(reader)?;
    doubles(reader, 3)?;
    for _ in 0..20 {
        reader.f32()?;
    }
    doubles(reader, 1)?;
    reader.zero()?;
    zeros(reader, 2)?;
    reader.zero()?;
    for _ in 0..2 {
        reader.zero()?;
        zeros(reader, 1)?;
        if reader.byte()? != 1 {
            return Err("Unsupported model settings record flag".into());
        }
        zeros(reader, 2)?;
        if reader.byte()? != 1 {
            return Err("Unsupported model settings record flag".into());
        }
        zeros(reader, 3)?;
        reader.zero()?;
    }
    doubles(reader, 54)?;
    flag(reader)?;
    zeros(reader, 6)?;
    // No matrix or palette interpretation is established for these buffers.
    reader.buffer(64)?;
    reader.buffer(64)?;
    zeros(reader, 6)?;
    doubles(reader, 1)?;
    zeros(reader, 1)?;
    doubles(reader, 1)?;
    zeros(reader, 1)?;
    flag(reader)?;
    if reader.byte()? != 1 {
        return Err("Unsupported control-array boundary flag".into());
    }
    reader.zero()?;
    zeros(reader, 1)?;
    expect_u32(reader, u32::MAX)?;
    expect_u32(reader, 3)?;
    reader.zero()
}

#[cfg(test)]
pub(crate) fn append_empty_fixture(data: &mut Vec<u8>) {
    fn u32_value(data: &mut Vec<u8>, value: u32) {
        data.extend([0, 4]);
        data.extend(value.to_le_bytes());
    }
    fn f64_value(data: &mut Vec<u8>, value: f64) {
        data.extend([0, 8]);
        data.extend(value.to_le_bytes());
    }
    for _ in 0..3 {
        u32_value(data, 0);
    }

    for _ in 0..3 {
        data.extend([0, 1, 1]);
    }
    u32_value(data, 1);
    f64_value(data, 0.0);
    u32_value(data, 0);
    u32_value(data, 0);
    for _ in 0..3 {
        f64_value(data, 0.0);
    }
    u32_value(data, 0);
    f64_value(data, 0.0);
    for _ in 0..3 {
        u32_value(data, 0);
    }
    u32_value(data, 5);
    data.extend([0, 1, 0]);
    for _ in 0..6 {
        f64_value(data, 0.0);
    }
    data.extend([0, 1, 0]);
    for _ in 0..3 {
        f64_value(data, 0.0);
    }
    for _ in 0..20 {
        data.extend([0, 4]);
        data.extend(0_f32.to_le_bytes());
    }
    f64_value(data, -1.0);
    data.push(0);
    for _ in 0..2 {
        u32_value(data, 0);
    }
    data.push(0);
    for _ in 0..2 {
        data.push(0);
        u32_value(data, 0);
        data.push(1);
        for _ in 0..2 {
            u32_value(data, 0);
        }
        data.push(1);
        for _ in 0..3 {
            u32_value(data, 0);
        }
        data.push(0);
    }
    for _ in 0..54 {
        f64_value(data, 0.0);
    }
    data.extend([0, 1, 0]);
    for _ in 0..6 {
        u32_value(data, 0);
    }
    for _ in 0..2 {
        data.extend([0, 64]);
        data.extend([0; 64]);
    }
    for _ in 0..6 {
        u32_value(data, 0);
    }
    f64_value(data, 0.0);
    u32_value(data, 0);
    f64_value(data, 0.0);
    u32_value(data, 0);
    data.extend([0, 1, 1, 1, 0]);
    u32_value(data, 0);
    u32_value(data, u32::MAX);
    u32_value(data, 3);
    data.push(0);
    u32_value(data, 0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auxiliary_records_are_counted_and_finite_but_not_given_plane_semantics() {
        let mut data = Vec::new();
        append_empty_fixture(&mut data);
        let mut reader = Reader {
            data: &data,
            offset: 0,
        };
        for _ in 0..3 {
            reader.string().unwrap();
        }
        for _ in 0..3 {
            flag(&mut reader).unwrap();
        }
        reader.u32().unwrap();
        reader.f64().unwrap();
        reader.u32().unwrap();
        let count_offset = reader.offset;
        reader.u32().unwrap();
        let insert_offset = reader.offset;
        let mut record = vec![0, 4, 5, 0, 0, 0, 0, 10];
        record.extend("1.2.3".encode_utf16().flat_map(u16::to_le_bytes));
        record.extend([0, 4, 1, 0, 0, 0]);
        for value in [1.0_f64, 2.0, 3.0] {
            record.extend([0, 8]);
            record.extend(value.to_le_bytes());
        }
        record.extend([0, 4, 0, 0, 0, 0, 0, 8]);
        record.extend(0_f64.to_le_bytes());
        for _ in 0..3 {
            record.extend([0, 4, 0, 0, 0, 0]);
        }
        data[count_offset + 2..count_offset + 6].copy_from_slice(&1_u32.to_le_bytes());
        data.splice(insert_offset..insert_offset, record.clone());
        let parsed = parse_model_controls_at(&data, 0, &Default::default()).unwrap();
        assert_eq!(parsed.auxiliary_records[0].uid, "1.2.3");
        assert_eq!(parsed.auxiliary_records[0].points[0].point, [1.0, 2.0, 3.0]);
        assert_eq!(parsed.end_offset, data.len());
        for end in insert_offset..insert_offset + record.len() {
            assert!(parse_model_controls_at(&data[..end], 0, &Default::default()).is_err());
        }
        data[count_offset + 2..count_offset + 6].copy_from_slice(&4097_u32.to_le_bytes());
        assert!(parse_model_controls_at(&data, 0, &Default::default())
            .unwrap_err()
            .contains("limit"));
    }

    #[test]
    fn settings_are_framed_and_finite_not_a_fixed_offset_skip() {
        let mut data = Vec::new();
        append_empty_fixture(&mut data);
        let parsed = parse_model_controls_at(&data, 0, &Default::default()).unwrap();
        assert_eq!(parsed.control_count_offset - parsed.settings_offset, 1193);
        let first_float = parsed.settings_offset + 166;
        data[first_float + 2..first_float + 6].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(parse_model_controls_at(&data, 0, &Default::default())
            .unwrap_err()
            .contains("Non-finite"));
        data[first_float] = 255;
        assert!(parse_model_controls_at(&data, 0, &Default::default())
            .unwrap_err()
            .contains("prefix"));
    }
}
