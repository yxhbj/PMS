//! Observed image metadata, slice-frame links and source point projection.
//! Discovery is diagnostic, not a complete patient/series object-graph walk.

use serde::Serialize;

use crate::roi_geometry::{TaichiGeometryFailure, TaichiSourceContour};
use crate::serialization::{finite_f64, Reader};

const MATRIX_PREFIX: &[u8] = &[
    0, 4, 4, 0, 0, 0, 0, 4, 4, 0, 0, 0, 0, 0, 4, 16, 0, 0, 0, 0, 128,
];
const MAX_RECORDS: usize = 10_000;
const MAX_FAILURES: usize = 128;

#[derive(Clone, Debug, Serialize)]
pub struct TaichiImageGeometry {
    pub offset: usize,
    pub end_offset: usize,
    pub uid: String,
    /// UID retained from the original imported image, not necessarily the export UID.
    pub original_sop_uid: String,
    /// Column-major patient transform; translation is at indices 12..15.
    pub matrix: [f64; 16],
    pub spacing: [f64; 2],
    pub dimensions: [u32; 2],
    pub plane_position: f64,
    pub slice_thickness: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct TaichiImageGeometryRecord {
    pub offset: usize,
    pub end_offset: usize,
    pub matrix: [f64; 16],
    pub auxiliary_matrices: [Vec<u8>; 3],
    pub codes: [u32; 12],
    pub spacing: [f64; 2],
    pub plane_position: f64,
    pub slice_thickness: f64,
    pub range_values: [u16; 2],
    pub flags: [u8; 5],
    pub dimensions: [u32; 2],
    pub suffix_codes: [u32; 3],
    pub identity: Option<[String; 2]>,
}

impl TaichiImageGeometryRecord {
    pub fn identified_geometry(&self) -> Option<TaichiImageGeometry> {
        let [uid, original_sop_uid] = self.identity.as_ref()?;
        Some(TaichiImageGeometry {
            offset: self.offset,
            end_offset: self.end_offset,
            uid: uid.clone(),
            original_sop_uid: original_sop_uid.clone(),
            matrix: self.matrix,
            spacing: self.spacing,
            dimensions: self.dimensions,
            plane_position: self.plane_position,
            slice_thickness: self.slice_thickness,
        })
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct TaichiImageFrame {
    pub offset: usize,
    pub end_offset: usize,
    pub image_uid: String,
    pub uid: String,
    pub matrix: [f32; 16],
    pub auxiliary: [f64; 2],
    pub values: [u32; 3],
}

#[derive(Clone, Debug, Serialize)]
pub struct TaichiPointMarker {
    pub offset: usize,
    pub end_offset: usize,
    pub name: String,
    pub point: [f64; 3],
    pub scale: f64,
    pub properties: [u32; 3],
    /// First image in the containing model's decoded image membership list.
    pub image_uid: String,
    pub following_image_count: usize,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct TaichiImageGeometryScan {
    pub images: Vec<TaichiImageGeometry>,
    pub frames: Vec<TaichiImageFrame>,
    pub anonymous_image_geometries: usize,
    pub rejected_candidates: Vec<TaichiGeometryFailure>,
    pub truncated: bool,
}

/// Finds only schema-shaped candidates; rejected candidates are explicit.
pub fn scan_image_geometry(data: &[u8]) -> TaichiImageGeometryScan {
    let mut scan = TaichiImageGeometryScan::default();
    for offset in 0..data.len() {
        if data.get(offset..offset.saturating_add(MATRIX_PREFIX.len())) == Some(MATRIX_PREFIX)
            && data.get(offset + 149..offset + 151) == Some(&[0, 64])
        {
            match parse_image_geometry_at(data, offset) {
                Ok(Some(image)) => scan.images.push(image),
                Ok(None) => scan.anonymous_image_geometries += 1,
                Err(error) => scan
                    .rejected_candidates
                    .push(TaichiGeometryFailure { offset, error }),
            }
        }
        if scan.images.len() + scan.anonymous_image_geometries >= MAX_RECORDS
            || scan.rejected_candidates.len() >= MAX_FAILURES
        {
            scan.truncated = true;
            return scan;
        }
    }
    let image_uids = scan
        .images
        .iter()
        .map(|image| image.uid.as_str())
        .collect::<std::collections::HashSet<_>>();
    for offset in 0..data.len() {
        if data.get(offset..offset.saturating_add(2)) != Some(&[0, 4]) {
            continue;
        }
        // UID strings elsewhere in the graph are not frame candidates.
        let mut reader = Reader { data, offset };
        let Ok(image_uid) = reader.uid() else {
            continue;
        };
        if !image_uids.contains(image_uid.as_str()) {
            continue;
        }
        if reader.uid().is_err() || data.get(reader.offset..reader.offset + 2) != Some(&[0, 64]) {
            continue;
        }
        match parse_image_frame_at(data, offset) {
            Ok(frame) => scan.frames.push(frame),
            Err(error) => scan
                .rejected_candidates
                .push(TaichiGeometryFailure { offset, error }),
        }
        if scan.frames.len() >= MAX_RECORDS || scan.rejected_candidates.len() >= MAX_FAILURES {
            scan.truncated = true;
            return scan;
        }
    }
    scan
}

/// Returns None for the observed second, identity-free copy of image geometry.
pub fn parse_image_geometry_at(
    data: &[u8],
    offset: usize,
) -> Result<Option<TaichiImageGeometry>, String> {
    Ok(parse_image_geometry_record_at(data, offset)?.identified_geometry())
}

/// Retains the exact end and source fields even for anonymous geometry copies.
pub fn parse_image_geometry_record_at(
    data: &[u8],
    offset: usize,
) -> Result<TaichiImageGeometryRecord, String> {
    let mut reader = Reader { data, offset };
    if reader.take(MATRIX_PREFIX.len())? != MATRIX_PREFIX {
        return Err(format!("Unknown image matrix header at offset {offset}"));
    }
    let mut matrix = [0.0; 16];
    let matrix_offset = reader.offset;
    for (index, (value, bytes)) in matrix
        .iter_mut()
        .zip(reader.take(128)?.as_chunks::<8>().0)
        .enumerate()
    {
        *value = finite_f64(bytes, matrix_offset + index * 8)?;
    }
    let auxiliary_matrices = [
        reader.buffer(64)?.to_vec(),
        reader.buffer(64)?.to_vec(),
        reader.buffer(64)?.to_vec(),
    ];
    let mut codes = [0; 12];
    for code in &mut codes {
        *code = reader.u32()?;
    }
    let version = reader.u32()?;
    if version != 5 {
        return Err(format!(
            "Unsupported image geometry version {version} at offset {offset}"
        ));
    }
    let spacing = [reader.f64()?, reader.f64()?];
    let plane_position = reader.f64()?;
    let slice_thickness = reader.f64()?;
    let range_values = [reader.u16()?, reader.u16()?];
    let mut flags = [0; 5];
    for flag in &mut flags {
        *flag = reader.buffer(1)?[0];
        if *flag > 1 {
            return Err(format!(
                "Invalid image flag at offset {}",
                reader.offset - 1
            ));
        }
    }
    let dimensions = [reader.u32()?, reader.u32()?];
    if spacing.iter().any(|v| *v <= 0.0)
        || dimensions.iter().any(|v| *v == 0 || *v > 16384)
        || slice_thickness <= 0.0
    {
        return Err(format!("Invalid source image geometry at offset {offset}"));
    }
    let suffix_codes = [reader.u32()?, reader.u32()?, reader.u32()?];
    let identity = match reader.buffer(1)?[0] {
        0 => None,
        1 => Some([reader.uid()?, reader.uid()?]),
        flag => {
            return Err(format!(
                "Unknown image identity flag {flag} at offset {}",
                reader.offset - 1
            ));
        }
    };
    Ok(TaichiImageGeometryRecord {
        offset,
        end_offset: reader.offset,
        matrix,
        auxiliary_matrices,
        codes,
        spacing,
        plane_position,
        slice_thickness,
        range_values,
        flags,
        dimensions,
        suffix_codes,
        identity,
    })
}

pub fn parse_image_frame_at(data: &[u8], offset: usize) -> Result<TaichiImageFrame, String> {
    let mut reader = Reader { data, offset };
    let image_uid = reader.uid()?;
    let uid = reader.uid()?;
    let matrix_offset = reader.offset + 2;
    let mut matrix = [0.0; 16];
    for (index, (value, bytes)) in matrix
        .iter_mut()
        .zip(reader.buffer(64)?.as_chunks::<4>().0)
        .enumerate()
    {
        *value = f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        if !value.is_finite() {
            return Err(format!(
                "Non-finite frame matrix at offset {}",
                matrix_offset + index * 4
            ));
        }
    }
    let first = reader.f64()?;
    let a = reader.u32()?;
    let second = reader.f64()?;
    let b = reader.u32()?;
    let c = reader.u32()?;
    Ok(TaichiImageFrame {
        offset,
        end_offset: reader.offset,
        image_uid,
        uid,
        matrix,
        auxiliary: [first, second],
        values: [a, b, c],
    })
}

impl TaichiImageGeometryScan {
    pub fn image(&self, uid: &str) -> Result<&TaichiImageGeometry, String> {
        unique(
            self.images.iter().filter(|image| image.uid == uid),
            uid,
            "image",
        )
    }

    pub fn frame(&self, uid: &str) -> Result<&TaichiImageFrame, String> {
        unique(
            self.frames.iter().filter(|frame| frame.uid == uid),
            uid,
            "frame",
        )
    }

    /// Observed axial representation only; unsupported transforms fail closed.
    pub fn project_contour(&self, contour: &TaichiSourceContour) -> Result<Vec<[f64; 3]>, String> {
        if contour.reference_kind != 0 {
            return Err(
                "Contour refers to a non-image frame; projection is not decoded".to_string(),
            );
        }
        let frame = self.frame(&contour.primary_uid)?;
        let image = self.image(&frame.image_uid)?;
        if !axial_f32(&frame.matrix)
            || frame.auxiliary != [0.0; 2]
            || frame.values != [0, 0, 1]
            || (f64::from(frame.matrix[14]) - contour.plane_position).abs() > 0.001
            || (image.matrix[14] + contour.plane_position).abs() > 0.001
            || contour.matrix != [0.0; 16]
            || contour.auxiliary != [0.0; 4]
        {
            return Err("Unsupported source contour/frame transform".to_string());
        }
        contour
            .points
            .iter()
            .map(|point| {
                if point[2] != 0.0 && (point[2] - contour.plane_position).abs() > 0.001 {
                    return Err("Unsupported non-planar source points".to_string());
                }
                image.project_point([point[0], point[1], contour.plane_position])
            })
            .collect()
    }

    /// Projects a source point using the identified image's observed HFS axial transform.
    pub fn project_source_point(
        &self,
        image_uid: &str,
        point: [f64; 3],
    ) -> Result<[f64; 3], String> {
        self.image(image_uid)?.project_point(point)
    }

    pub fn project_marker(&self, marker: &TaichiPointMarker) -> Result<[f64; 3], String> {
        if marker.name.is_empty()
            || marker.scale != 1.0
            || marker.properties[2] != 0
            || marker.following_image_count == 0
        {
            return Err("Unsupported model point-marker properties".to_string());
        }
        self.project_source_point(&marker.image_uid, marker.point)
    }
}

impl TaichiImageGeometry {
    /// Projects source coordinates for square, isotropic axial images only.
    pub fn project_point(&self, point: [f64; 3]) -> Result<[f64; 3], String> {
        let mut expected = [0.0; 16];
        for index in [0, 5, 10, 15] {
            expected[index] = 1.0;
        }
        expected[12..15].copy_from_slice(&self.matrix[12..15]);
        if self.matrix != expected
            || self.dimensions[0] != self.dimensions[1]
            || self.spacing[0] != self.spacing[1]
            || self.dimensions[0] == 0
            || self.spacing[0] <= 0.0
            || self
                .matrix
                .iter()
                .chain(self.spacing.iter())
                .chain(point.iter())
                .any(|v| !v.is_finite())
        {
            return Err(
                "Only observed square, isotropic axial source images are projected".to_string(),
            );
        }
        Ok([
            point[0] + self.matrix[12],
            self.matrix[13] + f64::from(self.dimensions[1]) * self.spacing[1] - point[1],
            -point[2],
        ])
    }
}

fn axial_f32(matrix: &[f32; 16]) -> bool {
    let mut expected = [0.0; 16];
    for index in [0, 5, 10, 15] {
        expected[index] = 1.0;
    }
    expected[14] = matrix[14];
    *matrix == expected && matrix[14].is_finite()
}

fn unique<'a, T>(
    mut values: impl Iterator<Item = &'a T>,
    uid: &str,
    label: &str,
) -> Result<&'a T, String> {
    let first = values
        .next()
        .ok_or_else(|| format!("Unresolved source {label} UID {uid}"))?;
    if values.next().is_some() {
        return Err(format!("Ambiguous source {label} UID {uid}"));
    }
    Ok(first)
}

#[cfg(test)]
pub(crate) mod tests {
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

