use num_bigint::BigUint;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha512};

#[derive(Clone, Debug, Deserialize)]
pub struct GeneratePlanUidsRequest {
    uid_prefix: String,
    patient_mrn: String,
    plan_name: String,
    trial_name: Option<String>,
    trial_write_timestamp: Option<String>,
    active_trial_name: Option<String>,
    #[serde(default)]
    struct_context_entropy: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct GeneratePlanUidsResponse {
    pub plan_instance_uid: String,
    pub dose_instance_uid: String,
    pub struct_instance_uid: String,
}

pub fn generate_plan_uids(request: GeneratePlanUidsRequest) -> GeneratePlanUidsResponse {
    let mut trial_entropy = vec![request.patient_mrn.clone(), request.plan_name.clone()];
    if let Some(trial_name) = request.trial_name.clone() {
        trial_entropy.push(trial_name);
    }
    if let Some(timestamp) = request.trial_write_timestamp.clone() {
        trial_entropy.push(timestamp);
    }
    if let Some(active_trial_name) = request.active_trial_name.clone() {
        trial_entropy.push(active_trial_name);
    }

    let mut struct_entropy = vec![request.patient_mrn, request.plan_name];
    struct_entropy.extend(
        request
            .struct_context_entropy
            .into_iter()
            .filter(|value| !value.trim().is_empty()),
    );

    GeneratePlanUidsResponse {
        plan_instance_uid: deterministic_uid(&format!("{}1.", request.uid_prefix), &trial_entropy),
        dose_instance_uid: deterministic_uid(&format!("{}2.", request.uid_prefix), &trial_entropy),
        struct_instance_uid: deterministic_uid(
            &format!("{}3.", request.uid_prefix),
            &struct_entropy,
        ),
    }
}

fn deterministic_uid(prefix: &str, entropy_srcs: &[String]) -> String {
    let mut hash = Sha512::new();
    hash.update(entropy_srcs.join("").as_bytes());
    let big_int = BigUint::from_bytes_be(&hash.finalize());
    let mut uid = format!("{}{}", prefix, big_int.to_str_radix(10));
    uid.truncate(64);
    uid
}

pub fn generate_deterministic_uid(
    uid_prefix: &str,
    branch: &str,
    entropy_srcs: &[String],
) -> String {
    deterministic_uid(&format!("{}{}.", uid_prefix, branch), entropy_srcs)
}

#[allow(dead_code)]
pub fn generate_plan_uids_from_fields(
    uid_prefix: &str,
    patient_mrn: &str,
    plan_name: &str,
    trial_name: Option<&str>,
    trial_write_timestamp: Option<&str>,
    active_trial_name: Option<&str>,
) -> GeneratePlanUidsResponse {
    generate_plan_uids_from_fields_with_struct_entropy(
        uid_prefix,
        patient_mrn,
        plan_name,
        trial_name,
        trial_write_timestamp,
        active_trial_name,
        &[],
    )
}

pub fn generate_plan_uids_from_fields_with_struct_entropy(
    uid_prefix: &str,
    patient_mrn: &str,
    plan_name: &str,
    trial_name: Option<&str>,
    trial_write_timestamp: Option<&str>,
    active_trial_name: Option<&str>,
    struct_context_entropy: &[String],
) -> GeneratePlanUidsResponse {
    generate_plan_uids(GeneratePlanUidsRequest {
        uid_prefix: uid_prefix.to_string(),
        patient_mrn: patient_mrn.to_string(),
        plan_name: plan_name.to_string(),
        trial_name: trial_name.map(ToOwned::to_owned),
        trial_write_timestamp: trial_write_timestamp.map(ToOwned::to_owned),
        active_trial_name: active_trial_name.map(ToOwned::to_owned),
        struct_context_entropy: struct_context_entropy.to_vec(),
    })
}

#[cfg(test)]
#[allow(clippy::items_after_test_module)]
mod tests {
    use super::*;

    #[test]
    fn generates_deterministic_plan_dose_struct_uids() {
        let response = generate_plan_uids(GeneratePlanUidsRequest {
            uid_prefix: "1.2.826.0.1.3680043.10.202.".to_string(),
            patient_mrn: "10170438".to_string(),
            plan_name: "1-160105".to_string(),
            trial_name: Some("1st".to_string()),
            trial_write_timestamp: Some("2016-01-06 08:13:26".to_string()),
            active_trial_name: Some("1st".to_string()),
            struct_context_entropy: Vec::new(),
        });

        assert!(response
            .plan_instance_uid
            .starts_with("1.2.826.0.1.3680043.10.202.1."));
        assert!(response
            .dose_instance_uid
            .starts_with("1.2.826.0.1.3680043.10.202.2."));
        assert!(response
            .struct_instance_uid
            .starts_with("1.2.826.0.1.3680043.10.202.3."));
        assert!(response.plan_instance_uid.len() <= 64);
        assert!(response.dose_instance_uid.len() <= 64);
        assert!(response.struct_instance_uid.len() <= 64);
    }

    #[test]
    fn generates_deterministic_generic_uid() {
        let uid = generate_deterministic_uid(
            "1.2.826.0.1.3680043.10.202.",
            "4",
            &["patient-1".to_string(), "exam-a".to_string()],
        );

        assert!(uid.starts_with("1.2.826.0.1.3680043.10.202.4."));
        assert!(uid.len() <= 64);
    }

    #[test]
    fn struct_uid_uses_context_entropy_without_changing_plan_uid() {
        let first = generate_plan_uids_from_fields_with_struct_entropy(
            "1.2.826.0.1.3680043.10.202.",
            "782219",
            "Plan_0",
            Some("Trial_1"),
            Some("2007-01-01 00:00:00"),
            Some("Trial_1"),
            &["study-a".to_string(), "series-a".to_string()],
        );
        let second = generate_plan_uids_from_fields_with_struct_entropy(
            "1.2.826.0.1.3680043.10.202.",
            "782219",
            "Plan_0",
            Some("Trial_1"),
            Some("2007-01-01 00:00:00"),
            Some("Trial_1"),
            &["study-b".to_string(), "series-b".to_string()],
        );

        assert_eq!(first.plan_instance_uid, second.plan_instance_uid);
        assert_eq!(first.dose_instance_uid, second.dose_instance_uid);
        assert_ne!(first.struct_instance_uid, second.struct_instance_uid);
    }

    #[test]
    fn different_plan_folders_keep_independent_struct_uids_for_identical_roi_content() {
        let first = generate_plan_uids_from_fields_with_struct_entropy(
            "1.2.826.0.1.3680043.10.202.",
            "18159",
            "CopiedPlan",
            Some("Trial_1"),
            Some("2007-01-01 00:00:00"),
            Some("Trial_1"),
            &[
                "Plan_0".to_string(),
                "ImageSet_0".to_string(),
                "identical-roi".to_string(),
            ],
        );
        let second = generate_plan_uids_from_fields_with_struct_entropy(
            "1.2.826.0.1.3680043.10.202.",
            "18159",
            "CopiedPlan",
            Some("Trial_1"),
            Some("2007-01-01 00:00:00"),
            Some("Trial_1"),
            &[
                "Plan_2".to_string(),
                "ImageSet_0".to_string(),
                "identical-roi".to_string(),
            ],
        );

        assert_ne!(first.struct_instance_uid, second.struct_instance_uid);
    }
}
