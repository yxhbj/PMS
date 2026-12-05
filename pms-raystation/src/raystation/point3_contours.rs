use std::collections::HashMap;

use crate::model::{DecodedRayStationContour, RayStationContourDecodeMode};
use crate::sqlite_load::{
    parse_binaryformatter_class_info, parse_binaryformatter_header,
    raystation_point3_values_cm_to_mm, read_binaryformatter_type_info, read_le_f64, read_le_i32,
    read_length_prefixed_string, read_u8, round5_f64, snappy_payload_candidates,
    BinaryFormatterTypeInfo,
};

enum Point3Object {
    Point([f64; 3]),
    Array(Vec<Option<i32>>),
}

struct Point3Stream<'a> {
    bytes: &'a [u8],
    offset: usize,
    metadata: HashMap<i32, [usize; 3]>,
    objects: HashMap<i32, Point3Object>,
}

impl Point3Stream<'_> {
    fn read_object(&mut self, depth: usize) -> Option<Option<i32>> {
        if depth > 8 {
            return None;
        }
        loop {
            let record_type = read_u8(self.bytes, &mut self.offset)?;
            match record_type {
                1 => {
                    let object_id = read_le_i32(self.bytes, &mut self.offset)?;
                    let metadata_id = read_le_i32(self.bytes, &mut self.offset)?;
                    let layout = *self.metadata.get(&metadata_id)?;
                    self.read_point(object_id, layout)?;
                    return Some(Some(object_id));
                }
                2..=5 => {
                    let (object_id, info) = parse_binaryformatter_class_info(
                        self.bytes,
                        &mut self.offset,
                        record_type,
                    )?;
                    if !info.class_name.contains("Point3")
                        || !info.class_name.contains("System.Double")
                        || info.member_names.len() != 3
                        || (!info.member_types.is_empty()
                            && (info.member_types.len() != 3
                                || !info.member_types.iter().all(|member| {
                                    matches!(member, BinaryFormatterTypeInfo::Primitive(6))
                                })))
                    {
                        return None;
                    }
                    let layout = ["x_", "y_", "z_"]
                        .map(|name| info.member_names.iter().position(|member| member == name));
                    let layout = [layout[0]?, layout[1]?, layout[2]?];
                    if self.metadata.insert(object_id, layout).is_some() {
                        return None;
                    }
                    self.read_point(object_id, layout)?;
                    return Some(Some(object_id));
                }
                7 | 16 => {
                    let object_id = self.read_array(record_type, depth)?;
                    return Some(Some(object_id));
                }
                9 => return Some(Some(read_le_i32(self.bytes, &mut self.offset)?)),
                10 => return Some(None),
                12 => {
                    let _library_id = read_le_i32(self.bytes, &mut self.offset)?;
                    read_length_prefixed_string(self.bytes, &mut self.offset)?;
                }
                _ => return None,
            }
        }
    }

    fn read_point(&mut self, object_id: i32, layout: [usize; 3]) -> Option<()> {
        let values = [
            read_le_f64(self.bytes, &mut self.offset)?,
            read_le_f64(self.bytes, &mut self.offset)?,
            read_le_f64(self.bytes, &mut self.offset)?,
        ];
        if !values
            .iter()
            .all(|value| value.is_finite() && value.abs() <= 1_000.0)
        {
            return None;
        }
        self.insert_object(
            object_id,
            Point3Object::Point(layout.map(|index| values[index])),
        )
    }

    fn insert_object(&mut self, object_id: i32, object: Point3Object) -> Option<()> {
        if object_id == 0 || self.objects.insert(object_id, object).is_some() {
            return None;
        }
        Some(())
    }

    fn read_array(&mut self, record_type: u8, depth: usize) -> Option<i32> {
        let object_id = read_le_i32(self.bytes, &mut self.offset)?;
        if record_type == 7 {
            let array_type = read_u8(self.bytes, &mut self.offset)?;
            let rank = read_le_i32(self.bytes, &mut self.offset)?;
            if !matches!(array_type, 0 | 1) || rank != 1 {
                return None;
            }
        }
        let count = usize::try_from(read_le_i32(self.bytes, &mut self.offset)?).ok()?;
        if count > self.bytes.len().saturating_sub(self.offset) {
            return None;
        }
        if record_type == 7 {
            let binary_type = read_u8(self.bytes, &mut self.offset)?;
            let element_type =
                read_binaryformatter_type_info(self.bytes, &mut self.offset, binary_type)?;
            match element_type {
                BinaryFormatterTypeInfo::Class(name, _)
                | BinaryFormatterTypeInfo::SystemClass(name)
                    if name.contains("Point3") && name.contains("System.Double") => {}
                BinaryFormatterTypeInfo::Object | BinaryFormatterTypeInfo::ObjectArray => {}
                _ => return None,
            }
        }

        let mut elements = Vec::with_capacity(count);
        while elements.len() < count {
            match self.bytes.get(self.offset).copied()? {
                13 | 14 => {
                    let null_record = read_u8(self.bytes, &mut self.offset)?;
                    let null_count = if null_record == 13 {
                        usize::from(read_u8(self.bytes, &mut self.offset)?)
                    } else {
                        usize::try_from(read_le_i32(self.bytes, &mut self.offset)?).ok()?
                    };
                    if null_count == 0 || null_count > count - elements.len() {
                        return None;
                    }
                    elements.resize(elements.len() + null_count, None);
                }
                _ => elements.push(self.read_object(depth + 1)?),
            }
        }
        self.insert_object(object_id, Point3Object::Array(elements))?;
        Some(object_id)
    }

    fn point_values(&self, elements: &[Option<i32>]) -> Option<Vec<f64>> {
        let mut values = Vec::with_capacity(elements.len().checked_mul(3)?);
        for element in elements {
            let Point3Object::Point(point) = self.objects.get(&(*element)?)? else {
                return None;
            };
            values.extend_from_slice(point);
        }
        Some(values)
    }

    fn contours(&self, root_id: i32) -> Option<Vec<Vec<f64>>> {
        let elements = match self.objects.get(&root_id)? {
            Point3Object::Point(point) => return Some(vec![point.to_vec()]),
            Point3Object::Array(elements) => elements,
        };
        if elements.is_empty() {
            return Some(Vec::new());
        }
        if let Some(points) = self.point_values(elements) {
            return Some(vec![points]);
        }
        let mut contours = Vec::new();
        for element in elements.iter().flatten() {
            let Point3Object::Array(points) = self.objects.get(element)? else {
                return None;
            };
            if !points.is_empty() {
                contours.push(self.point_values(points)?);
            }
        }
        Some(contours)
    }
}