    fn integer(data: &mut Vec<u8>, value: u32) {
        buffer(data, &value.to_le_bytes());
    }

    fn scalar(data: &mut Vec<u8>, value: f64) {
        buffer(data, &value.to_le_bytes());
    }

    fn string(data: &mut Vec<u8>, value: &str) {
        let units = value.encode_utf16().collect::<Vec<_>>();
        integer(data, units.len() as u32);
        buffer(
            data,
            &units
                .iter()
                .flat_map(|v| v.to_le_bytes())
                .collect::<Vec<_>>(),
        );
    }

    fn matrix() -> [f64; 16] {
        [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, -10.0, -10.0, -3.0, 1.0,
        ]
    }

    pub(crate) fn image_fixture(identity: u8) -> Vec<u8> {
        let mut data = MATRIX_PREFIX.to_vec();
        data.extend(matrix().iter().flat_map(|v| v.to_le_bytes()));
        for _ in 0..3 {
            buffer(&mut data, &[0; 64]);
        }
        for _ in 0..12 {
            integer(&mut data, 0);
        }
        integer(&mut data, 5);
        for value in [10.0, 10.0, 3.0, 1.0] {
            scalar(&mut data, value);
        }
        for _ in 0..2 {
            buffer(&mut data, &0_u16.to_le_bytes());
        }
        for _ in 0..5 {
            buffer(&mut data, &[0]);
        }
        for value in [2, 2, u32::MAX, u32::MAX, 0] {
            integer(&mut data, value);
        }
        buffer(&mut data, &[identity]);
        if identity == 1 {
            string(&mut data, "1.2.10");
            string(&mut data, "1.2.11");
        }
        data
    }

