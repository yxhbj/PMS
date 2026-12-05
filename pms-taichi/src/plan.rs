//! Sequential plan metadata ending exactly at a counted beam collection.
//! Counted beam tails establish same-plan fractions, packet and image links.
//! Copied references do not establish current approval or an active model.

use serde::Serialize;

use crate::{
    beam::TaichiBeamCollection, roi_geometry::TaichiGeometryFailure, serialization::Reader,
};

const HEADER_CODES: [u32; 27] = [
    0, 11, 12, 5, 12, 12, 12, 12, 12, 12, 12, 12, 12, 13, 4, 4, 4, 4, 4, 1, 4, 4, 4, 4, 4, 4, 4,
];

#[derive(Clone, Debug, Serialize)]
pub struct TaichiPlanConstraintEntry {
    pub dose_value: f32,
    pub volume_value: f32,
    pub codes: [u32; 2],
}

#[derive(Clone, Debug, Serialize)]
pub struct TaichiPlanConstraint {
    pub roi_uid: String,
    pub code: u32,
    pub values: [f32; 2],
    pub entries: Vec<TaichiPlanConstraintEntry>,
    pub trailing_code: u32,
    pub trailing_value: f32,
}

#[derive(Clone, Debug, Serialize)]
pub struct TaichiPlanMetadata {
    pub offset: usize,
    pub beam_collection_offset: usize,
    pub dose_value: f32,
    pub relative_value: f32,
    pub name: String,
    pub source_flag: u8,
    pub user: String,
    pub settings_values: [f32; 3],
    pub constraints: Vec<TaichiPlanConstraint>,
    pub date_flag: u8,
    pub julian_value: u32,
    pub time_value: u64,
    pub text: String,
    pub flags: [u8; 2],
    pub source_point: [f64; 3],
    pub point_codes: [u32; 5],
    pub point_flag: u8,
    /// Shared by observed clinical/QA copies, not a unique plan identity.
    pub related_uid: String,
    pub related_user: String,
    pub related_flag: u8,
    pub related_time_value: u64,
    pub editor: String,
    pub couch_name: String,
    pub setting_value: f32,
    pub schedule_code: u32,
    pub scheduled_text: String,
    pub adapted_text: String,
    pub imaging_point: [f64; 3],
    pub imaging_texts: [String; 6],
    pub imaging_uid: String,
    pub imaging_time_value: u64,
    pub last_property: u32,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct TaichiPlanMetadataScan {
    pub plans: Vec<TaichiPlanMetadata>,
    pub deliveries: Vec<TaichiPlanDelivery>,
    pub rejected_candidates: Vec<TaichiGeometryFailure>,
    pub truncated: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct TaichiPlanDoseObjective {
    pub code: u32,
    pub dose_value: f32,
    pub volume_value: f32,
    pub codes: [u32; 2],
}

#[derive(Clone, Debug, Serialize)]
pub struct TaichiPlanCurve {
    pub offset: usize,
    pub values_16: [u16; 3],
    pub uid: String,
    pub text: String,
    pub code: u32,
    pub values: [f64; 2],
    pub codes: [u32; 5],
    pub scalars: [f64; 2],
    pub trailing_code: u32,
    pub flag: u8,
}

#[derive(Clone, Debug, Serialize)]
pub struct TaichiPlanRoiResult {
    pub code: u32,
    pub objectives: Vec<TaichiPlanDoseObjective>,
    pub roi_uid: String,
    pub property: u32,
    pub curves: [TaichiPlanCurve; 2],
    pub type_code: u32,
    pub flag: u8,
}

#[derive(Clone, Debug, Serialize)]
pub struct TaichiPlanDelivery {
    pub offset: usize,
    pub end_offset: usize,
    pub roi_results: Vec<TaichiPlanRoiResult>,
    pub settings_offset: usize,
    pub raw_fraction_value: f32,
    pub fractions: u32,
    pub scalar: f64,
    pub property: u32,
    pub source_flag: u8,
    pub calculation_spacing: f64,
    pub source_bounds_mm: [[f64; 3]; 2],
    pub setting_values: [f32; 6],
    pub setting_flags: [u8; 2],
    pub packet_uid: String,
    pub image_frames: Vec<crate::image_geometry::TaichiImageFrame>,
}

impl TaichiPlanMetadata {
    /// Uses the fraction field in this plan's sequential counted beam tail.
    /// No QA copy, official export or dose-ratio fraction inference is involved.
    pub fn session_dose_cgy(
        &self,
        collection: &TaichiBeamCollection,
        delivery: &TaichiPlanDelivery,
    ) -> Result<f64, String> {
        if self.beam_collection_offset != collection.offset
            || collection.end_offset != delivery.offset
            || collection.beams.is_empty()
            || delivery.fractions == 0
            || delivery.fractions > 10_000
            || !self.dose_value.is_finite()
            || self.dose_value <= 0.0
            || self.relative_value != 100.0
        {
            return Err("Unverified TaiChi plan/delivery linkage or dose normalization".into());
        }
        let declared = delivery
            .image_frames
            .iter()
            .map(|f| &f.image_uid)
            .collect::<std::collections::HashSet<_>>();
        if declared.is_empty()
            || declared.len() != delivery.image_frames.len()
            || collection.beams.iter().any(|b| {
                let images = b
                    .image_results
                    .iter()
                    .map(|i| &i.image_uid)
                    .collect::<std::collections::HashSet<_>>();
                images != declared
                    || images.len() != b.image_results.len()
                    || b.control_points.is_empty()
                    || b.control_points
                        .iter()
                        .any(|cp| cp.scale_value != self.settings_values[0])
            })
        {
            return Err("TaiChi plan and beam scale or image memberships differ".into());
        }
        Ok(f64::from(self.dose_value) / f64::from(delivery.fractions))
    }
}

impl TaichiPlanDelivery {
    /// Matches declared image and ROI-result identities, not names or doses.
    /// A unique matching model is evidence of membership, not current approval.
    pub fn model<'a>(
        &self,
        models: &'a crate::model_collections::TaichiModelCollectionScan,
    ) -> Result<&'a crate::model_collections::TaichiModelCollection, String> {
        if models.truncated || !models.rejected_candidates.is_empty() {
            return Err("Incomplete TaiChi model discovery for plan membership".into());
        }
        let images = self
            .image_frames
            .iter()
            .map(|f| &f.image_uid)
            .collect::<std::collections::HashSet<_>>();
        let rois = self
            .roi_results
            .iter()
            .map(|r| &r.roi_uid)
            .collect::<std::collections::HashSet<_>>();
        let matches = models
            .models
            .iter()
            .filter(|m| {
                let model_images = m
                    .image_uids
                    .iter()
                    .collect::<std::collections::HashSet<_>>();
                let model_rois = m
                    .volumes
                    .iter()
                    .map(|v| &v.uid)
                    .collect::<std::collections::HashSet<_>>();
                !images.is_empty()
                    && images.len() == self.image_frames.len()
                    && model_images.len() == m.image_uids.len()
                    && images == model_images
                    && rois.len() == self.roi_results.len()
                    && rois.is_subset(&model_rois)
            })
            .collect::<Vec<_>>();
        if matches.len() != 1 {
            return Err(format!(
                "TaiChi plan has {} matching source models, expected one",
                matches.len()
            ));
        }
        Ok(matches[0])
    }
}

