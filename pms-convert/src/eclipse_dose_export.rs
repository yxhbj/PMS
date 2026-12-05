use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use pms_eclipse::dose::decode_dose_file;
use pms_eclipse::geometry::{decode_transform, EclipseTransform};
use pms_eclipse::plan_records::{
    EclipseDoseMatrixRecord, EclipseExternalFieldRecord, EclipsePlanSetupRecord,
    EclipseRtPlanRecord,
};
use pms_eclipse::EclipsePatientRecord;

use pms_dicom::{validate_dicom_uid, DoseBeamInput, PrepareRtDoseRequest, WriteRtDoseRequest};

use crate::eclipse_archive::{resolve_existing_file_data_path, EclipseSource};
use crate::eclipse_plan_export::ExportedEclipseRtPlan;
use pms_dicom::{prepare_source_scaled_rtdose_u32, write_rtdose_file};

const GEOMETRY_TOLERANCE: f64 = 1e-6;

#[derive(Clone, Debug)]
pub struct ExportedEclipseRtDose {
    pub dose_matrix_ser: i64,
    pub dose_units: String,
    pub dose_grid_scaling: f64,
    pub maximum_dose: f64,
    pub output_file: PathBuf,
}

pub fn export_eclipse_rtdose(
    source: &EclipseSource,
    patient: &EclipsePatientRecord,
    dose: &EclipseDoseMatrixRecord,
    exported_rt_plans: &HashMap<i64, ExportedEclipseRtPlan>,
    patient_output: &Path,
) -> Result<ExportedEclipseRtDose, String> {
    if dose.patient_ser != patient.patient_ser {
        return Err(format!(
            "DoseMatrixSer {} belongs to PatientSer {}, expected {}",
            dose.dose_matrix_ser, dose.patient_ser, patient.patient_ser
        ));
    }
    if dose.bits_allocated != Some(32) {
        return Err(format!(
            "BitsAllocated {:?} is not the required source u32 format",
            dose.bits_allocated
        ));
    }
    if dose
        .offset
        .is_some_and(|offset| !offset.is_finite() || offset.abs() > f64::EPSILON)
    {
        return Err(format!(
            "DoseMatrix Offset {:?} is unsupported",
            dose.offset
        ));
    }

    let dimensions = [
        positive_usize(dose.size_x, "SizeX")?,
        positive_usize(dose.size_y, "SizeY")?,
        positive_usize(dose.size_z, "SizeZ")?,
    ];
    let spacing_mm = [
        positive_f64(dose.res_x, "ResX")?,
        positive_f64(dose.res_y, "ResY")?,
        positive_f64(dose.res_z, "ResZ")?,
    ];
    let transform = decode_transform(required_text(
        dose.transformation.as_deref(),
        "DoseMatrix Transformation",
    )?)?;
    validate_supported_dose_transform(&transform)?;
    let image_orientation_patient = vec![
        transform.axis_x[0],
        transform.axis_x[1],
        transform.axis_x[2],
        transform.axis_y[0],
        transform.axis_y[1],
        transform.axis_y[2],
    ];

    let records = &source.snapshot.records;
    let series_ser = dose
        .series_ser
        .ok_or_else(|| "DoseMatrix SeriesSer is missing".to_string())?;
    let series = records
        .series
        .iter()
        .find(|series| series.series_ser == series_ser)
        .ok_or_else(|| format!("DoseMatrix SeriesSer {} is missing", series_ser))?;
    if !series
        .series_modality
        .as_deref()
        .is_some_and(|value| value.eq_ignore_ascii_case("RTDOSE"))
    {
        return Err(format!(
            "DoseMatrix SeriesSer {} modality is {:?}, expected RTDOSE",
            series_ser, series.series_modality
        ));
    }
    let study = records
        .studies
        .iter()
        .find(|study| study.study_ser == series.study_ser)
        .ok_or_else(|| format!("DoseMatrix StudySer {} is missing", series.study_ser))?;
    if study.patient_ser != patient.patient_ser {
        return Err(format!(
            "DoseMatrix StudySer {} belongs to PatientSer {}, expected {}",
            study.study_ser, study.patient_ser, patient.patient_ser
        ));
    }
    let study_instance_uid = required_text(study.study_uid.as_deref(), "Dose StudyUID")?;
    // Eclipse 16.1 leaves `Series.FrameOfReferenceUID` empty for some dose
    // series while the plan and its CT export still carry the frame. Fall back
    // to the exported plan's frame and keep the equality check below.
    let source_frame_of_reference_uid = series
        .frame_of_reference_uid
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    validate_dicom_uid(study_instance_uid, "Dose StudyUID")?;

    let (plan_setup_ser, radiation_ser) = resolve_dose_owner(source, dose)?;
    let exported_plan = unique_exported_plan(exported_rt_plans, plan_setup_ser)?;
    if exported_plan.struct_instance_uid.is_empty() {
        return Err(
            "Dose grid requires source image geometry; treatment-device plan has no CT reference"
                .to_string(),
        );
    }
    if !exported_plan.output_file.is_file() {
        return Err(format!(
            "referenced RTPlanSer {} was not written",
            exported_plan.rt_plan_ser
        ));
    }
    // Eclipse 16.1 can place the dose series in its own study while the plan
    // and CT keep the original study; the shared identity is the frame of
    // reference, which is validated below. The official export preserves the
    // dose's own StudyInstanceUID, so equality with the plan study is not
    // required.
    let frame_of_reference_uid = match source_frame_of_reference_uid {
        Some(value) => value,
        None => exported_plan.frame_of_reference_uid.clone(),
    };
    validate_dicom_uid(&frame_of_reference_uid, "Dose FrameOfReferenceUID")?;
    if exported_plan.frame_of_reference_uid != frame_of_reference_uid {
        return Err("dose FrameOfReferenceUID does not match its exported RTPLAN".to_string());
    }
    let image_position_patient = first_voxel_center(
        &transform,
        exported_plan.referenced_ct_volume_center,
        dimensions,
        spacing_mm,
    );
    let plan_setup = records
        .plan_setups
        .iter()
        .find(|plan_setup| plan_setup.plan_setup_ser == plan_setup_ser)
        .ok_or_else(|| format!("PlanSetupSer {} is missing", plan_setup_ser))?;
    let rt_plan = records
        .rt_plans
        .iter()
        .find(|rt_plan| rt_plan.rt_plan_ser == exported_plan.rt_plan_ser)
        .ok_or_else(|| format!("RTPlanSer {} is missing", exported_plan.rt_plan_ser))?;
    let external_field = radiation_ser
        .map(|radiation_ser| {
            unique_record(
                records
                    .external_fields
                    .iter()
                    .filter(|field| field.radiation_ser == radiation_ser),
                &format!("RadiationSer {} ExternalField", radiation_ser),
            )
        })
        .transpose()?;
    let (dose_units, dose_grid_scaling) =
        publication_scaling(dose, plan_setup, rt_plan, external_field)?;

    let dose_file = resolve_existing_file_data_path(
        &source.file_data_root,
        required_text(dose.dose_matrix_file.as_deref(), "DoseMatrixFile")?,
    )?;
    let decoded = decode_dose_file(
        &dose_file,
        dose.dose_matrix_ser,
        dimensions[0],
        dimensions[1],
        dimensions[2],
    )?;
    let maximum_pixel = decoded.pixels.iter().copied().max().unwrap_or_default();
    let maximum_dose = f64::from(maximum_pixel) * dose_grid_scaling;
    if !maximum_dose.is_finite() {
        return Err("scaled source dose maximum is non-finite".to_string());
    }

    let dose_instance_uid = required_text(dose.dose_uid.as_deref(), "DoseUID")?;
    validate_dicom_uid(dose_instance_uid, "DoseUID")?;
    let (study_date, study_time) = dicom_date_time(
        dose.creation_date
            .as_deref()
            .or(study.creation_date.as_deref()),
    );
    let pixel_data_output_path =
        patient_output.join(format!(".eclipse_dose_{}.pixels", dose.dose_matrix_ser));
    let output_file = patient_output.join(format!("RD.{}.dcm", dose.dose_matrix_ser));
    let temporary_output_file =
        patient_output.join(format!(".eclipse_dose_{}.dcm", dose.dose_matrix_ser));
    let dose_beams = radiation_ser
        .map(|radiation_ser| build_source_dose_beam(source, exported_plan, rt_plan, radiation_ser))
        .transpose()?
        .into_iter()
        .collect::<Vec<_>>();
    let request = WriteRtDoseRequest {
        output_file: temporary_output_file.display().to_string(),
        dose_instance_uid: dose_instance_uid.to_string(),
        instance_creation_date: study_date.clone(),
        study_date,
        study_time,
        manufacturer_model_name: "Eclipse".to_string(),
        software_versions: vec![source.snapshot.source.eclipse_version.clone()],
        physicians_of_record: String::new(),
        patient_name: dicom_person_name(patient),
        patient_birth_date: dicom_date(patient.date_of_birth.as_deref()),
        patient_id: patient.patient_id.clone(),
        patient_sex: dicom_sex(patient.sex.as_deref()),
        slice_thickness: spacing_mm[2],
        study_instance_uid: study_instance_uid.to_string(),
        frame_of_reference_uid: frame_of_reference_uid.to_string(),
        study_id: study.study_id.clone().unwrap_or_default(),
        image_position_patient: image_position_patient.to_vec(),
        image_orientation_patient: image_orientation_patient.clone(),
        prepare_request: PrepareRtDoseRequest {
            patient_position: exported_plan.patient_position.clone(),
            internal_anchor_mode: false,
            image_orientation_patient_override: Some(image_orientation_patient),
            referenced_rtplan_sop_instance_uid: exported_plan.plan_instance_uid.clone(),
            referenced_struct_sop_instance_uid: Some(exported_plan.struct_instance_uid.clone()),
            dose_summation_type: if radiation_ser.is_some() {
                "BEAM".to_string()
            } else {
                "PLAN".to_string()
            },
            // The Eclipse export omits TissueHeterogeneityCorrection.
            tissue_heterogeneity_correction: String::new(),
            fraction_group_number: Some(1),
            dimensions,
            spacing_mm,
            image_position_patient,
            dose_grid_origin_cm: image_position_patient.map(|value| value / 10.0),
            dose_grid_spacing_cm: spacing_mm.map(|value| value / 10.0),
            pixel_data_output_path: pixel_data_output_path.display().to_string(),
            trial_prescription_dose: None,
            trial_prescription_percent: None,
            beams: dose_beams,
        },
    };
    let write_result = (|| -> Result<(), String> {
        let mut prepared = prepare_source_scaled_rtdose_u32(
            &request.prepare_request,
            &decoded.pixels,
            dose_units,
            dose_grid_scaling,
        )?;
        let (source_date, source_time) = dicom_date_time(study.creation_date.as_deref());
        prepared.dicom_meta.source_study = Some(pms_dicom::dicom_io::SourceStudyMetadata {
            study_date: source_date,
            study_time: source_time,
            study_id: study.study_id.clone().unwrap_or_default(),
            accession_number: study.accession_number.clone().unwrap_or_default(),
            referring_physician_name: study.referring_physician_name.clone().unwrap_or_default(),
        });
        write_rtdose_file(&request, &prepared)
    })();
    if let Err(error) = write_result {
        let _ = fs::remove_file(&pixel_data_output_path);
        let _ = fs::remove_file(&temporary_output_file);
        return Err(error);
    }
    if let Err(error) = fs::remove_file(&pixel_data_output_path) {
        let _ = fs::remove_file(&temporary_output_file);
        return Err(format!(
            "Failed to remove DoseMatrixSer {} temporary pixel data: {}",
            dose.dose_matrix_ser, error
        ));
    }
    if !temporary_output_file.is_file() {
        return Err("shared RTDOSE writer returned without a temporary output file".to_string());
    }
    fs::rename(&temporary_output_file, &output_file).map_err(|error| {
        format!(
            "Failed to publish DoseMatrixSer {} temporary output: {}",
            dose.dose_matrix_ser, error
        )
    })?;

    Ok(ExportedEclipseRtDose {
        dose_matrix_ser: dose.dose_matrix_ser,
        dose_units: dose_units.to_string(),
        dose_grid_scaling,
        maximum_dose,
        output_file,
    })
}

