//! TOMO binary payload size and stats helpers.

use crate::inventory::{
    TomoDeliveryPayloadSummary, TomoDeliveryPlanSummary, TomoDosePayloadSummary,
};

pub fn expected_delivery_payload_bytes(delivery: &TomoDeliveryPlanSummary) -> Option<usize> {
    let projections = delivery.number_of_projections?;
    let leaves = delivery.number_of_leaves?;
    if delivery.purpose.eq_ignore_ascii_case("Fluence") {
        return projections.checked_mul(leaves)?.checked_mul(17);
    }

    projections
        .checked_mul(leaves)?
        .checked_mul(delivery.leaf_events_per_projection?)?
        .checked_mul(8)
}

pub fn expected_payload_bytes(dimensions: &[usize; 3], data_type: &str) -> Option<usize> {
    let voxel_count = dimensions
        .iter()
        .try_fold(1usize, |acc, value| acc.checked_mul(*value))?;
    let bytes_per_value = if data_type.eq_ignore_ascii_case("Float_Data") {
        4usize
    } else if data_type.eq_ignore_ascii_case("Short_Data") {
        2usize
    } else {
        return None;
    };
    voxel_count.checked_mul(bytes_per_value)
}

pub fn fill_float_payload_stats(summary: &mut TomoDosePayloadSummary, bytes: &[u8]) {
    summary.byte_order = "big_endian_float32".to_string();
    let mut finite_value_count = 0usize;
    let mut nonzero_value_count = 0usize;
    let mut min_value = None::<f64>;
    let mut max_value = None::<f64>;
    for chunk in bytes.as_chunks::<4>().0 {
        let value = f32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) as f64;
        if !value.is_finite() {
            continue;
        }
        finite_value_count += 1;
        if value != 0.0 {
            nonzero_value_count += 1;
        }
        min_value = Some(min_value.map_or(value, |current| current.min(value)));
        max_value = Some(max_value.map_or(value, |current| current.max(value)));
    }
    summary.decoded_value_count = bytes.len() / 4;
    summary.finite_value_count = finite_value_count;
    summary.nonzero_value_count = nonzero_value_count;
    summary.min_value = min_value;
    summary.max_value = max_value;
}

pub fn fill_f64_payload_stats(summary: &mut TomoDeliveryPayloadSummary, bytes: &[u8]) {
    let mut finite_value_count = 0usize;
    let mut nonzero_value_count = 0usize;
    let mut min_value = None::<f64>;
    let mut max_value = None::<f64>;
    for chunk in bytes.as_chunks::<8>().0 {
        let value = f64::from_be_bytes([
            chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
        ]);
        if !value.is_finite() {
            continue;
        }
        finite_value_count += 1;
        if value != 0.0 {
            nonzero_value_count += 1;
        }
        min_value = Some(min_value.map_or(value, |current| current.min(value)));
        max_value = Some(max_value.map_or(value, |current| current.max(value)));
    }
    summary.decoded_value_count = bytes.len() / 8;
    summary.finite_value_count = finite_value_count;
    summary.nonzero_value_count = nonzero_value_count;
    summary.min_value = min_value;
    summary.max_value = max_value;
}