struct Header {
    dose_value: f32,
    relative_value: f32,
    name: String,
    source_flag: u8,
    user: String,
}

fn header(r: &mut Reader<'_>) -> Result<Header, String> {
    let dose_value = r.f32()?;
    let relative_value = r.f32()?;
    if dose_value <= 0.0 || relative_value <= 0.0 {
        return Err("Nonpositive TaiChi plan dose/relative value".into());
    }
    let name = text(r)?;
    let source_flag = flag(r)?;
    let user = text(r)?;
    codes(r, &HEADER_CODES)?;
    Ok(Header {
        dose_value,
        relative_value,
        name,
        source_flag,
        user,
    })
}

fn text(r: &mut Reader<'_>) -> Result<String, String> {
    let value = r.string()?;
    if value.is_empty() || value.chars().any(char::is_control) {
        return Err(format!("Invalid TaiChi plan text ending at {}", r.offset));
    }
    Ok(value)
}

fn flag(r: &mut Reader<'_>) -> Result<u8, String> {
    let at = r.offset;
    let value = r.buffer(1)?[0];
    if value > 1 {
        return Err(format!("Invalid TaiChi plan flag at {at}"));
    }
    Ok(value)
}

fn codes(r: &mut Reader<'_>, expected: &[u32]) -> Result<(), String> {
    for value in expected {
        let at = r.offset;
        let actual = r.u32()?;
        if actual != *value {
            return Err(format!(
                "Unsupported TaiChi plan code {actual} at {at}, expected {value}"
            ));
        }
    }
    Ok(())
}

fn flags(r: &mut Reader<'_>, expected: &[u8]) -> Result<(), String> {
    for value in expected {
        let at = r.offset;
        if flag(r)? != *value {
            return Err(format!("Unsupported TaiChi plan flag at {at}"));
        }
    }
    Ok(())
}

fn point(r: &mut Reader<'_>) -> Result<[f64; 3], String> {
    Ok([r.f64()?, r.f64()?, r.f64()?])
}

