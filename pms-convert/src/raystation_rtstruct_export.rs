use std::path::Path;

use time::{format_description::well_known::Iso8601, OffsetDateTime, UtcOffset};

use pms_raystation::model::RayStationRoi;

use crate::export_context::{
    raystation_plan_export_uids, RayStationImageContext, RayStationPatientContext,
    RayStationPlanContext,
};
use crate::export_model::ExportImageSliceRef;
use crate::rtstruct_match::{match_curve_job, CurveJob, CurveMatchRequest};
use pms_dicom::rtstruct::{
    write_rtstruct_file, ContourEntry, ContourImageRef, StructureEntry, WriteRtStructRequest,
};

const CT_IMAGE_SOP_CLASS_UID: &str = "1.2.840.10008.5.1.4.1.1.2";
fn current_date_yyyymmdd() -> String {
    let offset = UtcOffset::current_local_offset().unwrap_or(UtcOffset::UTC);
    let now = OffsetDateTime::now_utc().to_offset(offset);
    let iso = now.date().format(&Iso8601::DATE).unwrap_or_default();
    iso.replace("-", "")
}

pub fn export_raystation_rtstruct_for_plan(
    context: &RayStationPatientContext,
    plan: &RayStationPlanContext,
    image: &RayStationImageContext,
    export_path: &Path,
) -> Result<String, String> {
    if image.export_input.study_instance_uid.trim().is_empty() {
        return Err("missing StudyInstanceUID in primary image context".to_string());
    }
    if image.export_input.frame_of_reference_uid.trim().is_empty() {
        return Err("missing FrameOfReferenceUID in primary image context".to_string());
    }
    if image
        .export_input
        .referenced_series_instance_uid
        .trim()
        .is_empty()
    {
        return Err("missing ReferencedSeriesInstanceUID in primary image context".to_string());
    }
    if image.export_input.slice_refs.is_empty() {
        return Err("primary image has no slice SOP instance references".to_string());
    }
    if image
        .export_input
        .slice_refs
        .iter()
        .any(|slice| slice.instance_uid.trim().is_empty())
    {
        return Err("primary image has slice references with empty SOP instance UID".to_string());
    }
    if plan.rois.is_empty() {
        return Err("RayStation plan has no projected geometry-backed ROIs".to_string());
    }

    let uids = raystation_plan_export_uids(context, plan);
    let output_file = export_path.join(format!("RS.{}.dcm", uids.struct_instance_uid));
    let patient_id = if context.patient_meta().record_number().trim().is_empty() {
        context.patient_meta().canonical_patient_id().to_string()
    } else {
        context.patient_meta().record_number().to_string()
    };
    let study_id = if image.export_input.study_id.trim().is_empty() {
        patient_id.clone()
    } else {
        image.export_input.study_id.clone()
    };
    let slice_z_values = image
        .export_input
        .dicom_slice_lookup
        .iter()
        .map(|entry| entry.z_mm)
        .collect::<Vec<_>>();
    let slice_instance_uids = image
        .export_input
        .dicom_slice_lookup
        .iter()
        .map(|entry| entry.instance_uid.clone())
        .collect::<Vec<_>>();
    let slice_table_positions = image
        .export_input
        .dicom_slice_lookup
        .iter()
        .map(|entry| Some(entry.table_position))
        .collect::<Vec<_>>();
    let structure_entries = plan
        .rois
        .iter()
        .enumerate()
        .map(|(index, roi)| StructureEntry {
            roi_number: usize::try_from(roi.roi_number).unwrap_or(index + 1),
            roi_name: roi.name.clone(),
            roi_display_color: Some(raystation_roi_display_color(roi.roi_number)),
            generation_algorithm: "SEMIAUTOMATIC".to_string(),
            referenced_frame_of_reference_uid: image.export_input.frame_of_reference_uid.clone(),
            roi_volume: None,
            populate_observation_fields: false,
            observation_number: usize::try_from(roi.roi_number).unwrap_or(index + 1),
            interpreted_type: raystation_roi_interpreted_type(&roi.roi_type),
            roi_interpreter: String::new(),
            contours: build_raystation_roi_contours(
                roi,
                &slice_z_values,
                &slice_instance_uids,
                &slice_table_positions,
                &image.export_input.slice_refs,
            ),
        })
        .collect::<Vec<_>>();
    let request = WriteRtStructRequest {
        structure_set_date: None,
        structure_set_time: None,
        output_file: output_file.to_string_lossy().to_string(),
        struct_instance_uid: uids.struct_instance_uid.clone(),
        struct_series_instance_uid: uids.struct_instance_uid,
        instance_creation_date: current_date_yyyymmdd(),
        instance_creation_time: "000000".to_string(),
        study_date: if image.study_date.trim().is_empty() {
            current_date_yyyymmdd()
        } else {
            image.study_date.clone()
        },
        study_time: if image.study_time.trim().is_empty() {
            "000000".to_string()
        } else {
            image.study_time.clone()
        },
        patient_name: context.patient_meta().dicom_person_name(),
        patient_id,
        patient_birth_date: context.patient_meta().normalized_birth_date(),
        patient_sex: context.patient_meta().dicom_sex(),
        referring_physician_name: context.patient_meta().referring_physician_name(),
        physicians_of_record: context.patient_meta().physicians_of_record(),
        study_description: context.patient_meta().study_description(),
        structure_set_label: plan.export_input.plan_name.clone(),
        study_id,
        manufacturer_model_name: plan.export_input.manufacturer_model_name.clone(),
        software_versions: plan.export_input.software_versions.clone(),
        study_instance_uid: image.export_input.study_instance_uid.clone(),
        referenced_study_instance_uid: image.export_input.study_instance_uid.clone(),
        frame_of_reference_uid: image.export_input.frame_of_reference_uid.clone(),
        referenced_series_instance_uid: image.export_input.referenced_series_instance_uid.clone(),
        structure_set_name: "ROI".to_string(),
        series_number: "1".to_string(),
        contour_images: image
            .export_input
            .slice_refs
            .iter()
            .map(|slice| ContourImageRef {
                referenced_sop_class_uid: if slice.sop_class_uid.trim().is_empty() {
                    "1.2.840.10008.5.1.4.1.1.2".to_string()
                } else {
                    slice.sop_class_uid.clone()
                },
                referenced_sop_instance_uid: slice.instance_uid.clone(),
            })
            .collect(),
        structure_entries,
    };
    write_rtstruct_file(&request)?;
    Ok(output_file.to_string_lossy().to_string())
}

