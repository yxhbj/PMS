use std::path::Path;

use pms_dicom::registration::{
    compose_raystation_examination_transform_mm, SpatialRegistrationImageReference,
    SpatialRegistrationInstanceReference, WriteSpatialRegistrationRequest,
};
use time::{format_description::well_known::Iso8601, OffsetDateTime, UtcOffset};

use crate::export_context::{RayStationImageContext, RayStationPatientContext};
use crate::raystation_deformation_export::{build_neutral_dvf_artifact, NeutralDvfArtifact};
use crate::uids::generate_deterministic_uid;

const RAYSTATION_UID_PREFIX: &str = "1.2.826.0.1.3680043.10.202.";

#[derive(Debug)]
pub struct RayStationSpatialRegistrationExportRequest {
    pub registration_name: String,
    pub source_image_set_id: String,
    pub registered_image_set_id: String,
    pub write_request: WriteSpatialRegistrationRequest,
}

#[derive(Debug, Default)]
pub struct RayStationSpatialRegistrationExportPlan {
    pub requests: Vec<RayStationSpatialRegistrationExportRequest>,
    /// Deformable registrations exported as neutral DVF artifacts.
    pub deformation_requests: Vec<NeutralDvfArtifact>,
    pub blockers: Vec<String>,
}

pub fn build_raystation_spatial_registration_export_plan(
    context: &RayStationPatientContext,
    output_dir: &Path,
) -> RayStationSpatialRegistrationExportPlan {
    let mut plan = RayStationSpatialRegistrationExportPlan::default();
    let patient_entropy = non_empty_string(&[
        context.patient_meta().record_number().to_string(),
        context.patient_meta().canonical_patient_id().to_string(),
        context.metadata.patient_label(),
    ]);
    let (instance_creation_date, instance_creation_time) = current_dicom_datetime();

    plan.blockers.extend(
        context
            .metadata
            .structure_registrations
            .iter()
            .filter(|registration| !registration.deformation_metadata_available)
            .map(|registration| {
                format!(
                    "registration {:?} has no deformation metadata; pure-rigid REG cannot be proven",
                    registration.name
                )
            }),
    );
    for registration in context
        .metadata
        .structure_registrations
        .iter()
        .filter(|registration| registration.has_deformation)
    {
        match &registration.deformation {
            Some(field) => match build_neutral_dvf_artifact(&registration.name, field) {
                Ok(artifact) => plan.deformation_requests.push(artifact),
                Err(error) => plan.blockers.push(format!(
                    "registration {:?} deformation payload could not be decoded: {}",
                    registration.name, error
                )),
            },
            None => plan.blockers.push(format!(
                "registration {:?} has a deformation payload but its grid geometry could not be resolved",
                registration.name
            )),
        }
    }

    for parent in &context.metadata.frame_of_reference_registrations {
        let label = format!("registration {}", parent.id);
        let Some(source_id) = parent.registration_source_id else {
            plan.blockers
                .push(format!("{} has no RegistrationSource", label));
            continue;
        };
        let Some(child) = context
            .metadata
            .structure_registrations
            .iter()
            .find(|candidate| candidate.id == source_id)
        else {
            plan.blockers.push(format!(
                "{} references missing StructureRegistration {}",
                label, source_id
            ));
            continue;
        };
        if child.parent_registration_id != parent.id {
            plan.blockers.push(format!(
                "{} source child {} belongs to parent {}",
                label, child.id, child.parent_registration_id
            ));
            continue;
        }
        if !child.deformation_metadata_available || child.has_deformation {
            continue;
        }
        let (Some(from_examination_id), Some(to_examination_id)) =
            (child.from_examination_id, child.to_examination_id)
        else {
            plan.blockers.push(format!(
                "{} source child {} has incomplete examination references",
                label, child.id
            ));
            continue;
        };
        let Some(source_image) = image_for_examination_id(context, from_examination_id) else {
            plan.blockers.push(format!(
                "{} source examination {} has no unique image stack",
                label, from_examination_id
            ));
            continue;
        };
        let Some(registered_image) = image_for_examination_id(context, to_examination_id) else {
            plan.blockers.push(format!(
                "{} registered examination {} has no unique image stack",
                label, to_examination_id
            ));
            continue;
        };
        if source_image.export_input.frame_of_reference_uid != parent.to_frame_of_reference_uid
            || registered_image.export_input.frame_of_reference_uid
                != parent.from_frame_of_reference_uid
        {
            plan.blockers.push(format!(
                "{} examination frames do not match the inverse parent FoR direction",
                label
            ));
            continue;
        }
        let source_reference = match registration_image_reference(source_image) {
            Ok(reference) => reference,
            Err(error) => {
                plan.blockers.push(format!("{}: {}", label, error));
                continue;
            }
        };
        let registered_reference = match registration_image_reference(registered_image) {
            Ok(reference) => reference,
            Err(error) => {
                plan.blockers.push(format!("{}: {}", label, error));
                continue;
            }
        };
        let source_to_registered_matrix_mm = match compose_raystation_examination_transform_mm(
            &parent.rigid_transformation_matrix,
            &child.rigid_transformation_matrix,
        ) {
            Ok(matrix) => matrix,
            Err(error) => {
                plan.blockers.push(format!("{}: {}", label, error));
                continue;
            }
        };
        let sop_instance_uid = generate_deterministic_uid(
            RAYSTATION_UID_PREFIX,
            "9",
            &[
                patient_entropy.clone(),
                parent.id.to_string(),
                child.id.to_string(),
                source_reference.frame_of_reference_uid.clone(),
                registered_reference.frame_of_reference_uid.clone(),
                "spatial-registration".to_string(),
            ],
        );
        let content_label = format!("REG{}", child.id.unsigned_abs())
            .chars()
            .take(16)
            .collect::<String>();
        let study_date = non_empty_string(&[
            registered_image.study_date.clone(),
            instance_creation_date.clone(),
        ]);
        let study_time =
            non_empty_string(&[registered_image.study_time.clone(), "000000".to_string()]);
        let study_id = non_empty_string(&[
            registered_image.export_input.study_id.clone(),
            context.patient_meta().record_number().to_string(),
            context.patient_meta().canonical_patient_id().to_string(),
        ]);
        plan.requests
            .push(RayStationSpatialRegistrationExportRequest {
                registration_name: child.name.clone(),
                source_image_set_id: source_image.image_set_id.clone(),
                registered_image_set_id: registered_image.image_set_id.clone(),
                write_request: WriteSpatialRegistrationRequest {
                    output_file: output_dir.join(format!("REG.{}.dcm", sop_instance_uid)),
                    sop_instance_uid,
                    series_instance_uid: String::new(),
                    instance_creation_date: instance_creation_date.clone(),
                    instance_creation_time: instance_creation_time.clone(),
                    content_date: instance_creation_date.clone(),
                    content_time: instance_creation_time.clone(),
                    patient_name: context.patient_meta().dicom_person_name(),
                    patient_id: context.patient_meta().canonical_patient_id().to_string(),
                    patient_birth_date: context.patient_meta().normalized_birth_date(),
                    patient_sex: context.patient_meta().dicom_sex(),
                    study_date,
                    study_time,
                    study_id,
                    study_instance_uid: registered_reference.study_instance_uid.clone(),
                    referring_physician_name: context.patient_meta().physicians_of_record(),
                    physicians_of_record: context.patient_meta().physicians_of_record(),
                    content_label,
                    content_description: child.name.clone(),
                    software_versions: non_empty_vec(vec![context
                        .metadata
                        .archive
                        .application_version
                        .clone()]),
                    source: source_reference,
                    registered: registered_reference,
                    source_to_registered_matrix_mm,
                },
            });
    }

    plan
}