fn resolve_dose_owner(
    source: &EclipseSource,
    dose: &EclipseDoseMatrixRecord,
) -> Result<(i64, Option<i64>), String> {
    if dose.field_variation_ser.is_some() {
        return Err("FieldVariationSer dose matrices are not supported".to_string());
    }
    if let Some(radiation_ser) = dose.radiation_ser {
        let radiation = source
            .snapshot
            .records
            .radiations
            .iter()
            .find(|radiation| radiation.radiation_ser == radiation_ser)
            .ok_or_else(|| format!("RadiationSer {} is missing", radiation_ser))?;
        if dose
            .plan_setup_ser
            .is_some_and(|plan_setup_ser| plan_setup_ser != radiation.plan_setup_ser)
        {
            return Err(format!(
                "DoseMatrix PlanSetupSer does not match RadiationSer {} owner",
                radiation_ser
            ));
        }
        return Ok((radiation.plan_setup_ser, Some(radiation_ser)));
    }
    dose.plan_setup_ser
        .map(|plan_setup_ser| (plan_setup_ser, None))
        .ok_or_else(|| "DoseMatrix has neither PlanSetupSer nor RadiationSer".to_string())
}

fn unique_exported_plan<'a>(
    exported_rt_plans: &'a HashMap<i64, ExportedEclipseRtPlan>,
    plan_setup_ser: i64,
) -> Result<&'a ExportedEclipseRtPlan, String> {
    unique_record(
        exported_rt_plans
            .values()
            .filter(|plan| plan.plan_setup_ser == plan_setup_ser),
        &format!("PlanSetupSer {} exported RTPLAN", plan_setup_ser),
    )
}

