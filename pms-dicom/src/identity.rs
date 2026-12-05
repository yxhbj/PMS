use num_bigint::BigUint;
use sha2::{Digest, Sha512};

pub fn generate_dicom_series_uid(modality: &str, sop_instance_uid: &str) -> String {
    generate_deterministic_uid(
        "1.2.826.0.1.3680043.10.202.",
        "8",
        &[modality.to_string(), sop_instance_uid.to_string()],
    )
}

pub fn validate_dicom_uid(value: &str, label: &str) -> Result<(), String> {
    let value = value.trim();
    if value.is_empty() || value.len() > 64 {
        return Err(format!(
            "{} must contain 1 to 64 characters, got {}",
            label,
            value.len()
        ));
    }
    for component in value.split('.') {
        if component.is_empty()
            || component
                .chars()
                .any(|character| !character.is_ascii_digit())
            || (component.len() > 1 && component.starts_with('0'))
        {
            return Err(format!("{} is not a valid DICOM UID: {:?}", label, value));
        }
    }
    Ok(())
}

fn generate_deterministic_uid(prefix: &str, branch: &str, entropy: &[String]) -> String {
    let mut hash = Sha512::new();
    hash.update(entropy.join("").as_bytes());
    let number = BigUint::from_bytes_be(&hash.finalize());
    let mut uid = format!("{}{}{}", prefix, branch, number.to_str_radix(10));
    uid.truncate(64);
    uid
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_distinct_stable_series_uids() {
        let sop = "1.2.826.0.1.3680043.10.202.1.123";
        let first = generate_dicom_series_uid("RTPLAN", sop);
        assert_eq!(first, generate_dicom_series_uid("RTPLAN", sop));
        assert_ne!(first, generate_dicom_series_uid("RTDOSE", sop));
        validate_dicom_uid(&first, "Series UID").unwrap();
    }
}
