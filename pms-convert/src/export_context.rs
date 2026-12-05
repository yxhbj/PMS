use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use pms_core::patient::PatientMeta;
use pms_dicom::{
    BeamInput, ControlPointInput, LeafPair, PhotonEnergy, PointEntry, PrepareRtDoseRequest,
    PrepareRtPlanRequest, Prescription, WriteRtDoseRequest, WriteRtPlanRequest,
};
use pms_raystation::archive::RayStationPlanHeader;
use pms_raystation::model::{
    RayStationBeam, RayStationCaseMetadata, RayStationContourDecodeMode, RayStationControlPoint,
    RayStationDoseGrid, RayStationDoseValues, RayStationExamination, RayStationImageStack,
    RayStationMlcGeometry, RayStationRoi, RayStationSqlitePatient, RayStationTreatmentPlan,
};
use pms_raystation::payload_io::read_case_metadata_summary;
use serde_json::Value as JsonValue;
use time::{format_description::well_known::Iso8601, Date, Month, OffsetDateTime, Time, UtcOffset};

use crate::conversion_outcome::{ConversionIssue, IssueCategory};
use crate::export_model::{
    ExportBeamInput, ExportCaseContext, ExportControlPointInput, ExportDoseGridInput,
    ExportImageInput, ExportImageLookupEntry, ExportImageSliceRef, ExportMachineInput,
    ExportMachineLeafPair, ExportPlanInput, ExportPrescriptionInput, ExportTrialInput,
};
use crate::raystation_image::{
    raystation_image_export_decode_blockers, raystation_image_source_dicom_metadata,
};
use crate::raystation_registration_export::build_raystation_spatial_registration_export_plan;
use crate::uids::generate_deterministic_uid;

const RAYSTATION_UID_PREFIX: &str = "1.2.826.0.1.3680043.10.202.";

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct RayStationPatientContext {
    pub case: ExportCaseContext,
    pub images: Vec<RayStationImageContext>,
    pub plans: Vec<RayStationPlanContext>,
    pub metadata: RayStationCaseMetadata,
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct RayStationImageContext {
    pub image_set_id: String,
    pub examination_name: Option<String>,
    pub study_date: String,
    pub study_time: String,
    pub export_input: ExportImageInput,
    pub image_stack: RayStationImageStack,
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct RayStationPlanContext {
    pub plan_id: String,
    pub primary_image_set_id: String,
    pub export_input: ExportPlanInput,
    pub treatment_plan: RayStationTreatmentPlan,
    pub rois: Vec<RayStationRoi>,
}

#[derive(Debug)]
pub struct RayStationRtDoseExportRequest {
    pub write_request: WriteRtDoseRequest,
    pub preordered_values_f64: Vec<f64>,
}

#[derive(Debug)]
pub struct RayStationRtPlanExportRequest {
    pub write_request: WriteRtPlanRequest,
}

pub fn describe_raystation_plan_dose_selection(archive_path: &Path) -> Result<Vec<String>, String> {
    let context = RayStationPatientContext::load(archive_path)?;
    let mut lines = vec![format!(
        "RayStation plan dose selection {}",
        archive_path.display()
    )];

    for plan in &context.plans {
        let radiation_set_id = plan.treatment_plan.radiation_set_id;
        let plan_name = if plan.export_input.plan_name.trim().is_empty() {
            plan.plan_id.clone()
        } else {
            plan.export_input.plan_name.clone()
        };
        lines.push(format!(
            "plan={} plan_id={} radiation_set_id={}",
            plan_name,
            plan.plan_id,
            render_optional_i64(radiation_set_id)
        ));

        let Some((source_dose_grid, decoded_values)) = radiation_set_id
            .and_then(|value| {
                context
                    .metadata
                    .dose_payload_candidate_for_radiation_set(value)
            })
            .or_else(|| context.metadata.single_complete_dose_payload_candidate())
        else {
            lines.push("  selection=none".to_string());
            continue;
        };

        let linked_distribution_id = decoded_values
            .linked_dose_distribution_id
            .or(source_dose_grid.linked_dose_distribution_id);
        let preordered_values_f64 = prepare_raystation_dose_values_for_dicom(
            &decoded_values.decoded_f64_values,
            [
                usize::try_from(
                    source_dose_grid
                        .dimensions
                        .first()
                        .copied()
                        .unwrap_or_default(),
                )
                .unwrap_or(0),
                usize::try_from(
                    source_dose_grid
                        .dimensions
                        .get(1)
                        .copied()
                        .unwrap_or_default(),
                )
                .unwrap_or(0),
                usize::try_from(
                    source_dose_grid
                        .dimensions
                        .get(2)
                        .copied()
                        .unwrap_or_default(),
                )
                .unwrap_or(0),
            ],
            &context.metadata.archive.application_version,
        )?;

        lines.push(format!(
            "  selected distribution_id={} grid_id={} dose_values_id={} dims={} spacing_cm={} origin_cm={}",
            render_optional_i64(linked_distribution_id),
            source_dose_grid.id,
            decoded_values.id,
            render_i64_triplet(&source_dose_grid.dimensions),
            render_f64_triplet(&source_dose_grid.voxel_size_mm),
            render_f64_triplet(&source_dose_grid.corner_mm)
        ));
        lines.push(format!(
            "  source payload bytes={} decoded={} snappy={} stats={}",
            decoded_values.payload_size_bytes,
            decoded_values.decoded_f64_count,
            decoded_values.uses_snappy,
            summarize_f64_values(&decoded_values.decoded_f64_values)
        ));
        lines.push(format!(
            "  reordered stats={} frames={}",
            summarize_f64_values(&preordered_values_f64),
            summarize_preordered_frames(
                &preordered_values_f64,
                [
                    usize::try_from(
                        source_dose_grid
                            .dimensions
                            .first()
                            .copied()
                            .unwrap_or_default()
                    )
                    .unwrap_or(0),
                    usize::try_from(
                        source_dose_grid
                            .dimensions
                            .get(1)
                            .copied()
                            .unwrap_or_default()
                    )
                    .unwrap_or(0),
                    usize::try_from(
                        source_dose_grid
                            .dimensions
                            .get(2)
                            .copied()
                            .unwrap_or_default()
                    )
                    .unwrap_or(0),
                ]
            )
        ));
    }

    Ok(lines)
}

impl RayStationPatientContext {
    pub fn load(archive_path: &Path) -> Result<Self, String> {
        let metadata = read_case_metadata_summary(archive_path)?.ok_or_else(|| {
            format!(
                "{} is not a recognized RayStation archive.",
                archive_path.display()
            )
        })?;

        let patient_meta = raystation_patient_meta(&metadata);
        let mut images = metadata
            .image_stacks
            .iter()
            .enumerate()
            .map(|(index, image_stack)| {
                load_raystation_image_context(
                    archive_path,
                    index,
                    image_stack,
                    &metadata.examinations,
                    &metadata.patient,
                )
            })
            .collect::<Vec<_>>();
        let plans = metadata
            .treatment_plans
            .iter()
            .enumerate()
            .map(|(index, plan)| {
                let primary_image_context = raystation_primary_image_for_plan(plan, &images);
                let primary_image_set_id = primary_image_context
                    .map(|image| image.image_set_id.clone())
                    .unwrap_or_default();
                let source_dose_grid = plan
                    .radiation_set_id
                    .and_then(|radiation_set_id| {
                        metadata
                            .dose_payload_candidate_for_radiation_set(radiation_set_id)
                            .map(|(dose_grid, _)| dose_grid)
                    })
                    .or_else(|| raystation_single_source_dose_grid(&metadata));
                let primary_image = primary_image_context.map(|image| &image.image_stack);
                load_raystation_plan_context(
                    index,
                    plan,
                    &metadata,
                    &primary_image_set_id,
                    primary_image,
                    source_dose_grid,
                )
            })
            .collect::<Vec<_>>();

        if images.len() == 1 {
            if let Some(frame_of_reference_uid) = raystation_primary_frame_of_reference_uid(&plans)
            {
                if images[0]
                    .export_input
                    .frame_of_reference_uid
                    .trim()
                    .is_empty()
                {
                    images[0].export_input.frame_of_reference_uid = frame_of_reference_uid;
                }
            }
        }

        let case = ExportCaseContext {
            patient_dir: archive_path.to_path_buf(),
            patient_meta,
            image_set_ids: images
                .iter()
                .map(|image| image.image_set_id.clone())
                .collect(),
            transform_image_set_ids: Vec::new(),
            images: images
                .iter()
                .map(|image| crate::export_model::ExportCaseImage {
                    image_set_id: image.image_set_id.clone(),
                })
                .collect(),
            plans: plans
                .iter()
                .map(|plan| crate::export_model::ExportCasePlan {
                    plan_id: plan.plan_id.clone(),
                    primary_image_set_id: plan.primary_image_set_id.clone(),
                    trial_names: plan.export_input.trial_names.clone(),
                })
                .collect(),
        };

        Ok(Self {
            case,
            images,
            plans,
            metadata,
        })
    }

    #[allow(dead_code)]
    pub fn patient_meta(&self) -> &PatientMeta {
        self.case.patient_meta()
    }

    #[allow(dead_code)]
    pub fn image_by_id(&self, image_set_id: &str) -> Option<&RayStationImageContext> {
        self.images
            .iter()
            .find(|image| image.image_set_id == image_set_id)
    }

    #[allow(dead_code)]
    pub fn plan_by_id(&self, plan_id: &str) -> Option<&RayStationPlanContext> {
        self.plans.iter().find(|plan| plan.plan_id == plan_id)
    }

    pub fn build_plan_rtplan_export_request(
        &self,
        plan_id: &str,
        output_dir: &Path,
    ) -> Result<Option<RayStationRtPlanExportRequest>, String> {
        let plan = self
            .plan_by_id(plan_id)
            .ok_or_else(|| format!("RayStation plan {} not found in stable context", plan_id))?;
        let image = self
            .image_by_id(&plan.primary_image_set_id)
            .ok_or_else(|| {
                format!(
                    "RayStation primary image {} not found for plan {}",
                    plan.primary_image_set_id, plan_id
                )
            })?;
        if !raystation_rtplan_blockers(plan, Some(image)).is_empty() {
            return Ok(None);
        }
        let Some(trial) = plan.export_input.trials.first() else {
            return Ok(None);
        };

        let patient_position = non_empty_string(&[
            image.export_input.patient_position.clone(),
            plan.export_input
                .patient_position
                .clone()
                .unwrap_or_default(),
            plan.export_input.patient_setup_position.clone(),
            "HFS".to_string(),
        ]);
        let trial_label = if trial.name.trim().is_empty() {
            plan.export_input.plan_name.clone()
        } else {
            trial.name.clone()
        };
        let uids = raystation_plan_export_uids(self, plan);
        let output_file = output_dir.join(format!("RP.{}.dcm", uids.plan_instance_uid));
        let patient_id = non_empty_string(&[
            self.patient_meta().record_number().to_string(),
            self.patient_meta().canonical_patient_id().to_string(),
        ]);
        let study_id = if image.export_input.study_id.trim().is_empty() {
            patient_id.clone()
        } else {
            image.export_input.study_id.clone()
        };
        let instance_creation_date = current_date_yyyymmdd();
        let study_date = if image.study_date.trim().is_empty() {
            instance_creation_date.clone()
        } else {
            image.study_date.clone()
        };
        let study_time = if image.study_time.trim().is_empty() {
            "000000".to_string()
        } else {
            image.study_time.clone()
        };
        let archive_plan =
            self.metadata.archive.plans.iter().find(|candidate| {
                candidate.display_name.trim() == plan.export_input.plan_name.trim()
            });
        let (rtplan_date, rtplan_time) = archive_plan
            .map(|header| raystation_dicom_datetime(&header.last_modified))
            .unwrap_or_default();
        let approval_status = archive_plan
            .map(raystation_dicom_approval_status)
            .unwrap_or_default();
        let rtplan_intent = raystation_dicom_plan_intent(&plan.treatment_plan)?;

        Ok(Some(RayStationRtPlanExportRequest {
            write_request: WriteRtPlanRequest {
                output_file: output_file.to_string_lossy().to_string(),
                plan_instance_uid: uids.plan_instance_uid,
                struct_instance_uid: uids.struct_instance_uid,
                instance_creation_date,
                study_date,
                study_time,
                rtplan_date,
                rtplan_time,
                operators_name: plan.treatment_plan.planned_by.clone(),
                approval_status,
                rtplan_intent,
                software_versions: plan.export_input.software_versions.clone(),
                physicians_of_record: self.patient_meta().physicians_of_record(),
                patient_name: self.patient_meta().dicom_person_name(),
                patient_id,
                patient_birth_date: self.patient_meta().normalized_birth_date(),
                patient_sex: self.patient_meta().dicom_sex(),
                study_id,
                study_instance_uid: image.export_input.study_instance_uid.clone(),
                frame_of_reference_uid: image.export_input.frame_of_reference_uid.clone(),
                rtplan_label: trial_label,
                rtplan_name: plan.export_input.plan_name.clone(),
                rtplan_description: plan.treatment_plan.comments.clone(),
                prepare_request: raystation_rtplan_prepare_request(plan, trial, &patient_position),
            },
        }))
    }

    /// Explain an unavailable request without equating failed decoding with source absence.
    pub fn unavailable_plan_rtdose_issue(&self, plan: &RayStationPlanContext) -> ConversionIssue {
        let (category, reason) =
            if raystation_plan_dose_source_is_absent(&self.metadata, &plan.treatment_plan) {
                (
                    IssueCategory::SourceMissing,
                    "no source dose-value records are associated with this plan".to_string(),
                )
            } else {
                let blockers = match plan.export_input.trials.first() {
                    Some(trial) => raystation_plan_rtdose_blockers(
                        self,
                        plan,
                        self.image_by_id(&plan.primary_image_set_id),
                        trial,
                    ),
                    None => vec!["no projected trial is available for dose export".to_string()],
                };
                (
                    IssueCategory::ConversionError,
                    if blockers.is_empty() {
                        "dose export request could not be prepared".to_string()
                    } else {
                        blockers.join("; ")
                    },
                )
            };
        ConversionIssue::new(
            "RTDOSE",
            category,
            format!("{}: {}", plan.export_input.plan_name, reason),
        )
    }

    pub fn build_plan_rtdose_export_request(
        &self,
        plan_id: &str,
        output_dir: &Path,
    ) -> Result<Option<RayStationRtDoseExportRequest>, String> {
        let plan = self
            .plan_by_id(plan_id)
            .ok_or_else(|| format!("RayStation plan {} not found in stable context", plan_id))?;
        let image = self
            .image_by_id(&plan.primary_image_set_id)
            .ok_or_else(|| {
                format!(
                    "RayStation primary image {} not found for plan {}",
                    plan.primary_image_set_id, plan_id
                )
            })?;
        let Some(trial) = plan.export_input.trials.first() else {
            return Ok(None);
        };
        if !raystation_plan_rtdose_blockers(self, plan, Some(image), trial).is_empty() {
            return Ok(None);
        }
        let plan_dose_candidate = raystation_plan_dose_payload_candidate(self, plan);
        let Some((source_dose_grid, decoded_values)) = plan_dose_candidate else {
            return Ok(None);
        };

        if raystation_export_dose_grid_from_source(source_dose_grid) != trial.dose_grid {
            return Ok(None);
        }

        let patient_position = non_empty_string(&[
            image.export_input.patient_position.clone(),
            plan.export_input
                .patient_position
                .clone()
                .unwrap_or_default(),
            plan.export_input.patient_setup_position.clone(),
            "HFS".to_string(),
        ]);
        let patient_entropy = non_empty_string(&[
            self.patient_meta().record_number().to_string(),
            self.patient_meta().canonical_patient_id().to_string(),
            self.metadata.patient_label(),
        ]);
        let trial_label = if trial.name.trim().is_empty() {
            plan.export_input.plan_name.clone()
        } else {
            trial.name.clone()
        };
        let plan_instance_uid = raystation_plan_export_uids(self, plan).plan_instance_uid;
        let struct_instance_uid = raystation_plan_export_uids(self, plan).struct_instance_uid;
        let dose_instance_uid = generate_deterministic_uid(
            RAYSTATION_UID_PREFIX,
            "7",
            &[
                patient_entropy.clone(),
                plan.plan_id.clone(),
                plan.export_input.plan_name.clone(),
                trial_label,
                "rtdose".to_string(),
            ],
        );
        let output_file = output_dir.join(format!("RD.{}.dcm", dose_instance_uid));
        let pixel_data_output_path =
            output_dir.join(format!(".RD.{}.dcm.pixels.bin", dose_instance_uid));
        let (image_position_patient, image_orientation_patient) = raystation_rtdose_image_geometry(
            &trial.dose_grid,
            &patient_position,
            &self.metadata.archive.application_version,
        )?;
        let patient_id = non_empty_string(&[
            self.patient_meta().record_number().to_string(),
            self.patient_meta().canonical_patient_id().to_string(),
        ]);
        let study_id = if image.export_input.study_id.trim().is_empty() {
            patient_id.clone()
        } else {
            image.export_input.study_id.clone()
        };
        let instance_creation_date = current_date_yyyymmdd();
        let study_date = if image.study_date.trim().is_empty() {
            instance_creation_date.clone()
        } else {
            image.study_date.clone()
        };
        let study_time = if image.study_time.trim().is_empty() {
            "000000".to_string()
        } else {
            image.study_time.clone()
        };
        let number_of_fractions = trial
            .prescriptions
            .first()
            .map(|prescription| prescription.number_of_fractions)
            .filter(|value| value.is_finite() && *value > 0.0)
            .unwrap_or(1.0);
        let preordered_values_f64 = prepare_raystation_dose_values_for_dicom(
            &decoded_values.decoded_f64_values,
            trial.dose_grid.dimensions,
            &self.metadata.archive.application_version,
        )?
        .into_iter()
        .map(|fraction_dose_cgy| fraction_dose_cgy * number_of_fractions / 100.0)
        .collect();

        Ok(Some(RayStationRtDoseExportRequest {
            write_request: WriteRtDoseRequest {
                output_file: output_file.to_string_lossy().to_string(),
                dose_instance_uid,
                instance_creation_date,
                study_date,
                study_time,
                manufacturer_model_name: plan.export_input.manufacturer_model_name.clone(),
                software_versions: plan.export_input.software_versions.clone(),
                physicians_of_record: self.patient_meta().physicians_of_record(),
                patient_name: self.patient_meta().dicom_person_name(),
                patient_birth_date: self.patient_meta().normalized_birth_date(),
                patient_id,
                patient_sex: self.patient_meta().dicom_sex(),
                slice_thickness: trial.dose_grid.spacing_mm[2],
                study_instance_uid: image.export_input.study_instance_uid.clone(),
                frame_of_reference_uid: image.export_input.frame_of_reference_uid.clone(),
                study_id,
                image_position_patient: image_position_patient.clone(),
                image_orientation_patient: image_orientation_patient.clone(),
                prepare_request: PrepareRtDoseRequest {
                    patient_position,
                    internal_anchor_mode: false,
                    image_orientation_patient_override: Some(image_orientation_patient),
                    referenced_rtplan_sop_instance_uid: plan_instance_uid,
                    referenced_struct_sop_instance_uid: Some(struct_instance_uid),
                    dose_summation_type: raystation_preordered_dose_summation_type().to_string(),
                    tissue_heterogeneity_correction: String::new(),
                    fraction_group_number: Some(1),
                    dimensions: trial.dose_grid.dimensions,
                    spacing_mm: trial.dose_grid.spacing_mm,
                    image_position_patient: vec3_to_array(&image_position_patient),
                    dose_grid_origin_cm: trial.dose_grid.origin_cm,
                    dose_grid_spacing_cm: trial.dose_grid.spacing_cm,
                    pixel_data_output_path: pixel_data_output_path.to_string_lossy().to_string(),
                    trial_prescription_dose: None,
                    trial_prescription_percent: None,
                    beams: Vec::new(),
                },
            },
            preordered_values_f64,
        }))
    }

    /// Build one RTDOSE export request per delivered fraction of a
    /// dose-tracking plan. Per-fraction doses are the fraction-numbered
    /// dose-on-examination distributions that carry no deformable-registration
    /// link; each is exported with `DoseSummationType = FRACTION` and no
    /// fraction-count scaling (the source already stores the per-fraction
    /// dose).
    pub fn build_plan_fraction_rtdose_export_requests(
        &self,
        plan_id: &str,
        output_dir: &Path,
    ) -> Result<Vec<RayStationRtDoseExportRequest>, String> {
        let plan = self
            .plan_by_id(plan_id)
            .ok_or_else(|| format!("RayStation plan {} not found in stable context", plan_id))?;
        let image = self
            .image_by_id(&plan.primary_image_set_id)
            .ok_or_else(|| {
                format!(
                    "RayStation primary image {} not found for plan {}",
                    plan.primary_image_set_id, plan_id
                )
            })?;
        let Some(radiation_set_id) = plan.treatment_plan.radiation_set_id else {
            return Ok(Vec::new());
        };
        let candidates = self.metadata.per_fraction_dose_candidates(radiation_set_id);
        if candidates.is_empty() {
            return Ok(Vec::new());
        }

        let plan_instance_uid = raystation_plan_export_uids(self, plan).plan_instance_uid;
        let patient_position = non_empty_string(&[
            image.export_input.patient_position.clone(),
            plan.export_input
                .patient_position
                .clone()
                .unwrap_or_default(),
            plan.export_input.patient_setup_position.clone(),
            "HFS".to_string(),
        ]);
        let patient_id = non_empty_string(&[
            self.patient_meta().record_number().to_string(),
            self.patient_meta().canonical_patient_id().to_string(),
        ]);
        let study_id = if image.export_input.study_id.trim().is_empty() {
            patient_id.clone()
        } else {
            image.export_input.study_id.clone()
        };
        let instance_creation_date = current_date_yyyymmdd();
        let study_date = if image.study_date.trim().is_empty() {
            instance_creation_date.clone()
        } else {
            image.study_date.clone()
        };
        let study_time = if image.study_time.trim().is_empty() {
            "000000".to_string()
        } else {
            image.study_time.clone()
        };
        let patient_entropy = non_empty_string(&[
            self.patient_meta().record_number().to_string(),
            self.patient_meta().canonical_patient_id().to_string(),
            self.metadata.patient_label(),
        ]);

        let mut requests = Vec::new();
        for (fraction_number, grid, dose_values) in candidates {
            let dose_grid = raystation_export_dose_grid_from_source(grid);
            let (image_position_patient, image_orientation_patient) =
                raystation_rtdose_image_geometry(
                    &dose_grid,
                    &patient_position,
                    &self.metadata.archive.application_version,
                )?;
            let dose_instance_uid = generate_deterministic_uid(
                RAYSTATION_UID_PREFIX,
                "7",
                &[
                    patient_entropy.clone(),
                    plan.plan_id.clone(),
                    plan.export_input.plan_name.clone(),
                    fraction_number.to_string(),
                    "fraction-rtdose".to_string(),
                ],
            );
            let output_file = output_dir.join(format!("RD.{}.dcm", dose_instance_uid));
            let pixel_data_output_path =
                output_dir.join(format!(".RD.{}.dcm.pixels.bin", dose_instance_uid));
            let preordered_values_f64 = prepare_raystation_dose_values_for_dicom(
                &dose_values.decoded_f64_values,
                dose_grid.dimensions,
                &self.metadata.archive.application_version,
            )?
            .into_iter()
            .map(|fraction_dose_cgy| fraction_dose_cgy / 100.0)
            .collect();

            requests.push(RayStationRtDoseExportRequest {
                write_request: WriteRtDoseRequest {
                    output_file: output_file.to_string_lossy().to_string(),
                    dose_instance_uid,
                    instance_creation_date: instance_creation_date.clone(),
                    study_date: study_date.clone(),
                    study_time: study_time.clone(),
                    manufacturer_model_name: plan.export_input.manufacturer_model_name.clone(),
                    software_versions: plan.export_input.software_versions.clone(),
                    physicians_of_record: self.patient_meta().physicians_of_record(),
                    patient_name: self.patient_meta().dicom_person_name(),
                    patient_birth_date: self.patient_meta().normalized_birth_date(),
                    patient_id: patient_id.clone(),
                    patient_sex: self.patient_meta().dicom_sex(),
                    slice_thickness: dose_grid.spacing_mm[2],
                    study_instance_uid: image.export_input.study_instance_uid.clone(),
                    frame_of_reference_uid: image.export_input.frame_of_reference_uid.clone(),
                    study_id: study_id.clone(),
                    image_position_patient: image_position_patient.clone(),
                    image_orientation_patient: image_orientation_patient.clone(),
                    prepare_request: PrepareRtDoseRequest {
                        patient_position: patient_position.clone(),
                        internal_anchor_mode: false,
                        image_orientation_patient_override: Some(image_orientation_patient),
                        referenced_rtplan_sop_instance_uid: plan_instance_uid.clone(),
                        referenced_struct_sop_instance_uid: Some(
                            raystation_plan_export_uids(self, plan).struct_instance_uid,
                        ),
                        dose_summation_type: "FRACTION".to_string(),
                        tissue_heterogeneity_correction: String::new(),
                        fraction_group_number: Some(fraction_number),
                        dimensions: dose_grid.dimensions,
                        spacing_mm: dose_grid.spacing_mm,
                        image_position_patient: vec3_to_array(&image_position_patient),
                        dose_grid_origin_cm: dose_grid.origin_cm,
                        dose_grid_spacing_cm: dose_grid.spacing_cm,
                        pixel_data_output_path: pixel_data_output_path
                            .to_string_lossy()
                            .to_string(),
                        trial_prescription_dose: None,
                        trial_prescription_percent: None,
                        beams: Vec::new(),
                    },
                },
                preordered_values_f64,
            });
        }
        Ok(requests)
    }
}

pub fn reorder_raystation_dose_values_for_dicom(
    source_values: &[f64],
    dimensions: [usize; 3],
) -> Result<Vec<f64>, String> {
    let [dim_x, dim_y, dim_z] = dimensions;
    let expected_count = dim_x.saturating_mul(dim_y).saturating_mul(dim_z);
    if source_values.len() != expected_count {
        return Err(format!(
            "RayStation dose grid size mismatch: expected {} voxels but got {}.",
            expected_count,
            source_values.len()
        ));
    }
    if expected_count == 0 {
        return Ok(Vec::new());
    }

    let mut reordered = vec![0.0; expected_count];
    for x in 0..dim_x {
        for y in 0..dim_y {
            for z in 0..dim_z {
                let source_index = z + dim_z * (y + dim_y * x);
                let target_index = x + dim_x * (y + dim_y * z);
                reordered[target_index] = source_values[source_index];
            }
        }
    }

    Ok(reordered)
}

pub fn prepare_raystation_dose_values_for_dicom(
    source_values: &[f64],
    dimensions: [usize; 3],
    application_version: &str,
) -> Result<Vec<f64>, String> {
    let expected_count = dimensions
        .into_iter()
        .try_fold(1usize, |total, dimension| total.checked_mul(dimension))
        .ok_or_else(|| "RayStation dose grid voxel count overflow".to_string())?;
    if source_values.len() != expected_count {
        return Err(format!(
            "RayStation dose grid size mismatch: expected {} voxels but got {}.",
            expected_count,
            source_values.len()
        ));
    }
    if application_version.trim() == "3.99.0.2" {
        return Ok(source_values.to_vec());
    }
    if application_version.trim().starts_with("2.5.") {
        // Legacy 2.x archives store dose as a raw x-fastest f32 array (the
        // DICOM-preordered layout), so no reorder is required.
        return Ok(source_values.to_vec());
    }
    if application_version.trim().starts_with("4.0.")
        || application_version.trim().starts_with("4.7.")
    {
        return reorder_raystation_dose_values_for_dicom(source_values, dimensions);
    }
    Err(raystation_dose_voxel_order_blocker(application_version))
}

fn raystation_dose_voxel_order_blocker(application_version: &str) -> String {
    format!(
        "RayStation {} dose voxel order is not validated; supported dose layouts are 2.5.x, 3.99.0.2, 4.0.x, and validated 4.7.x",
        application_version.trim()
    )
}

fn raystation_dose_voxel_order_is_supported(application_version: &str) -> bool {
    application_version.trim() == "3.99.0.2"
        || application_version.trim().starts_with("2.5.")
        || application_version.trim().starts_with("4.0.")
        || application_version.trim().starts_with("4.7.")
}

fn summarize_f64_values(values: &[f64]) -> String {
    if values.is_empty() {
        return "empty".to_string();
    }

    let mut min_value = f64::INFINITY;
    let mut max_value = f64::NEG_INFINITY;
    let mut non_zero_count = 0usize;
    for value in values {
        min_value = min_value.min(*value);
        max_value = max_value.max(*value);
        if *value != 0.0 {
            non_zero_count += 1;
        }
    }

    let head = values
        .iter()
        .take(4)
        .map(|value| format_float(*value))
        .collect::<Vec<_>>()
        .join(",");
    let tail = values
        .iter()
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .map(|value| format_float(*value))
        .collect::<Vec<_>>()
        .join(",");

    format!(
        "count={} nonzero={} min={} max={} head=[{}] tail=[{}]",
        values.len(),
        non_zero_count,
        format_float(min_value),
        format_float(max_value),
        head,
        tail
    )
}

fn summarize_preordered_frames(values: &[f64], dimensions: [usize; 3]) -> String {
    let [dim_x, dim_y, dim_z] = dimensions;
    if dim_x == 0 || dim_y == 0 || dim_z == 0 {
        return "invalid-dimensions".to_string();
    }
    let frame_size = dim_x.saturating_mul(dim_y);
    if frame_size == 0 || values.len() != frame_size.saturating_mul(dim_z) {
        return "unavailable".to_string();
    }

    let mut first_non_zero = None;
    let mut last_non_zero = None;
    let frame_global_max = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let significant_threshold = if frame_global_max.is_finite() && frame_global_max > 0.0 {
        frame_global_max * 1e-4
    } else {
        0.0
    };
    let mut first_significant = None;
    let mut last_significant = None;
    let mut top_frames = Vec::new();
    for frame_index in 0..dim_z {
        let start = frame_index.saturating_mul(frame_size);
        let end = start + frame_size;
        let frame = &values[start..end];
        let mut frame_max = f64::NEG_INFINITY;
        let mut non_zero = 0usize;
        let mut significant_non_zero = 0usize;
        for value in frame {
            frame_max = frame_max.max(*value);
            if *value != 0.0 {
                non_zero += 1;
            }
            if value.abs() >= significant_threshold && *value != 0.0 {
                significant_non_zero += 1;
            }
        }
        if non_zero > 0 {
            if first_non_zero.is_none() {
                first_non_zero = Some(frame_index);
            }
            last_non_zero = Some(frame_index);
        }
        if significant_non_zero > 0 {
            if first_significant.is_none() {
                first_significant = Some(frame_index);
            }
            last_significant = Some(frame_index);
        }
        top_frames.push((frame_max, frame_index, non_zero, significant_non_zero));
    }

    top_frames.sort_by(|left, right| {
        right
            .0
            .total_cmp(&left.0)
            .then_with(|| left.1.cmp(&right.1))
    });
    let top_summary = top_frames
        .iter()
        .take(4)
        .map(|(frame_max, frame_index, non_zero, significant_non_zero)| {
            format!(
                "{}[max={},nonzero={},significant={}]",
                frame_index,
                format_float(*frame_max),
                non_zero,
                significant_non_zero
            )
        })
        .collect::<Vec<_>>()
        .join(", ");

    format!(
        "active_range={} significant_range={} significant_threshold={} top_frames={}",
        match (first_non_zero, last_non_zero) {
            (Some(first), Some(last)) => format!("{}..{}", first, last),
            _ => "none".to_string(),
        },
        match (first_significant, last_significant) {
            (Some(first), Some(last)) => format!("{}..{}", first, last),
            _ => "none".to_string(),
        },
        format_float(significant_threshold),
        top_summary
    )
}

fn render_optional_i64(value: Option<i64>) -> String {
    value
        .map(|item| item.to_string())
        .unwrap_or_else(|| "n/a".to_string())
}

fn render_i64_triplet(values: &[i64]) -> String {
    values
        .iter()
        .map(|value| value.to_string())
        .collect::<Vec<_>>()
        .join(",")
}

fn render_f64_triplet(values: &[f64]) -> String {
    values
        .iter()
        .map(|value| format_float(*value))
        .collect::<Vec<_>>()
        .join(",")
}

fn format_float(value: f64) -> String {
    if value == 0.0 {
        return "0".to_string();
    }
    let abs = value.abs();
    if abs >= 0.001 && abs < 1000.0 {
        format!("{:.6}", value)
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string()
    } else {
        format!("{:.6e}", value)
    }
}

fn raystation_primary_frame_of_reference_uid(plans: &[RayStationPlanContext]) -> Option<String> {
    plans
        .iter()
        .map(|plan| plan.treatment_plan.frame_of_reference.trim())
        .find(|value| !value.is_empty())
        .map(|value| value.to_string())
}

pub fn write_raystation_export_summary(
    dest: &Path,
    context: &RayStationPatientContext,
) -> Result<PathBuf, String> {
    fs::create_dir_all(dest).map_err(|error| {
        format!(
            "Failed to create RayStation output dir {}: {}",
            dest.display(),
            error
        )
    })?;

    let image_blockers = context
        .images
        .iter()
        .map(|image| raystation_image_export_blockers(context.case.patient_dir(), image))
        .collect::<Vec<_>>();
    let image_ready_count = image_blockers
        .iter()
        .filter(|blockers| blockers.is_empty())
        .count();
    let rtplan_ready_count = context
        .plans
        .iter()
        .filter(|plan| {
            let primary_image = context
                .images
                .iter()
                .find(|image| image.image_set_id == plan.primary_image_set_id);
            raystation_rtplan_blockers(plan, primary_image).is_empty()
        })
        .count();
    let rtstruct_ready_count = context
        .plans
        .iter()
        .filter(|plan| {
            let primary_image = context
                .images
                .iter()
                .find(|image| image.image_set_id == plan.primary_image_set_id);
            raystation_rtstruct_blockers(plan, primary_image).is_empty()
        })
        .count();
    let rtdose_ready_count = context
        .plans
        .iter()
        .flat_map(|plan| {
            let primary_image = context
                .images
                .iter()
                .find(|image| image.image_set_id == plan.primary_image_set_id);
            plan.export_input.trials.iter().map(move |trial| {
                raystation_plan_rtdose_blockers(context, plan, primary_image, trial)
            })
        })
        .filter(|blockers| blockers.is_empty())
        .count();
    let registration_plan = build_raystation_spatial_registration_export_plan(context, dest);
    let reg_ready_count = registration_plan.requests.len();
    let export_ready = rtplan_ready_count > 0
        || rtstruct_ready_count > 0
        || rtdose_ready_count > 0
        || reg_ready_count > 0;

    let image_records = context
        .images
        .iter()
        .zip(&image_blockers)
        .map(|(image, image_export_blockers)| {
            serde_json::json!({
                "image_set_id": image.image_set_id,
                "examination_name": image.examination_name,
                "modality": image.export_input.modality,
                "patient_position": image.export_input.patient_position,
                "slice_ref_count": image.export_input.slice_refs.len(),
                "internal_slice_lookup_count": image.export_input.internal_slice_lookup.len(),
                "dicom_slice_lookup_count": image.export_input.dicom_slice_lookup.len(),
                "dimensions": image.image_stack.dimensions,
                "has_pixel_data_payload": image.image_stack.has_pixel_data_payload,
                "pixel_data_payload_size_bytes": image.image_stack.pixel_data_payload_size_bytes,
                "has_dicom_dataset_payload": image.image_stack.has_dicom_dataset_payload,
                "dicom_dataset_payload_size_bytes": image.image_stack.dicom_dataset_payload_size_bytes,
                "image_export_ready": image_export_blockers.is_empty(),
                "image_export_blockers": image_export_blockers,
            })
        })
        .collect::<Vec<_>>();

    let plan_records = context
        .plans
        .iter()
        .map(|plan| {
            let primary_image = context
                .images
                .iter()
                .find(|image| image.image_set_id == plan.primary_image_set_id);
            let rtplan_blockers = raystation_rtplan_blockers(plan, primary_image);
            let rtstruct_blockers = raystation_rtstruct_blockers(plan, primary_image);
            let (
                projected_roi_count,
                projected_roi_with_contours_count,
                projected_roi_contour_count,
                projected_roi_with_source_faithful_contours_count,
                projected_roi_source_faithful_contour_count,
                projected_roi_fallback_contour_count,
            ) =
                raystation_plan_roi_summary_counts(plan);
            let contour_decode_mode_counts = raystation_plan_contour_decode_mode_counts(plan);
            let roi_contour_diagnostics = raystation_plan_roi_contour_diagnostics(plan);
            let trial_records = plan
                .export_input
                .trials
                .iter()
                .map(|trial| {
                    let rtdose_blockers = raystation_plan_rtdose_blockers(context, plan, primary_image, trial);
                    serde_json::json!({
                        "name": trial.name,
                        "prescription_count": trial.prescriptions.len(),
                        "beam_count": trial.beams.len(),
                        "candidate_dose_summation_type": raystation_preordered_dose_summation_type(),
                        "rtdose_export_ready": rtdose_blockers.is_empty(),
                        "rtdose_blockers": rtdose_blockers,
                        "prescription_names": trial.prescriptions.iter().map(|p| p.name.clone()).collect::<Vec<_>>(),
                        "beam_names": trial.beams.iter().map(|b| b.name.clone()).collect::<Vec<_>>(),
                        "beam_numbers": trial.beams.iter().map(|b| b.beam_number).collect::<Vec<_>>(),
                        "beams": trial.beams.iter().map(|beam| {
                            let source_beam = raystation_find_summary_source_beam(beam, &plan.treatment_plan.beams);
                            serde_json::json!({
                                "name": beam.name,
                                "beam_number": beam.beam_number,
                                "machine_name_and_version": beam.machine_name_and_version,
                                "machine_energy_name": beam.machine_energy_name,
                                "source_machine_reference": source_beam.map(|source| serde_json::json!({
                                    "machine_name": source.machine_reference_machine_name,
                                    "version_timestamp": source.machine_reference_version_timestamp,
                                    "commissioning_time": source.machine_reference_commissioning_time,
                                    "energy": source.machine_reference_energy,
                                    "identity_member_name": source.machine_reference_identity_member_name,
                                    "identity_class_name": source.machine_reference_identity_class_name,
                                    "identity_object_id": source.machine_reference_identity_object_id,
                                })).unwrap_or(JsonValue::Null),
                            })
                        }).collect::<Vec<_>>(),
                        "dose_grid_dimensions": trial.dose_grid.dimensions,
                    })
                })
                .collect::<Vec<_>>();
            serde_json::json!({
                "plan_id": plan.plan_id,
                "plan_name": plan.export_input.plan_name,
                "primary_image_set_id": plan.primary_image_set_id,
                "software_versions": plan.export_input.software_versions,
                "rtplan_export_ready": rtplan_blockers.is_empty(),
                "rtplan_blockers": rtplan_blockers,
                "rtstruct_export_ready": rtstruct_blockers.is_empty(),
                "rtstruct_blockers": rtstruct_blockers,
                "projected_roi_count": projected_roi_count,
                "projected_roi_with_contours_count": projected_roi_with_contours_count,
                "projected_roi_contour_count": projected_roi_contour_count,
                "projected_roi_with_source_faithful_contours_count": projected_roi_with_source_faithful_contours_count,
                "projected_roi_source_faithful_contour_count": projected_roi_source_faithful_contour_count,
                "projected_roi_fallback_contour_count": projected_roi_fallback_contour_count,
                "projected_roi_contour_decode_mode_counts": contour_decode_mode_counts,
                "projected_roi_contour_diagnostics": roi_contour_diagnostics,
                "trial_names": plan.export_input.trial_names,
                "treatment_plan_prescription_count": plan.treatment_plan.prescriptions.len(),
                "treatment_plan_beam_count": plan.treatment_plan.beams.len(),
                "trials": trial_records,
            })
        })
        .collect::<Vec<_>>();
    let registration_records = registration_plan
        .requests
        .iter()
        .map(|request| {
            serde_json::json!({
                "name": request.registration_name,
                "source_image_set_id": request.source_image_set_id,
                "registered_image_set_id": request.registered_image_set_id,
                "source_frame_of_reference_uid": request.write_request.source.frame_of_reference_uid,
                "registered_frame_of_reference_uid": request.write_request.registered.frame_of_reference_uid,
                "source_to_registered_matrix_mm": request.write_request.source_to_registered_matrix_mm,
                "reg_export_ready": true,
                "reg_blockers": [],
            })
        })
        .collect::<Vec<_>>();

    let summary = serde_json::json!({
        "archive_path": context.case.patient_dir(),
        "patient_id": context.patient_meta().canonical_patient_id(),
        "patient_label": context.metadata.patient_label(),
        "image_count": context.images.len(),
        "plan_count": context.plans.len(),
        "trial_count": context.plans.iter().map(|plan| plan.export_input.trials.len()).sum::<usize>(),
        "beam_count": context
            .plans
            .iter()
            .flat_map(|plan| plan.export_input.trials.iter())
            .map(|trial| trial.beams.len())
            .sum::<usize>(),
        "image_export_ready_image_count": image_ready_count,
        "single_beam_trial_count": context
            .plans
            .iter()
            .flat_map(|plan| plan.export_input.trials.iter())
            .filter(|trial| trial.beams.len() == 1)
            .count(),
        "rtplan_ready_plan_count": rtplan_ready_count,
        "rtstruct_ready_plan_count": rtstruct_ready_count,
        "rtdose_ready_trial_count": rtdose_ready_count,
        "reg_ready_registration_count": reg_ready_count,
        "reg_blocked_registration_count": registration_plan.blockers.len(),
        "reg_blockers": registration_plan.blockers,
        "dvf_ready_registration_count": registration_plan.deformation_requests.len(),
        "export_ready": export_ready,
        "export_status": "raystation_partial_export",
    });

    let output_path = dest.join("raystation_export_summary.json");
    let document = serde_json::json!({
        "summary": summary,
        "images": image_records,
        "plans": plan_records,
        "registrations": registration_records,
    });
    let payload = serde_json::to_string_pretty(&document)
        .map_err(|error| format!("Failed to encode RayStation export summary JSON: {}", error))?;
    fs::write(&output_path, format!("{}\n", payload))
        .map_err(|error| format!("Failed to write {}: {}", output_path.display(), error))?;
    Ok(output_path)
}

fn raystation_preordered_dose_summation_type() -> &'static str {
    "PLAN"
}

fn raystation_find_summary_source_beam<'a>(
    beam: &ExportBeamInput,
    source_beams: &'a [RayStationBeam],
) -> Option<&'a RayStationBeam> {
    if let Some(beam_number) = beam.beam_number {
        if let Some(source_beam) = source_beams
            .iter()
            .find(|candidate| candidate.beam_number == Some(beam_number))
        {
            return Some(source_beam);
        }
    }

    source_beams
        .iter()
        .find(|candidate| candidate.name.eq_ignore_ascii_case(&beam.name))
}

