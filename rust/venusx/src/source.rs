use std::collections::HashSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::manifest::VenusxPatientManifest;
use crate::payload::counted_values;

pub const SNAPSHOT_FILE_NAME: &str = "venusx_sql_snapshot.json";
pub const SNAPSHOT_SCHEMA: &str = "pms.venusx.sql-snapshot";
pub const PLAN_DOSE_ID_BASE: i64 = 100_000_000;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct VenusxSnapshot {
    pub schema: String,
    pub schema_version: u32,
    pub source: SnapshotSource,
    pub patient: VenusxPatientManifest,
    pub records: SourceRecords,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SnapshotSource {
    pub database_version: u32,
    pub database_name: String,
    pub backup_file: String,
    pub backup_sha256: String,
    pub backup_set_uuid: String,
    pub read_only: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SourceRecords {
    pub studies: Vec<Study>,
    pub slices: Vec<Slice>,
    pub structures: Vec<Structure>,
    pub rois: Vec<Roi>,
    pub contours: Vec<Contour>,
    pub plans: Vec<Plan>,
    pub prescriptions: Vec<Prescription>,
    pub beams: Vec<Beam>,
    #[serde(default)]
    pub beam_accessories: Option<Vec<BeamAccessories>>,
    pub segments: Vec<Segment>,
    pub doses: Vec<DoseSlice>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Study {
    pub id: i64,
    pub image_type: String,
    pub head_inside: Option<bool>,
    pub supine: Option<bool>,
    pub orientation_angle: Option<f64>,
    pub origin_w_cm: f64,
    pub origin_l_cm: f64,
    pub origin_h_cm: f64,
    pub size: usize,
    pub pixel_spacing_mm: f64,
    pub slice_spacing_mm: Option<f64>,
    pub window_center: Option<f64>,
    pub window_width: Option<f64>,
    pub compressed: Option<i32>,
    pub frame_matrix: Option<String>,
    pub study_uid: String,
    pub series_uid: String,
    pub frame_uid: String,
    pub created_at: Option<String>,
}

impl Study {
    pub fn validate_geometry(&self) -> Result<(), String> {
        if !self.image_type.eq_ignore_ascii_case("CT")
            || self.head_inside != Some(true)
            || self.supine == Some(false)
            || self.orientation_angle != Some(0.0)
            || self.origin_l_cm != 0.0
        {
            return Err("VenusX currently supports DB10 axial head-first supine CT only".into());
        }
        if self.compressed.is_some_and(|value| value != 0) {
            return Err("Compressed VenusX CTValue is not supported".into());
        }
        if self.size == 0
            || self.size > u16::MAX as usize
            || !self.pixel_spacing_mm.is_finite()
            || self.pixel_spacing_mm <= 0.0
            || !self.origin_w_cm.is_finite()
            || !self.origin_h_cm.is_finite()
        {
            return Err("VenusX CT geometry is invalid".into());
        }
        let matrix = counted_values(
            self.frame_matrix
                .as_deref()
                .ok_or("VenusX frame matrix is absent")?,
            1,
            "VenusX frame matrix",
        )?;
        if matrix != [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0] {
            return Err("Non-identity VenusX frame transforms are not supported".into());
        }
        Ok(())
    }

    pub fn slice_position(&self, position_mm: f64) -> [f64; 3] {
        [
            -self.origin_w_cm * 10.0,
            -self.origin_h_cm * 10.0,
            -position_mm,
        ]
    }

    pub fn pixel_point(&self, point: [f64; 2], position_mm: f64) -> [f64; 3] {
        [
            point[0] * self.pixel_spacing_mm - self.origin_w_cm * 10.0,
            point[1] * self.pixel_spacing_mm - self.origin_h_cm * 10.0,
            -position_mm,
        ]
    }

    pub fn physical_point(&self, point_cm: [f64; 3]) -> [f64; 3] {
        [
            (point_cm[0] - self.origin_w_cm) * 10.0,
            self.size as f64 * self.pixel_spacing_mm - (point_cm[2] + self.origin_h_cm) * 10.0,
            -point_cm[1] * 10.0,
        ]
    }

    /// DB10 single-point records use W/H centimeters; polygon records use image pixels.
    pub fn contour_points(&self, text: &str, position_mm: f64) -> Result<Vec<[f64; 3]>, String> {
        let points = counted_values(text, 2, "VenusX contour")?;
        if points.len() == 2 {
            return Ok(vec![self.physical_point([
                points[0],
                position_mm / 10.0,
                points[1],
            ])]);
        }
        Ok(points
            .as_chunks::<2>()
            .0
            .iter()
            .map(|point| self.pixel_point([point[0], point[1]], position_mm))
            .collect())
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Slice {
    pub id: i64,
    pub study_id: i64,
    pub position_mm: f64,
    pub spacing_mm: Option<f64>,
    pub instance_uid: String,
    pub registered_at: Option<String>,
    pub ct_file: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Structure {
    pub id: i64,
    pub study_id: i64,
    pub instance_uid: String,
    pub name: String,
    pub contourer: Option<String>,
    pub created_at: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Roi {
    pub id: i64,
    pub structure_id: i64,
    pub name: String,
    pub attribute: Option<String>,
    pub color: Option<String>,
    pub volume_cm3: Option<f64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Contour {
    pub id: i64,
    pub roi_id: i64,
    pub slice_id: i64,
    pub position_mm: f64,
    pub formal: Option<bool>,
    pub points: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Plan {
    pub id: i64,
    pub structure_id: i64,
    pub name: String,
    pub instance_uid: String,
    pub created_at: Option<String>,
    pub plan_type: Option<i32>,
    pub origin_w_cm: Option<f64>,
    pub origin_l_cm: Option<f64>,
    pub origin_h_cm: Option<f64>,
    pub width_cm: Option<f64>,
    pub length_cm: Option<f64>,
    pub height_cm: Option<f64>,
    pub spacing_cm: Option<f64>,
    pub rows: Option<usize>,
    pub columns: Option<usize>,
    pub reference_dose_cgy: Option<f64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Prescription {
    pub id: i64,
    pub plan_id: i64,
    pub name: Option<String>,
    pub prescription_type: Option<i32>,
    pub dose_type: Option<i32>,
    pub dose_cgy: Option<f64>,
    pub fraction_dose_cgy: Option<f64>,
    pub fractions: Option<i64>,
    pub prescribed_level: Option<f64>,
    pub normalization_mode: Option<String>,
    pub point_w_cm: Option<f64>,
    pub point_l_cm: Option<f64>,
    pub point_h_cm: Option<f64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Beam {
    pub id: i64,
    pub prescription_id: i64,
    pub name: String,
    pub machine_id: Option<i64>,
    pub modality_code: Option<i32>,
    pub beam_type: Option<String>,
    pub beam_on: Option<bool>,
    pub parent_beam: Option<String>,
    pub weight: Option<f64>,
    pub meterset: Option<f64>,
    pub meterset_unit: Option<String>,
    pub gantry_start: Option<f64>,
    pub gantry_end: Option<f64>,
    pub rotation_direction: Option<String>,
    pub collimator: Option<f64>,
    pub couch: Option<f64>,
    pub isocenter_w_cm: Option<f64>,
    pub isocenter_l_cm: Option<f64>,
    pub isocenter_h_cm: Option<f64>,
    pub ssd_cm: Option<f64>,
    pub dose_rate: Option<i32>,
    pub jaw_x1_cm: Option<f64>,
    pub jaw_x2_cm: Option<f64>,
    pub jaw_y1_cm: Option<f64>,
    pub jaw_y2_cm: Option<f64>,
}

impl Beam {
    pub fn is_delivery_beam(&self) -> bool {
        self.beam_on != Some(false)
            && self
                .parent_beam
                .as_deref()
                .is_none_or(|parent| parent.trim().is_empty())
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct BeamAccessories {
    pub beam_id: i64,
    pub delivery_tech: Option<i32>,
    pub gantry_pitch: Option<f64>,
    pub turntable_angle: Option<f64>,
    pub pedestal_angle: Option<f64>,
    pub wedge_or_cone_name: Option<String>,
    pub wedge_angle: Option<String>,
    pub wedge_orientation: Option<String>,
    pub bolus_name: Option<String>,
    pub bolus_thickness_cm: Option<f64>,
    pub block_count: usize,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Segment {
    pub id: i64,
    pub beam_id: i64,
    pub number: usize,
    pub layer_name: Option<String>,
    pub leaf_number: Option<usize>,
    pub carriage_group: Option<i32>,
    pub pitch_auxiliary_value: Option<f64>,
    pub weight: f64,
    pub gantry: Option<f64>,
    pub collimator: Option<f64>,
    pub couch: Option<f64>,
    pub jaw_x1_cm: Option<f64>,
    pub jaw_x2_cm: Option<f64>,
    pub jaw_y1_cm: Option<f64>,
    pub jaw_y2_cm: Option<f64>,
    pub left_leaves: Option<String>,
    pub right_leaves: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct DoseSlice {
    pub id: i64,
    pub owner_id: i64,
    pub slice_id: i64,
    pub dose_file: Option<String>,
}

pub fn snapshot_paths(input: &Path) -> Result<Vec<PathBuf>, String> {
    let metadata = fs::metadata(input)
        .map_err(|error| format!("Cannot inspect VenusX source {}: {error}", input.display()))?;
    if metadata.is_file() {
        return Ok(
            if input
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.eq_ignore_ascii_case(SNAPSHOT_FILE_NAME))
            {
                vec![input.to_path_buf()]
            } else {
                Vec::new()
            },
        );
    }
    let direct = input.join(SNAPSHOT_FILE_NAME);
    if direct.try_exists().map_err(|error| error.to_string())? {
        return Ok(vec![direct]);
    }
    let mut paths = Vec::new();
    for entry in fs::read_dir(input).map_err(|error| error.to_string())? {
        let entry = entry.map_err(|error| error.to_string())?;
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with(".venusx-snapshot-stage-")
        {
            continue;
        }
        if entry
            .file_type()
            .map_err(|error| error.to_string())?
            .is_dir()
        {
            let candidate = entry.path().join(SNAPSHOT_FILE_NAME);
            if candidate.try_exists().map_err(|error| error.to_string())? {
                paths.push(candidate);
            }
        }
    }
    paths.sort();
    Ok(paths)
}

pub fn load_snapshot(path: &Path) -> Result<VenusxSnapshot, String> {
    if path.parent().and_then(Path::file_name).is_some_and(|name| {
        name.to_string_lossy()
            .starts_with(".venusx-snapshot-stage-")
    }) {
        return Err("VenusX snapshot has not been published by the extractor".into());
    }
    let bytes = fs::read(path)
        .map_err(|error| format!("Cannot read VenusX snapshot {}: {error}", path.display()))?;
    let snapshot: VenusxSnapshot = serde_json::from_slice(&bytes)
        .map_err(|error| format!("Invalid VenusX SQL snapshot: {error}"))?;
    snapshot.validate()?;
    Ok(snapshot)
}

impl VenusxSnapshot {
    pub fn validate(&self) -> Result<(), String> {
        if self.schema != SNAPSHOT_SCHEMA || self.schema_version != 1 {
            return Err("Unsupported VenusX SQL snapshot schema/version".into());
        }
        if self.source.database_version != 10 || self.patient.db_version != "10" {
            return Err("Only VenusX database version 10 is currently supported".into());
        }
        if !self.source.read_only
            || self.patient.patient_id.trim().is_empty()
            || self.source.database_name.trim().is_empty()
            || self.source.backup_file.trim().is_empty()
            || self.source.backup_sha256.len() != 64
            || !self
                .source
                .backup_sha256
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit())
            || self.source.backup_set_uuid.len() != 36
            || !self
                .source
                .backup_set_uuid
                .bytes()
                .enumerate()
                .all(|(index, byte)| {
                    if matches!(index, 8 | 13 | 18 | 23) {
                        byte == b'-'
                    } else {
                        byte.is_ascii_hexdigit()
                    }
                })
            || !self
                .source
                .backup_file
                .eq_ignore_ascii_case(&self.patient.backup_file)
        {
            return Err(
                "VenusX snapshot patient/backup provenance is incomplete or inconsistent".into(),
            );
        }
        let r = &self.records;
        let studies = unique_ids(r.studies.iter().map(|entry| entry.id), "study")?;
        let slices = unique_ids(r.slices.iter().map(|entry| entry.id), "slice")?;
        let structures = unique_ids(r.structures.iter().map(|entry| entry.id), "structure")?;
        let rois = unique_ids(r.rois.iter().map(|entry| entry.id), "ROI")?;
        let plans = unique_ids(r.plans.iter().map(|entry| entry.id), "plan")?;
        let prescriptions =
            unique_ids(r.prescriptions.iter().map(|entry| entry.id), "prescription")?;
        let beams = unique_ids(r.beams.iter().map(|entry| entry.id), "beam")?;
        unique_ids(r.contours.iter().map(|entry| entry.id), "contour")?;
        unique_ids(r.segments.iter().map(|entry| entry.id), "segment")?;
        unique_ids(r.doses.iter().map(|entry| entry.id), "dose")?;
        for entry in &r.slices {
            require_relation(&studies, entry.study_id, "slice/study")?;
        }
        for entry in &r.structures {
            require_relation(&studies, entry.study_id, "structure/study")?;
        }
        for entry in &r.rois {
            require_relation(&structures, entry.structure_id, "ROI/structure")?;
        }
        for entry in &r.contours {
            require_relation(&rois, entry.roi_id, "contour/ROI")?;
            require_relation(&slices, entry.slice_id, "contour/slice")?;
        }
        for entry in &r.plans {
            require_relation(&structures, entry.structure_id, "plan/structure")?;
            if entry.id >= PLAN_DOSE_ID_BASE {
                return Err("VenusX plan ID overlaps the DB10 dose-owner namespace".into());
            }
        }
        for entry in &r.prescriptions {
            require_relation(&plans, entry.plan_id, "prescription/plan")?;
        }
        for entry in &r.beams {
            require_relation(&prescriptions, entry.prescription_id, "beam/prescription")?;
        }
        if let Some(accessories) = &r.beam_accessories {
            let ids = unique_ids(
                accessories.iter().map(|entry| entry.beam_id),
                "beam accessories",
            )?;
            if ids != beams {
                return Err(
                    "VenusX accessory inventory does not cover exactly the source beams".into(),
                );
            }
        }
        for entry in &r.segments {
            require_relation(&beams, entry.beam_id, "segment/beam")?;
        }
        for entry in &r.doses {
            require_relation(&slices, entry.slice_id, "dose/slice")?;
            if entry.owner_id >= PLAN_DOSE_ID_BASE {
                require_relation(&plans, entry.owner_id - PLAN_DOSE_ID_BASE, "dose/plan")?;
            } else {
                require_relation(&beams, entry.owner_id, "dose/beam")?;
            }
        }
        Ok(())
    }
}

pub fn payload_path(root: &Path, file: &str) -> Result<PathBuf, String> {
    let path = Path::new(file);
    let mut components = path.components();
    if !matches!(components.next(), Some(Component::Normal(_)))
        || components.next().is_some()
        || file.contains(['/', '\\', ':'])
    {
        return Err("VenusX payload must be a filename inside the snapshot directory".into());
    }
    Ok(root.join(path))
}

fn unique_ids(ids: impl Iterator<Item = i64>, label: &str) -> Result<HashSet<i64>, String> {
    let mut seen = HashSet::new();
    for id in ids {
        if id <= 0 || !seen.insert(id) {
            return Err(format!(
                "VenusX {label} has a non-positive or duplicate primary key"
            ));
        }
    }
    Ok(seen)
}

fn require_relation(ids: &HashSet<i64>, id: i64, label: &str) -> Result<(), String> {
    if !ids.contains(&id) {
        return Err(format!("Broken VenusX {label} source association: {id}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn study() -> Study {
        serde_json::from_value(serde_json::json!({
            "id": 1, "image_type": "CT", "head_inside": true, "orientation_angle": 0,
            "origin_w_cm": 1, "origin_l_cm": 0, "origin_h_cm": 2,
            "size": 2, "pixel_spacing_mm": 1,
            "frame_matrix": "9\n1\n0\n0\n0\n1\n0\n0\n0\n1",
            "study_uid": "1.2.3", "series_uid": "1.2.4", "frame_uid": "1.2.5"
        }))
        .unwrap()
    }

    #[test]
    fn pixel_and_physical_coordinates_use_their_distinct_source_frames() {
        let study = study();
        study.validate_geometry().unwrap();
        assert_eq!(study.slice_position(30.0), [-10.0, -20.0, -30.0]);
        assert_eq!(study.pixel_point([1.0, 1.0], 30.0), [-9.0, -19.0, -30.0]);
        assert_eq!(study.physical_point([2.0, 3.0, 4.0]), [10.0, -58.0, -30.0]);
    }

    #[test]
    fn unsupported_geometry_is_not_replaced_with_an_identity_transform() {
        let mut study = study();
        study.orientation_angle = Some(90.0);
        assert!(study.validate_geometry().is_err());
        study.orientation_angle = Some(0.0);
        study.frame_matrix = None;
        assert!(study.validate_geometry().is_err());
        study.frame_matrix = Some("9\n0\n1\n0\n1\n0\n0\n0\n0\n1".into());
        assert!(study.validate_geometry().is_err());
    }

    #[test]
    fn single_point_records_do_not_use_the_polygon_pixel_coordinate_contract() {
        let study = study();
        assert_eq!(
            study.contour_points("1\n2 4", 30.0).unwrap(),
            [[10.0, -58.0, -30.0]]
        );
        assert_eq!(
            study.contour_points("3\n1 1\n1 0\n0 1", 30.0).unwrap(),
            [
                [-9.0, -19.0, -30.0],
                [-9.0, -20.0, -30.0],
                [-10.0, -19.0, -30.0]
            ]
        );
    }

    #[test]
    fn payload_paths_and_source_keys_cannot_escape_or_become_ambiguous() {
        let root = Path::new("snapshot");
        assert_eq!(
            payload_path(root, "ct-1.bin").unwrap(),
            root.join("ct-1.bin")
        );
        for file in ["../ct.bin", "..\\ct.bin", "C:\\ct.bin", "/ct.bin", ""] {
            assert!(payload_path(root, file).is_err());
        }
        assert!(unique_ids([1, 1].into_iter(), "slice").is_err());
        assert!(unique_ids([0].into_iter(), "slice").is_err());
        assert!(require_relation(&HashSet::from([1]), 2, "contour/slice").is_err());
    }
}
