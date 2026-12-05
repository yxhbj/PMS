//! Observed ROI property schemas and sample-scoped Panther 18 code mappings.

use serde::Serialize;

use crate::serialization::Reader;

#[derive(Clone, Debug, Serialize)]
pub struct TaichiVolumeProperties {
    pub offset: usize,
    pub end_offset: usize,
    pub palette_index: u32,
    pub leading_values: [f64; 2],
    pub type_code: u32,
    pub description: String,
    pub values: [u32; 3],
    pub scalar_values: [f64; 2],
    pub unit: String,
    pub flag: u8,
}

pub fn parse_volume_properties_at(
    data: &[u8],
    offset: usize,
) -> Result<TaichiVolumeProperties, String> {
    let mut reader = Reader { data, offset };
    let palette_index = reader.u32()?;
    let leading_values = [reader.f64()?, reader.f64()?];
    let type_code = reader.u32()?;
    let description = reader.string()?;
    let values = [reader.u32()?, reader.u32()?, reader.u32()?];
    let scalar_values = [reader.f64()?, reader.f64()?];
    let unit = reader.string()?;
    let flag = read_flag(&mut reader)?;
    Ok(TaichiVolumeProperties {
        offset,
        end_offset: reader.offset,
        palette_index,
        leading_values,
        type_code,
        description,
        values,
        scalar_values,
        unit,
        flag,
    })
}

