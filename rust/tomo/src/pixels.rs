//! TOMO binary payload pixel decoders.

/// Converts a TOMO Short_Data payload from big-endian u16 pixels into
/// little-endian byte pairs for downstream CT consumers.
pub fn decode_tomo_short_data_pixels(source: &[u8]) -> Result<Vec<u8>, String> {
    if !source.len().is_multiple_of(2) {
        return Err(format!(
            "TOMO Short_Data payload has odd byte count {}",
            source.len()
        ));
    }
    let mut output = Vec::<u8>::with_capacity(source.len());
    for chunk in source.as_chunks::<2>().0 {
        output.extend_from_slice(&u16::from_be_bytes([chunk[0], chunk[1]]).to_le_bytes());
    }
    Ok(output)
}

/// Converts a TOMO Float_Data payload from big-endian f32 pixels into f64
/// values for dose grids.
pub fn decode_tomo_float_data_values(source: &[u8]) -> Result<Vec<f64>, String> {
    if !source.len().is_multiple_of(4) {
        return Err(format!(
            "TOMO Float_Data payload has non-multiple-of-4 byte count {}",
            source.len()
        ));
    }
    Ok(source
        .as_chunks::<4>()
        .0
        .iter()
        .map(|chunk| f32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) as f64)
        .collect())
}

/// Decodes a TOMO Fluence delivery payload into per-projection leaf open
/// fractions.
///
/// The Fluence payload layout is a leading block of big-endian f64 values
/// (two per leaf per projection: leaf open tau and leaf close tau, stored
/// projection-major as `[projection][leaf]`) followed by one trailing padding
/// byte per leaf per projection. The leaf open fraction for a projection is
/// `close_tau - open_tau`. Invalid intervals are errors, never closed-leaf defaults.
///
/// The returned vector has `projections * leaves` entries ordered as
/// `projection * leaves + leaf`.
pub fn decode_tomo_fluence_leaf_open_fractions(
    source: &[u8],
    projections: usize,
    leaves: usize,
) -> Result<Vec<f64>, String> {
    decode_leaf_intervals(source, projections, leaves, true)
}

/// Machine_Specific payloads have two f64 events per leaf and no Fluence flags.
pub fn decode_tomo_realized_leaf_open_fractions(
    source: &[u8],
    projections: usize,
    leaves: usize,
) -> Result<Vec<f64>, String> {
    decode_leaf_intervals(source, projections, leaves, false)
}