pub fn parse_plan_metadata_at(data: &[u8], offset: usize) -> Result<TaichiPlanMetadata, String> {
    let mut r = Reader { data, offset };
    let h = header(&mut r)?;
    let settings_values = [r.f32()?, r.f32()?, r.f32()?];
    if settings_values.iter().any(|value| *value <= 0.0) {
        return Err("Nonpositive TaiChi plan setting".into());
    }
    codes(&mut r, &[0, u32::MAX])?;
    let count = r.count(4096, "plan constraints")?;
    let mut constraints = Vec::new();
    let mut roi_uids = std::collections::HashSet::new();
    for _ in 0..count {
        let roi_uid = r.uid()?;
        if !roi_uids.insert(roi_uid.clone()) {
            return Err(format!("Duplicate TaiChi plan constraint ROI {roi_uid}"));
        }
        r.zero()?;
        let code = r.u32()?;
        let values = [r.f32()?, r.f32()?];
        r.zero()?;
        let n = r.count(1024, "plan constraint entries")?;
        let mut entries = Vec::new();
        for _ in 0..n {
            r.zero()?;
            entries.push(TaichiPlanConstraintEntry {
                dose_value: r.f32()?,
                volume_value: r.f32()?,
                codes: [r.u32()?, r.u32()?],
            });
        }
        constraints.push(TaichiPlanConstraint {
            roi_uid,
            code,
            values,
            entries,
            trailing_code: r.u32()?,
            trailing_value: r.f32()?,
        });
    }
    codes(&mut r, &[0, u32::MAX])?;
    let date_flag = flag(&mut r)?;
    r.zero()?;
    codes(&mut r, &[0])?;
    let julian_value = r.u32()?;
    let time_value = r.u64()?;
    let text = text(&mut r)?;
    let source_flags = [flag(&mut r)?, flag(&mut r)?];
    let source_point = point(&mut r)?;
    let point_codes = [r.u32()?, r.u32()?, r.u32()?, r.u32()?, r.u32()?];
    let point_flag = flag(&mut r)?;
    codes(&mut r, &[0])?;
    r.zero()?;
    codes(&mut r, &[0])?;
    let related_uid = r.uid()?;
    let related_user = r.string()?;
    let related_flag = flag(&mut r)?;
    r.zero()?;
    codes(&mut r, &[0])?;
    if r.uid()? != related_uid {
        return Err("Inconsistent repeated TaiChi plan reference".into());
    }
    let related_time_value = r.u64()?;
    let editor = r.string()?;
    let couch_name = r.string()?;
    for _ in 0..2 {
        r.zero()?;
        codes(&mut r, &[0])?;
    }
    let setting_value = r.f32()?;
    codes(&mut r, &[0, 0, 0])?;
    flags(&mut r, &[0])?;
    if r.byte()? != 1 {
        return Err("Unsupported TaiChi plan settings marker".into());
    }
    codes(&mut r, &[u32::MAX, 0])?;
    if r.byte()? != 1 {
        return Err("Unsupported TaiChi plan schedule marker".into());
    }
    flags(&mut r, &[0])?;
    let schedule_code = r.u32()?;
    flags(&mut r, &[1, 1])?;
    codes(&mut r, &[1])?;
    r.zero()?;
    codes(&mut r, &[0, 0])?;
    let scheduled_text = r.string()?;
    let adapted_text = r.string()?;
    flags(&mut r, &[0])?;
    codes(&mut r, &[0])?;
    flags(&mut r, &[1, 1])?;
    codes(&mut r, &[3, 0])?;
    flags(&mut r, &[1])?;
    r.zero()?;
    codes(&mut r, &[0])?;
    flags(&mut r, &[0])?;
    for _ in 0..2 {
        if r.f64()? != 0.0 {
            return Err("Unverified TaiChi imaging offset".into());
        }
        codes(&mut r, &[0])?;
    }
    codes(&mut r, &[1])?;
    r.zero()?;
    codes(&mut r, &[0, 1])?;
    let imaging_point = point(&mut r)?;
    let image_name = r.string()?;
    if r.f64()? != 0.0 {
        return Err("Unverified TaiChi imaging angle".into());
    }
    codes(&mut r, &[0, 3, 0])?;
    let image_label = r.string()?;
    codes(&mut r, &[1])?;
    let image_texts = [r.string()?, r.string()?, r.string()?];
    codes(&mut r, &[0, 1])?;
    let image_label2 = r.string()?;
    codes(&mut r, &[0, 0, 0])?;
    let imaging_uid = r.uid()?;
    flags(&mut r, &[1])?;
    r.zero()?;
    codes(&mut r, &[0, 0])?;
    flags(&mut r, &[0])?;
    let imaging_time_value = r.u64()?;
    codes(&mut r, &[0])?;
    let last_property = r.u32()?;
    Ok(TaichiPlanMetadata {
        offset,
        beam_collection_offset: r.offset,
        dose_value: h.dose_value,
        relative_value: h.relative_value,
        name: h.name,
        source_flag: h.source_flag,
        user: h.user,
        settings_values,
        constraints,
        date_flag,
        julian_value,
        time_value,
        text,
        flags: source_flags,
        source_point,
        point_codes,
        point_flag,
        related_uid,
        related_user,
        related_flag,
        related_time_value,
        editor,
        couch_name,
        setting_value,
        schedule_code,
        scheduled_text,
        adapted_text,
        imaging_point,
        imaging_texts: [
            image_name,
            image_label,
            image_texts[0].clone(),
            image_texts[1].clone(),
            image_texts[2].clone(),
            image_label2,
        ],
        imaging_uid,
        imaging_time_value,
        last_property,
    })
}

