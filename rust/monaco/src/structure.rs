//! Monaco contour/structure record parsing helpers.

use crate::inventory::MonacoStructureSummary;
use crate::parse::{parse_f64, parse_i64, parse_usize};

pub fn parse_rgb_triplet(value: &str) -> Option<[i32; 3]> {
    let values = value
        .split(',')
        .map(|part| part.trim().parse::<i32>().ok())
        .collect::<Option<Vec<_>>>()?;
    if values.len() == 3 {
        Some([values[0], values[1], values[2]])
    } else {
        None
    }
}

pub fn parse_monaco_structure_records(lines: &[String]) -> Vec<MonacoStructureSummary> {
    if lines.len() < 3 {
        return Vec::new();
    }
    let declared_count = lines.get(1).and_then(|value| parse_usize(value));
    let record_starts = (2..lines.len().saturating_sub(1))
        .filter(|index| is_monaco_structure_record_start(lines, *index))
        .collect::<Vec<_>>();
    // Monaco may append historical ROI records after the declared current set.
    let current_record_count = declared_count
        .unwrap_or(record_starts.len())
        .min(record_starts.len());
    let mut structures = Vec::<MonacoStructureSummary>::with_capacity(current_record_count);

    for (record_index, index) in record_starts
        .iter()
        .copied()
        .take(current_record_count)
        .enumerate()
    {
        let record_end = record_starts
            .get(record_index + 1)
            .copied()
            .unwrap_or(lines.len());
        let name = lines[index].trim();
        let number = lines[index + 1]
            .split(',')
            .next()
            .and_then(parse_i64)
            .unwrap_or_default();
        let interpreted_type = if index + 2 < lines.len() {
            lines[index + 2].clone()
        } else {
            String::new()
        };
        let color_rgb = if index + 8 < lines.len() {
            parse_rgb_triplet(&lines[index + 8])
        } else {
            None
        };
        let volume_hint = parse_monaco_structure_volume(&lines[index..record_end]);
        structures.push(MonacoStructureSummary {
            number,
            name: name.to_string(),
            interpreted_type,
            color_rgb,
            volume_hint,
            ..Default::default()
        });
    }
    structures
}

fn is_monaco_structure_record_start(lines: &[String], index: usize) -> bool {
    let Some(name) = lines.get(index).map(|value| value.trim()) else {
        return false;
    };
    let Some(fields_line) = lines.get(index + 1) else {
        return false;
    };
    if name.is_empty() {
        return false;
    }

    let fields = fields_line.split(',').map(str::trim).collect::<Vec<_>>();
    fields.len() >= 6
        && matches!(fields.first().and_then(|value| parse_i64(value)), Some(value) if value > 0)
        && fields.get(1).and_then(|value| parse_f64(value)).is_some()
        && fields.get(2).and_then(|value| parse_i64(value)).is_some()
        && fields.get(3).and_then(|value| parse_i64(value)).is_some()
        && fields
            .get(4)
            .map(|value| is_monaco_timestamp(value))
            .unwrap_or(false)
        && fields.get(5).and_then(|value| parse_i64(value)).is_some()
        && (fields.len() == 6
            || (fields.len() >= 8
                && fields.get(6).and_then(|value| parse_f64(value)).is_some()
                && fields.get(7).and_then(|value| parse_i64(value)).is_some()))
        && lines
            .get(index + 8)
            .and_then(|value| parse_rgb_triplet(value))
            .is_some()
}

fn parse_monaco_structure_volume(record: &[String]) -> Option<f64> {
    record.windows(3).rev().find_map(|window| {
        if is_monaco_timestamp(&window[0]) {
            parse_f64(&window[2])
        } else {
            None
        }
    })
}

pub fn is_monaco_timestamp(value: &str) -> bool {
    let Some((date, time)) = value.trim().split_once('.') else {
        return false;
    };
    date.len() == 8
        && time.len() == 6
        && date.bytes().all(|byte| byte.is_ascii_digit())
        && time.bytes().all(|byte| byte.is_ascii_digit())
}

