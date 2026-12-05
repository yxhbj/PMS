use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct EclipseStructureSetRecord {
    pub structure_set_ser: i64,
    pub series_ser: Option<i64>,
    pub image_ser: Option<i64>,
    #[serde(rename = "StructureSetUID")]
    pub structure_set_uid: Option<String>,
    pub structure_set_id: Option<String>,
    pub structure_set_name: Option<String>,
    pub comment: Option<String>,
    pub modified_date_time: Option<String>,
    pub instance_number: Option<i32>,
    pub equipment_ser: Option<i64>,
    #[serde(rename = "ROIMaterialVersion")]
    pub roi_material_version: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct EclipseStructureCodeRecord {
    pub structure_ser: i64,
    pub coding_scheme_designator: String,
    pub coding_scheme_version: Option<String>,
    pub code_value: String,
    pub code_meaning: String,
    pub purpose_code_value: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct EclipseStructureRecord {
    pub structure_ser: i64,
    pub structure_set_ser: i64,
    pub patient_volume_ser: Option<i64>,
    pub structure_type_ser: Option<i64>,
    pub structure_id: Option<String>,
    pub structure_name: Option<String>,
    pub comment: Option<String>,
    #[serde(rename = "ROINumber")]
    pub roi_number: Option<i32>,
    #[serde(rename = "ROIObservationNumber")]
    pub roi_observation_number: Option<i32>,
    pub generation_algorithm: Option<String>,
    pub gen_algo_comment: Option<String>,
    #[serde(rename = "DVHLineColor")]
    pub dvh_line_color: Option<i32>,
    pub first_slice: Option<i32>,
    pub last_slice: Option<i32>,
    pub file_name: Option<String>,
    pub interpreter: Option<String>,
    #[serde(rename = "ROIObservationId")]
    pub roi_observation_id: Option<String>,
    #[serde(rename = "ROIMaterialId")]
    pub roi_material_id: Option<String>,
    #[serde(rename = "ROIPhysicalProperty")]
    pub roi_physical_property: Option<String>,
    #[serde(rename = "ROIPhysicalPropertyValue")]
    pub roi_physical_property_value: Option<String>,
    #[serde(rename = "MaterialCTValue")]
    pub material_ct_value: Option<f64>,
    pub volume_code_designator: Option<String>,
    pub volume_code_version: Option<String>,
    pub volume_code_value: Option<String>,
    pub volume_code_meaning: Option<String>,
    pub status: Option<String>,
    pub structure_type_index: Option<i32>,
    pub dicom_type: Option<String>,
    pub sub_type: Option<String>,
}

impl EclipseStructureRecord {
    pub fn physical_properties(&self) -> Result<Vec<(String, f64)>, String> {
        let names = self
            .roi_physical_property
            .as_deref()
            .unwrap_or_default()
            .trim();
        let values = self
            .roi_physical_property_value
            .as_deref()
            .unwrap_or_default()
            .trim();
        if names.is_empty() && values.is_empty() {
            return Ok(Vec::new());
        }
        let names = names.split(',').map(str::trim).collect::<Vec<_>>();
        let values = values.split(',').map(str::trim).collect::<Vec<_>>();
        if names.len() != values.len() {
            return Err("ROI physical property names/values do not match".to_string());
        }
        let mut properties = Vec::new();
        for (name, value) in names.into_iter().zip(values) {
            if ![
                "REL_MASS_DENSITY",
                "REL_ELEC_DENSITY",
                "EFF_ATOMIC_NUM",
                "PATSUPPORT_ANGLE",
                "TTOP_PITCH_ANGLE",
                "TTOP_ROLL_ANGLE",
            ]
            .contains(&name)
            {
                return Err("Unsupported ROI physical property".to_string());
            }
            let value = value
                .parse::<f64>()
                .map_err(|_| "Invalid ROI physical property value".to_string())?;
            if !value.is_finite() || (name.contains("DENSITY") && value < 0.0) {
                return Err("ROI physical property value is non-finite or invalid".to_string());
            }
            if properties.iter().any(|(existing, _)| existing == name) {
                return Err("Duplicate ROI physical property".to_string());
            }
            properties.push((name.to_string(), value));
        }
        Ok(properties)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_source_physical_properties_without_loss() {
        let mut record: EclipseStructureRecord = serde_json::from_value(serde_json::json!({
            "StructureSer": 1, "StructureSetSer": 2,
            "ROIPhysicalProperty": "REL_ELEC_DENSITY,PATSUPPORT_ANGLE",
            "ROIPhysicalPropertyValue": "1.05,359.98"
        }))
        .unwrap();
        assert_eq!(
            record.physical_properties().unwrap(),
            vec![
                ("REL_ELEC_DENSITY".to_string(), 1.05),
                ("PATSUPPORT_ANGLE".to_string(), 359.98)
            ]
        );
        for value in ["1", "NaN,0", "-1,0", "1,bad"] {
            record.roi_physical_property_value = Some(value.to_string());
            assert!(record.physical_properties().is_err());
        }
    }
}