impl TaichiVolumeProperties {
    pub fn interpreted_type(&self) -> Result<&'static str, String> {
        match self.type_code {
            0 => Ok("EXTERNAL"),
            1 => Ok("PTV"),
            3 => Ok("GTV"),
            6 => Ok("ORGAN"),
            8 => Ok("DOSE_REGION"),
            code => Err(format!("Unverified Panther 18 volume type code {code}")),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct TaichiControlRoiProperties {
    pub offset: usize,
    pub end_offset: usize,
    pub palette_index: u32,
    pub leading_values: [f64; 2],
    pub values: [u32; 3],
    pub leading_flag: u8,
    pub value_16: u16,
    pub flag: u8,
    pub trailing_values: [u32; 5],
}

pub fn parse_control_roi_properties_at(
    data: &[u8],
    offset: usize,
) -> Result<TaichiControlRoiProperties, String> {
    let mut reader = Reader { data, offset };
    let palette_index = reader.u32()?;
    let leading_values = [reader.f64()?, reader.f64()?];
    let values = [reader.u32()?, reader.u32()?, reader.u32()?];
    let leading_flag = read_flag(&mut reader)?;
    let value_16 = reader.u16()?;
    let flag = read_flag(&mut reader)?;
    let mut trailing_values = [0; 5];
    for value in &mut trailing_values {
        *value = reader.u32()?;
    }
    Ok(TaichiControlRoiProperties {
        offset,
        end_offset: reader.offset,
        palette_index,
        leading_values,
        values,
        leading_flag,
        value_16,
        flag,
        trailing_values,
    })
}

impl TaichiControlRoiProperties {
    pub fn interpreted_type(&self) -> Result<&'static str, String> {
        if self.values[1] != 0
            || self.values[2] > 1
            || self.flag != 0
            || self.trailing_values != [0; 5]
        {
            return Err("Unverified Panther 18 control ROI properties".into());
        }
        match (self.values[0], self.leading_flag, self.value_16) {
            (3, 1, 415) => Ok("SUPPORT"),
            (0, 0, 64536) => Ok("FIXATION"),
            _ => Err("Unverified Panther 18 control ROI classification".into()),
        }
    }
}

fn read_flag(reader: &mut Reader<'_>) -> Result<u8, String> {
    let value = reader.buffer(1)?[0];
    if value > 1 {
        return Err(format!(
            "Invalid ROI property flag at {}",
            reader.offset - 1
        ));
    }
    Ok(value)
}

pub fn observed_marker_palette(properties: [u32; 3]) -> Result<u32, String> {
    if properties != [0, 1, 0] {
        return Err("Unverified Panther 18 named-point marker properties".into());
    }
    Ok(properties[1])
}

/// Empirical index dictionary, not an embedded RGB table or a complete vendor palette.
/// Callers must restrict use to the observed Panther 18/container version.
pub fn observed_palette_rgb(index: u32) -> Result<[u8; 3], String> {
    let color = match index {
        0 => [0, 255, 0],
        1 => [255, 0, 0],
        2 => [0, 0, 255],
        3 => [255, 255, 0],
        4 => [0, 255, 255],
        5 => [255, 0, 255],
        6 => [255, 128, 0],
        7 => [255, 132, 132],
        8 => [0, 128, 0],
        9 => [255, 255, 160],
        10 => [255, 192, 64],
        11 => [170, 225, 170],
        12 => [255, 200, 255],
        13 => [183, 183, 49],
        14 => [255, 255, 200],
        24 => [240, 230, 140],
        33 => [255, 140, 0],
        39 => [255, 99, 71],
        42 => [107, 142, 35],
        45 => [127, 255, 212],
        53 => [238, 203, 173],
        55 => [176, 48, 96],
        57 => [32, 178, 170],
        _ => return Err(format!("Unverified Panther 18 palette index {index}")),
    };
    Ok(color)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buffer(data: &mut Vec<u8>, value: &[u8]) {
        data.extend([0, value.len() as u8]);
        data.extend(value);
    }
    fn integer(data: &mut Vec<u8>, value: u32) {
        buffer(data, &value.to_le_bytes());
    }
    fn scalar(data: &mut Vec<u8>, value: f64) {
        buffer(data, &value.to_le_bytes());
    }
    fn fixture(control: bool) -> Vec<u8> {
        let mut data = vec![255];
        integer(&mut data, 42);
        scalar(&mut data, 0.0);
        scalar(&mut data, 0.0);
        integer(&mut data, if control { 3 } else { 6 });
        if !control {
            integer(&mut data, 0);
        }
        for _ in 0..if control { 2 } else { 3 } {
            integer(&mut data, 0);
        }
        if control {
            buffer(&mut data, &[1]);
            buffer(&mut data, &415_u16.to_le_bytes());
            buffer(&mut data, &[0]);
            for _ in 0..5 {
                integer(&mut data, 0);
            }
        } else {
            scalar(&mut data, 3500.0);
            scalar(&mut data, 6000.0);
            integer(&mut data, 0);
            buffer(&mut data, &[1]);
        }
        data
    }
    #[test]
    fn volume_properties_are_schema_backed_not_name_based() {
        let data = fixture(false);
        let mut properties = parse_volume_properties_at(&data, 1).unwrap();
        assert_eq!(properties.end_offset, data.len());
        assert_eq!(properties.palette_index, 42);
        assert_eq!(properties.interpreted_type().unwrap(), "ORGAN");
        assert_eq!(properties.scalar_values, [3500.0, 6000.0]);
        for (code, label) in [
            (0, "EXTERNAL"),
            (1, "PTV"),
            (3, "GTV"),
            (6, "ORGAN"),
            (8, "DOSE_REGION"),
        ] {
            properties.type_code = code;
            assert_eq!(properties.interpreted_type().unwrap(), label);
        }
        properties.type_code = 2;
        assert!(properties.interpreted_type().is_err());
    }
    #[test]
    fn control_schema_is_distinct_from_volume_schema() {
        let data = fixture(true);
        let mut properties = parse_control_roi_properties_at(&data, 1).unwrap();
        assert_eq!(properties.end_offset, data.len());
        assert_eq!(properties.interpreted_type().unwrap(), "SUPPORT");
        properties.values[0] = 0;
        properties.leading_flag = 0;
        properties.value_16 = 64536;
        assert_eq!(properties.interpreted_type().unwrap(), "FIXATION");
        properties.trailing_values[0] = 1;
        assert!(properties.interpreted_type().is_err());
    }
    #[test]
    fn all_truncations_invalid_flags_and_nonfinite_values_fail() {
        for control in [false, true] {
            let data = fixture(control);
            for end in 1..data.len() {
                if control {
                    assert!(parse_control_roi_properties_at(&data[..end], 1).is_err());
                } else {
                    assert!(parse_volume_properties_at(&data[..end], 1).is_err());
                }
            }
        }
        let mut data = fixture(false);
        *data.last_mut().unwrap() = 2;
        assert!(parse_volume_properties_at(&data, 1).is_err());
        data = fixture(false);
        data[9..17].copy_from_slice(&f64::NAN.to_le_bytes());
        assert!(parse_volume_properties_at(&data, 1).is_err());
    }
    #[test]
    fn observed_palette_is_bounded_and_has_no_default_color() {
        assert_eq!(observed_palette_rgb(0).unwrap(), [0, 255, 0]);
        assert_eq!(observed_palette_rgb(1).unwrap(), [255, 0, 0]);
        assert_eq!(observed_palette_rgb(39).unwrap(), [255, 99, 71]);
        assert_eq!(observed_palette_rgb(53).unwrap(), [238, 203, 173]);
        for index in [15, 63, u32::MAX] {
            assert!(observed_palette_rgb(index).is_err());
        }
    }
    #[test]
    fn named_marker_mapping_requires_the_complete_observed_variant() {
        assert_eq!(observed_marker_palette([0, 1, 0]).unwrap(), 1);
        for properties in [[1, 1, 0], [0, 0, 0], [0, 1, 1]] {
            assert!(observed_marker_palette(properties).is_err());
        }
    }
}