fn image_for_examination_id(
    context: &RayStationPatientContext,
    examination_id: i64,
) -> Option<&RayStationImageContext> {
    let matches = context
        .images
        .iter()
        .filter(|image| {
            image
                .image_stack
                .examination_reference
                .as_deref()
                .and_then(|value| value.trim().parse::<i64>().ok())
                == Some(examination_id)
        })
        .collect::<Vec<_>>();
    (matches.len() == 1).then(|| matches[0])
}

fn registration_image_reference(
    image: &RayStationImageContext,
) -> Result<SpatialRegistrationImageReference, String> {
    if image.export_input.study_instance_uid.trim().is_empty()
        || image
            .export_input
            .referenced_series_instance_uid
            .trim()
            .is_empty()
        || image.export_input.frame_of_reference_uid.trim().is_empty()
    {
        return Err(format!(
            "image set {} has incomplete study/series/frame identity",
            image.image_set_id
        ));
    }
    let fallback_sop_class_uid = match image.export_input.modality.trim() {
        "MR" => "1.2.840.10008.5.1.4.1.1.4",
        _ => "1.2.840.10008.5.1.4.1.1.2",
    };
    let instances = image
        .export_input
        .slice_refs
        .iter()
        .filter(|slice| !slice.instance_uid.trim().is_empty())
        .map(|slice| SpatialRegistrationInstanceReference {
            sop_class_uid: if slice.sop_class_uid.trim().is_empty() {
                fallback_sop_class_uid.to_string()
            } else {
                slice.sop_class_uid.clone()
            },
            sop_instance_uid: slice.instance_uid.clone(),
        })
        .collect::<Vec<_>>();
    if instances.is_empty() {
        return Err(format!(
            "image set {} has no source SOP instance references",
            image.image_set_id
        ));
    }
    Ok(SpatialRegistrationImageReference {
        study_instance_uid: image.export_input.study_instance_uid.clone(),
        series_instance_uid: image.export_input.referenced_series_instance_uid.clone(),
        frame_of_reference_uid: image.export_input.frame_of_reference_uid.clone(),
        instances,
    })
}

fn current_dicom_datetime() -> (String, String) {
    let offset = UtcOffset::current_local_offset().unwrap_or(UtcOffset::UTC);
    let now = OffsetDateTime::now_utc().to_offset(offset);
    let iso = now.date().format(&Iso8601::DATE).unwrap_or_default();
    (
        iso.replace('-', ""),
        format!("{:02}{:02}{:02}", now.hour(), now.minute(), now.second()),
    )
}

fn non_empty_string(candidates: &[String]) -> String {
    candidates
        .iter()
        .find(|value| !value.trim().is_empty())
        .cloned()
        .unwrap_or_default()
}

fn non_empty_vec(values: Vec<String>) -> Vec<String> {
    values
        .into_iter()
        .filter(|value| !value.trim().is_empty())
        .collect()
}