fn publication_scaling<'a>(
    dose: &EclipseDoseMatrixRecord,
    plan_setup: &EclipsePlanSetupRecord,
    rt_plan: &EclipseRtPlanRecord,
    external_field: Option<&'a EclipseExternalFieldRecord>,
) -> Result<(&'static str, f64), String> {
    let source_scaler = positive_f64(dose.scaler, "DoseMatrix Scaler")?;
    match normalized_dose_unit(dose.unit.as_deref())? {
        SourceDoseUnit::Absolute => Ok(("GY", source_scaler)),
        SourceDoseUnit::Undefined => Ok(("RELATIVE", source_scaler)),
        SourceDoseUnit::Relative => {
            let mut relative_scaler = source_scaler * positive_or_one(plan_setup.plan_norm_factor);
            if let Some(field) = external_field {
                relative_scaler *=
                    positive_or_one(field.weight_factor) * positive_or_one(field.fld_norm_factor);
            }
            if !relative_scaler.is_finite() || relative_scaler <= 0.0 {
                return Err("relative DoseGridScaling is non-finite or non-positive".to_string());
            }
            let prescribed_percentage =
                optional_positive_f64(plan_setup.prescribed_percentage, "PrescribedPercentage")?;
            let prescribed_dose = optional_positive_f64(rt_plan.prescribed_dose, "PrescribedDose")?;
            let fractions =
                optional_positive_f64(rt_plan.no_fractions.map(f64::from), "NoFractions")?;
            match (prescribed_percentage, prescribed_dose, fractions) {
                (Some(percentage), Some(dose_per_fraction), Some(fractions)) => {
                    let absolute_scaler =
                        relative_scaler * dose_per_fraction * fractions / percentage;
                    if !absolute_scaler.is_finite() || absolute_scaler <= 0.0 {
                        return Err(
                            "absolute DoseGridScaling is non-finite or non-positive".to_string()
                        );
                    }
                    Ok(("GY", absolute_scaler))
                }
                _ => Ok(("RELATIVE", relative_scaler)),
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SourceDoseUnit {
    Absolute,
    Relative,
    Undefined,
}

fn normalized_dose_unit(raw: Option<&str>) -> Result<SourceDoseUnit, String> {
    let value = raw
        .unwrap_or_default()
        .chars()
        .filter(|character| !character.is_ascii_whitespace())
        .collect::<String>()
        .to_ascii_uppercase();
    match value.as_str() {
        "DOSEABS" => Ok(SourceDoseUnit::Absolute),
        "DOSEREL" => Ok(SourceDoseUnit::Relative),
        // An unknown source unit is still publishable as a relative grid.
        "UNDEFINED" => Ok(SourceDoseUnit::Undefined),
        _ => Err(format!("unsupported DoseMatrix Unit {:?}", raw)),
    }
}

fn positive_or_one(value: Option<f64>) -> f64 {
    value
        .filter(|value| value.is_finite() && *value > 0.0)
        .unwrap_or(1.0)
}

fn build_source_dose_beam(
    source: &EclipseSource,
    exported_plan: &ExportedEclipseRtPlan,
    rt_plan: &EclipseRtPlanRecord,
    radiation_ser: i64,
) -> Result<DoseBeamInput, String> {
    let records = &source.snapshot.records;
    let radiation = records
        .radiations
        .iter()
        .find(|radiation| radiation.radiation_ser == radiation_ser)
        .ok_or_else(|| format!("RadiationSer {} is missing", radiation_ser))?;
    let beam_number = radiation
        .radiation_number
        .filter(|number| *number > 0)
        .map(i64::from)
        .ok_or_else(|| format!("RadiationSer {} RadiationNumber is invalid", radiation_ser))?;
    if !exported_plan.beam_numbers.contains(&beam_number) {
        return Err(format!(
            "RadiationSer {} beam number {} is absent from exported RTPlanSer {}",
            radiation_ser, beam_number, exported_plan.rt_plan_ser
        ));
    }
    let field_mu = unique_record(
        records.field_mus.iter().filter(|field_mu| {
            field_mu.radiation_ser == radiation_ser && field_mu.rt_plan_ser == rt_plan.rt_plan_ser
        }),
        &format!(
            "RTPlanSer {} RadiationSer {} vv_syFieldMU",
            rt_plan.rt_plan_ser, radiation_ser
        ),
    )?;
    Ok(DoseBeamInput {
        beam_name: radiation
            .radiation_name
            .clone()
            .or_else(|| radiation.radiation_id.clone())
            .unwrap_or_else(|| format!("Beam {}", beam_number)),
        beam_number: Some(beam_number),
        referenced_beam_number: Some(beam_number),
        binary_file: String::new(),
        prescription_point_mm: Vec::new(),
        prescription_point_internal_cm: None,
        prescription_grid_index: None,
        prescription_dose: rt_plan.prescribed_dose.unwrap_or_default() * 100.0,
        number_of_fractions: f64::from(rt_plan.no_fractions.unwrap_or_default()),
        monitor_units: field_mu.monitor_units,
        binary_data: Some(Arc::new(Vec::new())),
    })
}

fn validate_right_handed_transform(transform: &EclipseTransform) -> Result<(), String> {
    let normal = cross(transform.axis_x, transform.axis_y);
    if dot(normal, transform.axis_z) < 1.0 - GEOMETRY_TOLERANCE {
        return Err("DoseMatrix Transformation axes are not right-handed".to_string());
    }
    Ok(())
}

fn validate_supported_dose_transform(transform: &EclipseTransform) -> Result<(), String> {
    validate_right_handed_transform(transform)?;
    for (axis, expected) in [
        (transform.axis_x, [1.0, 0.0, 0.0]),
        (transform.axis_y, [0.0, 1.0, 0.0]),
        (transform.axis_z, [0.0, 0.0, 1.0]),
    ] {
        if axis
            .iter()
            .zip(expected)
            .any(|(value, expected)| (*value - expected).abs() > GEOMETRY_TOLERANCE)
        {
            return Err(
                "DoseMatrix Transformation uses non-identity axes, which are not yet validated"
                    .to_string(),
            );
        }
    }
    Ok(())
}

fn first_voxel_center(
    transform: &EclipseTransform,
    referenced_ct_volume_center: [f64; 3],
    dimensions: [usize; 3],
    spacing_mm: [f64; 3],
) -> [f64; 3] {
    let offsets = [
        (dimensions[0] - 1) as f64 * spacing_mm[0] / 2.0,
        (dimensions[1] - 1) as f64 * spacing_mm[1] / 2.0,
        (dimensions[2] - 1) as f64 * spacing_mm[2] / 2.0,
    ];
    [
        referenced_ct_volume_center[0] + transform.translation[0]
            - transform.axis_x[0] * offsets[0]
            - transform.axis_y[0] * offsets[1]
            - transform.axis_z[0] * offsets[2],
        referenced_ct_volume_center[1] + transform.translation[1]
            - transform.axis_x[1] * offsets[0]
            - transform.axis_y[1] * offsets[1]
            - transform.axis_z[1] * offsets[2],
        referenced_ct_volume_center[2] + transform.translation[2]
            - transform.axis_x[2] * offsets[0]
            - transform.axis_y[2] * offsets[1]
            - transform.axis_z[2] * offsets[2],
    ]
}

fn unique_record<'a, T>(
    mut records: impl Iterator<Item = &'a T>,
    label: &str,
) -> Result<&'a T, String> {
    let first = records
        .next()
        .ok_or_else(|| format!("{} is missing", label))?;
    if records.next().is_some() {
        return Err(format!("{} is not unique", label));
    }
    Ok(first)
}

fn positive_usize(value: Option<i32>, label: &str) -> Result<usize, String> {
    value
        .and_then(|value| usize::try_from(value).ok())
        .filter(|value| *value > 0)
        .ok_or_else(|| format!("{} is missing or non-positive", label))
}

fn positive_f64(value: Option<f64>, label: &str) -> Result<f64, String> {
    value
        .filter(|value| value.is_finite() && *value > 0.0)
        .ok_or_else(|| format!("{} is missing, non-finite, or non-positive", label))
}

fn optional_positive_f64(value: Option<f64>, label: &str) -> Result<Option<f64>, String> {
    match value {
        Some(value) if value.is_finite() && value > 0.0 => Ok(Some(value)),
        Some(value) if value.is_finite() && value == 0.0 => Ok(None),
        Some(value) => Err(format!("{} is negative or non-finite: {}", label, value)),
        None => Ok(None),
    }
}

fn required_text<'a>(value: Option<&'a str>, label: &str) -> Result<&'a str, String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("{} is missing", label))
}