fn raystation_roi_display_color(roi_number: i64) -> Vec<i32> {
    const PALETTE: [[i32; 3]; 6] = [
        [104, 197, 255],
        [245, 143, 143],
        [155, 211, 106],
        [242, 198, 109],
        [187, 156, 255],
        [79, 210, 194],
    ];
    PALETTE[(roi_number.unsigned_abs() as usize) % PALETTE.len()].to_vec()
}

fn build_raystation_roi_contours(
    roi: &RayStationRoi,
    slice_z_values: &[f64],
    slice_instance_uids: &[String],
    slice_table_positions: &[Option<f64>],
    slice_refs: &[ExportImageSliceRef],
) -> Vec<ContourEntry> {
    roi.contours
        .iter()
        .filter_map(|contour| {
            if contour.points_mm.len() < 3 || contour.points_mm.len() % 3 != 0 {
                return None;
            }

            let point_count = contour.points_mm.len() / 3;
            if contour.is_closed && point_count < 3 {
                return None;
            }
            let target_z = contour.points_mm.get(2).copied();
            let matched = match_curve_job(
                &CurveJob {
                    roi_index: usize::try_from(roi.roi_number).unwrap_or_default(),
                    curvenum: 0,
                    points: contour.points_mm.clone(),
                    contour_z_raw: target_z,
                    contour_z_converted: target_z,
                    target_z,
                },
                &CurveMatchRequest {
                    jobs: Vec::new(),
                    slice_z_values: slice_z_values.to_vec(),
                    slice_instance_uids: slice_instance_uids.to_vec(),
                    slice_table_positions: slice_table_positions.to_vec(),
                },
            );

            let referenced_sop_class_uid = matched
                .matched_uid
                .as_deref()
                .and_then(|uid| slice_refs.iter().find(|slice| slice.instance_uid == uid))
                .map(|slice| slice.sop_class_uid.trim())
                .filter(|value| !value.is_empty())
                .unwrap_or(CT_IMAGE_SOP_CLASS_UID)
                .to_string();

            Some(ContourEntry {
                geometric_type: if point_count == 1 {
                    "POINT".to_string()
                } else if contour.is_closed {
                    "CLOSED_PLANAR".to_string()
                } else {
                    "OPEN_PLANAR".to_string()
                },
                number_of_points: point_count,
                contour_data: contour
                    .points_mm
                    .iter()
                    .map(|value| value.to_string())
                    .collect(),
                referenced_sop_class_uid,
                referenced_sop_instance_uid: matched.matched_uid,
            })
        })
        .collect()
}

