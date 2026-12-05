pub fn format_dicom_decimal(value: f64) -> String {
    debug_assert!(value.is_finite());
    if value == 0.0 {
        return "0".to_string();
    }
    let shortest = value.to_string();
    if shortest.len() <= 16 {
        return shortest;
    }

    let mut best = None::<(f64, usize, String)>;
    for precision in 0..=15 {
        for candidate in [
            trim_decimal(format!("{value:.precision$}")),
            trim_decimal(format!("{value:.precision$e}")),
        ] {
            if candidate.is_empty() || candidate.len() > 16 {
                continue;
            }
            let Ok(parsed) = candidate.parse::<f64>() else {
                continue;
            };
            let relative_error = ((parsed - value) / value).abs();
            let rank = (relative_error, candidate.len(), candidate);
            if best.as_ref().is_none_or(|current| {
                rank.0 < current.0 || (rank.0 == current.0 && rank.1 < current.1)
            }) {
                best = Some(rank);
            }
        }
    }
    best.map(|(_, _, candidate)| candidate)
        .unwrap_or_else(|| format!("{value:.8e}"))
}

pub fn format_dicom_decimal_with_fraction(value: f64) -> String {
    let value = format_dicom_decimal(value);
    if !value.contains(['.', 'e', 'E']) && value.len() <= 14 {
        format!("{}.0", value)
    } else {
        value
    }
}

fn trim_decimal(value: String) -> String {
    let (mut mantissa, exponent) = match value.find(['e', 'E']) {
        Some(index) => (value[..index].to_string(), Some(&value[index + 1..])),
        None => (value, None),
    };
    if mantissa.contains('.') {
        while mantissa.ends_with('0') {
            mantissa.pop();
        }
        if mantissa.ends_with('.') {
            mantissa.pop();
        }
    }
    if mantissa == "-0" {
        mantissa = "0".to_string();
    }
    match exponent.and_then(|value| value.parse::<i32>().ok()) {
        Some(exponent) if exponent != 0 => format!("{}e{}", mantissa, exponent),
        _ => mantissa,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounds_dicom_decimal_strings_to_sixteen_characters() {
        for value in [
            38.179_062_310_521_27,
            -0.20000000000000004,
            1.0 / 3.0,
            2.0e-8,
            1.2345678901234567e100,
        ] {
            let encoded = format_dicom_decimal(value);
            assert!(encoded.len() <= 16, "{} encoded as {:?}", value, encoded);
            let decoded = encoded.parse::<f64>().unwrap();
            assert!(((decoded - value) / value).abs() < 1e-10);
        }
    }

    #[test]
    fn preserves_fraction_marker_when_requested() {
        assert_eq!(format_dicom_decimal_with_fraction(3.0), "3.0");
        assert_eq!(format_dicom_decimal_with_fraction(2.5), "2.5");
    }
}
