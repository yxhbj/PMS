use std::collections::{HashMap, HashSet};

use crate::snapshot_records::EclipseSnapshotRecords;

pub fn validate_planning_resources(records: &EclipseSnapshotRecords) -> Result<(), String> {
    let machine_keys = unique_keys(
        records.machines.iter().map(|record| record.resource_ser),
        "Machine.ResourceSer",
    )?;
    let radiation_resources = unique_map(
        records.radiations.iter().map(|record| {
            record
                .resource_ser
                .map(|resource_ser| (record.radiation_ser, resource_ser))
                .ok_or_else(|| {
                    format!(
                        "Eclipse SQL snapshot RadiationSer {} ResourceSer is missing",
                        record.radiation_ser
                    )
                })
        }),
        "RadiationSer",
    )?;
    for (radiation_ser, resource_ser) in &radiation_resources {
        require_key(
            &machine_keys,
            *resource_ser,
            &format!("RadiationSer {} ResourceSer", radiation_ser),
        )?;
    }

    let energy_mode_resources = unique_map(
        records.energy_modes.iter().map(|record| {
            record
                .resource_ser
                .map(|resource_ser| (record.energy_mode_ser, resource_ser))
                .ok_or_else(|| {
                    format!(
                        "Eclipse SQL snapshot EnergyModeSer {} ResourceSer is missing",
                        record.energy_mode_ser
                    )
                })
        }),
        "EnergyModeSer",
    )?;
    for (energy_mode_ser, resource_ser) in &energy_mode_resources {
        require_key(
            &machine_keys,
            *resource_ser,
            &format!("EnergyModeSer {} ResourceSer", energy_mode_ser),
        )?;
    }

    unique_keys(
        records
            .external_fields
            .iter()
            .map(|record| record.radiation_ser),
        "ExternalField.RadiationSer",
    )?;
    for field in &records.external_fields {
        require_map_key(
            &radiation_resources,
            field.radiation_ser,
            "ExternalField.RadiationSer",
        )?;
    }
    unique_keys(
        records
            .external_field_common
            .iter()
            .map(|record| record.radiation_ser),
        "ExternalFieldCommon.RadiationSer",
    )?;
    for common in &records.external_field_common {
        let radiation_resource = require_map_key(
            &radiation_resources,
            common.radiation_ser,
            "ExternalFieldCommon.RadiationSer",
        )?;
        if let Some(energy_mode_ser) = common.energy_mode_ser {
            let energy_resource = require_map_key(
                &energy_mode_resources,
                energy_mode_ser,
                "ExternalFieldCommon.EnergyModeSer",
            )?;
            if energy_resource != radiation_resource {
                return Err(format!("Eclipse SQL snapshot RadiationSer {} EnergyModeSer {} belongs to ResourceSer {}, expected {}", common.radiation_ser, energy_mode_ser, energy_resource, radiation_resource));
            }
        }
    }

    let add_on_resources = unique_map(
        records.add_ons.iter().map(|record| {
            record
                .resource_ser
                .map(|resource_ser| (record.add_on_ser, resource_ser))
                .ok_or_else(|| {
                    format!(
                        "Eclipse SQL snapshot AddOnSer {} ResourceSer is missing",
                        record.add_on_ser
                    )
                })
        }),
        "AddOnSer",
    )?;
    for (add_on_ser, resource_ser) in &add_on_resources {
        require_key(
            &machine_keys,
            *resource_ser,
            &format!("AddOnSer {} ResourceSer", add_on_ser),
        )?;
    }

    let mlc_add_on_keys = unique_keys(
        records.mlcs.iter().map(|record| record.add_on_ser),
        "MLC.AddOnSer",
    )?;
    for add_on_ser in &mlc_add_on_keys {
        require_map_key(&add_on_resources, *add_on_ser, "MLC.AddOnSer")?;
    }
    let bank_add_ons = unique_map(
        records
            .mlc_banks
            .iter()
            .map(|record| Ok((record.mlc_bank_ser, record.add_on_ser))),
        "MLCBankSer",
    )?;
    for (bank_ser, add_on_ser) in &bank_add_ons {
        require_map_key(
            &add_on_resources,
            *add_on_ser,
            &format!("MLCBankSer {} AddOnSer", bank_ser),
        )?;
        if !mlc_add_on_keys.contains(add_on_ser) {
            return Err(format!(
                "Eclipse SQL snapshot MLCBankSer {} AddOnSer {} has no MLC row",
                bank_ser, add_on_ser
            ));
        }
    }
    unique_keys(
        records.mlc_leaves.iter().map(|record| record.mlc_leaf_ser),
        "MLCLeafSer",
    )?;
    let mut bank_leaf_numbers = HashSet::new();
    for leaf in &records.mlc_leaves {
        require_map_key(&bank_add_ons, leaf.mlc_bank_ser, "MLCLeaf.MLCBankSer")?;
        if leaf.leaf_number <= 0 {
            return Err(format!(
                "Eclipse SQL snapshot MLCLeafSer {} LeafNumber is non-positive",
                leaf.mlc_leaf_ser
            ));
        }
        if !bank_leaf_numbers.insert((leaf.mlc_bank_ser, leaf.leaf_number)) {
            return Err(format!(
                "Eclipse SQL snapshot MLCBankSer {} has duplicate LeafNumber {}",
                leaf.mlc_bank_ser, leaf.leaf_number
            ));
        }
    }

    let mut field_add_on_keys = HashSet::new();
    for field_add_on in &records.field_add_ons {
        let radiation_resource = require_map_key(
            &radiation_resources,
            field_add_on.radiation_ser,
            "FieldAddOn.RadiationSer",
        )?;
        let add_on_resource = require_map_key(
            &add_on_resources,
            field_add_on.add_on_ser,
            "FieldAddOn.AddOnSer",
        )?;
        if radiation_resource != add_on_resource {
            return Err(format!("Eclipse SQL snapshot RadiationSer {} uses AddOnSer {} from ResourceSer {}, expected {}", field_add_on.radiation_ser, field_add_on.add_on_ser, add_on_resource, radiation_resource));
        }
        if !field_add_on_keys.insert((field_add_on.radiation_ser, field_add_on.add_on_ser)) {
            return Err(format!(
                "Eclipse SQL snapshot has duplicate FieldAddOn RadiationSer {} AddOnSer {}",
                field_add_on.radiation_ser, field_add_on.add_on_ser
            ));
        }
    }
    Ok(())
}