fn decode_leaf_intervals(
    source: &[u8],
    projections: usize,
    leaves: usize,
    has_flags: bool,
) -> Result<Vec<f64>, String> {
    let pair_count = projections
        .checked_mul(leaves)
        .ok_or_else(|| "TOMO Fluence payload leaf count overflows usize".to_string())?;
    let data_bytes = pair_count
        .checked_mul(2)
        .and_then(|count| count.checked_mul(8))
        .ok_or_else(|| "TOMO Fluence payload byte count overflows usize".to_string())?;
    let expected_bytes = data_bytes
        .checked_add(if has_flags { pair_count } else { 0 })
        .ok_or("TOMO Fluence payload total size overflows usize")?;
    if source.len() != expected_bytes {
        return Err(format!(
            "TOMO Fluence payload size differs from expected: {} != {} bytes",
            source.len(),
            expected_bytes
        ));
    }
    let mut fractions = Vec::<f64>::with_capacity(pair_count);
    for index in 0..pair_count {
        let offset = index * 16;
        let open_tau = f64::from_be_bytes(
            source[offset..offset + 8]
                .try_into()
                .map_err(|_| "TOMO Fluence payload open tau slice failed".to_string())?,
        );
        let close_tau = f64::from_be_bytes(
            source[offset + 8..offset + 16]
                .try_into()
                .map_err(|_| "TOMO Fluence payload close tau slice failed".to_string())?,
        );
        let fraction = close_tau - open_tau;
        if !open_tau.is_finite() || !close_tau.is_finite() || !(0.0..=1.0).contains(&fraction) {
            return Err(format!("Invalid TOMO leaf interval at entry {index}"));
        }
        fractions.push(fraction);
    }
    Ok(fractions)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn realized_leaf_events_have_no_fluence_flag_tail() {
        let mut payload = Vec::new();
        payload.extend_from_slice(&44.25f64.to_be_bytes());
        payload.extend_from_slice(&44.75f64.to_be_bytes());
        assert_eq!(
            decode_tomo_realized_leaf_open_fractions(&payload, 1, 1).unwrap(),
            vec![0.5]
        );
        assert!(decode_tomo_fluence_leaf_open_fractions(&payload, 1, 1).is_err());
        payload.push(0);
        assert!(decode_tomo_realized_leaf_open_fractions(&payload, 1, 1).is_err());
        assert_eq!(
            decode_tomo_fluence_leaf_open_fractions(&payload, 1, 1).unwrap(),
            vec![0.5]
        );
    }

    #[test]
    fn decodes_big_endian_short_data_into_little_endian_bytes() {
        let source = [0x00, 0x01, 0x02, 0x03];
        assert_eq!(
            decode_tomo_short_data_pixels(&source).unwrap(),
            vec![1, 0, 3, 2]
        );
    }

    #[test]
    fn rejects_odd_short_data_payload() {
        assert!(decode_tomo_short_data_pixels(&[0x00])
            .unwrap_err()
            .contains("odd byte count"));
    }

    #[test]
    fn decodes_big_endian_float_data_values() {
        let mut source = Vec::new();
        source.extend_from_slice(&1.25f32.to_be_bytes());
        source.extend_from_slice(&2.5f32.to_be_bytes());
        assert_eq!(
            decode_tomo_float_data_values(&source).unwrap(),
            vec![1.25, 2.5]
        );
    }

    #[test]
    fn decodes_fluence_leaf_open_fractions_projection_major() {
        // 2 projections x 2 leaves, stored projection-major as
        // [projection][leaf] pairs of (open_tau, close_tau), then 1 pad byte
        // per leaf per projection.
        let mut source = Vec::new();
        for (open, close) in [
            (10.0f64, 10.25f64), // p0 l0: 0.25 open
            (10.0f64, 10.0f64),  // p0 l1: 0.0 open
            (11.0f64, 12.0f64),  // p1 l0: 1.0 open (clamped)
            (11.5f64, 11.5f64),  // p1 l1: closed
        ] {
            source.extend_from_slice(&open.to_be_bytes());
            source.extend_from_slice(&close.to_be_bytes());
        }
        source.extend_from_slice(&[0u8; 4]);

        let fractions = decode_tomo_fluence_leaf_open_fractions(&source, 2, 2).unwrap();
        assert_eq!(fractions.len(), 4);
        assert!((fractions[0] - 0.25).abs() < 1e-9);
        assert_eq!(fractions[1], 0.0);
        assert_eq!(fractions[2], 1.0);
        assert_eq!(fractions[3], 0.0);
    }

    #[test]
    fn rejects_short_fluence_payload() {
        let error = decode_tomo_fluence_leaf_open_fractions(&[0u8; 8], 2, 2).unwrap_err();
        assert!(error.contains("size differs"));
    }

    #[test]
    fn rejects_extra_bytes_and_nonfinite_or_out_of_range_leaf_intervals() {
        for (open, close) in [(0.0f64, f64::NAN), (0.0, 1.01), (1.0, 0.5)] {
            let mut source = Vec::new();
            source.extend_from_slice(&open.to_be_bytes());
            source.extend_from_slice(&close.to_be_bytes());
            source.push(0);
            assert!(decode_tomo_fluence_leaf_open_fractions(&source, 1, 1).is_err());
        }
        assert!(decode_tomo_fluence_leaf_open_fractions(&[0; 18], 1, 1).is_err());
    }
}