fn raystation_roi_interpreted_type(roi_type: &str) -> String {
    let normalized = roi_type.trim();
    if normalized.eq_ignore_ascii_case("external") {
        return "EXTERNAL".to_string();
    }
    if normalized.eq_ignore_ascii_case("marker") || normalized.eq_ignore_ascii_case("point") {
        return "MARKER".to_string();
    }
    if normalized.eq_ignore_ascii_case("control") {
        return "CONTROL".to_string();
    }
    if normalized.eq_ignore_ascii_case("avoidance") {
        return "AVOIDANCE".to_string();
    }
    if normalized.eq_ignore_ascii_case("cavity") {
        return "CAVITY".to_string();
    }
    if normalized.eq_ignore_ascii_case("support") {
        return "SUPPORT".to_string();
    }

    let uppercase = normalized.to_ascii_uppercase();
    match uppercase.as_str() {
        "ORGAN" => "ORGAN".to_string(),
        "PTV" | "CTV" | "GTV" | "TREATED_VOLUME" | "IRRAD_VOLUME" => uppercase,
        _ if uppercase.is_empty() => "ORGAN".to_string(),
        _ => "ORGAN".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pms_raystation::model::{RayStationRoi, RayStationRoiContour};

    #[test]
    fn raystation_contour_preserves_matched_mr_sop_class_uid() {
        let roi = RayStationRoi {
            roi_number: 1,
            contours: vec![RayStationRoiContour {
                points_mm: vec![0.0, 0.0, 5.0, 1.0, 0.0, 5.0, 1.0, 1.0, 5.0],
                is_closed: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        let contours = build_raystation_roi_contours(
            &roi,
            &[5.0],
            &["1.2.3.4".to_string()],
            &[Some(0.5)],
            &[ExportImageSliceRef {
                sop_class_uid: "1.2.840.10008.5.1.4.1.1.4".to_string(),
                instance_uid: "1.2.3.4".to_string(),
                table_position: Some(0.5),
            }],
        );

        assert_eq!(contours.len(), 1);
        assert_eq!(
            contours[0].referenced_sop_class_uid,
            "1.2.840.10008.5.1.4.1.1.4"
        );
    }

    #[test]
    fn raystation_omits_degenerate_closed_two_point_contours() {
        let roi = RayStationRoi {
            roi_number: 1,
            contours: vec![
                RayStationRoiContour {
                    points_mm: vec![0.0, 0.0, 5.0, 1.0, 0.0, 5.0],
                    is_closed: true,
                    ..Default::default()
                },
                RayStationRoiContour {
                    points_mm: vec![0.0, 1.0, 5.0, 1.0, 1.0, 5.0],
                    is_closed: false,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        let contours = build_raystation_roi_contours(
            &roi,
            &[5.0],
            &["1.2.3.4".to_string()],
            &[Some(0.5)],
            &[ExportImageSliceRef {
                sop_class_uid: CT_IMAGE_SOP_CLASS_UID.to_string(),
                instance_uid: "1.2.3.4".to_string(),
                table_position: Some(0.5),
            }],
        );

        assert_eq!(contours.len(), 1);
        assert_eq!(contours[0].geometric_type, "OPEN_PLANAR");
        assert_eq!(contours[0].number_of_points, 2);
    }

    #[test]
    fn raystation_roi_colors_are_stable_and_not_all_red() {
        assert_eq!(raystation_roi_display_color(2), vec![155, 211, 106]);
        assert_eq!(raystation_roi_display_color(8), vec![155, 211, 106]);
        assert_ne!(
            raystation_roi_display_color(2),
            raystation_roi_display_color(3)
        );
        assert_ne!(raystation_roi_display_color(2), vec![255, 0, 0]);
    }
}
