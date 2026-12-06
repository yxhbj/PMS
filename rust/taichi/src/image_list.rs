//! Sequential image/series records between the counted models and settings.
//! Histogram ranges are pixel-verified; remaining ranges, timestamps and flags
//! remain source values, not DICOM tags.

use std::collections::HashSet;

use serde::Serialize;

use crate::document_settings::{parse_document_settings_at, TaichiDocumentSettings};
use crate::image_geometry::{parse_image_geometry_record_at, TaichiImageGeometryRecord};
use crate::serialization::Reader;
use crate::series::{parse_series_metadata_at, parse_series_patient_at};
use crate::{TaichiImageGeometryScan, TaichiModelList, TaichiSeriesMetadata, TaichiSeriesPatient};

const MAX_IMAGES: usize = 10_000;

#[derive(Clone, Debug, Serialize)]
pub struct TaichiImageValues {
    pub offset: usize,
    pub end_offset: usize,
    pub bin_counts: Vec<u32>,
    /// First two values bound the histogram; the last two remain uninterpreted.
    pub range_values: [i16; 4],
    pub flag: u8,
    pub geometry: TaichiImageGeometryRecord,
}

#[derive(Clone, Debug, Serialize)]
pub struct TaichiImageProperties {
    pub offset: usize,
    pub end_offset: usize,
    pub codes: [u32; 4],
    pub scalar: f32,
    pub texts: [String; 3],
    pub code: u32,
    pub values: [f64; 6],
    pub intermediate_codes: [u32; 2],
    pub time_values: [u64; 2],
    pub suffix_codes: [u32; 2],
    pub scalars: [f64; 13],
    pub tail: u16,
}

#[derive(Clone, Debug, Serialize)]
pub struct TaichiImageRecord {
    pub offset: usize,
    pub end_offset: usize,
    pub uid: String,
    pub original_sop_uid: String,
    pub copies: [TaichiImageValues; 2],
    pub properties: [TaichiImageProperties; 2],
}