fn raystation_plan_roi_summary_counts(
    plan: &RayStationPlanContext,
) -> (usize, usize, usize, usize, usize, usize) {
    let roi_count = plan.rois.len();
    let roi_with_contours_count = plan
        .rois
        .iter()
        .filter(|roi| !roi.contours.is_empty())
        .count();
    let contour_count = plan
        .rois
        .iter()
        .map(|roi| roi.contours.len())
        .sum::<usize>();
    let roi_with_source_faithful_contours_count = plan
        .rois
        .iter()
        .filter(|roi| {
            roi.contours.iter().any(|contour| {
                !contour.decode_mode.is_fallback()
                    && contour.decode_mode != RayStationContourDecodeMode::Unknown
            })
        })
        .count();
    let source_faithful_contour_count = plan
        .rois
        .iter()
        .flat_map(|roi| roi.contours.iter())
        .filter(|contour| {
            !contour.decode_mode.is_fallback()
                && contour.decode_mode != RayStationContourDecodeMode::Unknown
        })
        .count();
    let fallback_contour_count = plan
        .rois
        .iter()
        .flat_map(|roi| roi.contours.iter())
        .filter(|contour| contour.decode_mode.is_fallback())
        .count();

    (
        roi_count,
        roi_with_contours_count,
        contour_count,
        roi_with_source_faithful_contours_count,
        source_faithful_contour_count,
        fallback_contour_count,
    )
}

fn raystation_plan_contour_decode_mode_counts(
    plan: &RayStationPlanContext,
) -> std::collections::BTreeMap<String, usize> {
    let mut counts = std::collections::BTreeMap::<String, usize>::new();
    for contour in plan.rois.iter().flat_map(|roi| roi.contours.iter()) {
        let key = contour.decode_mode.as_str().to_string();
        *counts.entry(key).or_insert(0) += 1;
    }
    counts
}

fn raystation_plan_roi_contour_diagnostics(plan: &RayStationPlanContext) -> Vec<JsonValue> {
    plan.rois
        .iter()
        .filter(|roi| !roi.contours.is_empty())
        .map(|roi| {
            let mut decode_mode_counts = BTreeMap::<String, usize>::new();
            let mut fallback_signature_counts = BTreeMap::<String, usize>::new();
            let mut source_point_count_counts = BTreeMap::<String, usize>::new();
            let mut fallback_count = 0_usize;
            let mut source_faithful_count = 0_usize;
            let mut min_source_byte_len = None::<usize>;
            let mut max_source_byte_len = None::<usize>;

            for contour in &roi.contours {
                *decode_mode_counts
                    .entry(contour.decode_mode.as_str().to_string())
                    .or_insert(0) += 1;
                let point_count_key = contour
                    .source_point_count
                    .map(|value| value.to_string())
                    .unwrap_or_else(|| "none".to_string());
                *source_point_count_counts
                    .entry(point_count_key)
                    .or_insert(0) += 1;
                min_source_byte_len = Some(
                    min_source_byte_len
                        .map(|value| value.min(contour.source_byte_len))
                        .unwrap_or(contour.source_byte_len),
                );
                max_source_byte_len = Some(
                    max_source_byte_len
                        .map(|value| value.max(contour.source_byte_len))
                        .unwrap_or(contour.source_byte_len),
                );

                if contour.decode_mode.is_fallback() {
                    fallback_count += 1;
                    *fallback_signature_counts
                        .entry(contour.source_family_signature.clone())
                        .or_insert(0) += 1;
                } else if contour.decode_mode != RayStationContourDecodeMode::Unknown {
                    source_faithful_count += 1;
                }
            }

            let fallback_signatures = fallback_signature_counts
                .into_iter()
                .map(|(signature, count)| {
                    serde_json::json!({
                        "count": count,
                        "signature": signature,
                    })
                })
                .collect::<Vec<_>>();

            serde_json::json!({
                "roi_name": roi.name,
                "roi_number": roi.roi_number,
                "roi_type": roi.roi_type,
                "contour_count": roi.contours.len(),
                "source_faithful_contour_count": source_faithful_count,
                "fallback_contour_count": fallback_count,
                "decode_mode_counts": decode_mode_counts,
                "source_point_count_counts": source_point_count_counts,
                "min_source_byte_len": min_source_byte_len,
                "max_source_byte_len": max_source_byte_len,
                "fallback_signature_counts": fallback_signatures,
            })
        })
        .collect::<Vec<_>>()
}

fn raystation_image_reference_blockers(image: &RayStationImageContext) -> Vec<String> {
    let mut blockers = Vec::new();

    if image.export_input.study_instance_uid.trim().is_empty() {
        blockers.push("missing StudyInstanceUID in image context".to_string());
    }
    if image.export_input.frame_of_reference_uid.trim().is_empty() {
        blockers.push("missing FrameOfReferenceUID in image context".to_string());
    }
    if image
        .export_input
        .referenced_series_instance_uid
        .trim()
        .is_empty()
    {
        blockers.push("missing ReferencedSeriesInstanceUID in image context".to_string());
    }
    if image.export_input.slice_refs.is_empty() {
        blockers.push("image has no slice SOP instance references".to_string());
    }
    if image
        .export_input
        .slice_refs
        .iter()
        .any(|slice| slice.instance_uid.trim().is_empty())
    {
        blockers.push("image has slice references with empty SOP instance UID".to_string());
    }

    blockers
}

fn raystation_image_export_blockers(
    archive_path: &Path,
    image: &RayStationImageContext,
) -> Vec<String> {
    let mut blockers = Vec::new();

    if image.image_stack.dimensions.len() < 2
        || image.image_stack.dimensions.iter().any(|value| *value <= 0)
    {
        blockers.push("image stack dimensions are missing or invalid".to_string());
    }
    if !image.image_stack.has_dicom_dataset_payload {
        blockers.push("image stack has no DicomDataSet payload candidate".to_string());
    }
    if !image.image_stack.has_pixel_data_payload {
        blockers.push("image stack has no PixelData payload candidate".to_string());
    }
    if blockers.is_empty() {
        blockers.extend(raystation_image_export_decode_blockers(
            archive_path,
            &image.image_stack,
        ));
    }
    blockers
}

fn raystation_rtplan_blockers(
    plan: &RayStationPlanContext,
    primary_image: Option<&RayStationImageContext>,
) -> Vec<String> {
    let mut blockers = Vec::new();
    let Some(primary_image) = primary_image else {
        blockers.push(format!(
            "primary image set {} is missing from stable RayStation context",
            plan.primary_image_set_id
        ));
        return blockers;
    };

    if primary_image
        .export_input
        .study_instance_uid
        .trim()
        .is_empty()
    {
        blockers.push("missing StudyInstanceUID in primary image context".to_string());
    }
    if primary_image
        .export_input
        .frame_of_reference_uid
        .trim()
        .is_empty()
    {
        blockers.push("missing FrameOfReferenceUID in primary image context".to_string());
    }
    if primary_image
        .export_input
        .referenced_series_instance_uid
        .trim()
        .is_empty()
    {
        blockers.push("missing ReferencedSeriesInstanceUID in primary image context".to_string());
    }
    if let Err(error) = raystation_dicom_plan_intent(&plan.treatment_plan) {
        blockers.push(error);
    }

    let Some(trial) = plan.export_input.trials.first() else {
        blockers.push("plan has no stable trial projection".to_string());
        return blockers;
    };
    if trial.prescriptions.is_empty() && plan.treatment_plan.number_of_fractions.is_none() {
        blockers.push(
            plan.treatment_plan
                .prescription_source_note
                .clone()
                .unwrap_or_else(|| "trial has no prescriptions".to_string()),
        );
    }
    if trial.beams.is_empty() {
        blockers.push("trial has no beams".to_string());
    } else {
        for beam in &trial.beams {
            if !beam.modality.eq_ignore_ascii_case("Photons") {
                blockers.push(format!(
                    "beam {} uses unsupported RayStation modality {}; Ion RT Plan export is not implemented",
                    beam.name, beam.modality
                ));
            } else if !beam.set_beam_type.trim().eq_ignore_ascii_case("SMLC")
                && !beam.set_beam_type.trim().eq_ignore_ascii_case("Arc")
                && !beam.set_beam_type.trim().eq_ignore_ascii_case("DMLC")
            {
                blockers.push(format!(
                    "beam {} uses unsupported RayStation delivery technique {:?}; photon RT Plan export is validated only for SMLC step-and-shoot, source-closed DMLC, and source-closed Arc",
                    beam.name, beam.set_beam_type
                ));
            }
            if beam.control_points.is_empty() {
                blockers.push(format!("beam {} has no control points", beam.name));
            }
        }
    }

    let source_beams = &plan.treatment_plan.beams;
    if source_beams.len() != trial.beams.len() {
        blockers.push("source and projected beam counts do not match".to_string());
    } else if !source_beams.is_empty() {
        for source_beam in source_beams {
            if source_beam
                .delivery_technique
                .trim()
                .eq_ignore_ascii_case("Arc")
            {
                if let Err(error) = validate_raystation_arc_beam(source_beam) {
                    blockers.push(format!(
                        "beam {} Arc source is incomplete: {}",
                        source_beam.name, error
                    ));
                }
            } else if source_beam
                .delivery_technique
                .trim()
                .eq_ignore_ascii_case("DMLC")
            {
                if let Err(error) = validate_raystation_dmlc_beam(source_beam) {
                    blockers.push(format!(
                        "beam {} DMLC source is incomplete: {}",
                        source_beam.name, error
                    ));
                }
            }
        }
        if source_beams.iter().any(|beam| beam.isocenter_mm.len() != 3) {
            blockers
                .push("one or more beams have no projected patient-to-beam isocenter".to_string());
        } else if !raystation_beam_isocenters_are_consistent(source_beams) {
            blockers.push(
                "beam isocenters differ, but the current RT Plan writer supports one plan isocenter"
                    .to_string(),
            );
        }
    }

    let leaf_pair_count = plan.export_input.machine.leaf_pairs.len();
    for beam in &trial.beams {
        let leaf_counts = beam
            .control_points
            .iter()
            .filter_map(|control_point| {
                control_point.mlc_leaf_positions_raw.as_ref().map(|raw| {
                    raw.split(',')
                        .filter(|value| !value.trim().is_empty())
                        .count()
                })
            })
            .collect::<Vec<_>>();
        if leaf_counts.is_empty() {
            // Jaws-only beam (no MLC leaf positions). This is only a blocker
            // when the machine actually declares an MLC geometry; a genuinely
            // jaws-only static delivery (e.g. legacy RayStation 2.x open
            // fields) is allowed through without MLC positions.
            if leaf_pair_count > 0 {
                blockers.push(format!(
                    "beam {} has no decoded MLC leaf positions",
                    beam.name
                ));
            }
            continue;
        }
        if leaf_pair_count == 0 {
            blockers.push(format!(
                "beam {} has MLC positions but no unique machine MLC geometry",
                beam.name
            ));
            continue;
        }
        let expected_leaf_count = leaf_pair_count * 2;
        if leaf_counts
            .iter()
            .any(|count| *count != expected_leaf_count)
        {
            blockers.push(format!(
                "beam {} MLC position count does not match {} machine leaf pairs",
                beam.name, leaf_pair_count
            ));
        }
    }

    blockers
}

