//! Counted source arc collections and control points, not a complete RTPLAN.
//! Machine geometry remains unresolved. Same-plan prescription/fraction
//! linkage is decoded separately in `plan`.

use serde::Serialize;

use crate::roi_geometry::TaichiGeometryFailure;
use crate::serialization::Reader;

const MAX_BEAMS: usize = 64;
const MAX_CONTROL_POINTS: usize = 4096;
const MAX_GRID_AXIS: usize = 16384;

#[derive(Clone, Debug, Serialize)]
pub struct TaichiArcControlPoint {
    pub offset: usize,
    pub gantry_degrees: f64,
    pub leaf_banks_cm: [Vec<f64>; 2],
    pub incremental_weight: f32,
    pub y_jaws_cm: [f64; 2],
    pub x_jaws_cm: [f64; 2],
    pub jaw_flags: [u8; 2],
    pub collimator_degrees: f64,
    pub couch_degrees: f64,
    pub scale_value: f32,
    pub source_flag: u8,
}

#[derive(Clone, Debug, Serialize)]
pub struct TaichiArcBeam {
    pub offset: usize,
    pub end_offset: usize,
    pub energy_name: String,
    pub name: String,
    pub leading_values: [f64; 4],
    pub leading_angles: [f64; 2],
    pub source_isocenter: [f64; 3],
    pub control_point_property: u32,
    pub control_points: Vec<TaichiArcControlPoint>,
    /// Observed 0/CW and 1/CC. The enclosing plan is not selected here.
    pub direction_code: u32,
    pub trailing_values: [f64; 3],
    pub parameters: [f64; 5],
    pub parameter_codes: [u32; 6],
    pub machine_flag: u8,
    pub machine_code: u32,
    pub machine_name: String,
    /// Raw source integer, not assigned a model-save or DICOM export date.
    pub time_value: u64,
    pub uid: String,
    pub grid_values: [f64; 12],
    pub grid_flag: u8,
    pub grid_axes: [Vec<f32>; 3],
    pub result_scalar: f64,
    pub result_values: [f32; 3],
    pub result_flags: [u8; 2],
    pub image_results: Vec<TaichiBeamImageResult>,
    pub opaque_properties: Vec<u8>,
    pub plane_range_values: [f64; 2],
    pub bounds_flag: u8,
    pub bounds: [f32; 4],
    pub arc_span_degrees: f64,
    pub result_point: TaichiBeamResultPoint,
    pub auxiliary_result_points: Vec<TaichiBeamResultPoint>,
}

#[derive(Clone, Debug, Serialize)]
pub struct TaichiBeamImageResult {
    pub source_point: [f64; 3],
    pub values: [f32; 2],
    pub flag: u8,
    pub image_uid: String,
    pub code: u32,
}

#[derive(Clone, Debug, Serialize)]
pub struct TaichiBeamResultPoint {
    pub flag: u8,
    pub source_point: [f64; 3],
    pub value: f32,
}

