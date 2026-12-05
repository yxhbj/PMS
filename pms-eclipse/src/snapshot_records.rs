use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

use crate::image_records::{
    EclipseImageRecord, EclipseImageSliceRecord, EclipsePatientRecord, EclipseSeriesRecord,
    EclipseSliceCtRecord, EclipseSliceRecord, EclipseStudyRecord,
};
use crate::plan_records::{
    EclipseAddOnRecord, EclipseControlPointRecord, EclipseCourseRecord, EclipseDoseMatrixRecord,
    EclipseEnergyModeRecord, EclipseExternalFieldCommonRecord, EclipseExternalFieldRecord,
    EclipseFieldAddOnRecord, EclipseFieldMuRecord, EclipseMachineRecord, EclipseMlcBankRecord,
    EclipseMlcLeafRecord, EclipseMlcRecord, EclipsePlanSetupRecord, EclipseRadiationRecord,
    EclipseRtPlanRecord,
};
use crate::structure_records::{EclipseStructureRecord, EclipseStructureSetRecord};

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct EclipseSnapshotRecords {
    #[serde(default, rename = "patients")]
    pub patient_records: Vec<EclipsePatientRecord>,
    #[serde(default)]
    pub studies: Vec<EclipseStudyRecord>,
    #[serde(default)]
    pub series: Vec<EclipseSeriesRecord>,
    #[serde(default)]
    pub images: Vec<EclipseImageRecord>,
    #[serde(default)]
    pub image_slices: Vec<EclipseImageSliceRecord>,
    #[serde(default)]
    pub slices: Vec<EclipseSliceRecord>,
    #[serde(default)]
    pub slice_ct: Vec<EclipseSliceCtRecord>,
    #[serde(default)]
    pub ct_scanners: Vec<crate::image_records::EclipseCtScannerRecord>,
    #[serde(default)]
    pub courses: Vec<EclipseCourseRecord>,
    #[serde(default)]
    pub structure_sets: Vec<EclipseStructureSetRecord>,
    #[serde(default)]
    pub structures: Vec<EclipseStructureRecord>,
    #[serde(default)]
    pub structure_codes: Vec<crate::structure_records::EclipseStructureCodeRecord>,
    #[serde(default)]
    pub prescriptions: Vec<JsonValue>,
    #[serde(default)]
    pub plan_setups: Vec<EclipsePlanSetupRecord>,
    #[serde(default)]
    pub rt_plans: Vec<EclipseRtPlanRecord>,
    #[serde(default)]
    pub radiations: Vec<EclipseRadiationRecord>,
    #[serde(default)]
    pub external_field_common: Vec<EclipseExternalFieldCommonRecord>,
    #[serde(default)]
    pub external_fields: Vec<EclipseExternalFieldRecord>,
    #[serde(default)]
    pub field_mus: Vec<EclipseFieldMuRecord>,
    #[serde(default)]
    pub control_points: Vec<EclipseControlPointRecord>,
    #[serde(default)]
    pub dose_matrices: Vec<EclipseDoseMatrixRecord>,
    #[serde(default)]
    pub machines: Vec<EclipseMachineRecord>,
    #[serde(default)]
    pub radiation_devices: Vec<JsonValue>,
    #[serde(default)]
    pub energy_modes: Vec<EclipseEnergyModeRecord>,
    #[serde(default)]
    pub add_ons: Vec<EclipseAddOnRecord>,
    #[serde(default)]
    pub mlcs: Vec<EclipseMlcRecord>,
    #[serde(default)]
    pub mlc_banks: Vec<EclipseMlcBankRecord>,
    #[serde(default)]
    pub mlc_leaves: Vec<EclipseMlcLeafRecord>,
    #[serde(default)]
    pub field_add_ons: Vec<EclipseFieldAddOnRecord>,
    #[serde(default)]
    pub tolerances: Vec<crate::plan_records::EclipseToleranceRecord>,
    #[serde(default)]
    pub tolerance_limits: Vec<crate::plan_records::EclipseToleranceLimitRecord>,
    #[serde(default)]
    pub radiation_ref_points: Vec<crate::plan_records::EclipseRadiationRefPointRecord>,
    #[serde(default)]
    pub wedges: Vec<crate::plan_records::EclipseWedgeRecord>,
    #[serde(default)]
    pub ref_points: Vec<crate::plan_records::EclipseRefPointRecord>,
    #[serde(default)]
    pub ref_point_locations: Vec<crate::plan_records::EclipseRefPointLocationRecord>,
}