    fn frame_fixture() -> Vec<u8> {
        let mut data = Vec::new();
        string(&mut data, "1.2.10");
        string(&mut data, "1.2.20");
        let mut m = [0_f32; 16];
        for index in [0, 5, 10, 15] {
            m[index] = 1.0;
        }
        m[14] = 3.0;
        buffer(
            &mut data,
            &m.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>(),
        );
        scalar(&mut data, 0.0);
        integer(&mut data, 0);
        scalar(&mut data, 0.0);
        integer(&mut data, 0);
        integer(&mut data, 1);
        data
    }

    fn marker() -> TaichiPointMarker {
        TaichiPointMarker {
            offset: 0,
            end_offset: 0,
            name: "laser".into(),
            point: [11.0, 8.0, 3.0],
            scale: 1.0,
            properties: [0, 1, 0],
            image_uid: "1.2.10".into(),
            following_image_count: 2,
        }
    }

    fn scan_fixture() -> TaichiImageGeometryScan {
        let mut data = vec![0xff];
        data.extend(image_fixture(1));
        data.extend(image_fixture(0));
        data.extend(frame_fixture());
        scan_image_geometry(&data)
    }

    fn contour() -> TaichiSourceContour {
        TaichiSourceContour {
            points: vec![[11.0, 8.0, 0.0], [12.0, 7.0, 3.0]],
            matrix: [0.0; 16],
            auxiliary: [0.0; 4],
            reference_kind: 0,
            primary_uid: "1.2.20".into(),
            secondary_uid: Some("1.2.30".into()),
            plane_position: 3.0,
        }
    }