fn unique_keys(values: impl IntoIterator<Item = i64>, label: &str) -> Result<HashSet<i64>, String> {
    let mut keys = HashSet::new();
    for value in values {
        if !keys.insert(value) {
            return Err(format!(
                "Eclipse SQL snapshot has duplicate {} {}",
                label, value
            ));
        }
    }
    Ok(keys)
}

fn unique_map(
    values: impl IntoIterator<Item = Result<(i64, i64), String>>,
    label: &str,
) -> Result<HashMap<i64, i64>, String> {
    let mut map = HashMap::new();
    for value in values {
        let (key, owner) = value?;
        if map.insert(key, owner).is_some() {
            return Err(format!(
                "Eclipse SQL snapshot has duplicate {} {}",
                label, key
            ));
        }
    }
    Ok(map)
}

fn require_key(keys: &HashSet<i64>, value: i64, label: &str) -> Result<(), String> {
    if keys.contains(&value) {
        Ok(())
    } else {
        Err(format!(
            "Eclipse SQL snapshot {} {} does not resolve",
            label, value
        ))
    }
}

fn require_map_key<'a>(
    map: &'a HashMap<i64, i64>,
    value: i64,
    label: &str,
) -> Result<&'a i64, String> {
    map.get(&value)
        .ok_or_else(|| format!("Eclipse SQL snapshot {} {} does not resolve", label, value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_duplicate_machine_resources() {
        let records: EclipseSnapshotRecords = serde_json::from_value(serde_json::json!({
            "machines": [{ "ResourceSer": 1 }, { "ResourceSer": 1 }]
        }))
        .unwrap();

        assert!(validate_planning_resources(&records)
            .unwrap_err()
            .contains("duplicate Machine.ResourceSer"));
    }

    #[test]
    fn rejects_cross_machine_field_add_on() {
        let records: EclipseSnapshotRecords = serde_json::from_value(serde_json::json!({
            "machines": [{ "ResourceSer": 1 }, { "ResourceSer": 2 }],
            "radiations": [{ "RadiationSer": 10, "ResourceSer": 1, "PlanSetupSer": 20 }],
            "add_ons": [{ "AddOnSer": 30, "ResourceSer": 2 }],
            "field_add_ons": [{ "AddOnSer": 30, "RadiationSer": 10 }]
        }))
        .unwrap();

        assert!(validate_planning_resources(&records)
            .unwrap_err()
            .contains("expected 1"));
    }
}