fn cross(left: [f64; 3], right: [f64; 3]) -> [f64; 3] {
    [
        left[1] * right[2] - left[2] * right[1],
        left[2] * right[0] - left[0] * right[2],
        left[0] * right[1] - left[1] * right[0],
    ]
}

fn dot(left: [f64; 3], right: [f64; 3]) -> f64 {
    left[0] * right[0] + left[1] * right[1] + left[2] * right[2]
}

fn dicom_person_name(patient: &EclipsePatientRecord) -> String {
    [
        patient.last_name.as_deref().unwrap_or_default().trim(),
        patient.first_name.as_deref().unwrap_or_default().trim(),
        patient.middle_name.as_deref().unwrap_or_default().trim(),
    ]
    .join("^")
    .trim_end_matches('^')
    .to_string()
}

fn dicom_sex(raw: Option<&str>) -> String {
    match raw.unwrap_or_default().trim().to_ascii_lowercase().as_str() {
        "m" | "male" => "M".to_string(),
        "f" | "female" => "F".to_string(),
        "o" | "other" => "O".to_string(),
        _ => String::new(),
    }
}

fn dicom_date(raw: Option<&str>) -> String {
    raw.unwrap_or_default()
        .chars()
        .take_while(|character| *character != 'T' && *character != ' ')
        .filter(|character| character.is_ascii_digit())
        .take(8)
        .collect()
}