pub fn decode_binaryformatter_point3_contours(bytes: &[u8]) -> Option<Vec<Vec<f64>>> {
    let (_, offset) = parse_binaryformatter_header(bytes)?;
    let mut root_offset = 1;
    let root_id = read_le_i32(bytes, &mut root_offset)?;
    let mut stream = Point3Stream {
        bytes,
        offset,
        metadata: HashMap::new(),
        objects: HashMap::new(),
    };
    while stream.bytes.get(stream.offset).copied()? != 11 {
        stream.read_object(0)??;
    }
    if stream.offset + 1 != bytes.len() {
        return None;
    }
    stream.contours(root_id)
}

pub fn decode_source_point3_contours(bytes: &[u8]) -> Option<Vec<DecodedRayStationContour>> {
    snappy_payload_candidates(bytes)
        .into_iter()
        .find_map(|candidate| {
            decode_binaryformatter_point3_contours(&candidate)?
                .into_iter()
                .map(|values| {
                    let points_mm = if values.len() == 3 {
                        values
                            .into_iter()
                            .map(|value| round5_f64(value * 10.0))
                            .collect()
                    } else {
                        raystation_point3_values_cm_to_mm(values)?
                    };
                    Some(DecodedRayStationContour {
                        points_mm,
                        decode_mode: RayStationContourDecodeMode::SourcePoint3,
                    })
                })
                .collect()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const POINT_CLASS: &str = "RaySearch.CoreUtilities.Point3`1[[System.Double, mscorlib]]";

    fn append_string(bytes: &mut Vec<u8>, value: &str) {
        assert!(value.len() < 128);
        bytes.push(value.len() as u8);
        bytes.extend_from_slice(value.as_bytes());
    }

    fn header() -> Vec<u8> {
        let mut bytes = vec![0];
        for value in [1_i32, -1, 1, 0] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        bytes
    }

    fn append_array(bytes: &mut Vec<u8>, object_id: i32, count: i32) {
        bytes.push(16);
        bytes.extend_from_slice(&object_id.to_le_bytes());
        bytes.extend_from_slice(&count.to_le_bytes());
    }

    fn append_reference(bytes: &mut Vec<u8>, object_id: i32) {
        bytes.push(9);
        bytes.extend_from_slice(&object_id.to_le_bytes());
    }

    fn append_point(bytes: &mut Vec<u8>, object_id: i32, point: [f64; 3]) {
        if object_id == -4 || object_id == 1 {
            bytes.push(5);
            bytes.extend_from_slice(&object_id.to_le_bytes());
            append_string(bytes, POINT_CLASS);
            bytes.extend_from_slice(&3_i32.to_le_bytes());
            for name in ["z_", "x_", "y_"] {
                append_string(bytes, name);
            }
            bytes.extend_from_slice(&[0, 0, 0, 6, 6, 6]);
            bytes.extend_from_slice(&2_i32.to_le_bytes());
        } else {
            bytes.push(1);
            bytes.extend_from_slice(&object_id.to_le_bytes());
            bytes.extend_from_slice(&(-4_i32).to_le_bytes());
        }
        for value in [point[2], point[0], point[1]] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
    }

    fn jagged_fixture() -> Vec<u8> {
        let mut bytes = header();
        bytes.push(7);
        bytes.extend_from_slice(&1_i32.to_le_bytes());
        bytes.push(1);
        bytes.extend_from_slice(&1_i32.to_le_bytes());
        bytes.extend_from_slice(&2_i32.to_le_bytes());
        bytes.push(4);
        append_string(&mut bytes, &format!("{POINT_CLASS}[]"));
        bytes.extend_from_slice(&2_i32.to_le_bytes());
        append_reference(&mut bytes, 3);
        append_reference(&mut bytes, 2);

        append_array(&mut bytes, 2, 3);
        append_point(&mut bytes, -4, [1.0, 2.0, 3.0]);
        append_point(&mut bytes, -5, [2.0, 2.0, 3.0]);
        append_point(&mut bytes, -6, [2.0, 3.0, 3.0]);
        append_array(&mut bytes, 3, 3);
        append_point(&mut bytes, -7, [4.0, 5.0, 6.0]);
        append_point(&mut bytes, -8, [5.0, 5.0, 6.0]);
        append_point(&mut bytes, -9, [5.0, 6.0, 6.0]);
        bytes.push(11);
        bytes
    }

    #[test]
    fn resolves_jagged_arrays_in_reference_order() {
        let contours = decode_binaryformatter_point3_contours(&jagged_fixture()).unwrap();
        assert_eq!(contours.len(), 2);
        assert_eq!(contours[0], [4.0, 5.0, 6.0, 5.0, 5.0, 6.0, 5.0, 6.0, 6.0]);
        assert_eq!(contours[1], [1.0, 2.0, 3.0, 2.0, 2.0, 3.0, 2.0, 3.0, 3.0]);
    }

    #[test]
    fn decodes_snappy_contours_without_merging_slice_planes() {
        let compressed = snap::raw::Encoder::new()
            .compress_vec(&jagged_fixture())
            .unwrap();
        let contours = decode_source_point3_contours(&compressed).unwrap();
        assert_eq!(contours.len(), 2);
        assert_eq!(
            contours[0].points_mm,
            [40.0, 50.0, 60.0, 50.0, 50.0, 60.0, 50.0, 60.0, 60.0]
        );
        assert_eq!(contours[1].points_mm[2], 30.0);
        assert_eq!(
            contours[0].decode_mode,
            RayStationContourDecodeMode::SourcePoint3
        );
    }

    #[test]
    fn loads_all_contours_from_one_snappy_shape_row() {
        let connection = rusqlite::Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE RS_Shape_599 (
                Id INTEGER, ParentId_35_600 INTEGER, Contours_617_3237 BLOB,
                LineType_617_1 TEXT, IsClosed_617_2 INTEGER
            );",
            )
            .unwrap();
        let compressed = snap::raw::Encoder::new()
            .compress_vec(&jagged_fixture())
            .unwrap();
        connection
            .execute(
                "INSERT INTO RS_Shape_599 VALUES (1, 101, ?1, 'Contour', 1)",
                [compressed],
            )
            .unwrap();
        let mapping = HashMap::from([("101".to_string(), "7".to_string())]);
        let contours =
            crate::raystation::contours::load_roi_contours(&connection, &mapping).unwrap();
        let contours = &contours["7"];
        assert_eq!(contours.len(), 2);
        assert_eq!(contours[0].points_mm[2], 60.0);
        assert_eq!(contours[1].points_mm[2], 30.0);
        assert!(contours.iter().all(|contour| {
            contour.is_closed
                && contour.line_type == "Contour"
                && contour.source_point_count == Some(3)
                && contour.decode_mode == RayStationContourDecodeMode::SourcePoint3
        }));
    }

    #[test]
    fn preserves_a_point_inside_a_closed_contour_set() {
        let mut bytes = header();
        append_array(&mut bytes, 1, 2);
        append_reference(&mut bytes, 2);
        append_reference(&mut bytes, 3);
        append_array(&mut bytes, 2, 3);
        append_point(&mut bytes, -4, [1.0, 2.0, 3.0]);
        append_point(&mut bytes, -5, [2.0, 2.0, 3.0]);
        append_point(&mut bytes, -6, [2.0, 3.0, 3.0]);
        append_array(&mut bytes, 3, 1);
        append_point(&mut bytes, -7, [4.0, 5.0, 6.0]);
        bytes.push(11);
        let compressed = snap::raw::Encoder::new().compress_vec(&bytes).unwrap();
        let connection = rusqlite::Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE RS_Shape_599 (
                Id INTEGER, ParentId_35_600 INTEGER, Contours_617_3237 BLOB,
                LineType_617_1 TEXT, IsClosed_617_2 INTEGER
            );",
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO RS_Shape_599 VALUES (1, 101, ?1, 'Contour', 1)",
                [compressed],
            )
            .unwrap();
        let mapping = HashMap::from([("101".to_string(), "7".to_string())]);
        let contours =
            crate::raystation::contours::load_roi_contours(&connection, &mapping).unwrap();
        let contours = &contours["7"];
        assert_eq!(contours.len(), 2);
        assert!(contours[0].is_closed);
        assert!(!contours[1].is_closed);
        assert_eq!(contours[1].points_mm, [40.0, 50.0, 60.0]);
        assert_eq!(contours[1].source_point_count, Some(1));
    }

    #[test]
    fn rejects_truncated_streams_and_unresolved_references() {
        let bytes = jagged_fixture();
        for length in 0..bytes.len() {
            assert!(decode_binaryformatter_point3_contours(&bytes[..length]).is_none());
        }
        let mut broken_reference = bytes;
        let reference_offset = broken_reference
            .windows(5)
            .position(|window| window == [9, 3, 0, 0, 0])
            .unwrap();
        broken_reference[reference_offset + 1] = 99;
        assert!(decode_binaryformatter_point3_contours(&broken_reference).is_none());
    }

    #[test]
    fn supports_a_single_point_array() {
        let mut bytes = header();
        append_array(&mut bytes, 1, 3);
        append_point(&mut bytes, -4, [1.0, 2.0, 3.0]);
        append_point(&mut bytes, -5, [2.0, 2.0, 3.0]);
        append_point(&mut bytes, -6, [2.0, 3.0, 3.0]);
        bytes.push(11);
        let contours = decode_source_point3_contours(&bytes).unwrap();
        assert_eq!(contours.len(), 1);
        assert_eq!(contours[0].points_mm.len(), 9);
    }

    #[test]
    fn loads_a_snappy_poi_as_a_single_point_contour() {
        let mut bytes = header();
        append_point(&mut bytes, 1, [1.25, -2.5, 3.75]);
        bytes.push(11);
        let compressed = snap::raw::Encoder::new().compress_vec(&bytes).unwrap();
        let connection = rusqlite::Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE RS_PoiGeometry_944 (
                Point_944_945 BLOB, ParentId_33_947 INTEGER, Ref_OfPoi_29_946 INTEGER
            );",
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO RS_PoiGeometry_944 VALUES (?1, 33, 29)",
                [compressed],
            )
            .unwrap();
        let geometries = crate::raystation::contours::load_poi_geometries(&connection).unwrap();
        assert_eq!(geometries.len(), 1);
        assert_eq!(geometries[0].roi_reference, "29");
        assert_eq!(geometries[0].structure_set_reference, "33");
        assert_eq!(geometries[0].contour.points_mm, [12.5, -25.0, 37.5]);
        assert!(!geometries[0].contour.is_closed);
        assert_eq!(geometries[0].contour.source_point_count, Some(1));
    }
}