    #[test]
    fn discovers_odd_aligned_images_and_frames_without_dicom() {
        let scan = scan_fixture();
        assert!(scan.rejected_candidates.is_empty());
        assert!(!scan.truncated);
        assert_eq!(scan.images.len(), 1);
        assert_eq!(scan.images[0].offset, 1);
        assert_eq!(scan.images[0].dimensions, [2, 2]);
        assert_eq!(scan.images[0].spacing, [10.0, 10.0]);
        assert_eq!(scan.anonymous_image_geometries, 1);
        assert_eq!(scan.frames.len(), 1);
        assert_eq!(scan.frames[0].image_uid, scan.images[0].uid);
    }

    #[test]
    fn projects_both_observed_axial_point_representations_and_marker() {
        let scan = scan_fixture();
        assert_eq!(
            scan.project_contour(&contour()).unwrap(),
            vec![[1.0, 2.0, -3.0], [2.0, 3.0, -3.0]]
        );
        assert_eq!(scan.project_marker(&marker()).unwrap(), [1.0, 2.0, -3.0]);
    }

    #[test]
    fn source_points_use_image_transform_and_reject_unsupported_or_nonfinite_inputs() {
        let scan = scan_fixture();
        let marker = marker();
        assert_eq!(
            scan.project_source_point(&marker.image_uid, marker.point)
                .unwrap(),
            [1.0, 2.0, -3.0]
        );
        assert_eq!(
            scan.project_source_point(&marker.image_uid, marker.point),
            scan.project_marker(&marker)
        );
        assert_eq!(
            scan.project_source_point("1.2.10", [0.0, 0.0, 100.0])
                .unwrap(),
            [-10.0, 10.0, -100.0]
        );
        for axis in 0..3 {
            for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
                let mut point = marker.point;
                point[axis] = value;
                assert!(scan.project_source_point("1.2.10", point).is_err());
            }
        }
        let mut unsupported = scan.clone();
        unsupported.images[0].matrix[0] = -1.0;
        assert!(unsupported
            .project_source_point("1.2.10", marker.point)
            .is_err());
        let mut unsupported = scan.clone();
        unsupported.images[0].matrix[12] = f64::INFINITY;
        assert!(unsupported
            .project_source_point("1.2.10", marker.point)
            .is_err());
        let mut unsupported = scan.clone();
        unsupported.images[0].spacing[1] = 9.0;
        assert!(unsupported
            .project_source_point("1.2.10", marker.point)
            .is_err());
        assert!(scan
            .project_source_point("1.2.999", marker.point)
            .unwrap_err()
            .contains("Unresolved"));
        let mut ambiguous = scan;
        ambiguous.images.push(ambiguous.images[0].clone());
        assert!(ambiguous
            .project_source_point("1.2.10", marker.point)
            .unwrap_err()
            .contains("Ambiguous"));
    }