fn validate_raystation_dmlc_beam(beam: &RayStationBeam) -> Result<(), String> {
    beam.gantry_angle
        .filter(|value| value.is_finite())
        .ok_or_else(|| "GantryAngle is missing or non-finite".to_string())?;
    beam.couch_angle
        .filter(|value| value.is_finite())
        .ok_or_else(|| "CouchAngle is missing or non-finite".to_string())?;
    beam.monitor_units
        .filter(|value| value.is_finite() && *value > 0.0)
        .ok_or_else(|| "BeamMU is missing, non-finite, or non-positive".to_string())?;
    if beam.control_points.len() < 2 {
        return Err("fewer than two source control points".to_string());
    }
    if beam.arc_stop_gantry_angle.is_some() {
        return Err("ArcStopGantryAngle is present on fixed-angle DMLC".to_string());
    }
    let rotation_direction = beam.arc_rotation_direction.trim();
    if !rotation_direction.is_empty() && !rotation_direction.eq_ignore_ascii_case("None") {
        return Err(format!(
            "ArcRotationDirection {:?} is present on fixed-angle DMLC",
            beam.arc_rotation_direction
        ));
    }

    let mut nominal_energies = beam
        .control_points
        .iter()
        .map(|control_point| control_point.nominal_energy.trim())
        .filter(|value| !value.is_empty())
        .map(|value| value.to_ascii_uppercase())
        .collect::<Vec<_>>();
    nominal_energies.sort();
    nominal_energies.dedup();
    if nominal_energies.len() > 1 {
        return Err(format!(
            "multiple NominalEnergy values are present: {}",
            nominal_energies.join(", ")
        ));
    }

    let first_dose_rate = beam.control_points[0].dose_rate;
    let first_collimator_angle = beam.control_points[0]
        .collimator_angle
        .or(beam.collimator_angle)
        .filter(|value| value.is_finite())
        .ok_or_else(|| "first control point has no finite collimator angle".to_string())?;
    for (expected_index, control_point) in beam.control_points.iter().enumerate() {
        if control_point.segment_number != expected_index as i64 {
            return Err(format!(
                "SegmentNumber {} is not contiguous at index {}",
                control_point.segment_number, expected_index
            ));
        }
        if !control_point.relative_weight.is_finite() {
            return Err(format!(
                "ControlPoint {} RelativeWeight is non-finite",
                control_point.segment_number
            ));
        }
        if control_point.delta_gantry_angle.is_some() {
            return Err(format!(
                "ControlPoint {} DeltaGantryAngle is present on fixed-angle DMLC",
                control_point.segment_number
            ));
        }
        if control_point.jaw_positions.len() != 4
            || control_point
                .jaw_positions
                .iter()
                .any(|value| !value.is_finite())
        {
            return Err(format!(
                "ControlPoint {} does not contain four finite jaw positions",
                control_point.segment_number
            ));
        }
        if control_point.leaf_positions.is_empty()
            || control_point
                .leaf_positions
                .iter()
                .any(|value| !value.is_finite())
        {
            return Err(format!(
                "ControlPoint {} has missing or non-finite MLC leaf positions",
                control_point.segment_number
            ));
        }
        let collimator_angle = control_point
            .collimator_angle
            .or(beam.collimator_angle)
            .filter(|value| value.is_finite())
            .ok_or_else(|| {
                format!(
                    "ControlPoint {} has no finite collimator angle",
                    control_point.segment_number
                )
            })?;
        if (collimator_angle - first_collimator_angle).abs() > 1e-9 {
            return Err(format!(
                "ControlPoint {} collimator angle varies within fixed-angle DMLC",
                control_point.segment_number
            ));
        }
        match (first_dose_rate, control_point.dose_rate) {
            (None, None) => {}
            (Some(expected), Some(actual))
                if expected.is_finite()
                    && expected > 0.0
                    && actual.is_finite()
                    && actual > 0.0
                    && (actual - expected).abs() <= 1e-9 => {}
            _ => {
                return Err(
                    "DoseRate is missing, non-positive, non-finite, or varies between control points"
                        .to_string(),
                );
            }
        }
    }

    let first_weight = beam.control_points[0].relative_weight;
    let final_weight = beam.control_points[beam.control_points.len() - 1].relative_weight;
    if first_weight.abs() > 1e-9 || (final_weight - 1.0).abs() > 1e-9 {
        return Err(format!(
            "cumulative RelativeWeight must start at zero and end at one, got {} to {}",
            first_weight, final_weight
        ));
    }
    if beam
        .control_points
        .windows(2)
        .any(|pair| pair[1].relative_weight + 1e-12 < pair[0].relative_weight)
    {
        return Err("cumulative RelativeWeight decreases".to_string());
    }
    Ok(())
}

fn validate_raystation_arc_beam(beam: &RayStationBeam) -> Result<(), String> {
    let start = beam
        .gantry_angle
        .filter(|value| value.is_finite())
        .ok_or_else(|| "GantryAngle is missing or non-finite".to_string())?;
    let stop = beam
        .arc_stop_gantry_angle
        .filter(|value| value.is_finite())
        .ok_or_else(|| "ArcStopGantryAngle is missing or non-finite".to_string())?;
    if beam.control_points.len() < 2 {
        return Err("fewer than two source control points".to_string());
    }

    let deltas = beam
        .control_points
        .iter()
        .map(|control_point| {
            control_point
                .delta_gantry_angle
                .filter(|value| value.is_finite())
                .ok_or_else(|| {
                    format!(
                        "ControlPoint {} DeltaGantryAngle is missing or non-finite",
                        control_point.segment_number
                    )
                })
        })
        .collect::<Result<Vec<_>, _>>()?;
    if deltas[0].abs() > 1e-6 {
        return Err(format!(
            "first DeltaGantryAngle is {}, expected zero",
            deltas[0]
        ));
    }

    let normalized_direction = beam
        .arc_rotation_direction
        .trim()
        .chars()
        .filter(|character| character.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_uppercase();
    let progresses_in_source_direction = match normalized_direction.as_str() {
        "CW" | "CLOCKWISE" => deltas
            .windows(2)
            .all(|pair| pair[0] <= pair[1] + 1e-9 && pair[1] >= -1e-9),
        "CC" | "CCW" | "COUNTERCLOCKWISE" | "ANTICLOCKWISE" => deltas
            .windows(2)
            .all(|pair| pair[0] + 1e-9 >= pair[1] && pair[1] <= 1e-9),
        _ => {
            return Err(format!(
                "unsupported ArcRotationDirection {:?}",
                beam.arc_rotation_direction
            ));
        }
    };
    if !progresses_in_source_direction {
        return Err("DeltaGantryAngle does not progress in the declared direction".to_string());
    }

    let weights = beam
        .control_points
        .iter()
        .map(|control_point| control_point.relative_weight)
        .collect::<Vec<_>>();
    let cumulative_weights = weights[0].abs() <= 1e-9
        && weights.last().is_some_and(|weight| *weight > 0.0)
        && weights.iter().all(|weight| weight.is_finite())
        && weights.windows(2).all(|pair| pair[0] <= pair[1] + 1e-12);
    let incremental_weights = weights.last().is_some_and(|weight| weight.abs() <= 1e-9)
        && weights[..weights.len() - 1]
            .iter()
            .all(|weight| weight.is_finite() && *weight >= 0.0)
        && weights[..weights.len() - 1].iter().sum::<f64>() > 0.0;
    if !cumulative_weights && !incremental_weights {
        return Err(
            "RelativeWeight is neither cumulative nor terminal-zero incremental".to_string(),
        );
    }

    let projected_stop = (start + deltas[deltas.len() - 1]).rem_euclid(360.0);
    let stop_difference = (projected_stop - stop).rem_euclid(360.0);
    if stop_difference.min(360.0 - stop_difference) > 1e-6 {
        return Err(format!(
            "projected stop angle {} does not match ArcStopGantryAngle {}",
            projected_stop, stop
        ));
    }
    Ok(())
}

fn raystation_beam_isocenters_are_consistent(beams: &[RayStationBeam]) -> bool {
    let Some(reference) = beams.first().map(|beam| beam.isocenter_mm.as_slice()) else {
        return false;
    };
    reference.len() == 3
        && beams.iter().all(|beam| {
            beam.isocenter_mm.len() == 3
                && beam
                    .isocenter_mm
                    .iter()
                    .zip(reference)
                    .all(|(left, right)| (left - right).abs() <= 1e-6)
        })
}

pub fn raystation_rtstruct_blockers(
    plan: &RayStationPlanContext,
    primary_image: Option<&RayStationImageContext>,
) -> Vec<String> {
    let mut blockers = Vec::new();
    let Some(primary_image) = primary_image else {
        blockers.push(format!(
            "primary image set {} is missing from stable RayStation context",
            plan.primary_image_set_id
        ));
        return blockers;
    };

    blockers.extend(
        raystation_image_reference_blockers(primary_image)
            .into_iter()
            .map(|blocker| format!("primary image: {}", blocker)),
    );
    let (roi_count, _, contour_count, _, _, _) = raystation_plan_roi_summary_counts(plan);
    if roi_count == 0 {
        blockers.push("RayStation plan has no projected geometry-backed ROIs".to_string());
    } else if contour_count == 0 {
        blockers.push("RayStation plan has no decoded ROI contour polylines".to_string());
    }

    blockers
}

fn raystation_rtdose_blockers(trial: &ExportTrialInput, rtplan_blockers: &[String]) -> Vec<String> {
    let mut blockers = rtplan_blockers.to_vec();

    if trial.dose_grid.dimensions.iter().any(|value| *value == 0) {
        blockers.push("dose grid dimensions are zero".to_string());
    }
    if trial.dose_grid.spacing_mm.iter().any(|value| *value <= 0.0) {
        blockers.push("dose grid spacing is zero or negative".to_string());
    }
    if trial.beams.is_empty() {
        blockers.push("trial has no beams".to_string());
    }

    blockers
}

fn raystation_plan_dose_source_is_absent(
    metadata: &RayStationCaseMetadata,
    plan: &RayStationTreatmentPlan,
) -> bool {
    if metadata.raw_dose_value_row_count != Some(metadata.dose_values.len()) {
        return false;
    }
    let Some(radiation_set_id) = plan.radiation_set_id.filter(|id| *id != 0) else {
        return false;
    };
    let mut distributions = metadata
        .dose_distributions
        .iter()
        .filter(|dose| dose.radiation_set_id == Some(radiation_set_id))
        .map(|dose| dose.id)
        .collect::<HashSet<_>>();
    if distributions.is_empty() {
        return false;
    }
    loop {
        let children = metadata
            .dose_distributions
            .iter()
            .filter(|dose| {
                dose.parent_distribution_id
                    .is_some_and(|id| distributions.contains(&id))
            })
            .map(|dose| dose.id)
            .collect::<Vec<_>>();
        let before = distributions.len();
        distributions.extend(children);
        if distributions.len() == before {
            break;
        }
    }
    if distributions.contains(&0)
        || metadata.dose_values.iter().any(|values| {
            values.id == 0
                || match values.linked_dose_distribution_id {
                    Some(id) => {
                        distributions.contains(&id)
                            || !metadata.dose_distributions.iter().any(|dose| dose.id == id)
                    }
                    None => true,
                }
        })
    {
        return false;
    }
    let grid_value_reference_resolves = |grid: &RayStationDoseGrid| {
        grid.dose_values_id.map_or(true, |id| {
            metadata.dose_values.iter().any(|values| values.id == id)
        })
    };
    for dose in metadata
        .dose_distributions
        .iter()
        .filter(|dose| distributions.contains(&dose.id))
    {
        if let Some(id) = dose.grid_id {
            let Some(grid) = metadata.dose_grids.iter().find(|grid| grid.id == id) else {
                return false;
            };
            if !grid_value_reference_resolves(grid) {
                return false;
            }
        }
    }
    metadata
        .dose_grids
        .iter()
        .filter(|grid| {
            grid.linked_radiation_set_id == Some(radiation_set_id)
                || grid
                    .linked_dose_distribution_id
                    .is_some_and(|id| distributions.contains(&id))
        })
        .all(grid_value_reference_resolves)
}

fn raystation_plan_dose_payload_candidate<'a>(
    context: &'a RayStationPatientContext,
    plan: &RayStationPlanContext,
) -> Option<(&'a RayStationDoseGrid, &'a RayStationDoseValues)> {
    // A foreign plan's sole payload is not a fallback for proven source absence.
    if raystation_plan_dose_source_is_absent(&context.metadata, &plan.treatment_plan) {
        return None;
    }
    plan.treatment_plan
        .radiation_set_id
        .and_then(|radiation_set_id| {
            context
                .metadata
                .dose_payload_candidate_for_radiation_set(radiation_set_id)
        })
        .or_else(|| context.metadata.single_complete_dose_payload_candidate())
}

fn raystation_plan_rtdose_blockers(
    context: &RayStationPatientContext,
    plan: &RayStationPlanContext,
    primary_image: Option<&RayStationImageContext>,
    trial: &ExportTrialInput,
) -> Vec<String> {
    let rtplan_blockers = raystation_rtplan_blockers(plan, primary_image);
    let mut blockers = raystation_rtdose_blockers(trial, &rtplan_blockers);

    if !raystation_dose_voxel_order_is_supported(&context.metadata.archive.application_version) {
        blockers.push(raystation_dose_voxel_order_blocker(
            &context.metadata.archive.application_version,
        ));
        return blockers;
    }

    let Some((source_dose_grid, _)) = raystation_plan_dose_payload_candidate(context, plan) else {
        blockers.push(
            "no unique complete dose payload candidate matched this RayStation plan; the source may be missing, incomplete, or contain ambiguous full-grid chunks"
                .to_string(),
        );
        return blockers;
    };

    if raystation_export_dose_grid_from_source(source_dose_grid) != trial.dose_grid {
        blockers.push("selected dose payload candidate does not match trial dose grid".to_string());
    }

    blockers
}

fn load_raystation_image_context(
    archive_path: &Path,
    index: usize,
    image_stack: &RayStationImageStack,
    examinations: &[RayStationExamination],
    patient: &Option<RayStationSqlitePatient>,
) -> RayStationImageContext {
    let image_set_id = raystation_image_set_id(index, image_stack.examination_reference.as_deref());
    let examination = image_stack
        .examination_reference
        .as_deref()
        .and_then(|reference| raystation_find_examination(examinations, reference));
    let patient_position = examination
        .map(|exam| exam.patient_position.trim().to_string())
        .unwrap_or_default();
    let patient_id = patient
        .as_ref()
        .map(|value| value.patient_id.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "raystation-patient".to_string());
    let examination_name = image_stack
        .examination_reference
        .as_deref()
        .and_then(|reference| raystation_examination_name_for_reference(examinations, reference))
        .unwrap_or_else(|| format!("image-stack-{}", index));
    let source_dicom_metadata = raystation_image_source_dicom_metadata(archive_path, image_stack)
        .ok()
        .flatten();
    let fallback_study_instance_uid = generate_deterministic_uid(
        RAYSTATION_UID_PREFIX,
        "4",
        &[patient_id.clone(), examination_name.clone()],
    );
    let fallback_referenced_series_instance_uid = generate_deterministic_uid(
        RAYSTATION_UID_PREFIX,
        "5",
        &[patient_id, examination_name.clone(), image_set_id.clone()],
    );
    let study_instance_uid = source_dicom_metadata
        .as_ref()
        .map(|value| value.study_instance_uid.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or(fallback_study_instance_uid);
    let frame_of_reference_uid = source_dicom_metadata
        .as_ref()
        .map(|value| value.frame_of_reference_uid.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_default();
    let referenced_series_instance_uid = source_dicom_metadata
        .as_ref()
        .map(|value| value.series_instance_uid.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or(fallback_referenced_series_instance_uid);
    let slice_refs = raystation_slice_refs(image_stack);
    let internal_slice_lookup = raystation_internal_lookup(image_stack);
    let dicom_slice_lookup = source_dicom_metadata
        .as_ref()
        .map(|value| value.dicom_slice_lookup.clone())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| raystation_dicom_lookup(image_stack));
    let slice_refs = source_dicom_metadata
        .as_ref()
        .map(|value| value.slice_refs.clone())
        .filter(|value| !value.is_empty())
        .unwrap_or(slice_refs);

    RayStationImageContext {
        image_set_id: image_set_id.clone(),
        examination_name: Some(examination_name.clone()),
        study_date: source_dicom_metadata
            .as_ref()
            .map(|value| value.study_date.clone())
            .unwrap_or_default(),
        study_time: source_dicom_metadata
            .as_ref()
            .map(|value| value.study_time.clone())
            .unwrap_or_default(),
        export_input: ExportImageInput {
            image_set_id,
            modality: image_stack.modality.clone().unwrap_or_default(),
            study_id: patient
                .as_ref()
                .map(|value| value.patient_id.clone())
                .unwrap_or_default(),
            study_instance_uid,
            frame_of_reference_uid,
            referenced_series_instance_uid,
            patient_position,
            internal_frame_signs: None,
            dicom_signs: None,
            slice_refs,
            dicom_slice_lookup,
            internal_slice_lookup,
        },
        image_stack: image_stack.clone(),
    }
}

fn load_raystation_plan_context(
    index: usize,
    plan: &RayStationTreatmentPlan,
    metadata: &RayStationCaseMetadata,
    primary_image_set_id: &str,
    primary_image: Option<&RayStationImageStack>,
    source_dose_grid: Option<&RayStationDoseGrid>,
) -> RayStationPlanContext {
    let plan_id = raystation_plan_id(index, &plan.name);
    let patient_position = primary_image
        .and_then(|image| image.examination_reference.as_deref())
        .and_then(|reference| raystation_find_examination(&metadata.examinations, reference))
        .or_else(|| (metadata.examinations.len() == 1).then(|| &metadata.examinations[0]))
        .map(|exam| exam.patient_position.trim().to_string())
        .filter(|value| !value.is_empty());
    let machine_name = raystation_single_machine_name(metadata);
    let machine_version_timestamp = raystation_single_machine_version_timestamp(metadata);
    let machine_type = raystation_single_machine_type(metadata);
    let machine_energy_candidates = raystation_machine_energy_candidates(metadata);
    let machine_energy_name = raystation_single_machine_energy_name(metadata);
    let leaf_pairs = raystation_plan_machine_leaf_pairs(plan, metadata);

    RayStationPlanContext {
        plan_id: plan_id.clone(),
        primary_image_set_id: primary_image_set_id.to_string(),
        export_input: ExportPlanInput {
            plan_id,
            plan_name: plan.name.clone(),
            primary_image_set_id: primary_image_set_id.to_string(),
            manufacturer_model_name: "RayStation".to_string(),
            software_versions: non_empty_vec(vec![metadata.archive.application_version.clone()]),
            patient_position: patient_position.clone(),
            patient_setup_position: patient_position.clone().unwrap_or_default(),
            patient_setup_orientation: String::new(),
            patient_setup_table_motion: String::new(),
            trial_names: non_empty_vec(vec![plan.name.clone()]),
            machine: ExportMachineInput {
                name: machine_name.clone().unwrap_or_default(),
                version_timestamp: machine_version_timestamp.unwrap_or_default(),
                machine_type: machine_type.unwrap_or_default(),
                source_axis_distance_mm: None,
                default_dose_rate: None,
                leaf_pairs,
                photon_energies: Vec::new(),
                collimator_bisect_angle: 0.0,
                jaw_decimal_places: [None, None],
            },
            trials: raystation_trial_inputs(
                plan,
                primary_image,
                source_dose_grid,
                raystation_single_machine_name_and_version(metadata).as_deref(),
                &machine_energy_candidates,
                machine_energy_name.as_deref(),
            ),
        },
        treatment_plan: plan.clone(),
        rois: raystation_plan_rois(metadata, primary_image),
    }
}

fn raystation_plan_machine_leaf_pairs(
    plan: &RayStationTreatmentPlan,
    metadata: &RayStationCaseMetadata,
) -> Vec<ExportMachineLeafPair> {
    if plan.beams.is_empty()
        || plan
            .beams
            .iter()
            .any(|beam| !beam.modality.eq_ignore_ascii_case("Photons"))
    {
        return Vec::new();
    }

    let Some(geometry) = raystation_plan_mlc_geometry(plan, metadata) else {
        return Vec::new();
    };
    geometry
        .leaf_center_positions_cm
        .iter()
        .zip(&geometry.leaf_widths_cm)
        .map(|(center_position, width)| ExportMachineLeafPair {
            center_position: *center_position,
            width: *width,
        })
        .collect()
}

fn raystation_plan_mlc_geometry<'a>(
    plan: &RayStationTreatmentPlan,
    metadata: &'a RayStationCaseMetadata,
) -> Option<&'a RayStationMlcGeometry> {
    let candidates = metadata
        .mlc_geometries
        .iter()
        .filter(|geometry| {
            geometry.number_of_leaf_pairs > 0
                && geometry.leaf_center_positions_cm.len() == geometry.number_of_leaf_pairs
                && geometry.leaf_widths_cm.len() == geometry.number_of_leaf_pairs
        })
        .collect::<Vec<_>>();
    let single_unowned_geometry = candidates.len() == 1
        && !candidates[0].machine_owner_declared
        && candidates[0].machine_name.trim().is_empty()
        && candidates[0].machine_commissioning_time.trim().is_empty();
    if single_unowned_geometry {
        if raystation_plan_has_mixed_machine_references(plan) {
            return None;
        }
        return candidates.into_iter().next();
    }

    let (source_machine_name, source_machine_time_key) =
        raystation_plan_machine_reference_identity(plan)?;

    let mut matches = candidates.into_iter().filter(|geometry| {
        geometry
            .machine_name
            .trim()
            .eq_ignore_ascii_case(&source_machine_name)
            && raystation_machine_time_key(&geometry.machine_commissioning_time).as_deref()
                == Some(source_machine_time_key.as_str())
    });
    let matched = matches.next();
    if matched.is_some() && matches.next().is_none() {
        matched
    } else {
        None
    }
}

fn raystation_plan_machine_reference_identity(
    plan: &RayStationTreatmentPlan,
) -> Option<(String, String)> {
    let first = raystation_optional_beam_machine_reference_identity(plan.beams.first()?).ok()??;
    if first.1.is_empty() {
        return None;
    }
    if plan.beams.iter().any(|beam| {
        raystation_optional_beam_machine_reference_identity(beam)
            .ok()
            .flatten()
            .as_ref()
            != Some(&first)
    }) {
        return None;
    }
    Some(first)
}

fn raystation_plan_has_mixed_machine_references(plan: &RayStationTreatmentPlan) -> bool {
    let Some(first_beam) = plan.beams.first() else {
        return true;
    };
    let Ok(first_identity) = raystation_optional_beam_machine_reference_identity(first_beam) else {
        return true;
    };
    plan.beams.iter().skip(1).any(|beam| {
        raystation_optional_beam_machine_reference_identity(beam).as_ref() != Ok(&first_identity)
    })
}

fn raystation_optional_beam_machine_reference_identity(
    beam: &RayStationBeam,
) -> Result<Option<(String, String)>, ()> {
    let machine_name = beam.machine_reference_machine_name.trim();
    let machine_time = raystation_beam_machine_reference_time(beam);
    if machine_name.is_empty() && machine_time.is_none() {
        return Ok(None);
    }
    if machine_name.is_empty() {
        return Err(());
    }
    let Some(machine_time) = machine_time else {
        return Ok(Some((machine_name.to_ascii_uppercase(), String::new())));
    };
    let machine_time_key = raystation_machine_time_key(machine_time).ok_or(())?;
    Ok(Some((machine_name.to_ascii_uppercase(), machine_time_key)))
}

fn raystation_beam_machine_reference_time(beam: &RayStationBeam) -> Option<&str> {
    let commissioning_time = beam.machine_reference_commissioning_time.trim();
    if !commissioning_time.is_empty() {
        return Some(commissioning_time);
    }
    let version_timestamp = beam.machine_reference_version_timestamp.trim();
    (!version_timestamp.is_empty()).then_some(version_timestamp)
}

fn raystation_machine_time_key(value: &str) -> Option<String> {
    let value = value.trim();
    if value.len() == 14 && value.chars().all(|character| character.is_ascii_digit()) {
        return raystation_validated_machine_time_key(value);
    }
    let characters = value.chars().collect::<Vec<_>>();
    if characters.len() != 19
        && !(characters.len() > 20
            && characters[19] == '.'
            && characters[20..].len() <= 9
            && characters[20..]
                .iter()
                .all(|character| character.is_ascii_digit()))
    {
        return None;
    }
    if characters.len() < 19
        || characters[4] != '-'
        || characters[7] != '-'
        || !matches!(characters[10], ' ' | 'T')
        || characters[13] != ':'
        || characters[16] != ':'
        || characters[..19]
            .iter()
            .enumerate()
            .any(|(index, character)| {
                !matches!(index, 4 | 7 | 10 | 13 | 16) && !character.is_ascii_digit()
            })
    {
        return None;
    }
    let key = characters[..19]
        .iter()
        .filter(|character| character.is_ascii_digit())
        .collect::<String>();
    raystation_validated_machine_time_key(&key)
}

fn raystation_validated_machine_time_key(value: &str) -> Option<String> {
    let year = value.get(0..4)?.parse::<i32>().ok()?;
    let month = Month::try_from(value.get(4..6)?.parse::<u8>().ok()?).ok()?;
    let day = value.get(6..8)?.parse::<u8>().ok()?;
    let hour = value.get(8..10)?.parse::<u8>().ok()?;
    let minute = value.get(10..12)?.parse::<u8>().ok()?;
    let second = value.get(12..14)?.parse::<u8>().ok()?;
    Date::from_calendar_date(year, month, day).ok()?;
    Time::from_hms(hour, minute, second).ok()?;
    Some(value.to_string())
}

