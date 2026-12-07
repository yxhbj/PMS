pub fn counted_values(text: &str, width: usize, label: &str) -> Result<Vec<f64>, String> {
    let mut tokens = text.trim_end_matches('\0').split_whitespace();
    let count = tokens
        .next()
        .ok_or_else(|| format!("{label} has no count"))?
        .parse::<usize>()
        .map_err(|error| format!("{label} count is invalid: {error}"))?;
    let expected = count
        .checked_mul(width)
        .ok_or_else(|| format!("{label} count overflows"))?;
    let values = tokens
        .map(|token| {
            let value = token
                .parse::<f64>()
                .map_err(|error| format!("{label} contains an invalid number: {error}"))?;
            if !value.is_finite() || value.abs() >= 1e37 {
                return Err(format!("{label} contains a non-finite or unset value"));
            }
            Ok(value)
        })
        .collect::<Result<Vec<_>, String>>()?;
    if values.len() != expected {
        return Err(format!(
            "{label} count mismatch: expected {expected} values, got {}",
            values.len()
        ));
    }
    Ok(values)
}

/// DB10 CTValue stores unsigned little-endian HU + 1024, in DICOM row order.
pub fn decode_ct_pixels(bytes: &[u8], size: usize) -> Result<Vec<u8>, String> {
    let expected = size
        .checked_mul(size)
        .and_then(|count| count.checked_mul(2))
        .filter(|count| *count > 0)
        .ok_or("VenusX CT dimensions are invalid")?;
    if bytes.len() != expected {
        return Err(format!(
            "VenusX CTValue size mismatch: expected {expected}, got {}",
            bytes.len()
        ));
    }
    let mut pixels = Vec::with_capacity(expected);
    for pair in bytes.as_chunks::<2>().0 {
        let value = i32::from(u16::from_le_bytes([pair[0], pair[1]])) - 1024;
        let value = i16::try_from(value)
            .map_err(|_| "VenusX CTValue cannot be represented as signed HU")?;
        pixels.extend_from_slice(&value.to_le_bytes());
    }
    Ok(pixels)
}

/// DB10 dose planes contain little-endian f32 cGy, with H increasing by row.
pub fn decode_dose_plane(bytes: &[u8], columns: usize, rows: usize) -> Result<Vec<f64>, String> {
    let count = columns
        .checked_mul(rows)
        .filter(|count| *count > 0)
        .ok_or("VenusX dose dimensions are invalid")?;
    if count.checked_mul(4) != Some(bytes.len()) {
        return Err(format!(
            "VenusX dose plane size mismatch: {columns} columns, {rows} rows, {} bytes",
            bytes.len()
        ));
    }
    let mut values = Vec::with_capacity(count);
    for row in (0..rows).rev() {
        for column in 0..columns {
            let offset = (row * columns + column) * 4;
            let value = f32::from_le_bytes(
                bytes[offset..offset + 4]
                    .try_into()
                    .map_err(|_| "VenusX dose sample is truncated")?,
            );
            if !value.is_finite() || value < 0.0 {
                return Err("VenusX dose contains a non-finite or negative value".into());
            }
            values.push(f64::from(value) / 100.0);
        }
    }
    Ok(values)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ct_decoding_preserves_pixel_order_and_recovers_signed_hu() {
        let raw = [1024u16, 1025, 0, 1030]
            .into_iter()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        let actual = decode_ct_pixels(&raw, 2).unwrap();
        let expected = [0i16, 1, -1024, 6]
            .into_iter()
            .flat_map(i16::to_le_bytes)
            .collect::<Vec<_>>();
        assert_eq!(actual, expected);
        assert!(decode_ct_pixels(&raw[..6], 2).is_err());
        assert!(decode_ct_pixels(&u16::MAX.to_le_bytes(), 1).is_err());
    }

    #[test]
    fn dose_decoding_reorders_rows_without_resampling_or_normalizing() {
        let raw = [100f32, 200.0, 300.0, 400.0]
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect::<Vec<_>>();
        assert_eq!(decode_dose_plane(&raw, 2, 2).unwrap(), [3.0, 4.0, 1.0, 2.0]);
        assert!(decode_dose_plane(&raw[..12], 2, 2).is_err());
        assert!(decode_dose_plane(&f32::NAN.to_le_bytes(), 1, 1).is_err());
        assert!(decode_dose_plane(&(-1f32).to_le_bytes(), 1, 1).is_err());
    }

    #[test]
    fn counted_contours_and_leaf_arrays_reject_corruption_and_unset_values() {
        assert_eq!(
            counted_values("2\r\n1 2\r\n3 4\r\n", 2, "contour").unwrap(),
            [1.0, 2.0, 3.0, 4.0]
        );
        assert_eq!(
            counted_values("2\n8.4\n-8.4", 1, "leaves").unwrap(),
            [8.4, -8.4]
        );
        assert!(counted_values("3\n1 2\n3 4", 2, "contour").is_err());
        assert!(counted_values("1\nNaN", 1, "leaves").is_err());
        assert!(counted_values("1\n-3.40282346638529E+38", 1, "leaves").is_err());
    }
}