#[derive(Clone, Debug, Serialize)]
pub struct TaichiBeamCollection {
    pub offset: usize,
    pub end_offset: usize,
    pub beams: Vec<TaichiArcBeam>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct TaichiBeamCollectionScan {
    pub collections: Vec<TaichiBeamCollection>,
    pub rejected_candidates: Vec<TaichiGeometryFailure>,
    pub truncated: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct TaichiArcGeometry {
    pub gantry_degrees: f64,
    pub collimator_degrees: f64,
    pub couch_degrees: f64,
    pub y_jaws_mm: [f64; 2],
    pub mlcx_mm: Vec<f64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TaichiMetersetProjection {
    pub segment_centi_mu: Vec<u64>,
    pub total_centi_mu: u64,
    pub beam_meterset_deci_mu: u64,
    pub cumulative_weights_1e4: Vec<u32>,
}

fn quantize_half_up(value: f64) -> Result<u64, String> {
    if !value.is_finite() || value < 0.0 || value >= (u64::MAX - 5) as f64 {
        return Err("TaiChi quantized dosimetry value is negative, nonfinite or overflows".into());
    }
    Ok((value + 0.5).floor() as u64)
}

impl TaichiBeamResultPoint {
    /// Conditional numerical projection; no clinical reference point is selected.
    pub fn project_dose_1e4_gy(&self, session_dose_cgy: f64) -> Result<u64, String> {
        if self.flag != 1 || !session_dose_cgy.is_finite() || session_dose_cgy <= 0.0 {
            return Err(
                "TaiChi point dose requires observed result flag 1 and positive session dose"
                    .into(),
            );
        }
        quantize_half_up(f64::from(self.value) * session_dose_cgy)
    }
}

impl TaichiArcBeam {
    /// The caller must supply independently established session dose in cGy.
    /// This numerical projection does not infer a clinical fraction dose.
    pub fn project_meterset(
        &self,
        session_dose_cgy: f64,
    ) -> Result<TaichiMetersetProjection, String> {
        if !session_dose_cgy.is_finite() || session_dose_cgy <= 0.0 {
            return Err("TaiChi meterset requires a finite positive session dose".into());
        }
        if self.control_points.len() < 2 || self.control_points[0].incremental_weight != 0.0 {
            return Err("TaiChi meterset requires at least two CPs and initial zero weight".into());
        }
        let mut segment_centi_mu = Vec::new();
        let mut total_centi_mu = 0u64;
        for cp in &self.control_points {
            if !cp.incremental_weight.is_finite()
                || cp.incremental_weight < 0.0
                || !cp.scale_value.is_finite()
                || cp.scale_value <= 0.0
            {
                return Err("Invalid TaiChi meterset weight or scale".into());
            }
            // weight * scale * dose(cGy)/100 gives MU; quantize to 0.01 MU.
            let value =
                f64::from(cp.incremental_weight) * f64::from(cp.scale_value) * session_dose_cgy;
            let centi_mu = quantize_half_up(value)?;
            total_centi_mu = total_centi_mu
                .checked_add(centi_mu)
                .filter(|total| *total <= u64::MAX - 5)
                .ok_or("TaiChi total meterset overflows centi-MU")?;
            segment_centi_mu.push(centi_mu);
        }
        if total_centi_mu == 0 {
            return Err("TaiChi quantized total meterset is zero".into());
        }
        let mut cumulative = 0u64;
        let cumulative_weights_1e4 = segment_centi_mu
            .iter()
            .map(|mu| {
                cumulative += mu;
                ((u128::from(cumulative) * 10_000 + u128::from(total_centi_mu / 2))
                    / u128::from(total_centi_mu)) as u32
            })
            .collect();
        Ok(TaichiMetersetProjection {
            segment_centi_mu,
            total_centi_mu,
            beam_meterset_deci_mu: (total_centi_mu + 5) / 10,
            cumulative_weights_1e4,
        })
    }
}

impl TaichiArcControlPoint {
    /// Observed Panther HFS bank convention; no leaf-boundary machine model
    /// or absolute/cumulative meterset is invented by this projection.
    pub fn project_hfs_geometry(&self) -> Result<TaichiArcGeometry, String> {
        if self.jaw_flags != [1, 0] || self.leaf_banks_cm.iter().any(|bank| bank.len() != 60) {
            return Err("Unsupported TaiChi arc jaw/MLC configuration".into());
        }
        if self.collimator_degrees != 0.0 || self.couch_degrees != 0.0 {
            return Err("Nonzero TaiChi collimator/couch conventions are not yet verified".into());
        }
        let mlcx_mm = self.leaf_banks_cm[0]
            .iter()
            .rev()
            .map(|value| -10.0 * value)
            .chain(self.leaf_banks_cm[1].iter().rev().map(|value| 10.0 * value))
            .collect::<Vec<_>>();
        let y_jaws_mm = [-10.0 * self.y_jaws_cm[0], 10.0 * self.y_jaws_cm[1]];
        if !mlcx_mm.iter().all(|value| value.is_finite())
            || !y_jaws_mm.iter().all(|value| value.is_finite())
            || y_jaws_mm[0] > y_jaws_mm[1]
            || [
                self.gantry_degrees,
                self.collimator_degrees,
                self.couch_degrees,
            ]
            .iter()
            .any(|value| !value.is_finite())
        {
            return Err("Invalid TaiChi arc geometry".into());
        }
        Ok(TaichiArcGeometry {
            gantry_degrees: self.gantry_degrees,
            collimator_degrees: self.collimator_degrees,
            couch_degrees: self.couch_degrees,
            y_jaws_mm,
            mlcx_mm,
        })
    }
}

/// Discovers only schema-shaped counted collections. Does not prove the
/// enclosing patient/model/plan list complete or identify a clinical plan.
pub fn scan_beam_collections(data: &[u8]) -> TaichiBeamCollectionScan {
    let mut scan = TaichiBeamCollectionScan::default();
    let mut offset = 0usize;
    while offset.saturating_add(6) <= data.len() {
        if data.get(offset..offset + 2) != Some(&[0, 4]) {
            offset += 1;
            continue;
        }
        let mut reader = Reader { data, offset };
        let candidate = reader
            .count(MAX_BEAMS, "arc beams")
            .ok()
            .filter(|count| *count > 0)
            .and_then(|count| beam_header(&mut reader).ok().map(|_| count))
            .is_some();
        if !candidate {
            offset += 1;
            continue;
        }
        match parse_beam_collection_at(data, offset) {
            Ok(collection) => {
                offset = collection.end_offset;
                scan.collections.push(collection);
            }
            Err(error) => {
                scan.rejected_candidates
                    .push(TaichiGeometryFailure { offset, error });
                offset += 1;
            }
        }
        if scan.collections.len() >= 128 || scan.rejected_candidates.len() >= 128 {
            scan.truncated = true;
            break;
        }
    }
    scan
}

pub fn parse_beam_collection_at(
    data: &[u8],
    offset: usize,
) -> Result<TaichiBeamCollection, String> {
    let mut reader = Reader { data, offset };
    let count = reader.count(MAX_BEAMS, "arc beams")?;
    if count == 0 {
        return Err("Empty TaiChi arc collection".into());
    }
    let mut beams = Vec::new();
    let mut uids = std::collections::HashSet::new();
    for _ in 0..count {
        let beam = parse_beam(&mut reader)?;
        if !uids.insert(beam.uid.clone()) {
            return Err(format!("Duplicate TaiChi arc UID {}", beam.uid));
        }
        beams.push(beam);
    }
    Ok(TaichiBeamCollection {
        offset,
        end_offset: reader.offset,
        beams,
    })
}

struct BeamHeader {
    energy_name: String,
    name: String,
    leading_values: [f64; 4],
    leading_angles: [f64; 2],
    source_isocenter: [f64; 3],
    control_point_property: u32,
    count: usize,
}

fn text(reader: &mut Reader<'_>) -> Result<String, String> {
    let value = reader.string()?;
    if value.is_empty() || value.len() > 256 || value.chars().any(char::is_control) {
        return Err("Invalid TaiChi arc name".into());
    }
    Ok(value)
}

fn expect(reader: &mut Reader<'_>, expected: u32) -> Result<(), String> {
    let offset = reader.offset;
    let actual = reader.u32()?;
    if actual != expected {
        return Err(format!(
            "Unsupported arc code {actual} at {offset}, expected {expected}"
        ));
    }
    Ok(())
}

fn flag(reader: &mut Reader<'_>) -> Result<u8, String> {
    let offset = reader.offset;
    let value = reader.buffer(1)?[0];
    if value > 1 {
        return Err(format!("Invalid arc flag at {offset}"));
    }
    Ok(value)
}

fn point(reader: &mut Reader<'_>) -> Result<[f64; 3], String> {
    Ok([reader.f64()?, reader.f64()?, reader.f64()?])
}

fn scalar(reader: &mut Reader<'_>) -> Result<f64, String> {
    let value = reader.f64()?;
    expect(reader, 0)?;
    Ok(value)
}

fn angle(reader: &mut Reader<'_>) -> Result<f64, String> {
    let value = scalar(reader)?;
    expect(reader, 1)?;
    Ok(value)
}

fn beam_header(reader: &mut Reader<'_>) -> Result<BeamHeader, String> {
    let energy_name = text(reader)?;
    let name = text(reader)?;
    let leading_values = [
        scalar(reader)?,
        scalar(reader)?,
        scalar(reader)?,
        scalar(reader)?,
    ];
    expect(reader, 1)?;
    let a = scalar(reader)?;
    expect(reader, 1)?;
    let b = scalar(reader)?;
    expect(reader, 1)?;
    let source_isocenter = point(reader)?;
    let control_point_property = reader.u32()?;
    let count = reader.count(MAX_CONTROL_POINTS, "arc control points")?;
    if count < 2 {
        return Err("An arc needs at least two control points".into());
    }
    Ok(BeamHeader {
        energy_name,
        name,
        leading_values,
        leading_angles: [a, b],
        source_isocenter,
        control_point_property,
        count,
    })
}

fn control_point(reader: &mut Reader<'_>) -> Result<TaichiArcControlPoint, String> {
    let offset = reader.offset;
    let gantry_degrees = angle(reader)?;
    let mut banks = [Vec::new(), Vec::new()];
    for bank in &mut banks {
        expect(reader, 60)?;
        for _ in 0..60 {
            bank.push(scalar(reader)?);
        }
    }
    expect(reader, 0)?;
    let incremental_weight = reader.f32()?;
    if incremental_weight < 0.0 {
        return Err(format!("Negative arc incremental weight at {offset}"));
    }
    expect(reader, 0)?;
    let y_jaws_cm = [scalar(reader)?, scalar(reader)?];
    let y_flag = flag(reader)?;
    let x_jaws_cm = [scalar(reader)?, scalar(reader)?];
    let x_flag = flag(reader)?;
    let collimator_degrees = angle(reader)?;
    let couch_degrees = angle(reader)?;
    let scale_value = reader.f32()?;
    expect(reader, 0)?;
    expect(reader, 0)?;
    reader.zero()?;
    reader.zero()?;
    let source_flag = flag(reader)?;
    if reader.u16()? != 0 || reader.u16()? != 0 {
        return Err(format!("Unsupported arc control point tail at {offset}"));
    }
    if flag(reader)? != 0 {
        return Err(format!("Unsupported arc control point flag at {offset}"));
    }
    Ok(TaichiArcControlPoint {
        offset,
        gantry_degrees,
        leaf_banks_cm: banks,
        incremental_weight,
        y_jaws_cm,
        x_jaws_cm,
        jaw_flags: [y_flag, x_flag],
        collimator_degrees,
        couch_degrees,
        scale_value,
        source_flag,
    })
}

fn result_point(reader: &mut Reader<'_>) -> Result<TaichiBeamResultPoint, String> {
    Ok(TaichiBeamResultPoint {
        flag: flag(reader)?,
        source_point: point(reader)?,
        value: reader.f32()?,
    })
}

pub(crate) fn image_results(reader: &mut Reader<'_>) -> Result<Vec<TaichiBeamImageResult>, String> {
    reader.zero()?;
    let count = reader.count(MAX_GRID_AXIS, "beam image results")?;
    let mut results = Vec::new();
    let mut image_uids = std::collections::HashSet::new();
    for _ in 0..count {
        let source_point = point(reader)?;
        let values = [reader.f32()?, reader.f32()?];
        let flag = flag(reader)?;
        reader.zero()?;
        let image_uid = reader.uid()?;
        if !image_uids.insert(image_uid.clone()) {
            return Err(format!("Duplicate arc result image {image_uid}"));
        }
        results.push(TaichiBeamImageResult {
            source_point,
            values,
            flag,
            image_uid,
            code: reader.u32()?,
        });
    }
    Ok(results)
}

fn parse_beam(reader: &mut Reader<'_>) -> Result<TaichiArcBeam, String> {
    let offset = reader.offset;
    let header = beam_header(reader)?;
    let mut control_points = Vec::new();
    for _ in 0..header.count {
        control_points.push(control_point(reader)?);
    }
    if control_points[0].incremental_weight != 0.0
        || !control_points.iter().any(|cp| cp.incremental_weight > 0.0)
    {
        return Err(format!("Invalid source arc weight sequence at {offset}"));
    }
    let direction_code = reader.u32()?;
    if direction_code > 1 {
        return Err(format!(
            "Unsupported arc direction {direction_code} at {offset}"
        ));
    }
    let trailing_values = [scalar(reader)?, scalar(reader)?, scalar(reader)?];
    let mut parameters = [0.0; 5];
    for value in &mut parameters {
        *value = reader.f64()?;
    }
    let mut parameter_codes = [0; 6];
    for value in &mut parameter_codes {
        *value = reader.u32()?;
    }
    let machine_flag = flag(reader)?;
    let machine_code = reader.u32()?;
    let machine_name = text(reader)?;
    let time_value = reader.u64()?;
    let uid = reader.uid()?;
    reader.zero()?;
    let mut grid_values = [0.0; 12];
    for value in &mut grid_values {
        *value = reader.f64()?;
    }
    let grid_flag = flag(reader)?;
    let dimensions = [
        reader.count(MAX_GRID_AXIS, "beam grid x")?,
        reader.count(MAX_GRID_AXIS, "beam grid y")?,
        reader.count(MAX_GRID_AXIS, "beam grid z")?,
    ];
    let mut grid_axes = [Vec::new(), Vec::new(), Vec::new()];
    for (axis, count) in grid_axes.iter_mut().zip(dimensions) {
        if count == 0 {
            return Err("Empty TaiChi beam grid axis".into());
        }
        reader.zero()?;
        expect(reader, count as u32)?;
        let start = reader.offset;
        for bytes in reader.buffer(count * 4)?.as_chunks::<4>().0 {
            let value = f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            if !value.is_finite() {
                return Err(format!("Non-finite arc grid coordinate at {start}"));
            }
            axis.push(value);
        }
    }
    let result_scalar = reader.f64()?;
    let result_values = [reader.f32()?, reader.f32()?, reader.f32()?];
    let result_flags = [flag(reader)?, flag(reader)?];
    let image_results = image_results(reader)?;
    if reader.byte()? != 1 {
        return Err("Unsupported arc property boundary".into());
    }
    let opaque_properties = reader.buffer(84)?.to_vec();
    let plane_range_values = [scalar(reader)?, scalar(reader)?];
    expect(reader, 1)?;
    expect(reader, 0)?;
    expect(reader, 0)?;
    let bounds_flag = flag(reader)?;
    let bounds = [reader.f32()?, reader.f32()?, reader.f32()?, reader.f32()?];
    let arc_span_degrees = reader.f64()?;
    let result_point = result_point(reader)?;
    let count = reader.count(MAX_CONTROL_POINTS, "arc result points")?;
    let mut auxiliary_result_points = Vec::new();
    for _ in 0..count {
        auxiliary_result_points.push(self::result_point(reader)?);
    }
    expect(reader, 0)?;
    Ok(TaichiArcBeam {
        offset,
        end_offset: reader.offset,
        energy_name: header.energy_name,
        name: header.name,
        leading_values: header.leading_values,
        leading_angles: header.leading_angles,
        source_isocenter: header.source_isocenter,
        control_point_property: header.control_point_property,
        control_points,
        direction_code,
        trailing_values,
        parameters,
        parameter_codes,
        machine_flag,
        machine_code,
        machine_name,
        time_value,
        uid,
        grid_values,
        grid_flag,
        grid_axes,
        result_scalar,
        result_values,
        result_flags,
        image_results,
        opaque_properties,
        plane_range_values,
        bounds_flag,
        bounds,
        arc_span_degrees,
        result_point,
        auxiliary_result_points,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn buf(data: &mut Vec<u8>, bytes: &[u8]) {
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
        buf(data, &value.to_le_bytes());
    }
    fn float(data: &mut Vec<u8>, value: f32) {
        buf(data, &value.to_le_bytes());
    }
    fn double(data: &mut Vec<u8>, value: f64) {
        buf(data, &value.to_le_bytes());
    }
    fn boolean(data: &mut Vec<u8>, value: u8) {
        buf(data, &[value]);
    }
    fn scalar_fixture(data: &mut Vec<u8>, value: f64) {
        double(data, value);
        integer(data, 0);
    }
    fn angle_fixture(data: &mut Vec<u8>, value: f64) {
        scalar_fixture(data, value);
        integer(data, 1);
    }
    fn string(data: &mut Vec<u8>, text: &str) {
        let bytes = text
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        integer(data, (bytes.len() / 2) as u32);
        if !bytes.is_empty() {
            buf(data, &bytes);
        }
    }
    fn point_fixture(data: &mut Vec<u8>) {
        for value in [11.0, 22.0, 33.0] {
            double(data, value);
        }
    }
    fn result_fixture(data: &mut Vec<u8>) {
        boolean(data, 1);
        point_fixture(data);
        float(data, 41.0);
    }
    fn cp_fixture(data: &mut Vec<u8>, weight: f32) {
        angle_fixture(data, 182.0);
        for _ in 0..2 {
            integer(data, 60);
            for value in 0..60 {
                scalar_fixture(data, f64::from(value));
            }
        }
        integer(data, 0);
        float(data, weight);
        integer(data, 0);
        scalar_fixture(data, 14.0);
        scalar_fixture(data, 9.0);
        boolean(data, 1);
        scalar_fixture(data, 20.0);
        scalar_fixture(data, 20.0);
        boolean(data, 0);
        angle_fixture(data, 0.0);
        angle_fixture(data, 0.0);
        float(data, 1.0);
        integer(data, 0);
        integer(data, 0);
        data.extend([0, 0]);
        boolean(data, 0);
        buf(data, &[0, 0]);
        buf(data, &[0, 0]);
        boolean(data, 0);
    }

    fn beam_fixture(data: &mut Vec<u8>, uid: &str) -> usize {
        string(data, "6 MV FFF CC");
        string(data, "Arc 1");
        for _ in 0..4 {
            scalar_fixture(data, 50.0);
        }
        integer(data, 1);
        scalar_fixture(data, 0.0);
        integer(data, 1);
        scalar_fixture(data, 0.0);
        integer(data, 1);
        point_fixture(data);
        integer(data, 0);
        integer(data, 2);
        let first_cp = data.len();
        cp_fixture(data, 0.0);
        cp_fixture(data, 4.0);
        integer(data, 0);
        for _ in 0..3 {
            scalar_fixture(data, 1.0);
        }
        for _ in 0..5 {
            double(data, 1.0);
        }
        for _ in 0..6 {
            integer(data, 0);
        }
        boolean(data, 0);
        integer(data, 123);
        string(data, "TaiChiPro00");
        buf(data, &1792025421u64.to_le_bytes());
        string(data, uid);
        data.push(0);
        for _ in 0..12 {
            double(data, 0.0);
        }
        boolean(data, 0);
        for _ in 0..3 {
            integer(data, 2);
        }
        for _ in 0..3 {
            data.push(0);
            integer(data, 2);
            buf(data, &[0; 8]);
        }
        double(data, 2.0);
        for _ in 0..3 {
            float(data, 1.0);
        }
        boolean(data, 0);
        boolean(data, 1);
        data.push(0);
        integer(data, 1);
        point_fixture(data);
        float(data, 1.0);
        float(data, 2.0);
        boolean(data, 0);
        data.push(0);
        string(data, "1.2.3.4");
        integer(data, 1);
        data.push(1);
        buf(data, &[0; 84]);
        scalar_fixture(data, 1.0);
        scalar_fixture(data, 2.0);
        integer(data, 1);
        integer(data, 0);
        integer(data, 0);
        boolean(data, 0);
        for _ in 0..4 {
            float(data, 50.0);
        }
        double(data, 357.0);
        result_fixture(data);
        integer(data, 1);
        result_fixture(data);
        integer(data, 0);
        first_cp
    }

    pub(crate) fn fixture() -> (Vec<u8>, usize) {
        let mut data = Vec::new();
        integer(&mut data, 1);
        let cp_offset = beam_fixture(&mut data, "1.2.3.5");
        (data, cp_offset)
    }

    #[test]
    fn parses_full_counted_beam_and_preserves_source_fields() {
        let (mut data, cp_offset) = fixture();
        let end = data.len();
        data.extend([9, 8, 7]);
        let collection = parse_beam_collection_at(&data, 0).unwrap();
        assert_eq!(collection.end_offset, end);
        let beam = &collection.beams[0];
        assert_eq!(beam.control_points[0].offset, cp_offset);
        assert_eq!(beam.control_points.len(), 2);
        assert_eq!(beam.control_points[1].incremental_weight, 4.0);
        assert_eq!(beam.image_results[0].image_uid, "1.2.3.4");
        assert_eq!(beam.time_value, 1792025421);
        assert_eq!(beam.grid_axes[0], [0.0, 0.0]);
        assert_eq!(beam.source_isocenter, [11.0, 22.0, 33.0]);
    }

    #[test]
    fn projects_both_banks_with_reverse_order_and_distinct_signs() {
        let (data, _) = fixture();
        let collection = parse_beam_collection_at(&data, 0).unwrap();
        let cp = &collection.beams[0].control_points[0];
        let geometry = cp.project_hfs_geometry().unwrap();
        assert_eq!(geometry.mlcx_mm.len(), 120);
        assert_eq!(geometry.mlcx_mm[0], -590.0);
        assert_eq!(geometry.mlcx_mm[59], 0.0);
        assert_eq!(geometry.mlcx_mm[60], 590.0);
        assert_eq!(geometry.y_jaws_mm, [-140.0, 90.0]);
        assert_eq!(geometry.collimator_degrees, 0.0);
        assert_eq!(geometry.couch_degrees, 0.0);
        let mut invalid = cp.clone();
        invalid.collimator_degrees = 5.0;
        assert!(invalid.project_hfs_geometry().is_err());
        invalid = cp.clone();
        invalid.couch_degrees = 7.0;
        assert!(invalid.project_hfs_geometry().is_err());
        let mut invalid = cp.clone();
        invalid.jaw_flags = [1, 1];
        assert!(invalid.project_hfs_geometry().is_err());
        invalid = cp.clone();
        invalid.leaf_banks_cm[0][0] = f64::INFINITY;
        assert!(invalid.project_hfs_geometry().is_err());
    }

    #[test]
    fn rejects_every_truncation_and_unbounded_counts() {
        let (data, _) = fixture();
        for end in 0..data.len() {
            assert!(parse_beam_collection_at(&data[..end], 0).is_err(), "{end}");
        }
        let mut bad = data.clone();
        bad[2..6].copy_from_slice(&65u32.to_le_bytes());
        assert!(parse_beam_collection_at(&bad, 0).is_err());
        assert!(parse_beam_collection_at(&data, usize::MAX).is_err());
    }

    #[test]
    fn meterset_quantizes_segments_before_normalizing_and_rounds_half_up() {
        let (data, _) = fixture();
        let mut beam = parse_beam_collection_at(&data, 0).unwrap().beams.remove(0);
        beam.control_points[1].incremental_weight = 0.125;
        beam.control_points.push(beam.control_points[1].clone());
        let p = beam.project_meterset(100.0).unwrap();
        assert_eq!(p.segment_centi_mu, [0, 13, 13]);
        assert_eq!(p.total_centi_mu, 26);
        assert_eq!(p.beam_meterset_deci_mu, 3);
        assert_eq!(p.cumulative_weights_1e4, [0, 5000, 10000]);
        beam.control_points[1].incremental_weight = 0.25;
        let p = beam.project_meterset(100.0).unwrap();
        assert_eq!(p.total_centi_mu, 38);
        assert_eq!(p.cumulative_weights_1e4, [0, 6579, 10000]);
        beam.control_points[1].scale_value = 2.0;
        assert_eq!(
            beam.project_meterset(100.0).unwrap().segment_centi_mu,
            [0, 50, 13]
        );
    }

    #[test]
    fn meterset_rejects_invalid_calibration_weights_and_zero_totals() {
        let (data, _) = fixture();
        let beam = parse_beam_collection_at(&data, 0).unwrap().beams.remove(0);
        for value in [0.0, -1.0, f64::NAN, f64::INFINITY, f64::MAX] {
            assert!(beam.project_meterset(value).is_err());
        }
        for value in [-1.0, f32::NAN, f32::INFINITY] {
            let mut bad = beam.clone();
            bad.control_points[1].incremental_weight = value;
            assert!(bad.project_meterset(180.0).is_err());
        }

        for value in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            let mut bad = beam.clone();
            bad.control_points[1].scale_value = value;
            assert!(bad.project_meterset(180.0).is_err());
        }
        let mut bad = beam.clone();
        bad.control_points[0].incremental_weight = 1.0;
        assert!(bad.project_meterset(180.0).is_err());
        bad = beam.clone();
        bad.control_points[1].incremental_weight = 0.0;
        assert!(bad.project_meterset(180.0).is_err());
        bad.control_points.clear();
        assert!(bad.project_meterset(180.0).is_err());
    }
    #[test]
    fn point_dose_uses_its_own_value_and_half_up_precision_not_isocenter_defaults() {
        let mut p = TaichiBeamResultPoint {
            flag: 1,
            source_point: [0.0; 3],
            value: 0.125,
        };
        assert_eq!(p.project_dose_1e4_gy(100.0).unwrap(), 13);
        assert_eq!(p.project_dose_1e4_gy(200.0).unwrap(), 25);
        for v in [f32::NAN, f32::INFINITY, -1.0] {
            p.value = v;
            assert!(p.project_dose_1e4_gy(180.0).is_err());
        }
        p.value = 1.0;
        for v in [f64::NAN, f64::INFINITY, -1.0, 0.0, f64::MAX] {
            assert!(p.project_dose_1e4_gy(v).is_err());
        }
        p.flag = 0;
        assert!(p.project_dose_1e4_gy(180.0).is_err());
    }

    #[test]
    fn rejects_nonfinite_negative_weights_unknown_codes_and_duplicate_uids() {
        let (data, cp) = fixture();
        for value in [f32::NAN, f32::INFINITY, -1.0, 1.0] {
            let mut bad = data.clone();
            let weight = cp + 1960;
            assert_eq!(&bad[weight..weight + 2], &[0, 4]);
            bad[weight + 2..weight + 6].copy_from_slice(&value.to_le_bytes());
            assert!(parse_beam_collection_at(&bad, 0).is_err());
        }
        let mut bad = data.clone();
        bad[cp + 12..cp + 16].copy_from_slice(&7u32.to_le_bytes());
        assert!(parse_beam_collection_at(&bad, 0).is_err());
        let mut duplicate = Vec::new();
        integer(&mut duplicate, 2);
        beam_fixture(&mut duplicate, "1.2.3.5");
        beam_fixture(&mut duplicate, "1.2.3.5");
        assert!(parse_beam_collection_at(&duplicate, 0)
            .unwrap_err()
            .contains("Duplicate"));
    }

    #[test]
    fn scanner_uses_counted_schema_not_arc_names_and_reports_rejections() {
        let (data, cp) = fixture();
        let mut stream = vec![9, 8, 7];
        string(&mut stream, "Arc 99");
        let offset = stream.len();
        stream.extend(&data);
        let scan = scan_beam_collections(&stream);
        assert_eq!(scan.collections.len(), 1);
        assert_eq!(scan.collections[0].offset, offset);
        assert!(scan.rejected_candidates.is_empty());
        stream[offset + cp] = 4;
        let scan = scan_beam_collections(&stream);
        assert!(scan.collections.is_empty());
        assert_eq!(scan.rejected_candidates.len(), 1);
    }
}
