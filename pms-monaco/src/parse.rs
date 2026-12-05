//! Monaco shared numeric and coordinate parsing helpers.

pub fn parse_usize(value: &str) -> Option<usize> {
    value.trim().parse::<usize>().ok()
}

pub fn parse_i64(value: &str) -> Option<i64> {
    value.trim().parse::<i64>().ok()
}

pub fn parse_f64(value: &str) -> Option<f64> {
    let parsed = value.trim().parse::<f64>().ok()?;
    if parsed.is_finite() {
        Some(parsed)
    } else {
        None
    }
}

pub fn parse_coordinate_values(lines: &[String]) -> Vec<f64> {
    lines
        .iter()
        .flat_map(|line| {
            line.split(|character: char| character == ',' || character.is_whitespace())
        })
        .filter_map(|part| {
            let value = part.trim();
            if value.is_empty() {
                None
            } else {
                parse_f64(value)
            }
        })
        .collect()
}

pub fn format_float(value: f64) -> String {
    if value.abs() < 0.0000005 {
        "0".to_string()
    } else {
        format!("{:.6}", value)
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string()
    }
}
