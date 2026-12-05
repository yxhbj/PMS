//! Parsing of Pinnacle text files (`*.header`, `*.ImageInfo`).
//!
//! Pinnacle stores structured records as flat text. Scalar fields use either
//! `key = value;` (numbers and booleans) or `key : value` (strings, often
//! empty). Nested records use `Name ={ ... };`. Values are kept as trimmed
//! strings; typed accessors parse them on demand.

use std::collections::BTreeMap;

/// Parses a flat `key = value;` / `key : value` file into an ordered map of
/// `key -> value` with values trimmed and surrounding quotes removed.
pub fn parse_flat_fields(text: &str) -> BTreeMap<String, String> {
    let mut fields = BTreeMap::new();
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with("/*") {
            continue;
        }
        let (key, value) = if let Some(pos) = line.find('=') {
            (
                line[..pos].trim().to_string(),
                line[pos + 1..].trim().to_string(),
            )
        } else if let Some(pos) = line.find(':') {
            (
                line[..pos].trim().to_string(),
                line[pos + 1..].trim().to_string(),
            )
        } else {
            continue;
        };
        let value = value.trim_end_matches(';').trim().to_string();
        let value = strip_quotes(&value);
        fields.insert(key, value);
    }
    fields
}

/// Parses a sequence of `Name ={ ... };` blocks, returning each block's flat
/// fields in order.
pub fn parse_nested_blocks(text: &str) -> Vec<(String, BTreeMap<String, String>)> {
    let mut blocks = Vec::new();
    let mut current_name: Option<String> = None;
    let mut current_body = String::new();
    let mut depth = 0usize;

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with("/*") {
            continue;
        }
        if depth == 0 {
            if let Some(open) = line.find("={") {
                let name = line[..open].trim().to_string();
                let rest = line[open + 2..].to_string();
                current_name = Some(name);
                current_body = rest;
                depth = line
                    .matches('{')
                    .count()
                    .saturating_sub(line.matches('}').count());
            }
        } else if current_name.is_some() {
            current_body.push('\n');
            current_body.push_str(line);
            let opens = line.matches('{').count();
            let closes = line.matches('}').count();
            depth = depth.saturating_add(opens).saturating_sub(closes);
            if depth == 0 {
                let name = current_name.take().unwrap();
                // The body may still end with the closing `};`; the flat
                // parser ignores it because it is not a key/value line.
                blocks.push((name, parse_flat_fields(&current_body)));
                current_body = String::new();
            }
        }
    }
    blocks
}