fn raystation_find_examination<'a>(
    examinations: &'a [RayStationExamination],
    reference: &str,
) -> Option<&'a RayStationExamination> {
    let trimmed = reference.trim();
    examinations.iter().find(|exam| {
        exam.name.trim() == trimmed || exam.id.as_deref().map(str::trim) == Some(trimmed)
    })
}

fn raystation_primary_image_for_plan<'a>(
    plan: &RayStationTreatmentPlan,
    images: &'a [RayStationImageContext],
) -> Option<&'a RayStationImageContext> {
    let frame_of_reference = plan.frame_of_reference.trim();
    if !frame_of_reference.is_empty() {
        let mut matches = images.iter().filter(|image| {
            image
                .export_input
                .frame_of_reference_uid
                .trim()
                .eq(frame_of_reference)
        });
        let matched = matches.next();
        if matched.is_some() && matches.next().is_none() {
            return matched;
        }
    }

    (images.len() == 1).then(|| &images[0])
}

fn raystation_examination_name_for_reference(
    examinations: &[RayStationExamination],
    reference: &str,
) -> Option<String> {
    let trimmed = reference.trim();
    if trimmed.is_empty() {
        return None;
    }

    raystation_find_examination(examinations, trimmed)
        .map(|exam| exam.name.clone())
        .or_else(|| Some(trimmed.to_string()))
}

fn raystation_plan_rois(
    metadata: &RayStationCaseMetadata,
    primary_image: Option<&RayStationImageStack>,
) -> Vec<RayStationRoi> {
    let Some(primary_image) = primary_image else {
        return Vec::new();
    };

    let mut examination_candidates = Vec::new();
    if let Some(reference) = primary_image.examination_reference.as_deref() {
        let trimmed = reference.trim();
        if !trimmed.is_empty() {
            examination_candidates.push(trimmed.to_string());
        }
        if let Some(name) =
            raystation_examination_name_for_reference(&metadata.examinations, reference)
        {
            if !examination_candidates
                .iter()
                .any(|candidate| candidate == &name)
            {
                examination_candidates.push(name);
            }
        }
    }

    if examination_candidates.is_empty() {
        return metadata.rois.clone();
    }

    let filtered = metadata
        .rois
        .iter()
        .filter(|roi| {
            roi.examination_reference
                .as_deref()
                .is_some_and(|reference| {
                    examination_candidates
                        .iter()
                        .any(|candidate| candidate == reference)
                })
        })
        .cloned()
        .collect::<Vec<_>>();
    if filtered.is_empty() {
        metadata.rois.clone()
    } else {
        filtered
    }
}

fn raystation_trial_inputs(
    plan: &RayStationTreatmentPlan,
    primary_image: Option<&RayStationImageStack>,
    source_dose_grid: Option<&RayStationDoseGrid>,
    machine_name_and_version: Option<&str>,
    machine_energy_candidates: &[String],
    machine_energy_name: Option<&str>,
) -> Vec<ExportTrialInput> {
    if plan.prescriptions.is_empty() && plan.beams.is_empty() {
        return Vec::new();
    }

    let primary_prescription = plan.prescriptions.first();
    let prescription_point_name = raystation_prescription_point_name(plan);
    let dose_grid = raystation_trial_dose_grid(source_dose_grid, primary_image);

    vec![ExportTrialInput {
        name: if !plan.dicom_plan_label.trim().is_empty() {
            plan.dicom_plan_label.clone()
        } else {
            plan.name.clone()
        },
        write_timestamp: String::new(),
        prescriptions: plan
            .prescriptions
            .iter()
            .map(|prescription| ExportPrescriptionInput {
                name: prescription.name.clone(),
                number_of_fractions: prescription.number_of_fractions,
                dose_value: Some(prescription.dose_value),
                dose_volume: Some(prescription.dose_volume),
                dose_absolute_volume: Some(prescription.dose_absolute_volume),
                prescription_type: Some(prescription.prescription_type.clone()),
                relative_prescription_level: Some(prescription.relative_prescription_level),
            })
            .collect(),
        beams: plan
            .beams
            .iter()
            .map(|beam| {
                let (gantry_is_ccw, gantry_is_cw) =
                    raystation_gantry_rotation_flags(&beam.arc_rotation_direction);
                ExportBeamInput {
                    name: if !beam.description.trim().is_empty() {
                        beam.description.clone()
                    } else {
                        beam.name.clone()
                    },
                    field_id: (!beam.name.trim().is_empty()).then(|| beam.name.clone()),
                    beam_number: beam.beam_number,
                    beam_dose_value: beam
                        .dose_points
                        .first()
                        .map(|point| point.dose_value / 100.0),
                    modality: beam.modality.clone(),
                    set_beam_type: beam.delivery_technique.clone(),
                    machine_name_and_version: raystation_beam_machine_name_and_version(
                        beam,
                        machine_name_and_version,
                    ),
                    machine_energy_name: raystation_beam_machine_energy_name(
                        beam,
                        machine_energy_candidates,
                        machine_energy_name,
                    ),
                    ssd: 0.0,
                    dose_rate: beam
                        .control_points
                        .first()
                        .and_then(|control_point| control_point.dose_rate),
                    prescription_point_name: prescription_point_name.clone(),
                    prescription_name: primary_prescription
                        .map(|prescription| prescription.name.clone())
                        .unwrap_or_default(),
                    prescription_dose: primary_prescription
                        .map(|prescription| prescription.dose_value)
                        .unwrap_or(0.0),
                    normalized_dose: 0.0,
                    monitor_units: beam.monitor_units,
                    gantry_is_ccw,
                    gantry_is_cw,
                    dose_volume: String::new(),
                    control_points: beam
                        .control_points
                        .iter()
                        .map(|control_point| ExportControlPointInput {
                            weight: control_point.relative_weight,
                            left_jaw_position: -control_point
                                .jaw_positions
                                .first()
                                .copied()
                                .unwrap_or(0.0),
                            right_jaw_position: control_point
                                .jaw_positions
                                .get(1)
                                .copied()
                                .unwrap_or(0.0),
                            top_jaw_position: control_point
                                .jaw_positions
                                .get(3)
                                .copied()
                                .unwrap_or(0.0),
                            bottom_jaw_position: -control_point
                                .jaw_positions
                                .get(2)
                                .copied()
                                .unwrap_or(0.0),
                            mlc_leaf_positions_raw: (!control_point.leaf_positions.is_empty())
                                .then(|| {
                                    // Source decodes as interleaved bank pairs
                                    // [X1_0, X2_0, X1_1, X2_1, ...] in cm, signed and
                                    // ascending — already the shared writer's natural
                                    // order (the writer only rescales cm to mm).
                                    control_point
                                        .leaf_positions
                                        .iter()
                                        .map(|value| trim_float(*value))
                                        .collect::<Vec<_>>()
                                        .join(",")
                                }),
                            gantry: raystation_control_point_gantry_angle(beam, control_point),
                            collimator: control_point
                                .collimator_angle
                                .or(beam.collimator_angle)
                                .unwrap_or(0.0),
                            couch: beam.couch_angle.unwrap_or(0.0),
                            wedge_name: None,
                            wedge_angle: None,
                            wedge_orientation: None,
                        })
                        .collect(),
                    blocks: Vec::new(),
                    block_tray_id: None,
                    total_block_tray_factor: None,
                    source_to_block_tray_distance_mm: None,
                }
            })
            .collect(),
        dose_grid,
    }]
}

fn raystation_control_point_gantry_angle(
    beam: &RayStationBeam,
    control_point: &RayStationControlPoint,
) -> f64 {
    let beam_angle = beam.gantry_angle.unwrap_or_default();
    if beam.delivery_technique.trim().eq_ignore_ascii_case("Arc") {
        (beam_angle + control_point.delta_gantry_angle.unwrap_or_default()).rem_euclid(360.0)
    } else {
        beam_angle
    }
}

fn raystation_gantry_rotation_flags(direction: &str) -> (Option<i64>, Option<i64>) {
    let normalized = direction
        .trim()
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_uppercase();

    if normalized.is_empty() {
        return (None, None);
    }
    if normalized.contains("COUNTERCLOCKWISE")
        || normalized.contains("ANTICLOCKWISE")
        || normalized == "CC"
        || normalized == "CCW"
    {
        return (Some(1), Some(0));
    }
    if normalized == "CW" || normalized.contains("CLOCKWISE") {
        return (Some(0), Some(1));
    }

    (None, None)
}

fn raystation_single_source_dose_grid(
    metadata: &RayStationCaseMetadata,
) -> Option<&RayStationDoseGrid> {
    metadata
        .single_complete_dose_payload_candidate()
        .map(|(dose_grid, _dose_values)| dose_grid)
}

fn raystation_trial_dose_grid(
    source_dose_grid: Option<&RayStationDoseGrid>,
    primary_image: Option<&RayStationImageStack>,
) -> ExportDoseGridInput {
    if let Some(dose_grid) = source_dose_grid {
        return raystation_export_dose_grid_from_source(dose_grid);
    }

    let Some(image_stack) = primary_image else {
        return ExportDoseGridInput {
            spacing_mm: [0.0, 0.0, 0.0],
            origin_cm: [0.0, 0.0, 0.0],
            spacing_cm: [0.0, 0.0, 0.0],
            dimensions: [0, 0, 0],
        };
    };

    let spacing_xy = [
        image_stack.pixel_size_mm.first().copied().unwrap_or(0.0),
        image_stack.pixel_size_mm.get(1).copied().unwrap_or(0.0),
    ];
    let spacing_z_mm = raystation_slice_spacing_mm(&image_stack.slice_positions_cm);
    let dimensions = [
        image_stack.dimensions.first().copied().unwrap_or(0).max(0) as usize,
        image_stack.dimensions.get(1).copied().unwrap_or(0).max(0) as usize,
        image_stack.dimensions.get(2).copied().unwrap_or(0).max(0) as usize,
    ];
    let origin_cm = [
        image_stack.corner_mm.first().copied().unwrap_or(0.0) / 10.0,
        image_stack.corner_mm.get(1).copied().unwrap_or(0.0) / 10.0,
        image_stack.corner_mm.get(2).copied().unwrap_or(0.0) / 10.0,
    ];
    let spacing_mm = [spacing_xy[0], spacing_xy[1], spacing_z_mm];

    ExportDoseGridInput {
        spacing_mm,
        origin_cm,
        spacing_cm: [
            spacing_mm[0] / 10.0,
            spacing_mm[1] / 10.0,
            spacing_mm[2] / 10.0,
        ],
        dimensions,
    }
}

fn raystation_export_dose_grid_from_source(dose_grid: &RayStationDoseGrid) -> ExportDoseGridInput {
    let spacing_cm = [
        dose_grid.voxel_size_mm.first().copied().unwrap_or(0.0),
        dose_grid.voxel_size_mm.get(1).copied().unwrap_or(0.0),
        dose_grid.voxel_size_mm.get(2).copied().unwrap_or(0.0),
    ];

    ExportDoseGridInput {
        spacing_mm: [
            spacing_cm[0] * 10.0,
            spacing_cm[1] * 10.0,
            spacing_cm[2] * 10.0,
        ],
        origin_cm: [
            dose_grid.corner_mm.first().copied().unwrap_or(0.0),
            dose_grid.corner_mm.get(1).copied().unwrap_or(0.0),
            dose_grid.corner_mm.get(2).copied().unwrap_or(0.0),
        ],
        spacing_cm,
        dimensions: [
            dose_grid.dimensions.first().copied().unwrap_or(0).max(0) as usize,
            dose_grid.dimensions.get(1).copied().unwrap_or(0).max(0) as usize,
            dose_grid.dimensions.get(2).copied().unwrap_or(0).max(0) as usize,
        ],
    }
}

fn raystation_slice_spacing_mm(slice_positions_cm: &[f64]) -> f64 {
    slice_positions_cm
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).abs() * 10.0)
        .find(|value| *value > 0.0)
        .unwrap_or(0.0)
}

fn raystation_prescription_point_name(plan: &RayStationTreatmentPlan) -> Option<String> {
    if plan.dose_specification_points.len() != 1 {
        return None;
    }

    let name = plan.dose_specification_points[0].name.trim();
    (!name.is_empty()).then(|| name.to_string())
}

fn raystation_single_machine_name(metadata: &RayStationCaseMetadata) -> Option<String> {
    if metadata.archive.machine_summaries.len() != 1 {
        return None;
    }

    let machine = &metadata.archive.machine_summaries[0];
    let candidate = if !machine.machine_name.trim().is_empty() {
        machine.machine_name.trim()
    } else {
        machine.display_name.trim()
    };
    (!candidate.is_empty()).then(|| candidate.to_string())
}

fn raystation_machine_energy_candidates(metadata: &RayStationCaseMetadata) -> Vec<String> {
    if metadata.archive.machine_summaries.len() != 1 {
        return Vec::new();
    }

    let mut unique = metadata.archive.machine_summaries[0]
        .beam_qualities
        .iter()
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
        .filter(|value| value.chars().any(|ch| ch.is_ascii_digit()))
        .map(|value| value.to_string())
        .collect::<Vec<_>>();
    unique.sort();
    unique.dedup();
    unique
}

fn raystation_single_machine_energy_name(metadata: &RayStationCaseMetadata) -> Option<String> {
    let mut unique = raystation_machine_energy_candidates(metadata);
    if unique.len() != 1 {
        return None;
    }
    Some(unique.remove(0))
}

fn raystation_first_number_text(text: &str) -> Option<String> {
    let mut buffer = String::new();
    let mut seen = false;
    for ch in text.chars() {
        if ch.is_ascii_digit() || matches!(ch, '+' | '-' | '.') {
            buffer.push(ch);
            seen = true;
        } else if seen {
            break;
        }
    }
    if buffer.is_empty() {
        None
    } else {
        Some(buffer)
    }
}

fn raystation_unique_beam_nominal_energy(beam: &RayStationBeam) -> Option<String> {
    let mut unique = beam
        .control_points
        .iter()
        .map(|control_point| control_point.nominal_energy.trim())
        .filter(|value| !value.is_empty())
        .map(|value| value.to_string())
        .collect::<Vec<_>>();
    unique.sort();
    unique.dedup();
    if unique.len() != 1 {
        return None;
    }
    Some(unique.remove(0))
}

fn raystation_beam_source_energy(beam: &RayStationBeam) -> Option<String> {
    if let Some(source_energy) = raystation_unique_beam_nominal_energy(beam) {
        return Some(source_energy);
    }

    let source_energy = beam.machine_reference_energy.trim();
    (!source_energy.is_empty()).then(|| source_energy.to_string())
}

fn raystation_match_machine_energy_candidate(
    source_energy: &str,
    candidates: &[String],
) -> Option<String> {
    let trimmed = source_energy.trim();
    if trimmed.is_empty() {
        return None;
    }

    let exact = candidates
        .iter()
        .filter(|candidate| candidate.trim().eq_ignore_ascii_case(trimmed))
        .cloned()
        .collect::<Vec<_>>();
    if exact.len() == 1 {
        return exact.into_iter().next();
    }

    let source_number = raystation_first_number_text(trimmed)?;
    let numeric = candidates
        .iter()
        .filter(|candidate| {
            raystation_first_number_text(candidate)
                .as_deref()
                .is_some_and(|value| value == source_number)
        })
        .cloned()
        .collect::<Vec<_>>();
    if numeric.len() == 1 {
        return numeric.into_iter().next();
    }

    None
}

fn raystation_beam_machine_energy_name(
    beam: &RayStationBeam,
    machine_energy_candidates: &[String],
    fallback_machine_energy_name: Option<&str>,
) -> String {
    if let Some(source_energy) = raystation_beam_source_energy(beam) {
        if let Some(candidate) =
            raystation_match_machine_energy_candidate(&source_energy, machine_energy_candidates)
        {
            return candidate;
        }
        return source_energy;
    }

    fallback_machine_energy_name.unwrap_or_default().to_string()
}

fn raystation_single_machine_type(metadata: &RayStationCaseMetadata) -> Option<String> {
    if metadata.archive.machine_summaries.len() != 1 {
        return None;
    }

    let value = metadata.archive.machine_summaries[0].machine_type.trim();
    (!value.is_empty()).then(|| value.to_string())
}

fn raystation_single_machine_version_timestamp(
    metadata: &RayStationCaseMetadata,
) -> Option<String> {
    if metadata.archive.machine_summaries.len() != 1 {
        return None;
    }

    let value = metadata.archive.machine_summaries[0]
        .version_timestamp
        .trim();
    (!value.is_empty()).then(|| value.to_string())
}

fn raystation_single_machine_name_and_version(metadata: &RayStationCaseMetadata) -> Option<String> {
    let machine_name = raystation_single_machine_name(metadata)?;
    let version_timestamp = raystation_single_machine_version_timestamp(metadata);
    Some(match version_timestamp {
        Some(version_timestamp) => format!("{machine_name}: {version_timestamp}"),
        None => machine_name,
    })
}

fn raystation_beam_machine_name_and_version(
    beam: &RayStationBeam,
    fallback_machine_name_and_version: Option<&str>,
) -> String {
    let machine_name = beam.machine_reference_machine_name.trim();
    if machine_name.is_empty() {
        return fallback_machine_name_and_version
            .unwrap_or_default()
            .to_string();
    }

    let version_timestamp = if beam.machine_reference_version_timestamp.trim().is_empty() {
        beam.machine_reference_commissioning_time.trim()
    } else {
        beam.machine_reference_version_timestamp.trim()
    };
    if version_timestamp.is_empty() {
        machine_name.to_string()
    } else {
        format!("{machine_name}: {version_timestamp}")
    }
}

pub struct RayStationPlanExportUids {
    pub plan_instance_uid: String,
    pub struct_instance_uid: String,
}

pub fn raystation_plan_export_uids(
    context: &RayStationPatientContext,
    plan: &RayStationPlanContext,
) -> RayStationPlanExportUids {
    let patient_entropy = non_empty_string(&[
        context.patient_meta().record_number().to_string(),
        context.patient_meta().canonical_patient_id().to_string(),
        context.metadata.patient_label(),
    ]);
    let trial_label = plan
        .export_input
        .trials
        .first()
        .map(|trial| trial.name.as_str())
        .filter(|value| !value.trim().is_empty())
        .unwrap_or(plan.export_input.plan_name.as_str());
    RayStationPlanExportUids {
        struct_instance_uid: generate_deterministic_uid(
            RAYSTATION_UID_PREFIX,
            "5",
            &[
                patient_entropy.clone(),
                plan.plan_id.clone(),
                plan.export_input.plan_name.clone(),
                trial_label.to_string(),
                "rtstruct".to_string(),
            ],
        ),
        plan_instance_uid: generate_deterministic_uid(
            RAYSTATION_UID_PREFIX,
            "6",
            &[
                patient_entropy.to_string(),
                plan.plan_id.clone(),
                plan.export_input.plan_name.clone(),
                trial_label.to_string(),
                "rtplan".to_string(),
            ],
        ),
    }
}

fn raystation_rtplan_prepare_request(
    plan: &RayStationPlanContext,
    trial: &ExportTrialInput,
    patient_position: &str,
) -> PrepareRtPlanRequest {
    let leaf_pairs = plan
        .export_input
        .machine
        .leaf_pairs
        .iter()
        .map(|leaf_pair| LeafPair {
            center_position: leaf_pair.center_position,
            width: leaf_pair.width,
        })
        .collect::<Vec<_>>();
    let photon_energies = plan
        .export_input
        .machine
        .photon_energies
        .iter()
        .map(|energy| PhotonEnergy {
            name: energy.name.clone(),
            dose_per_mu_at_calibration: energy.dose_per_mu_at_calibration,
        })
        .collect::<Vec<_>>();
    let mut prescriptions = trial
        .prescriptions
        .iter()
        .enumerate()
        .map(|(index, prescription)| Prescription {
            name: prescription.name.clone(),
            number_of_fractions: prescription.number_of_fractions,
            dose_value: prescription.dose_value,
            dose_volume: prescription.dose_volume,
            dose_absolute_volume: prescription.dose_absolute_volume,
            prescription_type: prescription.prescription_type.clone(),
            relative_prescription_level: prescription.relative_prescription_level,
            referenced_roi_number: plan
                .treatment_plan
                .prescriptions
                .get(index)
                .and_then(|source| source.referenced_roi_number),
        })
        .collect::<Vec<_>>();
    // A dose-tracking plan may carry source beams + MU but no dose-prescription
    // rows. In that case the plan still has a fractionation pattern; provide a
    // single empty-name structural prescription so the writer can emit the
    // FractionGroupSequence number-of-fractions without inventing a dose value
    // (the target dose stays unset, and source beam MU flows through unchanged).
    if prescriptions.is_empty() {
        if let Some(number_of_fractions) = plan.treatment_plan.number_of_fractions {
            if number_of_fractions > 0.0 {
                prescriptions.push(Prescription {
                    name: String::new(),
                    number_of_fractions,
                    dose_value: None,
                    dose_volume: None,
                    dose_absolute_volume: None,
                    prescription_type: None,
                    relative_prescription_level: None,
                    referenced_roi_number: None,
                });
            }
        }
    }
    let points = plan
        .treatment_plan
        .dose_specification_points
        .iter()
        .filter(|point| !point.name.trim().is_empty() && point.coordinates.len() >= 3)
        .map(|point| PointEntry {
            name: point.name.clone(),
            refpoint: point.coordinates.clone(),
        })
        .collect::<Vec<_>>();
    let iso_center = plan
        .treatment_plan
        .beams
        .first()
        .filter(|beam| beam.isocenter_mm.len() == 3)
        .map(|beam| beam.isocenter_mm.clone())
        .or_else(|| points.first().map(|point| point.refpoint.clone()))
        .unwrap_or_default();
    let beams = trial
        .beams
        .iter()
        .map(|beam| BeamInput {
            name: beam.name.clone(),
            field_id: beam.field_id.clone(),
            beam_number: beam.beam_number,
            beam_dose_value: beam.beam_dose_value,
            modality: beam.modality.clone(),
            set_beam_type: beam.set_beam_type.clone(),
            treatment_delivery_type: "TREATMENT".to_string(),
            machine_name_and_version: beam.machine_name_and_version.clone(),
            machine_energy_name: beam.machine_energy_name.clone(),
            source_axis_distance_mm: plan.export_input.machine.source_axis_distance_mm,
            ssd: beam.ssd,
            dose_rate: beam.dose_rate,
            x_jaws: None,
            primary_dosimeter_unit: None,
            beam_description: None,
            device_types: None,
            private_tags: Vec::new(),
            prescription_point_name: beam.prescription_point_name.clone(),
            prescription_name: beam.prescription_name.clone(),
            prescription_dose: beam.prescription_dose,
            normalized_dose: beam.normalized_dose,
            monitor_units: beam.monitor_units,
            gantry_is_ccw: beam.gantry_is_ccw,
            gantry_is_cw: beam.gantry_is_cw,
            control_points: beam
                .control_points
                .iter()
                .map(|cp| ControlPointInput {
                    weight: cp.weight,
                    left_jaw_position: cp.left_jaw_position,
                    right_jaw_position: cp.right_jaw_position,
                    top_jaw_position: cp.top_jaw_position,
                    bottom_jaw_position: cp.bottom_jaw_position,
                    mlc_leaf_positions_raw: cp.mlc_leaf_positions_raw.clone(),
                    gantry: cp.gantry,
                    collimator: cp.collimator,
                    couch: cp.couch,
                    wedge_name: cp.wedge_name.clone(),
                    wedge_angle: cp.wedge_angle,
                    wedge_orientation: cp.wedge_orientation.clone(),
                    isocenter_position: None,
                    table_top_vertical_position: None,
                    table_top_longitudinal_position: None,
                    table_top_lateral_position: None,
                    table_top_pitch_angle: None,
                    table_top_roll_angle: None,
                    private_tags: Vec::new(),
                })
                .collect(),
        })
        .collect::<Vec<_>>();

    PrepareRtPlanRequest {
        patient_position: patient_position.to_string(),
        iso_center,
        _machine_name: if plan.export_input.machine.name.trim().is_empty() {
            None
        } else {
            Some(plan.export_input.machine.name.clone())
        },
        _machine_version_timestamp: if plan
            .export_input
            .machine
            .version_timestamp
            .trim()
            .is_empty()
        {
            None
        } else {
            Some(plan.export_input.machine.version_timestamp.clone())
        },
        machine_type: if plan.export_input.machine.machine_type.trim().is_empty() {
            None
        } else {
            Some(plan.export_input.machine.machine_type.clone())
        },
        leaf_pairs,
        photon_energies,
        prescriptions,
        points,
        dose_reference_points: Vec::new(),
        beams,
    }
}

fn raystation_patient_meta(metadata: &RayStationCaseMetadata) -> PatientMeta {
    let archive_patient = &metadata.archive.patient;
    let sqlite_patient = metadata.patient.as_ref();
    let record_number = sqlite_patient
        .map(|patient| patient.patient_id.trim())
        .filter(|value| !value.is_empty())
        .or_else(|| {
            let candidate = archive_patient.patient_id.trim();
            (!candidate.is_empty()).then_some(candidate)
        })
        .unwrap_or_default()
        .to_string();
    let foldername = metadata.archive.patient_folder_name();
    let patient_id = if record_number.is_empty() {
        foldername.clone()
    } else {
        record_number.clone()
    };

    PatientMeta {
        mrn: record_number.clone(),
        patientid: patient_id.clone(),
        foldername,
        medical_record_number: record_number.clone(),
        patient_id,
        full_name: optional_trimmed(&archive_patient.display_name),
        last_name: optional_trimmed(&archive_patient.family_name),
        first_name: optional_trimmed(&archive_patient.given_name),
        middle_name: None,
        gender: sqlite_patient
            .and_then(|patient| optional_trimmed(&patient.gender))
            .or_else(|| optional_trimmed(&archive_patient.gender)),
        date_of_birth: sqlite_patient
            .and_then(|patient| optional_trimmed(&patient.date_of_birth))
            .or_else(|| optional_trimmed(&archive_patient.date_of_birth)),
        referring_physician: sqlite_patient
            .and_then(|patient| optional_trimmed(&patient.physician))
            .or_else(|| optional_trimmed(&archive_patient.physician)),
        radiation_oncologist: sqlite_patient
            .and_then(|patient| optional_trimmed(&patient.physician))
            .or_else(|| optional_trimmed(&archive_patient.physician)),
        comment: sqlite_patient
            .and_then(|patient| optional_trimmed(&patient.body_site))
            .or_else(|| optional_trimmed(&archive_patient.body_site)),
    }
}

fn raystation_image_set_id(index: usize, examination_reference: Option<&str>) -> String {
    let base = examination_reference
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(sanitize_stable_id)
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| format!("raystation-image-stack-{}", index));
    format!("{}-{}", base, index)
}