    #[test]
    fn every_image_and_frame_truncation_fails_without_panicking() {
        let image = image_fixture(1);
        for end in 0..image.len() {
            assert!(parse_image_geometry_at(&image[..end], 0).is_err(), "{end}");
        }
        let frame = frame_fixture();
        for end in 0..frame.len() {
            assert!(parse_image_frame_at(&frame[..end], 0).is_err(), "{end}");
        }
        assert!(parse_image_geometry_at(&image, usize::MAX).is_err());
    }

    #[test]
    fn invalid_image_matrix_flags_versions_and_counts_fail() {
        let data = image_fixture(2);
        assert!(parse_image_geometry_at(&data, 0)
            .unwrap_err()
            .contains("identity flag"));
        let mut data = image_fixture(1);
        data[21..29].copy_from_slice(&f64::NAN.to_le_bytes());
        assert!(parse_image_geometry_at(&data, 0)
            .unwrap_err()
            .contains("Non-finite"));
        let mut data = image_fixture(1);
        let version = MATRIX_PREFIX.len() + 128 + 3 * 66 + 12 * 6;
        data[version + 2..version + 6].copy_from_slice(&6_u32.to_le_bytes());
        assert!(parse_image_geometry_at(&data, 0)
            .unwrap_err()
            .contains("version"));
        let scan = scan_image_geometry(&data);
        assert_eq!(scan.rejected_candidates.len(), 1);
        let mut data = image_fixture(1);
        data[version + 8..version + 16].copy_from_slice(&0_f64.to_le_bytes());
        assert!(parse_image_geometry_at(&data, 0)
            .unwrap_err()
            .contains("Invalid"));
        let mut data = frame_fixture();
        let mut reader = Reader {
            data: &data,
            offset: 0,
        };
        reader.uid().unwrap();
        reader.uid().unwrap();
        let matrix_start = reader.offset + 2;
        data[matrix_start..matrix_start + 4].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(parse_image_frame_at(&data, 0)
            .unwrap_err()
            .contains("Non-finite"));
    }