impl TaichiImageRecord {
    /// Checks both stored histograms against the decoded image's HU array.
    pub fn validate_hu_pixels(&self, pixels: &[i16]) -> Result<(), String> {
        for copy in &self.copies {
            let [minimum, maximum, _, _] = copy.range_values;
            if minimum > maximum
                || copy.bin_counts.is_empty()
                || copy.bin_counts.len() > 4096
                || pixels.len() as u64
                    != u64::from(copy.geometry.dimensions[0])
                        * u64::from(copy.geometry.dimensions[1])
                || copy.geometry.range_values != [minimum as u16, maximum as u16]
            {
                return Err(format!(
                    "Invalid source image histogram shape for {}",
                    self.uid
                ));
            }
            let span = i32::from(maximum) - i32::from(minimum) + 1;
            let factor = copy.bin_counts.len() as f64 / f64::from(span);
            let mut actual = vec![0_u32; copy.bin_counts.len()];
            for &pixel in pixels {
                if pixel < minimum || pixel > maximum {
                    return Err(format!(
                        "HU pixel outside stored histogram range for {}",
                        self.uid
                    ));
                }
                // Vendor f64 reciprocal multiplication differs from integer division at boundaries.
                let bin = (f64::from(i32::from(pixel) - i32::from(minimum)) * factor) as usize;
                let count = actual
                    .get_mut(bin)
                    .ok_or("Source histogram bin exceeds range")?;
                *count = count
                    .checked_add(1)
                    .ok_or("Source histogram count overflow")?;
            }
            if actual != copy.bin_counts {
                return Err(format!(
                    "Source image histogram differs from HU pixels for {}",
                    self.uid
                ));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct TaichiImageSeries {
    pub offset: usize,
    pub end_offset: usize,
    pub image_uids: Vec<String>,
    pub images: Vec<TaichiImageRecord>,
    pub patient: TaichiSeriesPatient,
    pub metadata: TaichiSeriesMetadata,
    pub tail_flags: [u8; 2],
}

#[derive(Clone, Debug, Serialize)]
pub struct TaichiImageList {
    pub offset: usize,
    pub end_offset: usize,
    pub related_uid: String,
    pub series: Vec<TaichiImageSeries>,
    pub field_names: [String; 7],
    pub tail_flag: u8,
    pub model_group_uid: String,
    pub settings: TaichiDocumentSettings,
}

impl TaichiImageList {
    pub fn series(&self, uid: &str) -> Result<&TaichiImageSeries, String> {
        self.series
            .iter()
            .find(|series| series.metadata.uid == uid)
            .ok_or_else(|| format!("Missing counted source image series {uid}"))
    }

    /// Checks complete model/image ownership against independently discovered geometry.
    pub fn validate_models(
        &self,
        models: &TaichiModelList,
        geometry: &TaichiImageGeometryScan,
    ) -> Result<(), String> {
        let image_count = self.series.iter().map(|s| s.images.len()).sum::<usize>();
        if self.offset != models.end_offset
            || self.model_group_uid != models.group_uid
            || geometry.truncated
            || !geometry.rejected_candidates.is_empty()
            || geometry.images.len() != image_count
            || geometry.anonymous_image_geometries != image_count
        {
            return Err("Counted image list does not cover discovered source geometry".into());
        }
        let mut referenced = HashSet::new();
        for envelope in &models.models {
            let series = self.series(&envelope.series_uid)?;
            referenced.insert(envelope.series_uid.as_str());
            let declared = series.image_uids.iter().collect::<HashSet<_>>();
            let selected = envelope.prefix.image_uids.iter().collect::<HashSet<_>>();
            if declared != selected || selected.len() != envelope.prefix.image_uids.len() {
                return Err(format!(
                    "Model/image series membership differs for {}",
                    envelope.model_uid
                ));
            }
        }
        if referenced.len() != self.series.len() {
            return Err("Counted image series lacks a decoded model reference".into());
        }
        for series in &self.series {
            for image in &series.images {
                let discovered = geometry.image(&image.uid)?;
                let record = &image.copies[0].geometry;
                if discovered.offset != record.offset || discovered.end_offset != record.end_offset
                {
                    return Err(format!(
                        "Image geometry is outside counted record {}",
                        image.uid
                    ));
                }
            }
        }
        Ok(())
    }
}

/// Consumes counted image groups and the following document settings to exact EOF.
pub fn parse_image_list_at(data: &[u8], offset: usize) -> Result<TaichiImageList, String> {
    let mut reader = Reader { data, offset };
    reader.zero()?;
    let related_uid = reader.uid()?;
    reader.zero()?;
    let count = reader.count(128, "image series")?;
    if count == 0 {
        return Err("Empty counted source image series".into());
    }
    let mut series = Vec::with_capacity(count);
    let mut series_uids = HashSet::new();
    let mut image_uids = HashSet::new();
    for _ in 0..count {
        let group = read_series(&mut reader)?;
        if !series_uids.insert(group.metadata.uid.clone())
            || group.image_uids.len() > MAX_IMAGES - image_uids.len()
            || group
                .image_uids
                .iter()
                .any(|uid| !image_uids.insert(uid.clone()))
        {
            return Err("Duplicate or excessive counted source image/series identities".into());
        }
        series.push(group);
    }
    if reader.byte()? != 1 {
        return Err("Unsupported image-list field-name marker".into());
    }
    let field_names = [
        reader.string()?,
        reader.string()?,
        reader.string()?,
        reader.string()?,
        reader.string()?,
        reader.string()?,
        reader.string()?,
    ];
    let mut keys = HashSet::new();
    if field_names
        .iter()
        .any(|key| key.is_empty() || key.chars().any(char::is_control) || !keys.insert(key))
    {
        return Err("Invalid image-list document field names".into());
    }
    let tail_flag = flag(&mut reader)?;
    expect_u32(&mut reader, u32::MAX)?;
    expect_u32(&mut reader, 0)?;
    expect_u32(&mut reader, 0)?;
    reader.zero()?;
    let model_group_uid = reader.uid()?;
    reader.zero()?;
    reader.zero()?;
    let settings = parse_document_settings_at(data, reader.offset)?;
    Ok(TaichiImageList {
        offset,
        end_offset: settings.end_offset,
        related_uid,
        series,
        field_names,
        tail_flag,
        model_group_uid,
        settings,
    })
}

fn read_series(reader: &mut Reader<'_>) -> Result<TaichiImageSeries, String> {
    let offset = reader.offset;
    reader.zero()?;
    let count = reader.count(MAX_IMAGES, "source images")?;
    if count == 0 {
        return Err("Empty counted source image group".into());
    }
    let mut image_uids = Vec::with_capacity(count);
    let mut seen = HashSet::new();
    for _ in 0..count {
        let uid = reader.uid()?;
        if !seen.insert(uid.clone()) {
            return Err(format!("Duplicate image UID {uid} in source image list"));
        }
        image_uids.push(uid);
    }
    let mut images = Vec::with_capacity(count);
    for uid in &image_uids {
        let image = read_image(reader)?;
        if &image.uid != uid {
            return Err(format!("Counted image identity/order mismatch for {uid}"));
        }
        images.push(image);
    }
    let patient = parse_series_patient_at(reader.data, reader.offset)?;
    reader.offset = patient.end_offset;
    let metadata = parse_series_metadata_at(reader.data, reader.offset)?;
    reader.offset = metadata.end_offset;
    let geometries = images
        .iter()
        .map(|image| {
            image.copies[0]
                .geometry
                .identified_geometry()
                .ok_or("Missing identified image geometry")
        })
        .collect::<Result<Vec<_>, _>>()?;
    metadata.validate_image_planes(&geometries.iter().collect::<Vec<_>>())?;
    let a = flag(reader)?;
    expect_u32(reader, 0)?;
    let b = flag(reader)?;
    expect_u32(reader, u32::MAX)?;
    expect_u32(reader, 0)?;
    Ok(TaichiImageSeries {
        offset,
        end_offset: reader.offset,
        image_uids,
        images,
        patient,
        metadata,
        tail_flags: [a, b],
    })
}

fn read_image(reader: &mut Reader<'_>) -> Result<TaichiImageRecord, String> {
    let offset = reader.offset;
    let uid = reader.uid()?;
    let original_sop_uid = reader.uid()?;
    let copies = [read_values(reader)?, read_values(reader)?];
    if copies[0].geometry.identity.as_ref() != Some(&[uid.clone(), original_sop_uid.clone()])
        || copies[1].geometry.identity.is_some()
    {
        return Err(format!(
            "Invalid identified/anonymous image copies at {offset}"
        ));
    }
    let a = &copies[0].geometry;
    let b = &copies[1].geometry;
    if a.matrix != b.matrix
        || a.spacing != b.spacing
        || a.dimensions != b.dimensions
        || a.plane_position != b.plane_position
        || a.slice_thickness != b.slice_thickness
    {
        return Err(format!("Image geometry copies disagree at {offset}"));
    }
    let properties = [read_properties(reader)?, read_properties(reader)?];
    Ok(TaichiImageRecord {
        offset,
        end_offset: reader.offset,
        uid,
        original_sop_uid,
        copies,
        properties,
    })
}

fn read_values(reader: &mut Reader<'_>) -> Result<TaichiImageValues, String> {
    let offset = reader.offset;
    let count = reader.count(4096, "image bins")?;
    if count == 0 {
        return Err(format!("Empty source image bin array at {offset}"));
    }
    let bin_counts = reader
        .buffer(count * 4)?
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .collect::<Vec<_>>();
    let range_values = [
        reader.u16()? as i16,
        reader.u16()? as i16,
        reader.u16()? as i16,
        reader.u16()? as i16,
    ];
    let flag = flag(reader)?;
    let geometry = parse_image_geometry_record_at(reader.data, reader.offset)?;
    reader.offset = geometry.end_offset;
    if range_values[0] > range_values[1]
        || bin_counts.iter().map(|v| u64::from(*v)).sum::<u64>()
            != u64::from(geometry.dimensions[0]) * u64::from(geometry.dimensions[1])
    {
        return Err(format!(
            "Image bin counts differ from dimensions at {offset}"
        ));
    }
    Ok(TaichiImageValues {
        offset,
        end_offset: reader.offset,
        bin_counts,
        range_values,
        flag,
        geometry,
    })
}

fn read_properties(reader: &mut Reader<'_>) -> Result<TaichiImageProperties, String> {
    let offset = reader.offset;
    let a = reader.u32()?;
    let b = reader.u32()?;
    let scalar = reader.f32()?;
    let c = reader.u32()?;
    let d = reader.u32()?;
    let texts = [reader.string()?, reader.string()?, reader.string()?];
    let code = reader.u32()?;
    let mut values = [0.0; 6];
    for value in &mut values {
        *value = reader.f64()?;
    }
    reader.zero()?;
    let intermediate_codes = [reader.u32()?, reader.u32()?];
    let time_values = [reader.u64()?, reader.u64()?];
    let suffix_codes = [reader.u32()?, reader.u32()?];
    let mut scalars = [0.0; 13];
    for scalar in &mut scalars {
        *scalar = reader.f64()?;
    }
    let tail = reader.u16()?;
    Ok(TaichiImageProperties {
        offset,
        end_offset: reader.offset,
        codes: [a, b, c, d],
        scalar,
        texts,
        code,
        values,
        intermediate_codes,
        time_values,
        suffix_codes,
        scalars,
        tail,
    })
}

fn flag(reader: &mut Reader<'_>) -> Result<u8, String> {
    let value = reader.buffer(1)?[0];
    if value > 1 {
        return Err(format!(
            "Invalid source image flag at {}",
            reader.offset - 1
        ));
    }
    Ok(value)
}

fn expect_u32(reader: &mut Reader<'_>, expected: u32) -> Result<(), String> {
    let value = reader.u32()?;
    if value != expected {
        return Err(format!(
            "Unsupported source image code {value} at {}",
            reader.offset - 6
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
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

    fn group(out: &mut Vec<u8>, series_uid: &str) {
        out.push(0);
        integer(out, 1);
        text(out, "1.2.10");
        text(out, "1.2.10");
        text(out, "1.2.11");
        for index in 0..2 {
            integer(out, 1);
            buffer(out, &4_u32.to_le_bytes());
            for value in [-1024_i16, 200, -100 + index, 300] {
                buffer(out, &value.to_le_bytes());
            }
            buffer(out, &[1]);
            out.extend(crate::image_geometry::tests::image_fixture(1 - index as u8));
        }
        for _ in 0..2 {
            for _ in 0..2 {
                integer(out, 0);
            }
            buffer(out, &(-3_f32).to_le_bytes());
            for _ in 0..2 {
                integer(out, 0);
            }
            for _ in 0..3 {
                text(out, "--");
            }
            integer(out, 2);
            for _ in 0..6 {
                buffer(out, &0_f64.to_le_bytes());
            }
            out.push(0);
            for _ in 0..2 {
                integer(out, 0);
            }
            for value in [1234_u64, 0] {
                buffer(out, &value.to_le_bytes());
            }
            integer(out, 0);
            integer(out, 1);
            for _ in 0..13 {
                buffer(out, &0_f64.to_le_bytes());
            }
            buffer(out, &0_u16.to_le_bytes());
        }
        text(out, "Source^Patient");
        text(out, "P-001");
        for value in [2440588, 1, 0] {
            integer(out, value);
        }
        buffer(out, &[1]);
        text(out, "UNKNOWN");
        for _ in 0..5 {
            integer(out, 0);
        }
        buffer(out, &123_u64.to_le_bytes());
        for value in [0, 1, 0, 1, u32::MAX] {
            integer(out, value);
        }
        for uid in [series_uid, "1.2.4", "1.2.5", "1.2.6"] {
            text(out, uid);
        }
        integer(out, 0);
        integer(out, 0);
        text(out, "Source CT");
        integer(out, 0);
        for value in ["HFS", "Label", "HFS", "Institution"] {
            text(out, value);
        }
        integer(out, 2460000);
        buffer(out, &1234567890_u64.to_le_bytes());
        for _ in 0..2 {
            buffer(out, &3_f64.to_le_bytes());
        }
        for _ in 0..6 {
            buffer(out, &[0]);
        }
        text(out, "Manufacturer");
        text(out, "Model");
        buffer(out, &[0]);
        integer(out, 0);
        buffer(out, &[0]);
        integer(out, u32::MAX);
        integer(out, 0);
    }

    fn fixture(series_uid: &str, group_uid: &str, groups: usize) -> Vec<u8> {
        let mut out = vec![0];
        text(&mut out, "1.2.900");
        out.push(0);
        integer(&mut out, groups as u32);
        for _ in 0..groups {
            group(&mut out, series_uid);
        }
        out.push(1);
        for key in [
            "Name",
            "Physician",
            "Hospital",
            "Anatomical Site",
            "Institution",
            "Comments",
            "Planner",
        ] {
            text(&mut out, key);
        }
        buffer(&mut out, &[0]);
        for value in [u32::MAX, 0, 0] {
            integer(&mut out, value);
        }
        out.push(0);
        text(&mut out, group_uid);
        out.extend([0, 0]);
        integer(&mut out, 1);
        out.push(0);
        text(&mut out, "Document Settings");
        integer(&mut out, 4);
        out.push(0);
        integer(&mut out, 0);
        integer(&mut out, 0);
        out
    }

    #[test]
    fn walks_images_patients_series_and_settings_to_eof_without_searching() {
        let mut data = vec![0xa5];
        data.extend(fixture("1.2.3", "1.2.999", 1));
        let list = parse_image_list_at(&data, 1).unwrap();
        assert_eq!(list.end_offset, data.len());
        let group = list.series("1.2.3").unwrap();
        let image = &group.images[0];
        assert_eq!(group.image_uids, ["1.2.10"]);
        assert_eq!(image.original_sop_uid, "1.2.11");
        assert_eq!(image.copies[0].bin_counts, [4]);
        assert_eq!(image.copies[0].range_values, [-1024, 200, -100, 300]);
        assert_eq!(image.copies[1].range_values, [-1024, 200, -99, 300]);
        assert!(image.copies[1].geometry.identity.is_none());
        assert_eq!(
            image.copies[1].geometry.end_offset,
            image.properties[0].offset
        );
        assert_eq!(image.end_offset, group.patient.offset);
        assert_eq!(group.patient.end_offset, group.metadata.offset);
        assert_eq!(image.properties[0].time_values, [1234, 0]);
        assert_eq!(group.patient.id, "P-001");
        assert_eq!(list.model_group_uid, "1.2.999");
        assert_eq!(list.settings.end_offset, data.len());
        assert!(list.series("1.2.99").is_err());
        assert!(parse_image_list_at(&data, 0).is_err());
        assert!(parse_image_list_at(&data, usize::MAX).is_err());
    }

    #[test]
    fn rejects_all_truncations_extra_bytes_and_inserted_boundaries() {
        let data = fixture("1.2.3", "1.2.999", 1);
        let list = parse_image_list_at(&data, 0).unwrap();
        for end in 0..data.len() {
            assert!(parse_image_list_at(&data[..end], 0).is_err(), "{end}");
        }
        let group = &list.series[0];
        for offset in [
            group.offset,
            group.images[0].offset,
            group.patient.offset,
            group.metadata.offset,
            list.settings.offset,
            data.len(),
        ] {
            let mut inserted = data.clone();
            inserted.insert(offset, 0xff);
            assert!(parse_image_list_at(&inserted, 0).is_err(), "{offset}");
        }
    }

    #[test]
    fn rejects_counts_duplicate_identities_and_image_identity_mismatches() {
        let data = fixture("1.2.3", "1.2.999", 1);
        let list = parse_image_list_at(&data, 0).unwrap();
        let image = &list.series[0].images[0];
        let mut reader = Reader {
            data: &data,
            offset: 0,
        };
        reader.zero().unwrap();
        reader.uid().unwrap();
        reader.zero().unwrap();
        for offset in [
            reader.offset,
            list.series[0].offset + 1,
            image.copies[0].offset,
        ] {
            for value in [0_u32, 10001, u32::MAX] {
                let mut corrupt = data.clone();
                corrupt[offset + 2..offset + 6].copy_from_slice(&value.to_le_bytes());
                assert!(
                    parse_image_list_at(&corrupt, 0).is_err(),
                    "{offset} {value}"
                );
            }
        }
        let mut corrupt = data.clone();
        corrupt[image.offset + 8] = b'2';
        assert!(parse_image_list_at(&corrupt, 0).is_err());
        let mut corrupt = data.clone();
        corrupt[image.copies[1].geometry.end_offset - 1] = 1;
        assert!(parse_image_list_at(&corrupt, 0).is_err());
        assert!(parse_image_list_at(&fixture("1.2.3", "1.2.999", 2), 0).is_err());
    }

    #[test]
    fn rejects_bad_bin_totals_flags_geometry_and_nonfinite_properties() {
        let data = fixture("1.2.3", "1.2.999", 1);
        let list = parse_image_list_at(&data, 0).unwrap();
        let image = &list.series[0].images[0];
        let mut corrupt = data.clone();
        corrupt[image.copies[0].offset + 8..image.copies[0].offset + 12]
            .copy_from_slice(&5_u32.to_le_bytes());
        assert!(parse_image_list_at(&corrupt, 0).is_err());
        let mut corrupt = data.clone();
        corrupt[image.copies[0].geometry.offset - 1] = 2;
        assert!(parse_image_list_at(&corrupt, 0).is_err());
        let mut corrupt = data.clone();
        let matrix_translation = image.copies[1].geometry.offset + 21 + 12 * 8;
        corrupt[matrix_translation..matrix_translation + 8].copy_from_slice(&99_f64.to_le_bytes());
        assert!(parse_image_list_at(&corrupt, 0).is_err());
        for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut corrupt = data.clone();
            let scalar = image.properties[0].offset + 14;
            corrupt[scalar..scalar + 4].copy_from_slice(&value.to_le_bytes());
            assert!(parse_image_list_at(&corrupt, 0).is_err());
        }
    }

    #[test]
    fn requires_exact_model_group_series_membership_and_discovery_coverage() {
        let (mut data, rois, images) = crate::model_list::tests::fixture();
        let models = crate::parse_model_list_at(&data, 0, &rois, &images).unwrap();
        data.extend(fixture(&models.models[0].series_uid, &models.group_uid, 1));
        let images = crate::scan_image_geometry(&data);
        let list = parse_image_list_at(&data, models.end_offset).unwrap();
        list.validate_models(&models, &images).unwrap();
        let mut altered = models.clone();
        altered.group_uid = "1.2.888".into();
        assert!(list.validate_models(&altered, &images).is_err());
        let mut altered = models.clone();
        altered.models[0].series_uid = "1.2.888".into();
        assert!(list.validate_models(&altered, &images).is_err());
        let mut altered = models.clone();
        altered.models[0].prefix.image_uids = vec!["1.2.888".into()];
        assert!(list.validate_models(&altered, &images).is_err());
        let mut altered = models.clone();
        altered.models[0].prefix.image_uids.push("1.2.10".into());
        assert!(list.validate_models(&altered, &images).is_err());
        let mut altered = models.clone();
        altered.models.clear();
        assert!(list.validate_models(&altered, &images).is_err());
        let mut altered = images.clone();
        altered.images[0].offset += 1;
        assert!(list.validate_models(&models, &altered).is_err());
        let mut altered = images.clone();
        altered.images.push(altered.images[0].clone());
        assert!(list.validate_models(&models, &altered).is_err());
    }

    #[test]
    fn validates_histograms_using_the_observed_f64_boundary_quantization() {
        let list = parse_image_list_at(&fixture("1.2.3", "1.2.999", 1), 0).unwrap();
        let mut image = list.series[0].images[0].clone();
        for copy in &mut image.copies {
            copy.range_values = [-1024, 1219, -260, 239];
            copy.geometry.range_values = [(-1024_i16) as u16, 1219];
            copy.bin_counts = vec![0; 512];
            for bin in [0, 127, 255, 384] {
                copy.bin_counts[bin] = 1;
            }
        }
        let pixels = [-1024, -463, 98, 659];
        image.validate_hu_pixels(&pixels).unwrap();
        assert!(image.validate_hu_pixels(&pixels[..3]).is_err());
        assert!(image.validate_hu_pixels(&[-1025, -463, 98, 659]).is_err());
        assert!(image.validate_hu_pixels(&[-1024, -463, 98, 1220]).is_err());
        let mut corrupt = image.clone();
        corrupt.copies[0].bin_counts[127] = 0;
        corrupt.copies[0].bin_counts[128] = 1;
        assert!(corrupt.validate_hu_pixels(&pixels).is_err());
        let mut corrupt = image.clone();
        corrupt.copies[1].geometry.range_values[1] = 0;
        assert!(corrupt.validate_hu_pixels(&pixels).is_err());
        let mut corrupt = image.clone();
        corrupt.copies[1].bin_counts.clear();
        assert!(corrupt.validate_hu_pixels(&pixels).is_err());
        let mut corrupt = image;
        corrupt.copies[1].range_values[1] = -1025;
        assert!(corrupt.validate_hu_pixels(&pixels).is_err());
    }
}