fn raystation_plan_id(index: usize, plan_name: &str) -> String {
    let base = sanitize_stable_id(plan_name.trim());
    if base.is_empty() {
        format!("raystation-plan-{}", index)
    } else {
        format!("{}-{}", base, index)
    }
}

fn sanitize_stable_id(value: &str) -> String {
    value
        .chars()
        .map(|ch| match ch {
            'a'..='z' | 'A'..='Z' | '0'..='9' => ch.to_ascii_lowercase(),
            _ => '-',
        })
        .collect::<String>()
        .trim_matches('-')
        .split('-')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

fn optional_trimmed(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn non_empty_vec(values: Vec<String>) -> Vec<String> {
    values
        .into_iter()
        .filter(|value| !value.trim().is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Write;

    use super::*;
    use dicom_core::{DataElement, PrimitiveValue, VR};
    use dicom_dictionary_std::tags;
    use dicom_object::{FileMetaTableBuilder, InMemDicomObject};
    use pms_raystation::model::{RayStationPrescription, RayStationRoiContour};
    use snap::raw::Encoder;
    use zip::write::SimpleFileOptions;
    use zip::CompressionMethod;
    use zip::ZipWriter;

    fn raystation_test_image(
        image_set_id: &str,
        frame_of_reference_uid: &str,
    ) -> RayStationImageContext {
        RayStationImageContext {
            image_set_id: image_set_id.to_string(),
            examination_name: None,
            study_date: String::new(),
            study_time: String::new(),
            export_input: ExportImageInput {
                image_set_id: image_set_id.to_string(),
                modality: "CT".to_string(),
                study_id: String::new(),
                study_instance_uid: String::new(),
                frame_of_reference_uid: frame_of_reference_uid.to_string(),
                referenced_series_instance_uid: String::new(),
                patient_position: String::new(),
                internal_frame_signs: None,
                dicom_signs: None,
                slice_refs: Vec::new(),
                dicom_slice_lookup: Vec::new(),
                internal_slice_lookup: Vec::new(),
            },
            image_stack: RayStationImageStack::default(),
        }
    }

    #[test]
    fn selects_raystation_primary_image_by_unique_frame_of_reference() {
        let images = vec![
            raystation_test_image("image-a", "1.2.3"),
            raystation_test_image("image-b", "1.2.4"),
        ];
        let plan = RayStationTreatmentPlan {
            frame_of_reference: "1.2.4".to_string(),
            ..Default::default()
        };

        let selected = raystation_primary_image_for_plan(&plan, &images).unwrap();
        assert_eq!(selected.image_set_id, "image-b");
    }

    #[test]
    fn rejects_ambiguous_raystation_primary_image_fallback() {
        let images = vec![
            raystation_test_image("image-a", "1.2.3"),
            raystation_test_image("image-b", "1.2.4"),
        ];
        let plan = RayStationTreatmentPlan::default();

        assert!(raystation_primary_image_for_plan(&plan, &images).is_none());
    }

    fn build_machine_reference_payload(machine_name: &str) -> Vec<u8> {
        assert_eq!(machine_name.len(), 8);

        let mut bytes = Vec::new();
        bytes.push(0x00);
        bytes.extend(1_i32.to_le_bytes());
        bytes.extend((-1_i32).to_le_bytes());
        bytes.extend(1_i32.to_le_bytes());
        bytes.extend(0_i32.to_le_bytes());
        bytes.push(0x0C);
        bytes.extend(7_i32.to_le_bytes());
        bytes.push(27);
        bytes.extend(b"RaySearch.CoreUtilities.NET");
        bytes.push(0x05);
        bytes.extend(3_i32.to_le_bytes());
        bytes.push(39);
        bytes.extend(b"RaySearch.CoreUtilities.MachineIdentity");
        bytes.extend(1_i32.to_le_bytes());
        bytes.push(2);
        bytes.extend(b"Id");
        bytes.push(0x01);
        bytes.extend(7_i32.to_le_bytes());
        bytes.push(0x06);
        bytes.extend(4_i32.to_le_bytes());
        bytes.push(11);
        bytes.extend(b"MACHINE-123");
        bytes.push(0x05);
        bytes.extend(1_i32.to_le_bytes());
        bytes.push(40);
        bytes.extend(b"RaySearch.CoreUtilities.MachineReference");
        bytes.extend(2_i32.to_le_bytes());
        bytes.push(11);
        bytes.extend(b"MachineName");
        bytes.push(8);
        bytes.extend(b"Identity");
        bytes.push(0x01);
        bytes.push(0x04);
        bytes.push(39);
        bytes.extend(b"RaySearch.CoreUtilities.MachineIdentity");
        bytes.extend(7_i32.to_le_bytes());
        bytes.extend(7_i32.to_le_bytes());
        bytes.push(0x06);
        bytes.extend(2_i32.to_le_bytes());
        bytes.push(8);
        bytes.extend(machine_name.as_bytes());
        bytes.push(0x09);
        bytes.extend(3_i32.to_le_bytes());
        bytes.push(0x0B);
        bytes
    }

    fn put_string_inmem(object: &mut InMemDicomObject, tag: dicom_core::Tag, vr: VR, value: &str) {
        object.put(DataElement::new(
            tag,
            vr,
            PrimitiveValue::from(value.to_string()),
        ));
    }

    fn put_u16_inmem(object: &mut InMemDicomObject, tag: dicom_core::Tag, vr: VR, value: u16) {
        object.put(DataElement::new(tag, vr, PrimitiveValue::from(value)));
    }

    fn build_test_dicom_slice_bytes(
        study_uid: &str,
        series_uid: &str,
        frame_uid: &str,
        sop_class_uid: &str,
        sop_instance_uid: &str,
        image_position_patient: &str,
    ) -> Vec<u8> {
        let temp_root = std::env::temp_dir().join("pms-export-context-source-dicom");
        let _ = fs::create_dir_all(&temp_root);
        let temp_path = temp_root.join(format!("{}.dcm", sop_instance_uid.replace('.', "_")));

        let mut object = InMemDicomObject::new_empty();
        put_string_inmem(&mut object, tags::SOP_CLASS_UID, VR::UI, sop_class_uid);
        put_string_inmem(
            &mut object,
            tags::SOP_INSTANCE_UID,
            VR::UI,
            sop_instance_uid,
        );
        put_string_inmem(&mut object, tags::STUDY_INSTANCE_UID, VR::UI, study_uid);
        put_string_inmem(&mut object, tags::STUDY_DATE, VR::DA, "20130627");
        put_string_inmem(&mut object, tags::STUDY_TIME, VR::TM, "141500");
        put_string_inmem(&mut object, tags::SERIES_INSTANCE_UID, VR::UI, series_uid);
        put_string_inmem(&mut object, tags::FRAME_OF_REFERENCE_UID, VR::UI, frame_uid);
        put_string_inmem(&mut object, tags::MODALITY, VR::CS, "CT");
        put_string_inmem(&mut object, tags::PATIENT_POSITION, VR::CS, "HFS");
        put_string_inmem(
            &mut object,
            tags::IMAGE_ORIENTATION_PATIENT,
            VR::DS,
            "1\\0\\0\\0\\1\\0",
        );
        put_string_inmem(
            &mut object,
            tags::IMAGE_POSITION_PATIENT,
            VR::DS,
            image_position_patient,
        );
        put_u16_inmem(&mut object, tags::ROWS, VR::US, 1);
        put_u16_inmem(&mut object, tags::COLUMNS, VR::US, 1);
        put_u16_inmem(&mut object, tags::SAMPLES_PER_PIXEL, VR::US, 1);
        put_u16_inmem(&mut object, tags::BITS_ALLOCATED, VR::US, 16);
        put_string_inmem(
            &mut object,
            tags::PHOTOMETRIC_INTERPRETATION,
            VR::CS,
            "MONOCHROME2",
        );

        object
            .with_meta(
                FileMetaTableBuilder::new()
                    .transfer_syntax("1.2.840.10008.1.2")
                    .media_storage_sop_class_uid(sop_class_uid)
                    .media_storage_sop_instance_uid(sop_instance_uid)
                    .implementation_class_uid("1.2.826.0.1.3680043.10.202.1"),
            )
            .unwrap()
            .write_to_file(&temp_path)
            .unwrap();

        let bytes = fs::read(&temp_path).unwrap();
        let _ = fs::remove_file(&temp_path);
        bytes
    }

    fn build_binaryformatter_jagged_byte_array_payload(arrays: &[Vec<u8>]) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.push(0x00);
        bytes.extend(1_i32.to_le_bytes());
        bytes.extend((-1_i32).to_le_bytes());
        bytes.extend(1_i32.to_le_bytes());
        bytes.extend(0_i32.to_le_bytes());
        bytes.push(0x07);
        bytes.extend(1_i32.to_le_bytes());
        bytes.push(0x01);
        bytes.extend(1_i32.to_le_bytes());
        bytes.extend((arrays.len() as i32).to_le_bytes());
        bytes.push(0x07);
        bytes.push(0x02);
        for (index, array) in arrays.iter().enumerate() {
            bytes.push(0x0F);
            bytes.extend((2_i32 + index as i32).to_le_bytes());
            bytes.extend((array.len() as i32).to_le_bytes());
            bytes.push(0x02);
            bytes.extend(array);
        }
        bytes.push(0x0B);
        bytes
    }

    fn build_raystation_dataset_payload(arrays: &[Vec<u8>]) -> Vec<u8> {
        let binaryformatter = build_binaryformatter_jagged_byte_array_payload(arrays);
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(&binaryformatter).unwrap();
        let gzip_bytes = encoder.finish().unwrap();
        Encoder::new().compress_vec(&gzip_bytes).unwrap()
    }

    #[test]
    fn reorder_raystation_dose_values_for_dicom_maps_clr_xyz_order_to_dicom_preordered_grid() {
        let dimensions = [2usize, 2usize, 3usize];
        let source_values = vec![
            0.0, 1.0, 2.0, 10.0, 11.0, 12.0, 100.0, 101.0, 102.0, 110.0, 111.0, 112.0,
        ];

        let reordered =
            reorder_raystation_dose_values_for_dicom(&source_values, dimensions).unwrap();

        assert_eq!(
            reordered,
            vec![0.0, 100.0, 10.0, 110.0, 1.0, 101.0, 11.0, 111.0, 2.0, 102.0, 12.0, 112.0,]
        );
    }

    #[test]
    fn raystation_399_dose_values_are_already_x_fastest() {
        let source_values = vec![0.0, 1.0, 2.0, 3.0, 4.0, 5.0];

        assert_eq!(
            prepare_raystation_dose_values_for_dicom(&source_values, [3, 1, 2], "3.99.0.2",)
                .unwrap(),
            source_values
        );
    }

    #[test]
    fn raystation_25_dose_values_are_already_x_fastest() {
        let source_values = vec![0.0, 1.0, 2.0, 3.0, 4.0, 5.0];

        assert_eq!(
            prepare_raystation_dose_values_for_dicom(&source_values, [3, 1, 2], "2.5.1.89")
                .unwrap(),
            source_values
        );
    }

    #[test]
    fn raystation_40_dose_values_use_clr_xyz_reordering() {
        let source_values = vec![0.0, 1.0, 2.0, 10.0, 11.0, 12.0];

        assert_eq!(
            prepare_raystation_dose_values_for_dicom(&source_values, [2, 1, 3], "4.0.3.4").unwrap(),
            vec![0.0, 10.0, 1.0, 11.0, 2.0, 12.0]
        );
    }

    #[test]
    fn raystation_47_dose_values_use_clr_xyz_reordering() {
        let source_values = vec![0.0, 1.0, 2.0, 10.0, 11.0, 12.0];

        assert_eq!(
            prepare_raystation_dose_values_for_dicom(&source_values, [2, 1, 3], "4.7.5.4").unwrap(),
            vec![0.0, 10.0, 1.0, 11.0, 2.0, 12.0]
        );
    }

    #[test]
    fn raystation_dose_values_reject_unvalidated_version_layouts() {
        let source_values = vec![0.0, 1.0, 2.0, 3.0, 4.0, 5.0];

        for version in ["3.0.0.253", "4.1.0.0", ""] {
            assert!(
                prepare_raystation_dose_values_for_dicom(&source_values, [3, 1, 2], version,)
                    .unwrap_err()
                    .contains("dose voxel order is not validated")
            );
        }
    }

    fn arc_control_point(segment_number: i64, weight: f64, delta: f64) -> RayStationControlPoint {
        RayStationControlPoint {
            segment_number,
            relative_weight: weight,
            delta_gantry_angle: Some(delta),
            ..Default::default()
        }
    }

    fn dmlc_control_point(segment_number: i64, weight: f64) -> RayStationControlPoint {
        RayStationControlPoint {
            segment_number,
            relative_weight: weight,
            dose_rate: Some(600.0),
            collimator_angle: Some(0.0),
            jaw_positions: vec![-10.0, 10.0, -8.0, 8.0],
            leaf_positions: vec![-2.0, 2.0, -1.0, 1.0],
            ..Default::default()
        }
    }

    #[test]
    fn validates_source_closed_raystation_dmlc() {
        let beam = RayStationBeam {
            name: "DMLC".to_string(),
            delivery_technique: "DMLC".to_string(),
            monitor_units: Some(123.4),
            gantry_angle: Some(90.0),
            couch_angle: Some(0.0),
            collimator_angle: Some(0.0),
            control_points: vec![
                dmlc_control_point(0, 0.0),
                dmlc_control_point(1, 0.4),
                dmlc_control_point(2, 1.0),
            ],
            ..Default::default()
        };
        validate_raystation_dmlc_beam(&beam).unwrap();

        let mut malformed = beam.clone();
        malformed.control_points[1].segment_number = 2;
        assert!(validate_raystation_dmlc_beam(&malformed)
            .unwrap_err()
            .contains("not contiguous"));

        let mut malformed = beam.clone();
        malformed.control_points[1].relative_weight = 1.1;
        assert!(validate_raystation_dmlc_beam(&malformed)
            .unwrap_err()
            .contains("decreases"));

        let mut malformed = beam.clone();
        malformed.control_points[1].jaw_positions.clear();
        assert!(validate_raystation_dmlc_beam(&malformed)
            .unwrap_err()
            .contains("four finite jaw positions"));

        let mut malformed = beam.clone();
        malformed.control_points[1].dose_rate = Some(500.0);
        assert!(validate_raystation_dmlc_beam(&malformed)
            .unwrap_err()
            .contains("varies between control points"));

        let mut malformed = beam.clone();
        malformed.control_points[0].nominal_energy = "6".to_string();
        malformed.control_points[1].nominal_energy = "10".to_string();
        assert!(validate_raystation_dmlc_beam(&malformed)
            .unwrap_err()
            .contains("multiple NominalEnergy"));

        let mut malformed = beam;
        malformed.control_points[1].collimator_angle = Some(10.0);
        assert!(validate_raystation_dmlc_beam(&malformed)
            .unwrap_err()
            .contains("collimator angle varies"));
    }

    #[test]
    fn validates_clockwise_and_counterclockwise_raystation_arcs() {
        let clockwise = RayStationBeam {
            name: "CW".to_string(),
            delivery_technique: "Arc".to_string(),
            gantry_angle: Some(180.1),
            arc_stop_gantry_angle: Some(180.0),
            arc_rotation_direction: "Clockwise".to_string(),
            control_points: vec![
                arc_control_point(0, 0.0, 0.0),
                arc_control_point(1, 0.5, 180.0),
                arc_control_point(2, 1.0, 359.9),
            ],
            ..Default::default()
        };
        validate_raystation_arc_beam(&clockwise).unwrap();
        assert!(
            (raystation_control_point_gantry_angle(&clockwise, &clockwise.control_points[2])
                - 180.0)
                .abs()
                < 1e-9
        );

        let counterclockwise = RayStationBeam {
            name: "CCW".to_string(),
            delivery_technique: "Arc".to_string(),
            gantry_angle: Some(180.0),
            arc_stop_gantry_angle: Some(181.0),
            arc_rotation_direction: "CounterClockwise".to_string(),
            control_points: vec![
                arc_control_point(0, 0.4, 0.0),
                arc_control_point(1, 0.6, -180.0),
                arc_control_point(2, 0.0, -359.0),
            ],
            ..Default::default()
        };
        validate_raystation_arc_beam(&counterclockwise).unwrap();
        assert!(
            (raystation_control_point_gantry_angle(
                &counterclockwise,
                &counterclockwise.control_points[2]
            ) - 181.0)
                .abs()
                < 1e-9
        );

        let mut wrong_stop = clockwise;
        wrong_stop.arc_stop_gantry_angle = Some(190.0);
        assert!(validate_raystation_arc_beam(&wrong_stop)
            .unwrap_err()
            .contains("does not match ArcStopGantryAngle"));
    }

    #[test]
    fn maps_raystation_treatment_plan_intent_without_name_inference() {
        for (source, expected) in [
            ("", "CURATIVE"),
            ("Undefined", "CURATIVE"),
            ("Curative", "CURATIVE"),
            ("Research", "RESEARCH"),
            ("Verification", "VERIFICATION"),
        ] {
            let plan = RayStationTreatmentPlan {
                plan_intent: source.to_string(),
                ..Default::default()
            };
            assert_eq!(raystation_dicom_plan_intent(&plan).unwrap(), expected);
        }

        let unsupported = RayStationTreatmentPlan {
            plan_intent: "FutureIntent".to_string(),
            ..Default::default()
        };
        assert!(raystation_dicom_plan_intent(&unsupported).is_err());
    }

    #[test]
    fn loads_raystation_stable_context_from_archive_metadata() {
        let root = std::env::temp_dir().join("pms-raystation-export-context-test");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        let sqlite_path = root.join("patient.sqlite");
        let connection = rusqlite::Connection::open(&sqlite_path).unwrap();
        let dose_values_payload = Encoder::new()
            .compress_vec(
                &(0..24)
                    .map(|value| value as f64)
                    .flat_map(f64::to_le_bytes)
                    .collect::<Vec<_>>(),
            )
            .unwrap();
        connection
            .execute_batch(
                "
                CREATE TABLE RS_Patient_6 (
                    PatientID TEXT,
                    Gender TEXT,
                    DateOfBirth TEXT,
                    BodySite TEXT,
                    Physician TEXT
                );
                INSERT INTO RS_Patient_6 VALUES ('20802968', 'Other', '2013-06-27T22:00:00.0000000Z', 'Pelvic', 'Dr Ray');

                CREATE TABLE RS_Examination_18 (
                    Name TEXT,
                    PatientPosition TEXT
                );
                INSERT INTO RS_Examination_18 VALUES ('CT 1', 'HFS');

                CREATE TABLE RS_ImageStack_27 (
                    Ref_OnExamination_18 TEXT,
                    Modality TEXT,
                    NrPixels_27 TEXT,
                    PixelSize_27 TEXT,
                    SlicePositions_27 TEXT,
                    RowDirection_27 TEXT,
                    ColumnDirection_27 TEXT,
                    SliceDirection_27 TEXT,
                    Corner_27 TEXT
                );
                INSERT INTO RS_ImageStack_27 VALUES ('CT 1', 'CT', '512,512', '0.98,0.98', '0,2.5,5.0', '1,0,0', '0,1,0', '0,0,1', '-1.0,-2.0,-3.0');

                CREATE TABLE RS_TreatmentPlan_1550 (
                    Id INTEGER,
                    Name TEXT,
                    Comments TEXT,
                    PlannedBy TEXT,
                    IsBackupPlan INTEGER
                );
                INSERT INTO RS_TreatmentPlan_1550 VALUES (-100, '9 Beam', 'Clinical plan', 'jand', 0);

                CREATE TABLE RS_RadiationSet_1553 (
                    Id INTEGER,
                    ParentId_1550_1555 INTEGER,
                    DicomPlanLabel TEXT,
                    PlanGenerationTechnique TEXT,
                    FrameOfReference TEXT
                );
                INSERT INTO RS_RadiationSet_1553 VALUES (-200, -100, '9 Beam DICOM', 'Imrt', '1.2.3.4');

                CREATE TABLE RS_Prescription_1013 (
                    Id INTEGER,
                    Description TEXT,
                    Ref_PrimaryDosePrescription_1095_1235 INTEGER,
                    ParentId_1553_2098 INTEGER
                );
                INSERT INTO RS_Prescription_1013 VALUES (-400, 'PTV Prescription', -500, -200);

                CREATE TABLE RS_RegionOfInterest_29 (
                    Id INTEGER,
                    Name_29_127 TEXT,
                    RoiNumber_29_129 INTEGER,
                    Type_29_1088 TEXT
                );
                INSERT INTO RS_RegionOfInterest_29 VALUES (-501, 'PTV', 36, 'Ptv');

                CREATE TABLE RS_DosePrescription_1095 (
                    Id INTEGER,
                    DoseValue REAL,
                    DoseVolume REAL,
                    PrescriptionType TEXT,
                    Description TEXT,
                    ParentId_1013_1101 INTEGER,
                    DoseAbsoluteVolume REAL,
                    RelativePrescriptionLevel REAL,
                    Ref_OnStructure_29_1100 INTEGER
                );
                INSERT INTO RS_DosePrescription_1095 VALUES (-500, 7200.0, 0.0, 'AverageDose', '', -400, 0.0, 1.0, -501);

                CREATE TABLE RS_FractionationPattern_1705 (
                    NumberOfFractions INTEGER,
                    ParentId_1553_1709 INTEGER
                );
                INSERT INTO RS_FractionationPattern_1705 VALUES (30, -200);

                CREATE TABLE RS_DoseSpecificationPoint_2203 (
                    Coordinates_2203_2204 TEXT,
                    ParentId_1553_2205 INTEGER,
                    Name_2203_2222 TEXT
                );
                INSERT INTO RS_DoseSpecificationPoint_2203 VALUES ('1.0,2.0,3.0', -200, 'DSP1');

                CREATE TABLE RS_TreatmentSetup_63 (
                    Id INTEGER,
                    Modality TEXT,
                    ParentId_1553_1556 INTEGER
                );
                INSERT INTO RS_TreatmentSetup_63 VALUES (-300, 'Photons', -200);

                CREATE TABLE RS_PatientToBeamMapping_1749 (
                    Id INTEGER,
                    IsocenterPoint_1749_1753 TEXT
                );
                INSERT INTO RS_PatientToBeamMapping_1749 VALUES (-610, '0.1,0.2,0.3');

                CREATE TABLE RS_Mlc_20 (
                    NumOfLeafPairs_20_73 INTEGER,
                    LeafYCenterPositions_20_74 TEXT,
                    LeafWidths_20_75 TEXT
                );
                INSERT INTO RS_Mlc_20 VALUES (2, '-0.5,0.5', '1.0,1.0');

                CREATE TABLE RS_Beam_65 (
                    Id INTEGER,
                    ParentId_63_92 INTEGER,
                    Name TEXT,
                    Description TEXT,
                    BeamNumber INTEGER,
                    BeamMU REAL,
                    GantryAngle REAL,
                    CouchAngle REAL,
                    InitialCollimatorAngle REAL,
                    DeliveryTechnique TEXT,
                    ArcRotationDirection TEXT,
                    PatientPosition TEXT,
                    Ref_PatientToBeamMapping_1749_1751 INTEGER
                );
                INSERT INTO RS_Beam_65 VALUES (-600, -300, 'AP', 'Anterior', 1, 100.5, 0.0, 0.0, 10.0, 'SMLC', 'CounterClockwise', 'HFS', -610);

                CREATE TABLE RS_Segment_147 (
                    ParentId_65_162 INTEGER,
                    RelativeWeight REAL,
                    CollimatorAngle REAL,
                    SegmentNumber INTEGER,
                    DoseRate REAL,
                    NominalEnergy_1190_1191 TEXT,
                    JawPositions_147 TEXT,
                    LeafPositions_147 TEXT
                );
                INSERT INTO RS_Segment_147 VALUES (-600, 0.25, 10.0, 0, 500.0, '6', '-9.44,3.5,-6,7.5', '4,4,4,4');

                CREATE TABLE RS_DoseDistribution_75 (
                    Id INTEGER,
                    Ref_ForBeam_65_1505 INTEGER
                );
                INSERT INTO RS_DoseDistribution_75 VALUES (-700, -600);

                CREATE TABLE RS_DoseGrid_85 (
                    Id INTEGER,
                    ParentId_75_85 INTEGER,
                    Ref_DoseValues_87_85 INTEGER,
                    NrVoxels_85 TEXT,
                    VoxelSize_85 TEXT,
                    Corner_85 TEXT
                );
                INSERT INTO RS_DoseGrid_85 VALUES (-800, -700, -900, '4,3,2', '0.2,0.2,0.3', '-1.0,-2.0,-3.0');

                CREATE TABLE RS_DoseValues_87 (
                    Id INTEGER,
                    DoseData_87 BLOB
                );
                INSERT INTO RS_DoseValues_87 VALUES (-900, zeroblob(0));

                CREATE TABLE RS_BeamDoseAtPoint_2207 (
                    ParentId_79_2212 INTEGER,
                    DoseValue REAL,
                    PhysicalDepth REAL,
                    RadiologicalDepth REAL
                );
                INSERT INTO RS_BeamDoseAtPoint_2207 VALUES (-700, 3.99, 11.64, 11.72);
                ",
            )
            .unwrap();
        connection
            .execute(
                "UPDATE RS_DoseValues_87 SET DoseData_87 = ?1 WHERE Id = -900",
                [&dose_values_payload],
            )
            .unwrap();
        drop(connection);

        let archive_path = root.join("sample.rsbak");
        let header = [
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>",
            "<Root>",
            "  <Node Name=\"FileArchiveHeader\" Type=\"RaySearch.CoreServices.ImportExport.Database.FileArchiveHeader\">",
            "    <Property Name=\"ApplicationVersion\">4.0.0.10</Property>",
            "    <Property Name=\"ArchiveType\">Patient</Property>",
            "    <ListProperty Name=\"DataSources\">",
            "      <Item>",
            "        <Node Name=\"DataSourceInfo\" Type=\"RaySearch.CoreServices.ImportExport.Database.DataSourceInfo\">",
            "          <ListProperty Name=\"Aggregates\">",
            "            <Item>",
            "              <Node Name=\"PatientHeaderInfo\" Type=\"RaySearch.CoreServices.ImportExport.Database.PatientHeaderInfo\">",
            "                <Property Name=\"DisplayName\">IMRT Prostate Fallback Planning</Property>",
            "                <Property Name=\"PatientID\">20802968</Property>",
            "                <Property Name=\"FamilyName\">Doe</Property>",
            "                <Property Name=\"GivenName\">Jane</Property>",
            "                <ListProperty Name=\"Plans\">",
            "                  <Item>",
            "                    <Node Name=\"PlanHeaderInfo\" Type=\"RaySearch.CoreServices.ImportExport.Database.PlanHeaderInfo\">",
            "                      <Property Name=\"DisplayName\">9 Beam</Property>",
            "                      <Property Name=\"LastModified\">2013-07-01T11:13:19.0000000Z</Property>",
            "                      <Property Name=\"IsApproved\">False</Property>",
            "                    </Node>",
            "                  </Item>",
            "                </ListProperty>",
            "              </Node>",
            "            </Item>",
            "            <Item>",
            "              <Node Name=\"MachineHeaderInfo\" Type=\"RaySearch.CoreServices.ImportExport.Database.MachineHeaderInfo\">",
            "                <Property Name=\"DisplayName\">TrueBeam STx</Property>",
            "                <Property Name=\"MachineName\">TRUEBEAM</Property>",
            "                <Property Name=\"MachineType\">LINAC</Property>",
            "                <Property Name=\"VersionTimestamp\">2010-04-18 02:37:16</Property>",
            "                <ListProperty Name=\"BeamQualities\">",
            "                  <Item>6X</Item>",
            "                </ListProperty>",
            "              </Node>",
            "            </Item>",
            "          </ListProperty>",
            "          <Property Name=\"Name\">d558138e-ad56-414c-a741-50c77fe1238b</Property>",
            "          <Property Name=\"DomainModelId\">d558138e-ad56-414c-a741-50c77fe1238b</Property>",
            "          <Property Name=\"Dialect\">SQLite3</Property>",
            "          <Property Name=\"InternalPath\">d558138e-ad56-414c-a741-50c77fe1238b</Property>",
            "        </Node>",
            "      </Item>",
            "    </ListProperty>",
            "  </Node>",
            "</Root>",
        ]
        .join("\n");

        let file = std::fs::File::create(&archive_path).unwrap();
        let mut writer = ZipWriter::new(file);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        writer.start_file("ArchiveHeader", options).unwrap();
        writer.write_all(header.as_bytes()).unwrap();
        writer
            .start_file("d558138e-ad56-414c-a741-50c77fe1238b", options)
            .unwrap();
        writer.write_all(&fs::read(&sqlite_path).unwrap()).unwrap();
        writer.finish().unwrap();

        let context = RayStationPatientContext::load(&archive_path).unwrap();

        assert_eq!(context.case.patient_dir(), archive_path.as_path());
        assert_eq!(context.patient_meta().medical_record_number, "20802968");
        assert_eq!(context.patient_meta().dicom_person_name(), "Doe^Jane^^");
        assert_eq!(context.images.len(), 1);
        assert_eq!(context.images[0].export_input.modality, "CT");
        assert_eq!(context.images[0].export_input.patient_position, "HFS");
        assert!(!context.images[0].export_input.study_instance_uid.is_empty());
        assert!(!context.images[0]
            .export_input
            .referenced_series_instance_uid
            .is_empty());
        assert_eq!(
            context.images[0].export_input.frame_of_reference_uid,
            "1.2.3.4"
        );
        assert_eq!(context.images[0].image_stack.dimensions, vec![512, 512, 3]);
        assert_eq!(
            context.images[0].export_input.internal_slice_lookup.len(),
            3
        );
        assert_eq!(context.images[0].export_input.dicom_slice_lookup.len(), 3);
        assert_eq!(
            context.images[0].export_input.internal_slice_lookup[0].table_position,
            0.0
        );
        assert_eq!(
            context.images[0].export_input.internal_slice_lookup[1].table_position,
            2.5
        );
        assert_eq!(
            context.images[0].export_input.dicom_slice_lookup[0].image_position_patient,
            vec![-1.0, -2.0, -3.0]
        );
        assert!(context.images[0].export_input.slice_refs.is_empty());
        assert_eq!(context.plans.len(), 1);
        assert_eq!(context.plans[0].export_input.plan_name, "9 Beam");
        assert_eq!(
            context.plans[0].export_input.software_versions,
            vec!["4.0.0.10".to_string()]
        );
        assert_eq!(context.plans[0].export_input.machine.name, "TRUEBEAM");
        assert_eq!(context.plans[0].export_input.machine.machine_type, "LINAC");
        assert_eq!(
            context.plans[0].export_input.machine.version_timestamp,
            "2010-04-18 02:37:16"
        );
        assert_eq!(context.plans[0].treatment_plan.comments, "Clinical plan");
        assert_eq!(context.plans[0].treatment_plan.planned_by, "jand");
        assert_eq!(
            context.plans[0].treatment_plan.dicom_plan_label,
            "9 Beam DICOM"
        );
        assert_eq!(context.plans[0].treatment_plan.prescriptions.len(), 1);
        assert_eq!(
            context.plans[0].treatment_plan.prescriptions[0].name,
            "PTV Prescription"
        );
        assert_eq!(
            context.plans[0].treatment_plan.prescriptions[0].referenced_roi_number,
            Some(36)
        );
        assert_eq!(
            context.plans[0]
                .treatment_plan
                .dose_specification_points
                .len(),
            1
        );
        assert_eq!(
            context.plans[0].treatment_plan.dose_specification_points[0].name,
            "DSP1"
        );
        assert_eq!(context.plans[0].treatment_plan.beams.len(), 1);
        assert_eq!(context.plans[0].treatment_plan.beams[0].name, "AP");
        assert_eq!(
            context.plans[0].treatment_plan.beams[0].delivery_technique,
            "SMLC"
        );
        assert_eq!(
            context.plans[0].treatment_plan.beams[0]
                .control_points
                .len(),
            1
        );
        assert_eq!(
            context.plans[0].treatment_plan.beams[0].dose_points.len(),
            1
        );
        assert_eq!(
            context.plans[0].treatment_plan.beams[0].dose_points[0].dose_value,
            3.99
        );
        assert_eq!(context.plans[0].export_input.trials.len(), 1);
        assert_eq!(
            context.plans[0].export_input.trials[0].prescriptions.len(),
            1
        );
        assert_eq!(
            context.plans[0].export_input.trials[0].prescriptions[0].name,
            "PTV Prescription"
        );
        assert_eq!(
            context.plans[0].export_input.trials[0].prescriptions[0].number_of_fractions,
            30.0
        );
        assert_eq!(context.plans[0].export_input.trials[0].beams.len(), 1);
        assert_eq!(
            context.plans[0].export_input.trials[0].beams[0].modality,
            "Photons"
        );
        assert_eq!(
            context.plans[0].export_input.trials[0].beams[0].dose_rate,
            Some(500.0)
        );
        assert!(
            (context.plans[0].export_input.trials[0].beams[0]
                .beam_dose_value
                .unwrap()
                - 0.0399)
                .abs()
                < 1e-12
        );
        assert_eq!(
            context.plans[0].export_input.trials[0].beams[0].beam_number,
            Some(1)
        );
        assert_eq!(
            context.plans[0].export_input.trials[0].beams[0].machine_name_and_version,
            "TRUEBEAM: 2010-04-18 02:37:16"
        );
        assert_eq!(
            context.plans[0].export_input.trials[0].beams[0].machine_energy_name,
            "6X"
        );
        assert_eq!(
            context.plans[0].export_input.trials[0].beams[0]
                .prescription_point_name
                .as_deref(),
            Some("DSP1")
        );
        assert_eq!(
            context.plans[0].export_input.trials[0].beams[0].gantry_is_ccw,
            Some(1)
        );
        assert_eq!(
            context.plans[0].export_input.trials[0].beams[0].gantry_is_cw,
            Some(0)
        );
        assert_eq!(
            context.plans[0].export_input.trials[0].beams[0]
                .control_points
                .len(),
            1
        );
        assert_eq!(
            context.plans[0].export_input.trials[0].beams[0].control_points[0].left_jaw_position,
            9.44
        );
        assert_eq!(
            context.plans[0].export_input.trials[0].beams[0].control_points[0].bottom_jaw_position,
            6.0
        );
        assert_eq!(
            context.plans[0].export_input.trials[0].beams[0].control_points[0].top_jaw_position,
            7.5
        );
        assert_eq!(
            context.plans[0].export_input.trials[0].dose_grid.dimensions,
            [4, 3, 2]
        );
        assert_eq!(
            context.plans[0].export_input.trials[0].dose_grid.spacing_mm,
            [2.0, 2.0, 3.0]
        );
        assert_eq!(
            context.plans[0].export_input.trials[0].dose_grid.origin_cm,
            [-1.0, -2.0, -3.0]
        );
        assert_eq!(context.case.image_set_ids.len(), 1);
        assert_eq!(context.case.plans.len(), 1);

        let rtplan_request = context
            .build_plan_rtplan_export_request(&context.plans[0].plan_id, &root)
            .unwrap()
            .unwrap();
        assert_eq!(rtplan_request.write_request.rtplan_date, "20130701");
        assert_eq!(rtplan_request.write_request.rtplan_time, "111319");
        assert_eq!(rtplan_request.write_request.approval_status, "UNAPPROVED");
        assert_eq!(rtplan_request.write_request.operators_name, "jand");
        assert_eq!(
            rtplan_request.write_request.rtplan_description,
            "Clinical plan"
        );
        assert_eq!(
            rtplan_request.write_request.prepare_request.prescriptions[0].referenced_roi_number,
            Some(36)
        );
        assert_eq!(
            rtplan_request.write_request.prepare_request.iso_center,
            vec![1.0, 2.0, 3.0]
        );
        assert_eq!(
            rtplan_request
                .write_request
                .prepare_request
                .leaf_pairs
                .len(),
            2
        );
        assert_eq!(
            rtplan_request.write_request.prepare_request.beams[0].control_points[0]
                .mlc_leaf_positions_raw
                .as_deref(),
            Some("4,4,4,4")
        );

        let rtdose_request = context
            .build_plan_rtdose_export_request(&context.plans[0].plan_id, &root)
            .unwrap()
            .unwrap();
        let expected_plan_dose = vec![
            0.0, 1.8, 3.6, 5.4, 0.6, 2.4, 4.2, 6.0, 1.2, 3.0, 4.8, 6.6, 0.3, 2.1, 3.9, 5.7, 0.9,
            2.7, 4.5, 6.3, 1.5, 3.3, 5.1, 6.9,
        ];
        assert!(rtdose_request
            .preordered_values_f64
            .iter()
            .zip(expected_plan_dose)
            .all(|(actual, expected)| (actual - expected).abs() < 1e-12));
        assert!(rtdose_request
            .write_request
            .prepare_request
            .beams
            .is_empty());
        assert_eq!(
            rtdose_request.write_request.prepare_request.dimensions,
            [4, 3, 2]
        );
        assert_eq!(
            rtdose_request.write_request.prepare_request.spacing_mm,
            [2.0, 2.0, 3.0]
        );
        assert_eq!(
            rtdose_request.write_request.image_position_patient,
            vec![-10.0, 16.0, 27.0]
        );
        assert_eq!(
            rtdose_request.write_request.image_orientation_patient,
            vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0]
        );

        let response = pms_dicom::export_preordered_rtdose_f64(
            &rtdose_request.write_request,
            &rtdose_request.preordered_values_f64,
        )
        .unwrap();
        assert!(response.has_output);
        assert!(response.diagnostics.is_empty());

        let object = dicom_object::open_file(&rtdose_request.write_request.output_file).unwrap();
        assert_eq!(
            object
                .element(dicom_dictionary_std::tags::NUMBER_OF_FRAMES)
                .unwrap()
                .to_str()
                .unwrap(),
            "2"
        );
        assert_eq!(
            object
                .element(dicom_dictionary_std::tags::ROWS)
                .unwrap()
                .to_int::<i32>()
                .unwrap(),
            3
        );
        assert_eq!(
            object
                .element(dicom_dictionary_std::tags::COLUMNS)
                .unwrap()
                .to_int::<i32>()
                .unwrap(),
            4
        );
        let dose_grid_scaling = object
            .element(dicom_core::Tag(0x3004, 0x000E))
            .unwrap()
            .to_str()
            .unwrap()
            .parse::<f64>()
            .unwrap();
        assert!((dose_grid_scaling - 6.9_f64 / 65535.0).abs() < 1e-15);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn build_plan_rtdose_export_request_respects_prescription_blockers() {
        let root = std::env::temp_dir().join("pms-raystation-rtdose-blocker-test");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        let sqlite_path = root.join("patient.sqlite");
        let connection = rusqlite::Connection::open(&sqlite_path).unwrap();
        let machine_reference_payload = build_machine_reference_payload("TRUEBEAM");
        let dose_values_payload = Encoder::new()
            .compress_vec(
                &(0..24)
                    .map(|value| value as f64)
                    .flat_map(f64::to_le_bytes)
                    .collect::<Vec<_>>(),
            )
            .unwrap();
        connection
            .execute_batch(
                "
                CREATE TABLE RS_Patient_6 (PatientID TEXT, Gender TEXT, DateOfBirth TEXT, BodySite TEXT, Physician TEXT);
                INSERT INTO RS_Patient_6 VALUES ('20802968', 'Other', '2013-06-27T22:00:00.0000000Z', 'Pelvic', 'Dr Ray');
                CREATE TABLE RS_Examination_18 (Name TEXT, PatientPosition TEXT);
                INSERT INTO RS_Examination_18 VALUES ('CT 1', 'HFS');
                CREATE TABLE RS_ImageStack_27 (Ref_OnExamination_18 TEXT, Modality TEXT, NrPixels_27 TEXT, PixelSize_27 TEXT, SlicePositions_27 TEXT, RowDirection_27 TEXT, ColumnDirection_27 TEXT, SliceDirection_27 TEXT, Corner_27 TEXT);
                INSERT INTO RS_ImageStack_27 VALUES ('CT 1', 'CT', '512,512', '0.98,0.98', '0,2.5,5.0', '1,0,0', '0,1,0', '0,0,1', '-1.0,-2.0,-3.0');
                CREATE TABLE RS_TreatmentPlan_1550 (Id INTEGER, Name TEXT, Comments TEXT, PlannedBy TEXT, IsBackupPlan INTEGER);
                INSERT INTO RS_TreatmentPlan_1550 VALUES (-100, '9 Beam', 'Clinical plan', 'jand', 0);
                CREATE TABLE RS_RadiationSet_1553 (Id INTEGER, ParentId_1550_1555 INTEGER, DicomPlanLabel TEXT, PlanGenerationTechnique TEXT, FrameOfReference TEXT);
                INSERT INTO RS_RadiationSet_1553 VALUES (-200, -100, '9 Beam DICOM', 'Imrt', '1.2.3.4');
                CREATE TABLE RS_Prescription_1013 (Id INTEGER, Description TEXT, Ref_PrimaryDosePrescription_1095_1235 INTEGER, ParentId_1553_2098 INTEGER);
                INSERT INTO RS_Prescription_1013 VALUES (-400, 'PTV Prescription', -500, -200);
                CREATE TABLE RS_DosePrescription_1095 (Id INTEGER, DoseValue REAL, DoseVolume REAL, PrescriptionType TEXT, Description TEXT, ParentId_1013_1101 INTEGER, DoseAbsoluteVolume REAL, RelativePrescriptionLevel REAL);
                INSERT INTO RS_DosePrescription_1095 VALUES (-500, 7200.0, 0.0, 'AverageDose', '', -400, 0.0, 1.0);
                CREATE TABLE RS_FractionationPattern_1705 (NumberOfFractions INTEGER, ParentId_1553_1709 INTEGER);
                INSERT INTO RS_FractionationPattern_1705 VALUES (30, -200);
                CREATE TABLE RS_TreatmentSetup_63 (Id INTEGER, Modality TEXT, ParentId_1553_1556 INTEGER, MachineReference BLOB);
                INSERT INTO RS_TreatmentSetup_63 VALUES (-300, 'Photons', -200, zeroblob(0));
                CREATE TABLE RS_PatientToBeamMapping_1749 (Id INTEGER, IsocenterPoint_1749_1753 TEXT);
                INSERT INTO RS_PatientToBeamMapping_1749 VALUES (-610, '0.1,0.2,0.3');
                CREATE TABLE RS_Mlc_20 (NumOfLeafPairs_20_73 INTEGER, LeafYCenterPositions_20_74 TEXT, LeafWidths_20_75 TEXT);
                INSERT INTO RS_Mlc_20 VALUES (2, '-0.5,0.5', '1.0,1.0');
                CREATE TABLE RS_Beam_65 (Id INTEGER, ParentId_63_92 INTEGER, Name TEXT, Description TEXT, BeamNumber INTEGER, BeamMU REAL, GantryAngle REAL, CouchAngle REAL, InitialCollimatorAngle REAL, DeliveryTechnique TEXT, PatientPosition TEXT, Ref_PatientToBeamMapping_1749_1751 INTEGER, MachineReference BLOB);
                INSERT INTO RS_Beam_65 VALUES (-600, -300, 'AP', 'Anterior', 1, 100.5, 0.0, 0.0, 10.0, 'SMLC', 'HFS', -610, zeroblob(0));
                CREATE TABLE RS_Segment_147 (ParentId_65_162 INTEGER, RelativeWeight REAL, CollimatorAngle REAL, SegmentNumber INTEGER, DoseRate REAL, JawPositions_147 TEXT, LeafPositions_147 TEXT);
                INSERT INTO RS_Segment_147 VALUES (-600, 0.25, 10.0, 0, 500.0, '-9.44,3.5,-6,7.5', '4,4,4,4');
                CREATE TABLE RS_DoseDistribution_75 (Id INTEGER, Ref_ForBeam_65_1505 INTEGER);
                INSERT INTO RS_DoseDistribution_75 VALUES (-700, -600);
                CREATE TABLE RS_DoseGrid_85 (Id INTEGER, ParentId_75_85 INTEGER, Ref_DoseValues_87_85 INTEGER, NrVoxels_85 TEXT, VoxelSize_85 TEXT, Corner_85 TEXT);
                INSERT INTO RS_DoseGrid_85 VALUES (-800, -700, -900, '4,3,2', '0.2,0.2,0.3', '-1.0,-2.0,-3.0');
                CREATE TABLE RS_DoseValues_87 (Id INTEGER, DoseData_87 BLOB);
                INSERT INTO RS_DoseValues_87 VALUES (-900, zeroblob(0));
                CREATE TABLE RS_BeamDoseAtPoint_2207 (ParentId_79_2212 INTEGER, DoseValue REAL, PhysicalDepth REAL, RadiologicalDepth REAL);
                INSERT INTO RS_BeamDoseAtPoint_2207 VALUES (-700, 3.99, 11.64, 11.72);
                ",
            )
            .unwrap();
        connection
            .execute(
                "UPDATE RS_DoseValues_87 SET DoseData_87 = ?1 WHERE Id = -900",
                [&dose_values_payload],
            )
            .unwrap();
        connection
            .execute(
                "UPDATE RS_Beam_65 SET MachineReference = ?1 WHERE Id = -600",
                rusqlite::params![&machine_reference_payload],
            )
            .unwrap();
        drop(connection);

        let archive_path = root.join("sample.rsbak");
        let header = [
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>",
            "<Root>",
            "  <Node Name=\"FileArchiveHeader\" Type=\"RaySearch.CoreServices.ImportExport.Database.FileArchiveHeader\">",
            "    <Property Name=\"ApplicationVersion\">4.0.0.10</Property>",
            "    <Property Name=\"ArchiveType\">Patient</Property>",
            "    <ListProperty Name=\"DataSources\">",
            "      <Item>",
            "        <Node Name=\"DataSourceInfo\" Type=\"RaySearch.CoreServices.ImportExport.Database.DataSourceInfo\">",
            "          <ListProperty Name=\"Aggregates\">",
            "            <Item>",
            "              <Node Name=\"PatientHeaderInfo\" Type=\"RaySearch.CoreServices.ImportExport.Database.PatientHeaderInfo\">",
            "                <Property Name=\"DisplayName\">IMRT Prostate Fallback Planning</Property>",
            "                <Property Name=\"PatientID\">20802968</Property>",
            "                <Property Name=\"FamilyName\">Doe</Property>",
            "                <Property Name=\"GivenName\">Jane</Property>",
            "                <ListProperty Name=\"Plans\">",
            "                  <Item>",
            "                    <Node Name=\"PlanHeaderInfo\" Type=\"RaySearch.CoreServices.ImportExport.Database.PlanHeaderInfo\">",
            "                      <Property Name=\"DisplayName\">9 Beam</Property>",
            "                    </Node>",
            "                  </Item>",
            "                </ListProperty>",
            "              </Node>",
            "            </Item>",
            "          </ListProperty>",
            "          <Property Name=\"Name\">d558138e-ad56-414c-a741-50c77fe1238b</Property>",
            "          <Property Name=\"DomainModelId\">d558138e-ad56-414c-a741-50c77fe1238b</Property>",
            "          <Property Name=\"Dialect\">SQLite3</Property>",
            "          <Property Name=\"InternalPath\">d558138e-ad56-414c-a741-50c77fe1238b</Property>",
            "        </Node>",
            "      </Item>",
            "    </ListProperty>",
            "  </Node>",
            "</Root>",
        ]
        .join("\n");

        let file = std::fs::File::create(&archive_path).unwrap();
        let mut writer = ZipWriter::new(file);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        writer.start_file("ArchiveHeader", options).unwrap();
        writer.write_all(header.as_bytes()).unwrap();
        writer
            .start_file("d558138e-ad56-414c-a741-50c77fe1238b", options)
            .unwrap();
        writer.write_all(&fs::read(&sqlite_path).unwrap()).unwrap();
        writer.finish().unwrap();

        let mut context = RayStationPatientContext::load(&archive_path).unwrap();
        context.plans[0].export_input.trials[0]
            .prescriptions
            .clear();
        context.plans[0].treatment_plan.prescriptions.clear();
        context.plans[0].treatment_plan.prescription_source_note = Some(
            "source has prescription scaffold rows but no primary dose-prescription link or dose-prescription rows"
                .to_string(),
        );

        // With a fractionation pattern present, the plan now exports with a
        // structural (dose-less) prescription carrying the number of fractions,
        // rather than being blocked.
        let request = context
            .build_plan_rtdose_export_request(&context.plans[0].plan_id, &root)
            .unwrap();

        assert!(request.is_some());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn loads_raystation_source_dicom_uids_into_image_context() {
        let root = std::env::temp_dir().join("pms-export-context-source-dicom-archive");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        let sqlite_path = root.join("patient.sqlite");
        let connection = rusqlite::Connection::open(&sqlite_path).unwrap();
        let source_slices = vec![
            build_test_dicom_slice_bytes(
                "1.2.3.4.10",
                "1.2.3.4.20",
                "1.2.3.4.30",
                "1.2.840.10008.5.1.4.1.1.2",
                "1.2.3.4.100",
                "-240.0\\-180.0\\-32.0",
            ),
            build_test_dicom_slice_bytes(
                "1.2.3.4.10",
                "1.2.3.4.20",
                "1.2.3.4.30",
                "1.2.840.10008.5.1.4.1.1.2",
                "1.2.3.4.101",
                "-240.0\\-180.0\\-30.0",
            ),
            build_test_dicom_slice_bytes(
                "1.2.3.4.10",
                "1.2.3.4.20",
                "1.2.3.4.30",
                "1.2.840.10008.5.1.4.1.1.2",
                "1.2.3.4.102",
                "-240.0\\-180.0\\-28.0",
            ),
        ];
        let dataset_payload = build_raystation_dataset_payload(&source_slices);
        let pixel_payload = Encoder::new().compress_vec(&[1_u8, 0, 2, 0, 3, 0]).unwrap();

        connection
            .execute_batch(
                "
                CREATE TABLE RS_Patient_6 (PatientID TEXT, Gender TEXT, DateOfBirth TEXT, BodySite TEXT, Physician TEXT);
                INSERT INTO RS_Patient_6 VALUES ('20802968', 'Other', '2013-06-27T22:00:00.0000000Z', 'Pelvic', 'Dr Ray');

                CREATE TABLE RS_Examination_18 (Name TEXT, PatientPosition TEXT);
                INSERT INTO RS_Examination_18 VALUES ('Planning CT', 'HFS');

                CREATE TABLE RS_ImageStack_27 (
                    Ref_OnExamination_18 TEXT,
                    Modality TEXT,
                    NrPixels_27 TEXT,
                    PixelSize_27 TEXT,
                    SlicePositions_27 TEXT,
                    ImportedDicomSliceUIDs_27 TEXT,
                    RowDirection_27 TEXT,
                    ColumnDirection_27 TEXT,
                    SliceDirection_27 TEXT,
                    Corner_27 TEXT,
                    PixelData_27 BLOB,
                    DicomDataSet_27 BLOB
                );
                INSERT INTO RS_ImageStack_27 VALUES (
                    'Planning CT', 'CT', '1,1,3', '1.0,1.0', '0,0.2,0.4',
                    '9.9.9.1 9.9.9.2 9.9.9.3',
                    '1,0,0', '0,1,0', '0,0,1', '-1.0,-2.0,-3.0', zeroblob(0), zeroblob(0)
                );

                CREATE TABLE RS_TreatmentPlan_1550 (Id INTEGER, Name TEXT, Comments TEXT, PlannedBy TEXT, IsBackupPlan INTEGER);
                INSERT INTO RS_TreatmentPlan_1550 VALUES (-100, '9 Beam', 'Clinical plan', 'jand', 0);

                CREATE TABLE RS_RadiationSet_1553 (Id INTEGER, ParentId_1550_1555 INTEGER, DicomPlanLabel TEXT, PlanGenerationTechnique TEXT, FrameOfReference TEXT);
                INSERT INTO RS_RadiationSet_1553 VALUES (-200, -100, '9 Beam DICOM', 'Imrt', '9.9.9.9');
                "
            )
            .unwrap();
        connection
            .execute(
                "UPDATE RS_ImageStack_27 SET PixelData_27 = ?1, DicomDataSet_27 = ?2",
                rusqlite::params![&pixel_payload, &dataset_payload],
            )
            .unwrap();
        drop(connection);

        let archive_path = root.join("sample.rsbak");
        let header = [
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>",
            "<Root>",
            "  <Node Name=\"FileArchiveHeader\" Type=\"RaySearch.CoreServices.ImportExport.Database.FileArchiveHeader\">",
            "    <Property Name=\"ApplicationVersion\">4.0.0.10</Property>",
            "    <Property Name=\"ArchiveType\">Patient</Property>",
            "    <ListProperty Name=\"DataSources\">",
            "      <Item>",
            "        <Node Name=\"DataSourceInfo\" Type=\"RaySearch.CoreServices.ImportExport.Database.DataSourceInfo\">",
            "          <ListProperty Name=\"Aggregates\">",
            "            <Item>",
            "              <Node Name=\"PatientHeaderInfo\" Type=\"RaySearch.CoreServices.ImportExport.Database.PatientHeaderInfo\">",
            "                <Property Name=\"DisplayName\">IMRT Prostate Fallback Planning</Property>",
            "                <Property Name=\"PatientID\">20802968</Property>",
            "                <Property Name=\"FamilyName\">Doe</Property>",
            "                <Property Name=\"GivenName\">Jane</Property>",
            "                <ListProperty Name=\"Plans\">",
            "                  <Item>",
            "                    <Node Name=\"PlanHeaderInfo\" Type=\"RaySearch.CoreServices.ImportExport.Database.PlanHeaderInfo\">",
            "                      <Property Name=\"DisplayName\">9 Beam</Property>",
            "                    </Node>",
            "                  </Item>",
            "                </ListProperty>",
            "              </Node>",
            "            </Item>",
            "          </ListProperty>",
            "          <Property Name=\"Name\">d558138e-ad56-414c-a741-50c77fe1238b</Property>",
            "          <Property Name=\"DomainModelId\">d558138e-ad56-414c-a741-50c77fe1238b</Property>",
            "          <Property Name=\"Dialect\">SQLite3</Property>",
            "          <Property Name=\"InternalPath\">d558138e-ad56-414c-a741-50c77fe1238b</Property>",
            "        </Node>",
            "      </Item>",
            "    </ListProperty>",
            "  </Node>",
            "</Root>",
        ]
        .join("\n");

        let file = std::fs::File::create(&archive_path).unwrap();
        let mut writer = ZipWriter::new(file);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        writer.start_file("ArchiveHeader", options).unwrap();
        writer.write_all(header.as_bytes()).unwrap();
        writer
            .start_file("d558138e-ad56-414c-a741-50c77fe1238b", options)
            .unwrap();
        writer.write_all(&fs::read(&sqlite_path).unwrap()).unwrap();
        writer.finish().unwrap();

        let context = RayStationPatientContext::load(&archive_path).unwrap();

        assert_eq!(context.images.len(), 1);
        assert_eq!(context.images[0].study_date, "20130627");
        assert_eq!(context.images[0].study_time, "141500");
        assert_eq!(
            context.images[0].export_input.study_instance_uid,
            "1.2.3.4.10"
        );
        assert_eq!(
            context.images[0]
                .export_input
                .referenced_series_instance_uid,
            "1.2.3.4.20"
        );
        assert_eq!(
            context.images[0].export_input.frame_of_reference_uid,
            "1.2.3.4.30"
        );
        assert_eq!(context.images[0].export_input.slice_refs.len(), 3);
        assert_eq!(
            context.images[0].export_input.slice_refs[0].instance_uid,
            "1.2.3.4.100"
        );
        assert_eq!(
            context.images[0].export_input.slice_refs[0].sop_class_uid,
            "1.2.840.10008.5.1.4.1.1.2"
        );
        assert_eq!(context.images[0].export_input.dicom_slice_lookup.len(), 3);
        assert_eq!(
            context.images[0].export_input.dicom_slice_lookup[0].instance_uid,
            "1.2.3.4.100"
        );
        assert_eq!(
            context.images[0].export_input.dicom_slice_lookup[0].image_position_patient,
            vec![-240.0, -180.0, -32.0]
        );
        assert_eq!(
            context.images[0].export_input.dicom_slice_lookup[2].instance_uid,
            "1.2.3.4.102"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn raystation_trial_inputs_leave_prescription_point_empty_for_roi_based_prescription_without_dsp(
    ) {
        let plan = RayStationTreatmentPlan {
            name: "NPC-3 MCO".to_string(),
            dicom_plan_label: "npc3-mco".to_string(),
            prescriptions: vec![RayStationPrescription {
                name: "7040@95% ROI".to_string(),
                number_of_fractions: 33.0,
                dose_value: 7040.0,
                dose_volume: 95.0,
                dose_absolute_volume: 0.0,
                prescription_type: "DoseAtVolume".to_string(),
                relative_prescription_level: 1.0,
                referenced_roi_number: None,
            }],
            beams: vec![RayStationBeam {
                name: "Beam 1".to_string(),
                description: "Beam 1".to_string(),
                modality: "Photons".to_string(),
                beam_number: Some(1),
                monitor_units: Some(100.0),
                ..Default::default()
            }],
            ..Default::default()
        };
        let image_stack = RayStationImageStack {
            dimensions: vec![256, 256, 2],
            pixel_size_mm: vec![1.25, 1.25],
            slice_positions_cm: vec![0.0, 0.3],
            corner_mm: vec![10.0, 20.0, 30.0],
            ..Default::default()
        };

        let trials = raystation_trial_inputs(&plan, Some(&image_stack), None, None, &[], None);

        assert_eq!(trials.len(), 1);
        assert_eq!(trials[0].prescriptions.len(), 1);
        assert_eq!(trials[0].beams.len(), 1);
        assert_eq!(trials[0].beams[0].beam_number, Some(1));
        assert_eq!(trials[0].beams[0].field_id.as_deref(), Some("Beam 1"));
        assert_eq!(trials[0].beams[0].prescription_name, "7040@95% ROI");
        assert_eq!(trials[0].beams[0].prescription_dose, 7040.0);
        assert_eq!(trials[0].beams[0].normalized_dose, 0.0);
        assert_eq!(trials[0].beams[0].prescription_point_name, None);
        assert_eq!(trials[0].dose_grid.dimensions, [256, 256, 2]);
        assert_eq!(trials[0].dose_grid.spacing_mm, [1.25, 1.25, 3.0]);
        assert_eq!(trials[0].dose_grid.origin_cm, [1.0, 2.0, 3.0]);
    }

    #[test]
    fn raystation_gantry_rotation_flags_map_common_values() {
        assert_eq!(
            raystation_gantry_rotation_flags("CounterClockwise"),
            (Some(1), Some(0))
        );
        assert_eq!(raystation_gantry_rotation_flags("CCW"), (Some(1), Some(0)));
        assert_eq!(
            raystation_gantry_rotation_flags("Clockwise"),
            (Some(0), Some(1))
        );
        assert_eq!(raystation_gantry_rotation_flags("CW"), (Some(0), Some(1)));
        assert_eq!(raystation_gantry_rotation_flags(""), (None, None));
        assert_eq!(raystation_gantry_rotation_flags("Static"), (None, None));
    }

    #[test]
    fn raystation_single_machine_energy_name_requires_unique_quality() {
        let mut metadata = RayStationCaseMetadata::default();
        metadata
            .archive
            .machine_summaries
            .push(pms_raystation::archive::RayStationMachineHeader {
                display_name: "TrueBeam STx".to_string(),
                machine_name: "TRUEBEAM".to_string(),
                machine_type: String::new(),
                version_timestamp: String::new(),
                beam_qualities: vec!["6X".to_string(), "6X".to_string()],
            });
        assert_eq!(
            raystation_single_machine_energy_name(&metadata).as_deref(),
            Some("6X")
        );

        metadata.archive.machine_summaries[0].beam_qualities =
            vec!["6X".to_string(), "10X".to_string()];
        assert_eq!(raystation_single_machine_energy_name(&metadata), None);

        metadata.archive.machine_summaries[0].beam_qualities =
            vec!["6".to_string(), "Generic CT".to_string()];
        assert_eq!(
            raystation_machine_energy_candidates(&metadata),
            vec!["6".to_string()]
        );
        assert_eq!(
            raystation_single_machine_energy_name(&metadata).as_deref(),
            Some("6")
        );
    }

    #[test]
    fn raystation_single_machine_name_and_version_uses_archive_header_version() {
        let mut metadata = RayStationCaseMetadata::default();
        metadata
            .archive
            .machine_summaries
            .push(pms_raystation::archive::RayStationMachineHeader {
                display_name: "TrueBeam STx".to_string(),
                machine_name: "TRUEBEAM".to_string(),
                machine_type: String::new(),
                version_timestamp: "2010-04-18 02:37:16".to_string(),
                beam_qualities: Vec::new(),
            });

        assert_eq!(
            raystation_single_machine_name_and_version(&metadata).as_deref(),
            Some("TRUEBEAM: 2010-04-18 02:37:16")
        );

        metadata.archive.machine_summaries[0]
            .version_timestamp
            .clear();
        assert_eq!(
            raystation_single_machine_name_and_version(&metadata).as_deref(),
            Some("TRUEBEAM")
        );
    }

    #[test]
    fn raystation_plan_selects_mlc_by_machine_name_and_commissioning_time() {
        let plan = RayStationTreatmentPlan {
            beams: vec![1, 2]
                .into_iter()
                .map(|beam_number| RayStationBeam {
                    modality: "Photons".to_string(),
                    beam_number: Some(beam_number),
                    machine_reference_machine_name: "VARIAN-TRILOGY-1".to_string(),
                    machine_reference_commissioning_time: "2013-05-21 18:21:36".to_string(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        let mut metadata = RayStationCaseMetadata::default();
        metadata.mlc_geometries = vec![
            RayStationMlcGeometry {
                machine_name: "VMAT".to_string(),
                machine_commissioning_time: "2012-12-22T08:26:44.0000000".to_string(),
                machine_owner_declared: true,
                number_of_leaf_pairs: 40,
                leaf_center_positions_cm: vec![0.0; 40],
                leaf_widths_cm: vec![1.0; 40],
            },
            RayStationMlcGeometry {
                machine_name: "VARIAN-TRILOGY-1".to_string(),
                machine_commissioning_time: "2013-05-21T18:21:36.0000000".to_string(),
                machine_owner_declared: true,
                number_of_leaf_pairs: 60,
                leaf_center_positions_cm: vec![0.0; 60],
                leaf_widths_cm: vec![1.0; 60],
            },
            RayStationMlcGeometry {
                machine_name: "VMAT".to_string(),
                machine_commissioning_time: "2012-09-09T15:32:57.0000000".to_string(),
                machine_owner_declared: true,
                number_of_leaf_pairs: 40,
                leaf_center_positions_cm: vec![0.0; 40],
                leaf_widths_cm: vec![1.0; 40],
            },
        ];

        assert_eq!(
            raystation_plan_machine_leaf_pairs(&plan, &metadata).len(),
            60
        );

        let mut mixed_machine_plan = plan;
        mixed_machine_plan.beams[1].machine_reference_commissioning_time =
            "2012-12-22 08:26:44".to_string();
        assert!(raystation_plan_machine_leaf_pairs(&mixed_machine_plan, &metadata).is_empty());

        let mut singleton_metadata = RayStationCaseMetadata::default();
        singleton_metadata.mlc_geometries = vec![metadata.mlc_geometries[1].clone()];
        let mut mismatched_plan = mixed_machine_plan;
        for beam in &mut mismatched_plan.beams {
            beam.machine_reference_machine_name = "OTHER-MACHINE".to_string();
            beam.machine_reference_commissioning_time = "2013-05-21 18:21:36".to_string();
        }
        assert!(
            raystation_plan_machine_leaf_pairs(&mismatched_plan, &singleton_metadata).is_empty()
        );

        singleton_metadata.mlc_geometries[0].machine_name.clear();
        singleton_metadata.mlc_geometries[0]
            .machine_commissioning_time
            .clear();
        assert!(
            raystation_plan_machine_leaf_pairs(&mismatched_plan, &singleton_metadata).is_empty()
        );

        singleton_metadata.mlc_geometries[0].machine_owner_declared = false;
        assert_eq!(
            raystation_plan_machine_leaf_pairs(&mismatched_plan, &singleton_metadata).len(),
            60
        );

        mismatched_plan.beams[1].machine_reference_machine_name = "MIXED-MACHINE".to_string();
        assert!(
            raystation_plan_machine_leaf_pairs(&mismatched_plan, &singleton_metadata).is_empty()
        );

        mismatched_plan.beams[1].machine_reference_machine_name = "OTHER-MACHINE".to_string();
        mismatched_plan.beams[1]
            .machine_reference_commissioning_time
            .clear();
        assert!(
            raystation_plan_machine_leaf_pairs(&mismatched_plan, &singleton_metadata).is_empty()
        );

        mismatched_plan.beams[1].machine_reference_commissioning_time =
            "not-a-timestamp".to_string();
        assert!(
            raystation_plan_machine_leaf_pairs(&mismatched_plan, &singleton_metadata).is_empty()
        );

        for beam in &mut mismatched_plan.beams {
            beam.machine_reference_commissioning_time.clear();
        }
        assert_eq!(
            raystation_plan_machine_leaf_pairs(&mismatched_plan, &singleton_metadata).len(),
            60
        );
    }

    #[test]
    fn raystation_machine_time_key_validates_full_timestamp() {
        for value in [
            "20130521182136",
            "2013-05-21 18:21:36",
            "2013-05-21T18:21:36.0000000",
        ] {
            assert_eq!(
                raystation_machine_time_key(value).as_deref(),
                Some("20130521182136")
            );
        }

        for value in [
            "2013-02-29T18:21:36",
            "2013-05-21T24:21:36",
            "2013-05-21T18:60:36",
            "2013-05-21T18:21:60",
            "2013-05-21T18:21:36garbage",
            "2013-05-21T18:21:36.1234567890",
        ] {
            assert_eq!(raystation_machine_time_key(value), None, "{value}");
        }
    }

    #[test]
    fn raystation_beam_machine_name_and_version_prefers_machine_reference_fields() {
        let beam = RayStationBeam {
            machine_reference_machine_name: "TRUEBEAM".to_string(),
            machine_reference_version_timestamp: "2010-04-18 02:37:16".to_string(),
            ..Default::default()
        };

        assert_eq!(
            raystation_beam_machine_name_and_version(&beam, Some("ARCHIVE: 2001-01-01 00:00:00")),
            "TRUEBEAM: 2010-04-18 02:37:16"
        );

        let beam_without_version = RayStationBeam {
            machine_reference_machine_name: "TRUEBEAM".to_string(),
            ..Default::default()
        };
        assert_eq!(
            raystation_beam_machine_name_and_version(
                &beam_without_version,
                Some("ARCHIVE: 2001-01-01 00:00:00")
            ),
            "TRUEBEAM"
        );

        let beam_with_commissioning_time = RayStationBeam {
            machine_reference_machine_name: "TRUEBEAM".to_string(),
            machine_reference_commissioning_time: "2012-08-16 08:29:52".to_string(),
            ..Default::default()
        };
        assert_eq!(
            raystation_beam_machine_name_and_version(
                &beam_with_commissioning_time,
                Some("ARCHIVE: 2001-01-01 00:00:00")
            ),
            "TRUEBEAM: 2012-08-16 08:29:52"
        );

        assert_eq!(
            raystation_beam_machine_name_and_version(
                &RayStationBeam::default(),
                Some("ARCHIVE: 2001-01-01 00:00:00")
            ),
            "ARCHIVE: 2001-01-01 00:00:00"
        );
    }

    #[test]
    fn raystation_beam_machine_energy_name_prefers_unique_segment_energy_match() {
        let beam = RayStationBeam {
            control_points: vec![RayStationControlPoint {
                nominal_energy: "6".to_string(),
                ..Default::default()
            }],
            ..Default::default()
        };

        assert_eq!(
            raystation_beam_machine_energy_name(
                &beam,
                &["6X".to_string(), "10X".to_string()],
                None,
            ),
            "6X"
        );
        assert_eq!(
            raystation_beam_machine_energy_name(
                &beam,
                &["6FFF".to_string(), "6X".to_string()],
                Some("10X"),
            ),
            "6"
        );
        assert_eq!(
            raystation_beam_machine_energy_name(&RayStationBeam::default(), &[], Some("6X"),),
            "6X"
        );

        let beam_with_machine_reference_energy = RayStationBeam {
            machine_reference_energy: "6".to_string(),
            ..Default::default()
        };
        assert_eq!(
            raystation_beam_machine_energy_name(
                &beam_with_machine_reference_energy,
                &["6X".to_string(), "10X".to_string()],
                None,
            ),
            "6X"
        );
        assert_eq!(
            raystation_beam_machine_energy_name(
                &beam_with_machine_reference_energy,
                &["6FFF".to_string(), "6X".to_string()],
                Some("10X"),
            ),
            "6"
        );
    }

    #[test]
    fn raystation_trial_inputs_prefer_single_source_dose_grid() {
        let plan = RayStationTreatmentPlan {
            name: "Plan A".to_string(),
            beams: vec![RayStationBeam {
                name: "Beam 1".to_string(),
                modality: "Photons".to_string(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let image_stack = RayStationImageStack {
            dimensions: vec![256, 256, 2],
            pixel_size_mm: vec![1.25, 1.25],
            slice_positions_cm: vec![0.0, 0.3],
            corner_mm: vec![10.0, 20.0, 30.0],
            ..Default::default()
        };
        let source_dose_grid = RayStationDoseGrid {
            id: -800,
            dimensions: vec![128, 128, 64],
            voxel_size_mm: vec![0.2, 0.2, 0.3],
            corner_mm: vec![-1.0, -2.0, -3.0],
            ..Default::default()
        };

        let trials = raystation_trial_inputs(
            &plan,
            Some(&image_stack),
            Some(&source_dose_grid),
            None,
            &[],
            None,
        );

        assert_eq!(trials[0].dose_grid.dimensions, [128, 128, 64]);
        assert_eq!(trials[0].dose_grid.spacing_mm, [2.0, 2.0, 3.0]);
        assert_eq!(trials[0].dose_grid.origin_cm, [-1.0, -2.0, -3.0]);
    }

    #[test]
    fn raystation_rtplan_blockers_use_source_note_for_missing_prescriptions() {
        let plan = RayStationPlanContext {
            plan_id: "plan-1".to_string(),
            primary_image_set_id: "image-1".to_string(),
            export_input: ExportPlanInput {
                plan_id: "plan-1".to_string(),
                plan_name: "Plan 1".to_string(),
                primary_image_set_id: "image-1".to_string(),
                manufacturer_model_name: "RayStation".to_string(),
                software_versions: vec!["4.0.1.5".to_string()],
                patient_position: Some("HFS".to_string()),
                patient_setup_position: "HFS".to_string(),
                patient_setup_orientation: String::new(),
                patient_setup_table_motion: String::new(),
                trial_names: vec!["Plan 1".to_string()],
                machine: ExportMachineInput {
                    name: String::new(),
                    version_timestamp: String::new(),
                    machine_type: String::new(),
                    source_axis_distance_mm: None,
                    default_dose_rate: None,
                    leaf_pairs: Vec::new(),
                    photon_energies: Vec::new(),
                    collimator_bisect_angle: 0.0,
                    jaw_decimal_places: [None, None],
                },
                trials: vec![ExportTrialInput {
                    name: "Plan 1".to_string(),
                    write_timestamp: String::new(),
                    prescriptions: Vec::new(),
                    beams: vec![ExportBeamInput {
                        name: "Beam 1".to_string(),
                        field_id: Some("1".to_string()),
                        beam_number: Some(1),
                        beam_dose_value: None,
                        modality: "Photons".to_string(),
                        set_beam_type: "SMLC".to_string(),
                        machine_name_and_version: String::new(),
                        machine_energy_name: String::new(),
                        ssd: 0.0,
                        dose_rate: None,
                        prescription_point_name: None,
                        prescription_name: String::new(),
                        prescription_dose: 0.0,
                        normalized_dose: 0.0,
                        monitor_units: None,
                        gantry_is_ccw: None,
                        gantry_is_cw: None,
                        dose_volume: String::new(),
                        control_points: Vec::new(),
                        blocks: Vec::new(),
                        block_tray_id: None,
                        total_block_tray_factor: None,
                        source_to_block_tray_distance_mm: None,
                    }],
                    dose_grid: ExportDoseGridInput {
                        spacing_mm: [1.0, 1.0, 1.0],
                        origin_cm: [0.0, 0.0, 0.0],
                        spacing_cm: [0.1, 0.1, 0.1],
                        dimensions: [1, 1, 1],
                    },
                }],
            },
            treatment_plan: RayStationTreatmentPlan {
                name: "Plan 1".to_string(),
                prescription_source_note: Some(
                    "source has prescription scaffold rows but no primary dose-prescription link or dose-prescription rows, and no fractionation pattern table"
                        .to_string(),
                ),
                ..Default::default()
            },
            rois: Vec::new(),
        };
        let image = RayStationImageContext {
            image_set_id: "image-1".to_string(),
            examination_name: Some("CT 1".to_string()),
            study_date: "20130627".to_string(),
            study_time: "120000".to_string(),
            export_input: ExportImageInput {
                image_set_id: "image-1".to_string(),
                modality: "CT".to_string(),
                study_id: String::new(),
                study_instance_uid: "1.2.3".to_string(),
                frame_of_reference_uid: "1.2.3.4".to_string(),
                referenced_series_instance_uid: "1.2.3.5".to_string(),
                patient_position: "HFS".to_string(),
                internal_frame_signs: None,
                dicom_signs: None,
                slice_refs: vec![ExportImageSliceRef {
                    sop_class_uid: "1.2.840.10008.5.1.4.1.1.2".to_string(),
                    instance_uid: "1.2.3.6".to_string(),
                    table_position: None,
                }],
                dicom_slice_lookup: Vec::new(),
                internal_slice_lookup: Vec::new(),
            },
            image_stack: RayStationImageStack::default(),
        };

        let blockers = raystation_rtplan_blockers(&plan, Some(&image));

        assert!(blockers.iter().any(|value| {
            value == "source has prescription scaffold rows but no primary dose-prescription link or dose-prescription rows, and no fractionation pattern table"
        }));
        assert!(!blockers
            .iter()
            .any(|value| value == "trial has no prescriptions"));
        assert!(blockers
            .iter()
            .any(|value| value == "beam Beam 1 has no control points"));

        let mut proton_plan = plan.clone();
        proton_plan.export_input.trials[0].beams[0].modality = "Protons".to_string();
        proton_plan.export_input.trials[0].beams[0].set_beam_type =
            "PencilBeamScanning".to_string();
        proton_plan.export_input.trials[0].beams[0].control_points =
            vec![ExportControlPointInput {
                weight: 1.0,
                left_jaw_position: 0.0,
                right_jaw_position: 0.0,
                top_jaw_position: 0.0,
                bottom_jaw_position: 0.0,
                mlc_leaf_positions_raw: None,
                gantry: 0.0,
                collimator: 0.0,
                couch: 0.0,
                wedge_name: None,
                wedge_angle: None,
                wedge_orientation: None,
            }];
        proton_plan.treatment_plan.beams = vec![RayStationBeam {
            name: "Beam 1".to_string(),
            modality: "Protons".to_string(),
            isocenter_mm: vec![1.0, 2.0, 3.0],
            control_points: vec![Default::default()],
            ..Default::default()
        }];

        let proton_blockers = raystation_rtplan_blockers(&proton_plan, Some(&image));
        assert!(proton_blockers.iter().any(|value| {
            value.contains("unsupported RayStation modality Protons")
                && value.contains("Ion RT Plan export is not implemented")
        }));

        let mut arc_plan = proton_plan;
        arc_plan.export_input.trials[0].beams[0].modality = "Photons".to_string();
        arc_plan.export_input.trials[0].beams[0].set_beam_type = "Arc".to_string();
        arc_plan.treatment_plan.beams[0].modality = "Photons".to_string();
        arc_plan.treatment_plan.beams[0].delivery_technique = "Arc".to_string();
        let arc_blockers = raystation_rtplan_blockers(&arc_plan, Some(&image));
        assert!(arc_blockers.iter().any(|value| {
            value.contains("beam Beam 1 Arc source is incomplete")
                && value.contains("GantryAngle is missing")
        }));
    }

    #[test]
    fn raystation_rtstruct_blockers_require_decoded_roi_contours() {
        let plan = RayStationPlanContext {
            plan_id: "plan-1".to_string(),
            primary_image_set_id: "image-1".to_string(),
            export_input: ExportPlanInput {
                plan_id: "plan-1".to_string(),
                plan_name: "Plan 1".to_string(),
                primary_image_set_id: "image-1".to_string(),
                manufacturer_model_name: "RayStation".to_string(),
                software_versions: vec!["4.0.1.5".to_string()],
                patient_position: Some("HFS".to_string()),
                patient_setup_position: "HFS".to_string(),
                patient_setup_orientation: String::new(),
                patient_setup_table_motion: String::new(),
                trial_names: vec!["Plan 1".to_string()],
                machine: ExportMachineInput {
                    name: String::new(),
                    version_timestamp: String::new(),
                    machine_type: String::new(),
                    source_axis_distance_mm: None,
                    default_dose_rate: None,
                    leaf_pairs: Vec::new(),
                    photon_energies: Vec::new(),
                    collimator_bisect_angle: 0.0,
                    jaw_decimal_places: [None, None],
                },
                trials: Vec::new(),
            },
            treatment_plan: RayStationTreatmentPlan::default(),
            rois: vec![RayStationRoi {
                name: "Rectum".to_string(),
                roi_number: 1,
                roi_type: "ORGAN".to_string(),
                examination_reference: Some("CT 1".to_string()),
                contours: Vec::new(),
            }],
        };
        let image = RayStationImageContext {
            image_set_id: "image-1".to_string(),
            examination_name: Some("CT 1".to_string()),
            study_date: "20130627".to_string(),
            study_time: "120000".to_string(),
            export_input: ExportImageInput {
                image_set_id: "image-1".to_string(),
                modality: "CT".to_string(),
                study_id: String::new(),
                study_instance_uid: "1.2.3".to_string(),
                frame_of_reference_uid: "1.2.3.4".to_string(),
                referenced_series_instance_uid: "1.2.3.5".to_string(),
                patient_position: "HFS".to_string(),
                internal_frame_signs: None,
                dicom_signs: None,
                slice_refs: vec![ExportImageSliceRef {
                    sop_class_uid: "1.2.840.10008.5.1.4.1.1.2".to_string(),
                    instance_uid: "1.2.3.6".to_string(),
                    table_position: None,
                }],
                dicom_slice_lookup: Vec::new(),
                internal_slice_lookup: Vec::new(),
            },
            image_stack: RayStationImageStack::default(),
        };

        let blockers = raystation_rtstruct_blockers(&plan, Some(&image));

        assert!(blockers
            .iter()
            .any(|value| { value == "RayStation plan has no decoded ROI contour polylines" }));
    }

    #[test]
    fn raystation_rtstruct_blockers_allow_fallback_roi_contours() {
        let plan = RayStationPlanContext {
            plan_id: "plan-1".to_string(),
            primary_image_set_id: "image-1".to_string(),
            export_input: ExportPlanInput {
                plan_id: "plan-1".to_string(),
                plan_name: "Plan 1".to_string(),
                primary_image_set_id: "image-1".to_string(),
                manufacturer_model_name: "RayStation".to_string(),
                software_versions: vec!["4.0.1.5".to_string()],
                patient_position: Some("HFS".to_string()),
                patient_setup_position: "HFS".to_string(),
                patient_setup_orientation: String::new(),
                patient_setup_table_motion: String::new(),
                trial_names: vec!["Plan 1".to_string()],
                machine: ExportMachineInput {
                    name: String::new(),
                    version_timestamp: String::new(),
                    machine_type: String::new(),
                    source_axis_distance_mm: None,
                    default_dose_rate: None,
                    leaf_pairs: Vec::new(),
                    photon_energies: Vec::new(),
                    collimator_bisect_angle: 0.0,
                    jaw_decimal_places: [None, None],
                },
                trials: Vec::new(),
            },
            treatment_plan: RayStationTreatmentPlan::default(),
            rois: vec![RayStationRoi {
                name: "Rectum".to_string(),
                roi_number: 1,
                roi_type: "ORGAN".to_string(),
                examination_reference: Some("CT 1".to_string()),
                contours: vec![RayStationRoiContour {
                    points_mm: vec![0.0, 0.0, 0.0, 10.0, 0.0, 0.0, 10.0, 10.0, 0.0],
                    line_type: "CLOSED_PLANAR".to_string(),
                    is_closed: true,
                    decode_mode: RayStationContourDecodeMode::FallbackOd1dBbox,
                    source_point_count: Some(3),
                    source_slot_count: None,
                    source_byte_len: 0,
                    source_family_signature: "test-fallback".to_string(),
                }],
            }],
        };
        let image = RayStationImageContext {
            image_set_id: "image-1".to_string(),
            examination_name: Some("CT 1".to_string()),
            study_date: "20130627".to_string(),
            study_time: "120000".to_string(),
            export_input: ExportImageInput {
                image_set_id: "image-1".to_string(),
                modality: "CT".to_string(),
                study_id: String::new(),
                study_instance_uid: "1.2.3".to_string(),
                frame_of_reference_uid: "1.2.3.4".to_string(),
                referenced_series_instance_uid: "1.2.3.5".to_string(),
                patient_position: "HFS".to_string(),
                internal_frame_signs: None,
                dicom_signs: None,
                slice_refs: vec![ExportImageSliceRef {
                    sop_class_uid: "1.2.840.10008.5.1.4.1.1.2".to_string(),
                    instance_uid: "1.2.3.6".to_string(),
                    table_position: None,
                }],
                dicom_slice_lookup: Vec::new(),
                internal_slice_lookup: Vec::new(),
            },
            image_stack: RayStationImageStack::default(),
        };

        let blockers = raystation_rtstruct_blockers(&plan, Some(&image));

        assert!(blockers.is_empty());
    }

    #[test]
    fn writes_raystation_export_summary_file() {
        let root = std::env::temp_dir().join("pms-raystation-export-summary-test");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        let sqlite_path = root.join("patient.sqlite");
        let connection = rusqlite::Connection::open(&sqlite_path).unwrap();
        let machine_reference_payload = build_machine_reference_payload("TRUEBEAM");
        let dose_values_payload = Encoder::new()
            .compress_vec(
                &(0..24)
                    .map(|value| value as f64)
                    .flat_map(f64::to_le_bytes)
                    .collect::<Vec<_>>(),
            )
            .unwrap();
        connection
            .execute_batch(
                "
                CREATE TABLE RS_Patient_6 (PatientID TEXT, Gender TEXT, DateOfBirth TEXT, BodySite TEXT, Physician TEXT);
                INSERT INTO RS_Patient_6 VALUES ('20802968', 'Other', '2013-06-27T22:00:00.0000000Z', 'Pelvic', 'Dr Ray');
                CREATE TABLE RS_Examination_18 (Name TEXT, PatientPosition TEXT);
                INSERT INTO RS_Examination_18 VALUES ('CT 1', 'HFS');
                CREATE TABLE RS_ImageStack_27 (Ref_OnExamination_18 TEXT, Modality TEXT, NrPixels_27 TEXT, PixelSize_27 TEXT, SlicePositions_27 TEXT, RowDirection_27 TEXT, ColumnDirection_27 TEXT, SliceDirection_27 TEXT, Corner_27 TEXT);
                INSERT INTO RS_ImageStack_27 VALUES ('CT 1', 'CT', '512,512', '0.98,0.98', '0,2.5,5.0', '1,0,0', '0,1,0', '0,0,1', '-1.0,-2.0,-3.0');
                CREATE TABLE RS_TreatmentPlan_1550 (Id INTEGER, Name TEXT, Comments TEXT, PlannedBy TEXT, IsBackupPlan INTEGER);
                INSERT INTO RS_TreatmentPlan_1550 VALUES (-100, '9 Beam', 'Clinical plan', 'jand', 0);
                CREATE TABLE RS_RadiationSet_1553 (Id INTEGER, ParentId_1550_1555 INTEGER, DicomPlanLabel TEXT, PlanGenerationTechnique TEXT, FrameOfReference TEXT);
                INSERT INTO RS_RadiationSet_1553 VALUES (-200, -100, '9 Beam DICOM', 'Imrt', '1.2.3.4');
                CREATE TABLE RS_Prescription_1013 (Id INTEGER, Description TEXT, Ref_PrimaryDosePrescription_1095_1235 INTEGER, ParentId_1553_2098 INTEGER);
                INSERT INTO RS_Prescription_1013 VALUES (-400, 'PTV Prescription', -500, -200);
                CREATE TABLE RS_DosePrescription_1095 (Id INTEGER, DoseValue REAL, DoseVolume REAL, PrescriptionType TEXT, Description TEXT, ParentId_1013_1101 INTEGER, DoseAbsoluteVolume REAL, RelativePrescriptionLevel REAL);
                INSERT INTO RS_DosePrescription_1095 VALUES (-500, 7200.0, 0.0, 'AverageDose', '', -400, 0.0, 1.0);
                CREATE TABLE RS_FractionationPattern_1705 (NumberOfFractions INTEGER, ParentId_1553_1709 INTEGER);
                INSERT INTO RS_FractionationPattern_1705 VALUES (30, -200);
                CREATE TABLE RS_DoseSpecificationPoint_2203 (Coordinates_2203_2204 TEXT, ParentId_1553_2205 INTEGER, Name_2203_2222 TEXT);
                INSERT INTO RS_DoseSpecificationPoint_2203 VALUES ('1.0,2.0,3.0', -200, 'DSP1');
                CREATE TABLE RS_TreatmentSetup_63 (Id INTEGER, Modality TEXT, ParentId_1553_1556 INTEGER, MachineReference BLOB);
                INSERT INTO RS_TreatmentSetup_63 VALUES (-300, 'Photons', -200, zeroblob(0));
                CREATE TABLE RS_PatientToBeamMapping_1749 (Id INTEGER, IsocenterPoint_1749_1753 TEXT);
                INSERT INTO RS_PatientToBeamMapping_1749 VALUES (-610, '0.1,0.2,0.3');
                CREATE TABLE RS_Mlc_20 (NumOfLeafPairs_20_73 INTEGER, LeafYCenterPositions_20_74 TEXT, LeafWidths_20_75 TEXT);
                INSERT INTO RS_Mlc_20 VALUES (2, '-0.5,0.5', '1.0,1.0');
                CREATE TABLE RS_Beam_65 (Id INTEGER, ParentId_63_92 INTEGER, Name TEXT, Description TEXT, BeamNumber INTEGER, BeamMU REAL, GantryAngle REAL, CouchAngle REAL, InitialCollimatorAngle REAL, DeliveryTechnique TEXT, PatientPosition TEXT, Ref_PatientToBeamMapping_1749_1751 INTEGER, MachineReference BLOB);
                INSERT INTO RS_Beam_65 VALUES (-600, -300, 'AP', 'Anterior', 1, 100.5, 0.0, 0.0, 10.0, 'SMLC', 'HFS', -610, zeroblob(0));
                CREATE TABLE RS_Segment_147 (ParentId_65_162 INTEGER, RelativeWeight REAL, CollimatorAngle REAL, SegmentNumber INTEGER, DoseRate REAL, JawPositions_147 TEXT, LeafPositions_147 TEXT);
                INSERT INTO RS_Segment_147 VALUES (-600, 0.25, 10.0, 0, 500.0, '-9.44,3.5,-6,7.5', '4,4,4,4');
                CREATE TABLE RS_DoseDistribution_75 (Id INTEGER, Ref_ForBeam_65_1505 INTEGER);
                INSERT INTO RS_DoseDistribution_75 VALUES (-700, -600);
                CREATE TABLE RS_DoseGrid_85 (Id INTEGER, ParentId_75_85 INTEGER, Ref_DoseValues_87_85 INTEGER, NrVoxels_85 TEXT, VoxelSize_85 TEXT, Corner_85 TEXT);
                INSERT INTO RS_DoseGrid_85 VALUES (-800, -700, -900, '4,3,2', '0.2,0.2,0.3', '-1.0,-2.0,-3.0');
                CREATE TABLE RS_DoseValues_87 (Id INTEGER, DoseData_87 BLOB);
                INSERT INTO RS_DoseValues_87 VALUES (-900, zeroblob(0));
                CREATE TABLE RS_BeamDoseAtPoint_2207 (ParentId_79_2212 INTEGER, DoseValue REAL, PhysicalDepth REAL, RadiologicalDepth REAL);
                INSERT INTO RS_BeamDoseAtPoint_2207 VALUES (-700, 3.99, 11.64, 11.72);
                ",
            )
            .unwrap();
        connection
            .execute(
                "UPDATE RS_DoseValues_87 SET DoseData_87 = ?1 WHERE Id = -900",
                [&dose_values_payload],
            )
            .unwrap();
        connection
            .execute(
                "UPDATE RS_Beam_65 SET MachineReference = ?1 WHERE Id = -600",
                rusqlite::params![&machine_reference_payload],
            )
            .unwrap();
        drop(connection);

        let archive_path = root.join("sample.rsbak");
        let header = [
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>",
            "<Root>",
            "  <Node Name=\"FileArchiveHeader\" Type=\"RaySearch.CoreServices.ImportExport.Database.FileArchiveHeader\">",
            "    <Property Name=\"ApplicationVersion\">4.0.0.10</Property>",
            "    <Property Name=\"ArchiveType\">Patient</Property>",
            "    <ListProperty Name=\"DataSources\">",
            "      <Item>",
            "        <Node Name=\"DataSourceInfo\" Type=\"RaySearch.CoreServices.ImportExport.Database.DataSourceInfo\">",
            "          <ListProperty Name=\"Aggregates\">",
            "            <Item>",
            "              <Node Name=\"PatientHeaderInfo\" Type=\"RaySearch.CoreServices.ImportExport.Database.PatientHeaderInfo\">",
            "                <Property Name=\"DisplayName\">IMRT Prostate Fallback Planning</Property>",
            "                <Property Name=\"PatientID\">20802968</Property>",
            "                <Property Name=\"FamilyName\">Doe</Property>",
            "                <Property Name=\"GivenName\">Jane</Property>",
            "                <ListProperty Name=\"Plans\">",
            "                  <Item>",
            "                    <Node Name=\"PlanHeaderInfo\" Type=\"RaySearch.CoreServices.ImportExport.Database.PlanHeaderInfo\">",
            "                      <Property Name=\"DisplayName\">9 Beam</Property>",
            "                    </Node>",
            "                  </Item>",
            "                </ListProperty>",
            "              </Node>",
            "            </Item>",
            "          </ListProperty>",
            "          <Property Name=\"Name\">d558138e-ad56-414c-a741-50c77fe1238b</Property>",
            "          <Property Name=\"DomainModelId\">d558138e-ad56-414c-a741-50c77fe1238b</Property>",
            "          <Property Name=\"Dialect\">SQLite3</Property>",
            "          <Property Name=\"InternalPath\">d558138e-ad56-414c-a741-50c77fe1238b</Property>",
            "        </Node>",
            "      </Item>",
            "    </ListProperty>",
            "  </Node>",
            "</Root>",
        ]
        .join("\n");

        let file = std::fs::File::create(&archive_path).unwrap();
        let mut writer = ZipWriter::new(file);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        writer.start_file("ArchiveHeader", options).unwrap();
        writer.write_all(header.as_bytes()).unwrap();
        writer
            .start_file("d558138e-ad56-414c-a741-50c77fe1238b", options)
            .unwrap();
        writer.write_all(&fs::read(&sqlite_path).unwrap()).unwrap();
        writer.finish().unwrap();

        let context = RayStationPatientContext::load(&archive_path).unwrap();
        let output_dir = root.join("summary-out");
        let summary_path = write_raystation_export_summary(&output_dir, &context).unwrap();
        let summary = fs::read_to_string(&summary_path).unwrap();
        let document: serde_json::Value = serde_json::from_str(&summary).unwrap();

        assert_eq!(
            document["summary"]["export_status"].as_str(),
            Some("raystation_partial_export")
        );
        assert_eq!(document["summary"]["export_ready"].as_bool(), Some(true));
        assert_eq!(
            document["summary"]["image_export_ready_image_count"].as_u64(),
            Some(0)
        );
        assert_eq!(
            document["summary"]["rtplan_ready_plan_count"].as_u64(),
            Some(1)
        );
        assert_eq!(
            document["summary"]["rtstruct_ready_plan_count"].as_u64(),
            Some(0)
        );
        assert_eq!(
            document["summary"]["rtdose_ready_trial_count"].as_u64(),
            Some(1)
        );
        assert_eq!(
            document["plans"][0]["trials"][0]["candidate_dose_summation_type"].as_str(),
            Some("PLAN")
        );
        assert_eq!(
            document["plans"][0]["trials"][0]["beam_numbers"][0].as_i64(),
            Some(1)
        );
        assert_eq!(
            document["plans"][0]["trials"][0]["beams"][0]["machine_name_and_version"].as_str(),
            Some("TRUEBEAM")
        );
        assert_eq!(
            document["plans"][0]["trials"][0]["beams"][0]["source_machine_reference"]
                ["machine_name"]
                .as_str(),
            Some("TRUEBEAM")
        );
        assert_eq!(
            document["plans"][0]["trials"][0]["beams"][0]["source_machine_reference"]
                ["commissioning_time"]
                .as_str(),
            Some("")
        );
        assert_eq!(
            document["plans"][0]["trials"][0]["beams"][0]["source_machine_reference"]["energy"]
                .as_str(),
            Some("")
        );
        assert_eq!(
            document["plans"][0]["trials"][0]["beams"][0]["source_machine_reference"]
                ["identity_member_name"]
                .as_str(),
            Some("Identity")
        );
        assert_eq!(
            document["plans"][0]["trials"][0]["beams"][0]["source_machine_reference"]
                ["identity_class_name"]
                .as_str(),
            Some("RaySearch.CoreUtilities.MachineIdentity")
        );
        assert_eq!(
            document["plans"][0]["trials"][0]["beams"][0]["source_machine_reference"]
                ["identity_object_id"]
                .as_i64(),
            Some(3)
        );
        assert_eq!(
            document["plans"][0]["rtplan_export_ready"].as_bool(),
            Some(true)
        );
        assert_eq!(
            document["plans"][0]["rtplan_blockers"]
                .as_array()
                .unwrap()
                .len(),
            0
        );
        assert_eq!(
            document["plans"][0]["rtstruct_export_ready"].as_bool(),
            Some(false)
        );
        let rtstruct_blockers = document["plans"][0]["rtstruct_blockers"]
            .as_array()
            .unwrap();
        assert!(rtstruct_blockers.iter().any(|value| {
            value.as_str() == Some("primary image: image has no slice SOP instance references")
        }));
        assert!(rtstruct_blockers.iter().any(|value| {
            value.as_str() == Some("RayStation plan has no projected geometry-backed ROIs")
        }));
        assert_eq!(
            document["plans"][0]["trials"][0]["rtdose_export_ready"].as_bool(),
            Some(true)
        );
        assert_eq!(
            document["plans"][0]["trials"][0]["dose_grid_dimensions"]
                .as_array()
                .unwrap()[0]
                .as_u64(),
            Some(4)
        );
        assert_eq!(
            document["images"][0]["image_export_ready"].as_bool(),
            Some(false)
        );
        assert_eq!(
            document["images"][0]["has_pixel_data_payload"].as_bool(),
            Some(false)
        );
        assert_eq!(
            document["images"][0]["has_dicom_dataset_payload"].as_bool(),
            Some(false)
        );
        let image_export_blockers = document["images"][0]["image_export_blockers"]
            .as_array()
            .unwrap();
        assert!(image_export_blockers.iter().any(|value| {
            value.as_str() == Some("image stack has no DicomDataSet payload candidate")
        }));
        assert!(image_export_blockers.iter().any(|value| {
            value.as_str() == Some("image stack has no PixelData payload candidate")
        }));
        let rtdose_blockers = document["plans"][0]["trials"][0]["rtdose_blockers"]
            .as_array()
            .unwrap();
        assert!(rtdose_blockers.is_empty());
        assert!(!rtdose_blockers
            .iter()
            .any(|value| value.as_str() == Some("dose grid dimensions are zero")));
        assert!(!rtdose_blockers
            .iter()
            .any(|value| value.as_str() == Some("dose grid spacing is zero or negative")));

        let _ = fs::remove_dir_all(&root);
    }
}

fn raystation_slice_refs(image_stack: &RayStationImageStack) -> Vec<ExportImageSliceRef> {
    image_stack
        .imported_dicom_slice_uids
        .iter()
        .enumerate()
        .map(|(index, uid)| ExportImageSliceRef {
            sop_class_uid: String::new(),
            instance_uid: uid.clone(),
            table_position: image_stack.slice_positions_cm.get(index).copied(),
        })
        .collect()
}

fn raystation_internal_lookup(image_stack: &RayStationImageStack) -> Vec<ExportImageLookupEntry> {
    image_stack
        .slice_positions_cm
        .iter()
        .enumerate()
        .map(|(index, table_position)| ExportImageLookupEntry {
            z_mm: *table_position,
            instance_uid: image_stack
                .imported_dicom_slice_uids
                .get(index)
                .cloned()
                .unwrap_or_default(),
            table_position: *table_position,
            image_position_patient: raystation_image_position_patient(image_stack, *table_position),
            source_index: index,
        })
        .collect()
}

fn raystation_dicom_lookup(image_stack: &RayStationImageStack) -> Vec<ExportImageLookupEntry> {
    let mut lookup = image_stack
        .slice_positions_cm
        .iter()
        .enumerate()
        .map(|(index, table_position)| {
            let image_position_patient =
                raystation_image_position_patient(image_stack, *table_position);
            let z_mm = image_position_patient
                .get(2)
                .copied()
                .unwrap_or(*table_position * 10.0);
            ExportImageLookupEntry {
                z_mm,
                instance_uid: image_stack
                    .imported_dicom_slice_uids
                    .get(index)
                    .cloned()
                    .unwrap_or_default(),
                table_position: *table_position,
                image_position_patient,
                source_index: index,
            }
        })
        .collect::<Vec<_>>();
    lookup.sort_by(|left, right| left.z_mm.total_cmp(&right.z_mm));
    lookup
}

fn raystation_image_position_patient(
    image_stack: &RayStationImageStack,
    table_position_cm: f64,
) -> Vec<f64> {
    if image_stack.corner_mm.len() == 3 && image_stack.slice_direction.len() == 3 {
        let first_position_cm = image_stack
            .slice_positions_cm
            .first()
            .copied()
            .unwrap_or(table_position_cm);
        let delta_mm = (table_position_cm - first_position_cm) * 10.0;
        return image_stack
            .corner_mm
            .iter()
            .zip(image_stack.slice_direction.iter())
            .map(|(origin, direction)| origin + direction * delta_mm)
            .collect();
    }

    Vec::new()
}

pub fn describe_lookup_entries(
    label: &str,
    entries: &[ExportImageSliceRef],
    row_limit: usize,
) -> Vec<String> {
    let mut lines = vec![format!("{}: {} entries", label, entries.len())];
    for (index, entry) in entries.iter().take(row_limit).enumerate() {
        lines.push(format!(
            "  [{}] uid={} table_position={}",
            index,
            entry.instance_uid,
            entry
                .table_position
                .map(trim_float)
                .unwrap_or_else(|| "n/a".to_string())
        ));
    }
    lines
}

pub fn describe_image_lookup_entries(
    label: &str,
    entries: &[ExportImageLookupEntry],
    row_limit: usize,
) -> Vec<String> {
    let mut lines = vec![format!("{}: {} entries", label, entries.len())];
    for (index, entry) in entries.iter().take(row_limit).enumerate() {
        let ipp = if entry.image_position_patient.is_empty() {
            "[]".to_string()
        } else {
            format!(
                "[{},{},{}]",
                trim_float(*entry.image_position_patient.get(0).unwrap_or(&0.0)),
                trim_float(*entry.image_position_patient.get(1).unwrap_or(&0.0)),
                trim_float(*entry.image_position_patient.get(2).unwrap_or(&0.0))
            )
        };
        lines.push(format!(
            "  [{}] source_index={} table_position={} z_mm={} uid={} ipp={}",
            index,
            entry.source_index,
            trim_float(entry.table_position),
            trim_float(entry.z_mm),
            entry.instance_uid,
            ipp
        ));
    }
    lines
}

fn trim_float(value: f64) -> String {
    let mut text = format!("{:.6}", value);
    while text.contains('.') && text.ends_with('0') {
        text.pop();
    }
    if text.ends_with('.') {
        text.pop();
    }
    if text == "-0" {
        return "0".to_string();
    }
    text
}

fn non_empty_string(candidates: &[String]) -> String {
    candidates
        .iter()
        .find(|value| !value.trim().is_empty())
        .cloned()
        .unwrap_or_default()
}

fn raystation_dicom_datetime(value: &str) -> (String, String) {
    let (date_part, time_part) = value.split_once('T').unwrap_or((value, ""));
    let date = date_part
        .chars()
        .filter(char::is_ascii_digit)
        .take(8)
        .collect::<String>();
    let time = time_part
        .chars()
        .take_while(|character| *character != '.' && *character != 'Z')
        .filter(char::is_ascii_digit)
        .take(6)
        .collect::<String>();
    (
        (date.len() == 8).then_some(date).unwrap_or_default(),
        (time.len() == 6).then_some(time).unwrap_or_default(),
    )
}

fn raystation_dicom_approval_status(header: &RayStationPlanHeader) -> String {
    if header.is_approved {
        return "APPROVED".to_string();
    }
    match header.approval_status.trim().to_ascii_uppercase().as_str() {
        "REJECTED" => "REJECTED".to_string(),
        _ => "UNAPPROVED".to_string(),
    }
}

fn raystation_dicom_plan_intent(plan: &RayStationTreatmentPlan) -> Result<String, String> {
    let normalized = plan.plan_intent.trim().to_ascii_uppercase();
    match normalized.as_str() {
        "" | "UNDEFINED" => Ok("CURATIVE".to_string()),
        "CURATIVE" | "RESEARCH" | "VERIFICATION" => Ok(normalized),
        _ => Err(format!(
            "unsupported RayStation PlanIntent {:?}",
            plan.plan_intent
        )),
    }
}

fn vec3_to_array(values: &[f64]) -> [f64; 3] {
    [
        values.first().copied().unwrap_or(0.0),
        values.get(1).copied().unwrap_or(0.0),
        values.get(2).copied().unwrap_or(0.0),
    ]
}

fn raystation_rtdose_image_geometry(
    dose_grid: &ExportDoseGridInput,
    patient_position: &str,
    application_version: &str,
) -> Result<(Vec<f64>, Vec<f64>), String> {
    if application_version.trim() == "3.99.0.2" || application_version.trim().starts_with("2.5.") {
        if patient_position != "HFS" {
            return Err(format!(
                "RayStation {} direct RTDOSE geometry is verified only for HFS, got {}",
                application_version.trim(),
                patient_position
            ));
        }
        return Ok((
            dose_grid
                .origin_cm
                .iter()
                .map(|value| value * 10.0)
                .collect(),
            vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0],
        ));
    }

    let signs = raystation_dicom_orientation_signs(patient_position).ok_or_else(|| {
        format!(
            "Unsupported RayStation patient position {}",
            patient_position
        )
    })?;
    let dose_origin_x = dose_grid.origin_cm[0] * 10.0 * signs[0];
    let dose_origin_y = dose_grid.origin_cm[1] * 10.0 * signs[1];
    let dose_origin_z = dose_grid.origin_cm[2] * 10.0 * signs[2];
    let ydoseshift = dose_grid.spacing_mm[1] * (dose_grid.dimensions[1].saturating_sub(1) as f64);
    let zdoseshift = dose_grid.spacing_mm[2] * (dose_grid.dimensions[2].saturating_sub(1) as f64);

    Ok((
        vec![
            dose_origin_x,
            dose_origin_y + signs[1] * ydoseshift,
            dose_origin_z + signs[2] * zdoseshift,
        ],
        raystation_orientation_map(patient_position)
            .ok_or_else(|| {
                format!(
                    "Unsupported RayStation patient position {}",
                    patient_position
                )
            })?
            .to_vec(),
    ))
}

fn raystation_orientation_map(patient_position: &str) -> Option<[f64; 6]> {
    match patient_position {
        "FFDL" => Some([0.0, 1.0, 0.0, 1.0, 0.0, 0.0]),
        "FFDR" => Some([0.0, -1.0, 0.0, -1.0, 0.0, 0.0]),
        "FFP" => Some([1.0, 0.0, 0.0, 0.0, -1.0, 0.0]),
        "FFS" => Some([-1.0, 0.0, 0.0, 0.0, 1.0, 0.0]),
        "HFDL" => Some([0.0, -1.0, 0.0, 1.0, 0.0, 0.0]),
        "HFDR" => Some([0.0, 1.0, 0.0, -1.0, 0.0, 0.0]),
        "HFP" => Some([-1.0, 0.0, 0.0, 0.0, -1.0, 0.0]),
        "HFS" => Some([1.0, 0.0, 0.0, 0.0, 1.0, 0.0]),
        _ => None,
    }
}

fn raystation_dicom_orientation_signs(patient_position: &str) -> Option<[f64; 3]> {
    match patient_position {
        "HFS" => Some([1.0, -1.0, -1.0]),
        "HFP" => Some([-1.0, 1.0, -1.0]),
        "FFS" => Some([-1.0, -1.0, 1.0]),
        "FFP" => Some([1.0, 1.0, 1.0]),
        _ => None,
    }
}

fn current_date_yyyymmdd() -> String {
    let offset = UtcOffset::current_local_offset().unwrap_or(UtcOffset::UTC);
    let now = OffsetDateTime::now_utc().to_offset(offset);
    let iso = now.date().format(&Iso8601::DATE).unwrap_or_default();
    iso.replace('-', "")
}