fn strip_quotes(value: &str) -> String {
    let value = value.trim();
    if value.len() >= 2 {
        let bytes = value.as_bytes();
        if (bytes[0] == b'"' && bytes[value.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[value.len() - 1] == b'\'')
        {
            return value[1..value.len() - 1].to_string();
        }
    }
    value.to_string()
}

fn parse_f64(raw: &str) -> Option<f64> {
    raw.trim().parse::<f64>().ok()
}

fn parse_u32(raw: &str) -> Option<u32> {
    raw.trim().parse::<u32>().ok()
}

/// Typed view of an `ImageSet_*.header` file.
#[derive(Clone, Debug, Default)]
pub struct ImageHeader {
    pub x_dim: u32,
    pub y_dim: u32,
    pub z_dim: u32,
    pub bitpix: i32,
    pub bytes_pix: u32,
    pub datatype: i32,
    /// Pixel spacing in centimetres (Pinnacle stores geometry in cm).
    pub x_pixdim: f64,
    pub y_pixdim: f64,
    pub z_pixdim: f64,
    /// First-voxel coordinate in centimetres (Pinnacle internal frame).
    pub x_start: f64,
    pub y_start: f64,
    pub z_start: f64,
    pub byte_order: i32,
    pub patient_position: String,
    pub patient_id: String,
    pub modality: String,
    pub patient_name: String,
    pub series_uid: String,
    pub series_description: String,
    pub manufacturer: String,
    pub model: String,
    pub raw: BTreeMap<String, String>,
}

impl ImageHeader {
    pub fn parse(text: &str) -> ImageHeader {
        let fields = parse_flat_fields(text);
        let get = |key: &str| fields.get(key).map(String::as_str).unwrap_or("");

        ImageHeader {
            x_dim: parse_u32(get("x_dim")).unwrap_or(0),
            y_dim: parse_u32(get("y_dim")).unwrap_or(0),
            z_dim: parse_u32(get("z_dim")).unwrap_or(0),
            bitpix: parse_u32(get("bitpix")).unwrap_or(0) as i32,
            bytes_pix: parse_u32(get("bytes_pix")).unwrap_or(0),
            datatype: parse_u32(get("datatype")).unwrap_or(0) as i32,
            x_pixdim: parse_f64(get("x_pixdim")).unwrap_or(0.0),
            y_pixdim: parse_f64(get("y_pixdim")).unwrap_or(0.0),
            z_pixdim: parse_f64(get("z_pixdim")).unwrap_or(0.0),
            x_start: parse_f64(get("x_start")).unwrap_or(0.0),
            y_start: parse_f64(get("y_start")).unwrap_or(0.0),
            z_start: parse_f64(get("z_start")).unwrap_or(0.0),
            byte_order: parse_u32(get("byte_order")).unwrap_or(0) as i32,
            patient_position: get("patient_position").to_string(),
            patient_id: get("patient_id").to_string(),
            modality: get("modality").to_string(),
            patient_name: get("db_name").to_string(),
            series_uid: get("series_UID").to_string(),
            series_description: get("Series_Description").to_string(),
            manufacturer: get("manufacturer").to_string(),
            model: get("model").to_string(),
            raw: fields,
        }
    }

    /// Voxel count from the header dimensions.
    pub fn voxel_count(&self) -> usize {
        self.x_dim as usize * self.y_dim as usize * self.z_dim as usize
    }

    /// Pixel spacing in millimetres (DICOM frame).
    pub fn pixel_spacing_mm(&self) -> [f64; 2] {
        [self.x_pixdim * 10.0, self.y_pixdim * 10.0]
    }

    /// Slice thickness in millimetres.
    pub fn slice_thickness_mm(&self) -> f64 {
        self.z_pixdim * 10.0
    }

    /// DICOM ImagePositionPatient for slice `k` (millimetres).
    ///
    /// Derived from the observed Pinnacle convention: `x` maps directly,
    /// `y` is the first row read from the far edge of the Pinnacle `y_start`,
    /// and `z` is negated (`z_start` increases toward the patient's inferior).
    pub fn image_position_mm(&self, k: u32) -> [f64; 3] {
        let first_row_y = self.y_start + (self.y_dim as f64 - 1.0) * self.y_pixdim;
        [
            self.x_start * 10.0,
            first_row_y * 10.0,
            -(self.z_start + k as f64 * self.z_pixdim) * 10.0,
        ]
    }

    /// DICOM ImageOrientationPatient for the declared patient position.
    pub fn image_orientation_patient(&self) -> [f64; 6] {
        match self.patient_position.as_str() {
            "HFS" => [1.0, 0.0, 0.0, 0.0, 1.0, 0.0],
            "HFP" => [-1.0, 0.0, 0.0, 0.0, -1.0, 0.0],
            "FFS" => [-1.0, 0.0, 0.0, 0.0, 1.0, 0.0],
            "FFP" => [1.0, 0.0, 0.0, 0.0, -1.0, 0.0],
            _ => [1.0, 0.0, 0.0, 0.0, 1.0, 0.0],
        }
    }

    /// Whether pixel bytes are little-endian. `byte_order == 0` is the
    /// little-endian convention observed in the sample archives.
    pub fn little_endian(&self) -> bool {
        self.byte_order == 0
    }
}

/// One `ImageInfo ={ ... }` record mapping a DICOM slice back to the source.
#[derive(Clone, Debug, Default)]
pub struct ImageInfoEntry {
    /// Table position in centimetres (Pinnacle internal z).
    pub table_position: f64,
    /// DICOM instance number.
    pub slice_number: u32,
    pub series_uid: String,
    pub study_instance_uid: String,
    pub frame_uid: String,
    pub class_uid: String,
    pub instance_uid: String,
    pub dicom_file_name: String,
}

impl ImageInfoEntry {
    pub fn from_fields(fields: &BTreeMap<String, String>) -> ImageInfoEntry {
        let get = |key: &str| fields.get(key).map(String::as_str).unwrap_or("");
        ImageInfoEntry {
            table_position: parse_f64(get("TablePosition")).unwrap_or(0.0),
            slice_number: parse_u32(get("SliceNumber")).unwrap_or(0),
            series_uid: get("SeriesUID").to_string(),
            study_instance_uid: get("StudyInstanceUID").to_string(),
            frame_uid: get("FrameUID").to_string(),
            class_uid: get("ClassUID").to_string(),
            instance_uid: get("InstanceUID").to_string(),
            dicom_file_name: get("DICOMFileName").to_string(),
        }
    }
}

/// Parses an `ImageSet_*.ImageInfo` file into per-slice records.
pub fn parse_image_info(text: &str) -> Vec<ImageInfoEntry> {
    parse_nested_blocks(text)
        .into_iter()
        .filter(|(name, _)| name == "ImageInfo")
        .map(|(_, fields)| ImageInfoEntry::from_fields(&fields))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_HEADER: &str = r#"
	byte_order = 0;
	x_dim = 512;
	y_dim = 512;
	z_dim = 250;
	bitpix = 16;
	bytes_pix = 2;
	x_pixdim = 0.097656;
	y_pixdim = 0.097656;
	z_pixdim = 0.200005;
	x_start = -24.951172;
	y_start = -94.953514;
	z_start = 27.600000;
	patient_position : HFS
	patient_id : c2605096
	modality : CT
	db_name : Ye^Weigang
	manufacturer : Varian Medical Systems
	model : ARIA RadOnc
"#;

    #[test]
    fn parses_header_fields() {
        let header = ImageHeader::parse(SAMPLE_HEADER);
        assert_eq!(header.x_dim, 512);
        assert_eq!(header.z_dim, 250);
        assert_eq!(header.patient_position, "HFS");
        assert_eq!(header.patient_id, "c2605096");
        assert_eq!(header.modality, "CT");
        assert!(header.little_endian());
    }

    #[test]
    fn derives_dicom_geometry() {
        let header = ImageHeader::parse(SAMPLE_HEADER);
        assert!((header.pixel_spacing_mm()[0] - 0.97656).abs() < 1e-6);
        let pos0 = header.image_position_mm(0);
        assert!((pos0[0] - (-249.51172)).abs() < 1e-3);
        assert!((pos0[2] - (-276.0)).abs() < 1e-2);
        // Fallback uses the header z_pixdim (0.200005 cm), so the far slice
        // drifts slightly from the exact -774.0 mm TablePosition value.
        let last = header.image_position_mm(249);
        assert!((last[2] - (-774.0)).abs() < 0.02);
        assert_eq!(
            header.image_orientation_patient(),
            [1.0, 0.0, 0.0, 0.0, 1.0, 0.0]
        );
    }

    #[test]
    fn parses_image_info_blocks() {
        let text = r#"
ImageInfo ={
  TablePosition = 77.400002;
  SliceNumber = 0;
  SeriesUID = "1.2.3";
  StudyInstanceUID = "1.2.4";
  DICOMFileName = "CT2152.1.dcm";
};
ImageInfo ={
  TablePosition = 73.199997;
  SliceNumber = 21;
  SeriesUID = "1.2.3";
  DICOMFileName = "CT2152.125.dcm";
};
"#;
        let blocks = parse_nested_blocks(text);
        assert_eq!(blocks.len(), 2, "blocks: {blocks:?}");
        let entries = parse_image_info(text);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].dicom_file_name, "CT2152.1.dcm");
        assert_eq!(entries[1].slice_number, 21);
        assert!((entries[1].table_position - 73.2).abs() < 1e-3);
    }
}