pub fn parse_monaco_plan_saved_datetime(lines: &[String]) -> (String, String) {
    lines
        .iter()
        .take(16)
        .find_map(|line| {
            let timestamp = line.trim();
            if !is_monaco_timestamp(timestamp) {
                return None;
            }
            let (date, time) = timestamp.split_once('.')?;
            Some((date.to_string(), time.to_string()))
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_monaco_contournames_across_known_record_layouts() {
        let fixtures = [
            (
                vec![
                    "00071027",
                    "1",
                    "BODY",
                    "2,1.000000,0,0,19700101.080000,0",
                    "Imported",
                    "1,1,-1,1,0,0",
                    "",
                    "",
                    "0,0",
                    "25",
                    "220,160,120",
                ],
                "BODY",
                2,
                [220, 160, 120],
                None,
            ),
            (
                vec![
                    "000b1027",
                    "1",
                    "GTV",
                    "3,1.000000,0,1,19700101.080000,1,0,0",
                    "Imported",
                    "2,2,-1,1,0,0",
                    "",
                    "",
                    "0,0",
                    "50",
                    "255,0,0",
                    "",
                    "-1,0.000000,1",
                    "0",
                ],
                "GTV",
                3,
                [255, 0, 0],
                None,
            ),
            (
                vec![
                    "00131027",
                    "1",
                    "Lung-total",
                    "29,1.000000,1,1,19700101.080000,0,1.000000,22",
                    "",
                    "1,2,-1,1,0,0",
                    "",
                    "",
                    "0,0",
                    "50",
                    "220,160,120",
                    "",
                    "-1,0.000000,1",
                    "1",
                    "2,0.000000,0.000000,0.000000,0.000000,0.000000,0.000000,0.000000,0.000000,0,0",
                    "0",
                    "0.000000",
                    "1",
                    "",
                    "0",
                    "",
                    "0",
                    "",
                    "",
                    "19700101.080000",
                    "-1",
                    "0.246961",
                    "0",
                    "3,0,3,0,3",
                    "1",
                    "not-a-structure",
                    "99,1.000000,1,1,19700101.080000,0,1.000000,99",
                    "Imported",
                    "1,1,-1,1,0,0",
                    "",
                    "",
                    "0,0",
                    "50",
                    "1,2,3",
                ],
                "Lung-total",
                29,
                [220, 160, 120],
                Some(0.246961),
            ),
        ];

        for (lines, expected_name, expected_number, expected_color, expected_volume) in fixtures {
            let lines = lines.into_iter().map(str::to_string).collect::<Vec<_>>();
            let structures = parse_monaco_structure_records(&lines);
            assert_eq!(structures.len(), 1);
            assert_eq!(structures[0].name, expected_name);
            assert_eq!(structures[0].number, expected_number);
            assert_eq!(structures[0].color_rgb, Some(expected_color));
            assert_eq!(structures[0].volume_hint, expected_volume);
        }
    }

    #[test]
    fn parses_plan_saved_datetime_across_monaco_generations() {
        let mut monaco_6 = vec![String::new(); 14];
        monaco_6[0] = "00d3101a".to_string();
        monaco_6[9] = "0".to_string();
        monaco_6[10] = "20260330.073002".to_string();
        monaco_6[11] = "20260330.073002".to_string();
        assert_eq!(
            parse_monaco_plan_saved_datetime(&monaco_6),
            ("20260330".to_string(), "073002".to_string())
        );

        let mut monaco_5 = vec![String::new(); 13];
        monaco_5[0] = "009e101a".to_string();
        monaco_5[9] = "20140620.161838".to_string();
        monaco_5[10] = "20140620.161838".to_string();
        assert_eq!(
            parse_monaco_plan_saved_datetime(&monaco_5),
            ("20140620".to_string(), "161838".to_string())
        );

        assert_eq!(
            parse_monaco_plan_saved_datetime(&["no timestamp".to_string()]),
            (String::new(), String::new())
        );
    }
}