    #[test]
    fn dangling_and_ambiguous_references_are_not_silently_selected() {
        let mut scan = scan_fixture();
        scan.frames[0].image_uid = "1.2.999".into();
        assert!(scan
            .project_contour(&contour())
            .unwrap_err()
            .contains("Unresolved"));
        let mut scan = scan_fixture();
        scan.images.push(scan.images[0].clone());
        assert!(scan
            .project_contour(&contour())
            .unwrap_err()
            .contains("Ambiguous"));
        let mut scan = scan_fixture();
        scan.frames.push(scan.frames[0].clone());
        assert!(scan
            .project_contour(&contour())
            .unwrap_err()
            .contains("Ambiguous"));
    }

    #[test]
    fn rejects_nonimage_oblique_nonplanar_and_inconsistent_frames() {
        let mut c = contour();
        c.reference_kind = 1;
        assert!(scan_fixture()
            .project_contour(&c)
            .unwrap_err()
            .contains("non-image"));
        let mut scan = scan_fixture();
        scan.images[0].matrix[0] = -1.0;
        assert!(scan.project_contour(&contour()).is_err());
        let mut c = contour();
        c.points[0][2] = 2.0;
        assert!(scan_fixture()
            .project_contour(&c)
            .unwrap_err()
            .contains("non-planar"));
        let mut scan = scan_fixture();
        scan.frames[0].matrix[14] = 4.0;
        assert!(scan.project_contour(&contour()).is_err());
        let mut scan = scan_fixture();
        scan.images[0].spacing[1] = 9.0;
        assert!(scan.project_contour(&contour()).is_err());
    }

    #[test]
    fn marker_with_unobserved_properties_is_not_silently_projected() {
        let mut marker = marker();
        marker.scale = 2.0;
        assert!(scan_fixture()
            .project_marker(&marker)
            .unwrap_err()
            .contains("properties"));
    }

    #[test]
    fn image_diagnostic_inventory_is_available_without_pixel_decoding() {
        let data = image_fixture(1);
        let scan = crate::patient_data::scan_patient_data(&data);
        assert_eq!(scan.image_geometry.images.len(), 1);
        assert_eq!(scan.image_geometry.images[0].uid, "1.2.10");
        let json = serde_json::to_value(scan).unwrap();
        assert_eq!(json["image_geometry"]["images"][0]["dimensions"][0], 2);
        assert!(json["image_geometry"].get("image_pixels").is_none());
    }
}