fn curve(r: &mut Reader<'_>) -> Result<TaichiPlanCurve, String> {
    let offset = r.offset;
    r.zero()?;
    let count = r.count(100_000, "plan curve points")?;
    if count != 0 {
        return Err(format!("Unverified nonempty TaiChi plan curve at {offset}"));
    }
    Ok(TaichiPlanCurve {
        offset,
        values_16: [r.u16()?, r.u16()?, r.u16()?],
        uid: r.uid()?,
        text: r.string()?,
        code: r.u32()?,
        values: [r.f64()?, r.f64()?],
        codes: [r.u32()?, r.u32()?, r.u32()?, r.u32()?, r.u32()?],
        scalars: [r.f64()?, r.f64()?],
        trailing_code: r.u32()?,
        flag: flag(r)?,
    })
}

/// Starts exactly at a parsed beam collection's end. No byte searching/skipping.
pub fn parse_plan_delivery_at(data: &[u8], offset: usize) -> Result<TaichiPlanDelivery, String> {
    let mut r = Reader { data, offset };
    let n = r.count(1024, "plan ROI results")?;
    let mut roi_results = Vec::new();
    let mut roi_uids = std::collections::HashSet::new();
    let mut curve_uids = std::collections::HashSet::new();
    for _ in 0..n {
        let code = r.u32()?;
        r.zero()?;
        let n = r.count(1024, "plan dose objectives")?;
        let mut objectives = Vec::new();
        for _ in 0..n {
            r.zero()?;
            objectives.push(TaichiPlanDoseObjective {
                code: r.u32()?,
                dose_value: r.f32()?,
                volume_value: r.f32()?,
                codes: [r.u32()?, r.u32()?],
            });
        }
        r.zero()?;
        let roi_uid = r.uid()?;
        if !roi_uids.insert(roi_uid.clone()) {
            return Err(format!("Duplicate TaiChi plan result ROI {roi_uid}"));
        }
        let property = r.u32()?;
        let curves = [curve(&mut r)?, curve(&mut r)?];
        for c in &curves {
            if !curve_uids.insert(c.uid.clone()) {
                return Err(format!("Duplicate TaiChi plan curve UID {}", c.uid));
            }
        }
        roi_results.push(TaichiPlanRoiResult {
            code,
            objectives,
            roi_uid,
            property,
            curves,
            type_code: r.u32()?,
            flag: flag(&mut r)?,
        });
    }
    let settings_offset = r.offset;
    codes(&mut r, &[0, 0])?;
    let raw_fraction_value = r.f32()?;
    codes(&mut r, &[0])?;
    let fractions = r.u32()?;
    if fractions == 0 || fractions > 10_000 {
        return Err("Invalid TaiChi plan fraction count".into());
    }
    let scalar = r.f64()?;
    let property = r.u32()?;
    let source_flag = flag(&mut r)?;
    let calculation_spacing = r.f64()?;
    if calculation_spacing <= 0.0 {
        return Err("Invalid TaiChi calculation spacing".into());
    }
    codes(&mut r, &[0, 1])?;
    let source_bounds_mm = [point(&mut r)?, point(&mut r)?];
    if (0..3).any(|i| source_bounds_mm[0][i] > source_bounds_mm[1][i]) {
        return Err("Invalid TaiChi plan calculation bounds".into());
    }
    let a = r.f32()?;
    let f = flag(&mut r)?;
    let b = r.f32()?;
    let c = r.f32()?;
    let d = r.f32()?;
    let g = flag(&mut r)?;
    let e = r.f32()?;
    let h = r.f32()?;
    r.zero()?;
    let packet_uid = r.uid()?;
    r.zero()?;
    r.zero()?;
    let count = r.count(10_000, "plan result images")?;
    if count == 0 {
        return Err("Empty TaiChi plan result image list".into());
    }
    let mut image_frames = Vec::new();
    let mut image_uids = std::collections::HashSet::new();
    let mut frame_uids = std::collections::HashSet::new();
    for _ in 0..count {
        r.zero()?;
        codes(&mut r, &[1])?;
        r.zero()?;
        let frame = crate::image_geometry::parse_image_frame_at(data, r.offset)?;
        if !image_uids.insert(frame.image_uid.clone()) || !frame_uids.insert(frame.uid.clone()) {
            return Err("Duplicate TaiChi plan result image/frame identity".into());
        }
        r.offset = frame.end_offset;
        image_frames.push(frame);
    }
    Ok(TaichiPlanDelivery {
        offset,
        end_offset: r.offset,
        roi_results,
        settings_offset,
        raw_fraction_value,
        fractions,
        scalar,
        property,
        source_flag,
        calculation_spacing,
        source_bounds_mm,
        setting_values: [a, b, c, d, e, h],
        setting_flags: [f, g],
        packet_uid,
        image_frames,
    })
}

