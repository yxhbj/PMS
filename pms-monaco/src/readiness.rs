//! Monaco DICOM RT readiness summary computation.

use std::collections::BTreeMap;

use crate::inventory::{
    MonacoCaseInventory, MonacoDicomRtSummary, MonacoRtDoseReadiness, MonacoRtPlanReadiness,
    MonacoRtStructReadiness, MonacoStructureSummary,
};
use crate::wc::MonacoStructureGeometryStats;

pub fn attach_geometry_stats(
    structures: &mut [MonacoStructureSummary],
    stats: &BTreeMap<i64, MonacoStructureGeometryStats>,
) {
    for structure in structures {
        if let Some(geometry) = stats.get(&structure.number) {
            structure.contour_count = geometry.contour_count;
            structure.point_count = geometry.point_count;
            structure.slice_count = geometry.z_values.len();
        }
    }
}

pub fn build_dicom_rt_summary(case: &MonacoCaseInventory) -> MonacoDicomRtSummary {
    let dcm_slice_count = case
        .ct_sets
        .iter()
        .map(|ct_set| ct_set.dcm_file_count)
        .sum::<usize>();
    let wc_slice_count = case
        .ct_sets
        .iter()
        .map(|ct_set| ct_set.wc_slice_count)
        .sum::<usize>();
    let structure_count = case
        .ct_sets
        .iter()
        .map(|ct_set| ct_set.structure_count_parsed)
        .sum::<usize>();
    let contour_count = case
        .ct_sets
        .iter()
        .map(|ct_set| ct_set.contour_count)
        .sum::<usize>();
    let point_count = case
        .ct_sets
        .iter()
        .map(|ct_set| ct_set.contour_point_count)
        .sum::<usize>();

    let mut rtstruct = MonacoRtStructReadiness {
        can_build_geometry: true,
        ct_set_count: case.ct_sets.len(),
        dcm_slice_count,
        wc_slice_count,
        structure_count,
        contour_count,
        point_count,
        blockers: Vec::new(),
    };
    if case.ct_sets.is_empty() {
        rtstruct
            .blockers
            .push("no CT set directory was found".to_string());
    }
    if dcm_slice_count == 0 {
        rtstruct
            .blockers
            .push("no DICOM CT slices were found".to_string());
    }
    if wc_slice_count == 0 || contour_count == 0 || point_count == 0 {
        rtstruct
            .blockers
            .push("no Monaco WC contour geometry was decoded".to_string());
    }
    rtstruct.can_build_geometry = rtstruct.blockers.is_empty();

    let plan_count = case.plans.len();
    let mapped_dicom_plan_count = case
        .plans
        .iter()
        .filter(|plan| !plan.mapped_dicom_uid.is_empty())
        .count();
    let hyp_file_count = case
        .plans
        .iter()
        .filter(|plan| plan.hyp_file.is_some())
        .count();
    let cost_function_count = case
        .plans
        .iter()
        .map(|plan| plan.hyp_cost_function_count)
        .sum::<usize>();
    let tel_file_count = case
        .plans
        .iter()
        .map(|plan| plan.tel_file_count)
        .sum::<usize>();
    let segment_count_hint = case
        .plans
        .iter()
        .filter_map(|plan| plan.segment_count_hint)
        .max();
    let total_mu_hint = case
        .plans
        .iter()
        .filter_map(|plan| plan.total_mu_hint)
        .reduce(f64::max);
    let mut rtplan = MonacoRtPlanReadiness {
        can_describe_metadata: true,
        plan_count,
        mapped_dicom_plan_count,
        hyp_file_count,
        cost_function_count,
        tel_file_count,
        segment_count_hint,
        total_mu_hint,
        blockers: Vec::new(),
    };
    if plan_count == 0 {
        rtplan
            .blockers
            .push("no Monaco plan directory was found".to_string());
    }
    if hyp_file_count == 0 {
        rtplan
            .blockers
            .push("no Monaco .hyp plan file was found".to_string());
    }
    if mapped_dicom_plan_count == 0 {
        rtplan
            .blockers
            .push("no DICOM plan UID mapping was found".to_string());
    }
    rtplan.can_describe_metadata = rtplan.blockers.is_empty();

    let dose_file_count = case
        .plans
        .iter()
        .map(|plan| plan.dose_file_count)
        .sum::<usize>();
    let dose_bytes = case.plans.iter().map(|plan| plan.dose_bytes).sum::<u64>();
    let tel_dose_file_count = case
        .plans
        .iter()
        .map(|plan| plan.tel_file_count.saturating_sub(1))
        .sum::<usize>();
    let tel_dose_bytes = case.plans.iter().map(|plan| plan.tel_bytes).sum::<u64>();
    let mut rtdose = MonacoRtDoseReadiness {
        can_locate_payloads: true,
        dose_file_count,
        dose_bytes,
        tel_dose_file_count,
        tel_dose_bytes,
        physics_data_present: false,
        blockers: Vec::new(),
    };
    if dose_file_count == 0 && tel_dose_file_count == 0 {
        rtdose
            .blockers
            .push("no Monaco dose payload files were found".to_string());
    }
    rtdose.can_locate_payloads = rtdose.blockers.is_empty();

    let mut blockers = Vec::<String>::new();
    blockers.extend(rtstruct.blockers.iter().cloned());
    blockers.extend(rtplan.blockers.iter().cloned());
    blockers.extend(rtdose.blockers.iter().cloned());

    MonacoDicomRtSummary {
        rtstruct,
        rtplan,
        rtdose,
        blockers,
    }
}