fn dicom_date_time(raw: Option<&str>) -> (String, String) {
    let raw = raw.unwrap_or_default();
    let date = dicom_date(Some(raw));
    let time_source = raw
        .split_once('T')
        .or_else(|| raw.split_once(' '))
        .map(|(_, value)| value)
        .unwrap_or_default();
    let mut time = String::new();
    let mut decimal_seen = false;
    for character in time_source.chars() {
        if character.is_ascii_digit() {
            time.push(character);
        } else if character == '.' && !decimal_seen {
            time.push(character);
            decimal_seen = true;
        }
    }
    if let Some(index) = time.find('.') {
        time.truncate((index + 7).min(time.len()));
        while time.ends_with('0') {
            time.pop();
        }
        if time.ends_with('.') {
            time.pop();
        }
    } else {
        time.truncate(6.min(time.len()));
    }
    (date, time)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_dose(unit: &str, scaler: f64) -> EclipseDoseMatrixRecord {
        EclipseDoseMatrixRecord {
            dose_matrix_ser: 33,
            series_ser: Some(400),
            dose_matrix_id: None,
            dose_matrix_name: None,
            patient_ser: 12,
            size_x: Some(103),
            size_y: Some(133),
            size_z: Some(57),
            res_x: Some(2.5),
            res_y: Some(2.5),
            res_z: Some(3.0),
            transformation: None,
            dose_matrix_file: None,
            dose_distribution_type: None,
            unit: Some(unit.to_string()),
            scaler: Some(scaler),
            location: None,
            creation_date: None,
            offset: None,
            bits_allocated: Some(32),
            dose_uid: None,
            dose_comment: None,
            equipment_ser: None,
            radiation_ser: None,
            plan_setup_ser: Some(66),
            field_variation_ser: None,
        }
    }

    fn test_plan_setup() -> EclipsePlanSetupRecord {
        EclipsePlanSetupRecord {
            plan_setup_ser: 66,
            prescription_ser: None,
            course_ser: 31,
            plan_setup_id: None,
            plan_setup_name: None,
            creation_date: None,
            status: None,
            plan_norm_factor: Some(1.0),
            treatment_orientation: Some("HFS".to_string()),
            prescribed_percentage: Some(1.0),
            structure_set_ser: Some(26),
            equipment_ser: None,
            intent: None,
            image_ser: None,
        }
    }

    fn test_rt_plan() -> EclipseRtPlanRecord {
        EclipseRtPlanRecord {
            rt_plan_ser: 77,
            plan_sop_class_ser: None,
            plan_uid: None,
            plan_setup_ser: 66,
            rt_plan_id: None,
            rt_plan_name: None,
            creation_date: None,
            no_fractions: Some(1),
            dicom_seq_number: None,
            comment: None,
            prescribed_dose: Some(0.02),
            series_ser: Some(399),
        }
    }

    #[test]
    fn calculates_varian_absolute_plan_dose_scaling() {
        let dose = test_dose("Dose Rel", 1.0e-6);
        let (units, scaling) =
            publication_scaling(&dose, &test_plan_setup(), &test_rt_plan(), None).unwrap();

        assert_eq!(units, "GY");
        assert!((scaling - 2.0e-8).abs() < 1.0e-20);
    }

    #[test]
    fn retains_relative_units_when_absolute_normalization_is_absent() {
        let dose = test_dose("Dose Rel", 1.0e-6);
        let mut plan_setup = test_plan_setup();
        plan_setup.prescribed_percentage = None;
        let (units, scaling) =
            publication_scaling(&dose, &plan_setup, &test_rt_plan(), None).unwrap();

        assert_eq!(units, "RELATIVE");
        assert_eq!(scaling, 1.0e-6);
    }

    #[test]
    fn retains_relative_units_when_prescribed_dose_is_zero() {
        let dose = test_dose("Dose Rel", 1.0e-6);
        let mut rt_plan = test_rt_plan();
        rt_plan.prescribed_dose = Some(0.0);
        let (units, scaling) =
            publication_scaling(&dose, &test_plan_setup(), &rt_plan, None).unwrap();

        assert_eq!(units, "RELATIVE");
        assert_eq!(scaling, 1.0e-6);
    }

    #[test]
    fn preserves_undefined_source_dose_as_relative_without_absolute_normalization() {
        let dose = test_dose("Undefined", 1.0e-6);
        let (units, scaling) =
            publication_scaling(&dose, &test_plan_setup(), &test_rt_plan(), None).unwrap();
        assert_eq!(units, "RELATIVE");
        assert_eq!(scaling, 1.0e-6);
    }

    #[test]
    fn composes_dose_center_with_referenced_ct_volume_center() {
        let transform = EclipseTransform {
            axis_x: [1.0, 0.0, 0.0],
            axis_y: [0.0, 1.0, 0.0],
            axis_z: [0.0, 0.0, 1.0],
            translation: [3.1418571, -33.1910943, 0.0],
        };
        let first = first_voxel_center(
            &transform,
            [-0.000128, -0.000128, 37.955002],
            [154, 101, 130],
            [2.5, 2.5, 2.5],
        );

        assert!((first[0] - -188.1082709).abs() < 1e-9);
        assert!((first[1] - -158.1912223).abs() < 1e-9);
        assert!((first[2] - -123.294998).abs() < 1e-9);
        validate_supported_dose_transform(&transform).unwrap();
    }

    #[test]
    fn rejects_rotated_right_handed_dose_axes() {
        let transform = EclipseTransform {
            axis_x: [0.0, 1.0, 0.0],
            axis_y: [-1.0, 0.0, 0.0],
            axis_z: [0.0, 0.0, 1.0],
            translation: [0.0, 0.0, 0.0],
        };

        assert!(validate_supported_dose_transform(&transform)
            .unwrap_err()
            .contains("non-identity axes"));
    }
}