/// Only attaches a schema-parsed header ending at a discovered beam collection.
/// Does not infer clinical/QA relationships from names, doses, or shared UIDs.
pub fn scan_plan_metadata(
    data: &[u8],
    collections: &[TaichiBeamCollection],
) -> TaichiPlanMetadataScan {
    let mut scan = TaichiPlanMetadataScan::default();
    let mut offset = 0usize;
    while offset.saturating_add(18) <= data.len() {
        if [0, 6, 12]
            .iter()
            .any(|delta| data.get(offset + delta..offset + delta + 2) != Some(&[0, 4]))
        {
            offset += 1;
            continue;
        }
        if header(&mut Reader { data, offset }).is_err() {
            offset += 1;
            continue;
        }
        let parsed = parse_plan_metadata_at(data, offset).and_then(|plan| {
            let matches = collections
                .iter()
                .filter(|c| c.offset == plan.beam_collection_offset)
                .collect::<Vec<_>>();
            if matches.len() != 1 || matches[0].beams.is_empty() {
                return Err(
                    "TaiChi plan header has no unique nonempty counted beam collection".into(),
                );
            }
            let delivery = parse_plan_delivery_at(data, matches[0].end_offset)?;
            plan.session_dose_cgy(matches[0], &delivery)?;
            Ok((plan, delivery))
        });
        match parsed {
            Ok((plan, delivery)) => {
                offset = delivery.end_offset.max(offset + 1);
                scan.plans.push(plan);
                scan.deliveries.push(delivery);
            }
            Err(error) => {
                scan.rejected_candidates
                    .push(TaichiGeometryFailure { offset, error });
                offset += 1;
            }
        }
        if scan.plans.len() >= 128 || scan.rejected_candidates.len() >= 128 {
            scan.truncated = true;
            break;
        }
    }
    scan
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn buf(d: &mut Vec<u8>, b: &[u8]) {
        d.extend([0, if b.len() < 256 { b.len() as u8 } else { 0 }]);
        d.extend(b);
    }
    fn ints(d: &mut Vec<u8>, values: &[u32]) {
        for v in values {
            buf(d, &v.to_le_bytes());
        }
    }
    fn floats(d: &mut Vec<u8>, values: &[f32]) {
        for v in values {
            buf(d, &v.to_le_bytes());
        }
    }
    fn doubles(d: &mut Vec<u8>, values: &[f64]) {
        for v in values {
            buf(d, &v.to_le_bytes());
        }
    }
    fn bools(d: &mut Vec<u8>, values: &[u8]) {
        for v in values {
            buf(d, &[*v]);
        }
    }
    fn string(d: &mut Vec<u8>, value: &str) {
        let b = value
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        ints(d, &[(b.len() / 2) as u32]);
        if !b.is_empty() {
            buf(d, &b);
        }
    }
    fn zeros(d: &mut Vec<u8>, n: usize) {
        for _ in 0..n {
            d.push(0);
            ints(d, &[0]);
        }
    }
    pub(crate) fn fixture() -> Vec<u8> {
        let mut d = Vec::new();
        floats(&mut d, &[5040.0, 100.0]);
        string(&mut d, "Plan");
        bools(&mut d, &[1]);
        string(&mut d, "User");
        ints(&mut d, &HEADER_CODES);
        floats(&mut d, &[1.0, 100.0, 100.0]);
        ints(&mut d, &[0, u32::MAX, 1]);
        string(&mut d, "1.2.3");
        d.push(0);
        ints(&mut d, &[0]);
        floats(&mut d, &[0.0, 100.0]);
        d.push(0);
        ints(&mut d, &[1]);
        d.push(0);
        floats(&mut d, &[5040.0, 95.0]);
        ints(&mut d, &[1, 0, 0]);
        floats(&mut d, &[0.0]);
        ints(&mut d, &[0, u32::MAX]);
        bools(&mut d, &[1]);
        zeros(&mut d, 1);
        ints(&mut d, &[2461328]);
        buf(&mut d, &1792025421u64.to_le_bytes());
        string(&mut d, "1");
        bools(&mut d, &[0, 0]);
        doubles(&mut d, &[11.0, 22.0, 33.0]);
        ints(&mut d, &[0, 0, 6, 0, 0]);
        bools(&mut d, &[0]);
        ints(&mut d, &[0]);
        zeros(&mut d, 1);
        string(&mut d, "1.2.4");
        string(&mut d, "User");
        bools(&mut d, &[1]);
        zeros(&mut d, 1);
        string(&mut d, "1.2.4");
        buf(&mut d, &1791958066u64.to_le_bytes());
        string(&mut d, "User");
        string(&mut d, "Couch");
        zeros(&mut d, 2);
        floats(&mut d, &[2.0]);
        ints(&mut d, &[0, 0, 0]);
        bools(&mut d, &[0]);
        d.push(1);
        ints(&mut d, &[u32::MAX, 0]);
        d.push(1);
        bools(&mut d, &[0]);
        ints(&mut d, &[3]);
        bools(&mut d, &[1, 1]);
        ints(&mut d, &[1]);
        zeros(&mut d, 1);
        ints(&mut d, &[0]);
        string(&mut d, "Scheduled plan");
        string(&mut d, "Adapted plan");
        bools(&mut d, &[0]);
        ints(&mut d, &[0]);
        bools(&mut d, &[1, 1]);
        ints(&mut d, &[3, 0]);
        bools(&mut d, &[1]);
        zeros(&mut d, 1);
        bools(&mut d, &[0]);
        for _ in 0..2 {
            doubles(&mut d, &[0.0]);
            ints(&mut d, &[0]);
        }
        ints(&mut d, &[1]);
        zeros(&mut d, 1);
        ints(&mut d, &[1]);
        doubles(&mut d, &[11.0, 22.0, 33.0]);
        string(&mut d, "IM #1");
        doubles(&mut d, &[0.0]);
        ints(&mut d, &[0, 3, 0]);
        string(&mut d, "IM #1");
        ints(&mut d, &[1]);
        for s in ["IM #1", "KV CBCT", "Head_Standard"] {
            string(&mut d, s);
        }
        ints(&mut d, &[0, 1]);
        string(&mut d, "IM #1");
        ints(&mut d, &[0, 0, 0]);
        string(&mut d, "1.2.5");
        bools(&mut d, &[1]);
        zeros(&mut d, 1);
        ints(&mut d, &[0]);
        bools(&mut d, &[0]);
        buf(&mut d, &1737345795u64.to_le_bytes());
        ints(&mut d, &[0, 1]);
        d
    }

    pub(crate) fn delivery_fixture(fractions: u32, include_roi: bool) -> Vec<u8> {
        let mut d = Vec::new();
        ints(&mut d, &[u32::from(include_roi)]);
        if include_roi {
            ints(&mut d, &[1]);
            d.push(0);
            ints(&mut d, &[1]);
            d.push(0);
            ints(&mut d, &[3]);
            floats(&mut d, &[20.0, 95.0]);
            ints(&mut d, &[0, 32764]);
            d.push(0);
            string(&mut d, "1.2.3");
            ints(&mut d, &[0]);
            for uid in ["1.2.8", "1.2.9"] {
                zeros(&mut d, 1);
                for _ in 0..3 {
                    buf(&mut d, &0u16.to_le_bytes());
                }
                string(&mut d, uid);
                string(&mut d, "<<_empty_>>");
                ints(&mut d, &[u32::MAX]);
                doubles(&mut d, &[0.0, 0.0]);
                ints(&mut d, &[6, 0, 0, 0, 0]);
                doubles(&mut d, &[0.0, 0.0]);
                ints(&mut d, &[0]);
                bools(&mut d, &[0]);
            }
            ints(&mut d, &[1]);
            bools(&mut d, &[0]);
        }
        ints(&mut d, &[0, 0]);
        floats(&mut d, &[0.28]);
        ints(&mut d, &[0, fractions]);
        doubles(&mut d, &[1.0]);
        ints(&mut d, &[0]);
        bools(&mut d, &[u8::from(!include_roi)]);
        doubles(&mut d, &[3.0]);
        ints(&mut d, &[0, 1]);
        doubles(&mut d, &[-1.0, -2.0, -3.0, 10.0, 20.0, 30.0]);
        floats(&mut d, &[0.5]);
        bools(&mut d, &[1]);
        floats(&mut d, &[1.0, 2.5, 3.0]);
        bools(&mut d, &[0]);
        floats(&mut d, &[5.0, 0.7]);
        d.push(0);
        string(&mut d, "1.2.7");
        d.extend([0, 0]);
        ints(&mut d, &[1]);
        d.push(0);
        ints(&mut d, &[1]);
        d.push(0);
        string(&mut d, "1.2.3.4");
        string(&mut d, "1.2.6");
        buf(&mut d, &[0; 64]);
        doubles(&mut d, &[0.0]);
        ints(&mut d, &[0]);
        doubles(&mut d, &[0.0]);
        ints(&mut d, &[0, 1]);
        d
    }

    pub(crate) fn projection_fixture() -> (
        TaichiPlanMetadata,
        TaichiBeamCollection,
        TaichiPlanDelivery,
        crate::image_geometry::TaichiImageGeometryScan,
        crate::model_collections::TaichiModelCollectionScan,
    ) {
        let (data, rois, geometry) = crate::model_collections::tests::fixture();
        let models = crate::scan_model_collections(&data, &rois, &geometry);
        assert_eq!(models.models.len(), 2);
        let plan = parse_plan_metadata_at(&fixture(), 0).unwrap();
        let mut data = vec![0; plan.beam_collection_offset];
        data.extend(crate::beam::tests::fixture().0);
        let mut beams =
            crate::parse_beam_collection_at(&data, plan.beam_collection_offset).unwrap();
        data.extend(delivery_fixture(28, true));
        let mut delivery = parse_plan_delivery_at(&data, beams.end_offset).unwrap();
        let model = &models.models[0];
        beams.beams[0].image_results[0].image_uid = model.image_uids[0].clone();
        delivery.image_frames[0].image_uid = model.image_uids[0].clone();
        delivery.roi_results[0].roi_uid = model.volumes[0].uid.clone();
        (plan, beams, delivery, geometry, models)
    }

    #[test]
    fn reads_counted_constraints_and_exact_beam_boundary_without_assigning_fractions() {
        let data = fixture();
        let p = parse_plan_metadata_at(&data, 0).unwrap();
        assert_eq!(p.beam_collection_offset, data.len());
        assert_eq!(p.dose_value, 5040.0);
        assert_eq!(p.settings_values, [1.0, 100.0, 100.0]);
        assert_eq!(p.constraints[0].entries[0].dose_value, 5040.0);
        assert_eq!(p.time_value, 1792025421);
        assert_eq!(p.related_uid, "1.2.4");
        assert_eq!(p.schedule_code, 3);
        assert_eq!(p.imaging_texts[3], "KV CBCT");
    }

    #[test]
    fn rejects_all_truncations_nonfinite_values_and_unknown_framing() {
        let data = fixture();
        for end in 0..data.len() {
            assert!(parse_plan_metadata_at(&data[..end], 0).is_err(), "{end}");
        }
        assert!(parse_plan_metadata_at(&data, usize::MAX).is_err());
        for value in [f32::NAN, f32::INFINITY, -1.0, 0.0] {
            let mut bad = data.clone();
            bad[2..6].copy_from_slice(&value.to_le_bytes());
            assert!(parse_plan_metadata_at(&bad, 0).is_err());
        }
        let mut bad = data;
        bad[0] = 7;
        assert!(parse_plan_metadata_at(&bad, 0).is_err());
    }

    #[test]
    fn discovery_reports_missing_counted_collection_not_success() {
        let data = fixture();
        let scan = scan_plan_metadata(&data, &[]);
        assert!(scan.plans.is_empty());
        assert_eq!(scan.rejected_candidates.len(), 1);
        assert!(scan.rejected_candidates[0].error.contains("counted beam"));
    }

    #[test]
    fn discovery_joins_beam_boundary_and_checks_every_control_point_scale() {
        let mut data = vec![9, 8, 7];
        data.extend(fixture());
        let beam_offset = data.len();
        let (beam_data, _) = crate::beam::tests::fixture();
        data.extend(beam_data);
        data.extend(delivery_fixture(28, true));
        let mut collection = crate::parse_beam_collection_at(&data, beam_offset).unwrap();
        let scan = scan_plan_metadata(&data, std::slice::from_ref(&collection));
        assert!(scan.rejected_candidates.is_empty());
        assert_eq!(scan.plans.len(), 1);
        assert_eq!(scan.plans[0].offset, 3);
        assert_eq!(scan.plans[0].beam_collection_offset, beam_offset);
        assert_eq!(scan.deliveries[0].fractions, 28);
        assert_eq!(
            scan.plans[0]
                .session_dose_cgy(&collection, &scan.deliveries[0])
                .unwrap(),
            180.0
        );
        collection.beams[0].control_points[1].scale_value = 2.0;
        let scan = scan_plan_metadata(&data, &[collection]);
        assert!(scan.plans.is_empty());
        assert!(scan.rejected_candidates[0].error.contains("scale"));
    }

    #[test]
    fn delivery_preserves_counted_roi_objectives_fraction_and_packet_image_links() {
        for (n, roi) in [(28, true), (29, true), (1, false)] {
            let data = delivery_fixture(n, roi);
            let p = parse_plan_delivery_at(&data, 0).unwrap();
            assert_eq!(p.end_offset, data.len());
            assert_eq!(p.fractions, n);
            assert_eq!(p.packet_uid, "1.2.7");
            assert_eq!(p.image_frames[0].image_uid, "1.2.3.4");
            assert_eq!(p.roi_results.len(), usize::from(roi));
            if roi {
                assert_eq!(p.roi_results[0].objectives[0].dose_value, 20.0);
                assert_eq!(p.roi_results[0].curves[1].uid, "1.2.9");
            }
            // This raw f32 is deliberately not used to derive fractions.
            assert_eq!(p.raw_fraction_value, 0.28);
        }
    }

    #[test]
    fn delivery_rejects_every_truncation_bad_counts_and_misaligned_plan_links() {
        let data = delivery_fixture(28, true);
        for end in 0..data.len() {
            assert!(parse_plan_delivery_at(&data[..end], 0).is_err(), "{end}");
        }
        let parsed = parse_plan_delivery_at(&data, 0).unwrap();
        for n in [0u32, 10_001] {
            let mut bad = data.clone();
            let at = parsed.settings_offset + 24 + 2;
            bad[at..at + 4].copy_from_slice(&n.to_le_bytes());
            assert!(parse_plan_delivery_at(&bad, 0).is_err());
        }
        let mut bad = data.clone();
        bad[2..6].copy_from_slice(&1025u32.to_le_bytes());
        assert!(parse_plan_delivery_at(&bad, 0).is_err());
        let (beam_data, _) = crate::beam::tests::fixture();
        let b = crate::parse_beam_collection_at(&beam_data, 0).unwrap();
        let h = parse_plan_metadata_at(&fixture(), 0).unwrap();
        assert!(h.session_dose_cgy(&b, &parsed).is_err());
    }

    #[test]
    fn delivery_discovery_reports_truncated_tail_or_wrong_image_membership() {
        let mut data = fixture();
        let offset = data.len();
        let (beam_data, _) = crate::beam::tests::fixture();
        data.extend(beam_data);
        let collection = crate::parse_beam_collection_at(&data, offset).unwrap();
        let scan = scan_plan_metadata(&data, std::slice::from_ref(&collection));
        assert!(scan.plans.is_empty());
        assert!(scan.deliveries.is_empty());
        assert_eq!(scan.rejected_candidates.len(), 1);
        data.extend(delivery_fixture(28, true));
        let mut bad = collection;
        bad.beams[0].image_results[0].image_uid = "1.2.999".into();
        let scan = scan_plan_metadata(&data, &[bad]);
        assert!(scan.plans.is_empty());
        assert!(scan.rejected_candidates[0].error.contains("memberships"));
    }

    #[test]
    fn delivery_joins_one_model_by_declared_images_and_roi_identities_not_names() {
        let (_, _, delivery, _, mut models) = projection_fixture();
        assert_eq!(delivery.model(&models).unwrap().uid, models.models[0].uid);
        models.models[1].name = models.models[0].name.clone();
        assert!(delivery.model(&models).is_ok());
        let mut bad = delivery.clone();
        bad.roi_results[0].roi_uid = "1.2.999".into();
        assert!(bad.model(&models).is_err());
        models.models.push(models.models[0].clone());
        assert!(delivery.model(&models).is_err());
        models.truncated = true;
        assert!(delivery.model(&models).unwrap_err().contains("Incomplete"));
    }

    #[test]
    fn rejects_unbounded_constraint_counts_and_inconsistent_repeated_references() {
        let data = fixture();
        let mut r = Reader {
            data: &data,
            offset: 0,
        };
        header(&mut r).unwrap();
        let count_offset = r.offset + 18 + 12;
        let mut bad = data.clone();
        bad[count_offset + 2..count_offset + 6].copy_from_slice(&4097u32.to_le_bytes());
        assert!(parse_plan_metadata_at(&bad, 0)
            .unwrap_err()
            .contains("count"));
        let encoded = "1.2.4"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        let matches = data
            .windows(encoded.len())
            .enumerate()
            .filter_map(|(i, b)| (b == encoded).then_some(i))
            .collect::<Vec<_>>();
        assert_eq!(matches.len(), 2);
        let mut bad = data;
        bad[matches[1]] = b'2';
        assert!(parse_plan_metadata_at(&bad, 0)
            .unwrap_err()
            .contains("reference"));
    }
}
