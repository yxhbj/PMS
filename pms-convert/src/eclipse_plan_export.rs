use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use pms_eclipse::plan_beam::{
    leaf_pairs_match as source_leaf_pairs_match, points_match as source_points_match, ProjectedBeam,
};
use pms_eclipse::plan_records::{
    EclipsePlanSetupRecord, EclipseRadiationRecord, EclipseRtPlanRecord,
};
use pms_eclipse::EclipsePatientRecord;

use pms_dicom::dicom_io::SourceStudyMetadata;
use pms_dicom::rtplan::{write_rtplan_file_with_policy, RtPlanWritePolicy, SourceToleranceTable};
use pms_dicom::{
    prepare_rtplan, validate_dicom_uid, LeafPair, PhotonEnergy, PointEntry, PrepareRtPlanRequest,
    Prescription, WriteRtPlanRequest,
};

use crate::eclipse_archive::EclipseSource;

fn project_source_beam(
    source: &EclipseSource,
    rt_plan: &EclipseRtPlanRecord,
    radiation: &EclipseRadiationRecord,
    prescription_total_cgy: f64,
) -> Result<ProjectedBeam, String> {
    pms_eclipse::plan_beam::project_beam(
        &source.snapshot.records,
        rt_plan,
        radiation,
        prescription_total_cgy,
    )
}

#[derive(Clone, Debug)]
pub struct EclipseCtPlanReference {
    pub study_instance_uid: String,
    pub frame_of_reference_uid: String,
    pub volume_center: [f64; 3],
}

#[derive(Clone, Debug)]
pub struct ExportedEclipseRtPlan {
    pub rt_plan_ser: i64,
    pub plan_setup_ser: i64,
    pub plan_instance_uid: String,
    pub struct_instance_uid: String,
    pub output_file: PathBuf,
    pub study_instance_uid: String,
    pub frame_of_reference_uid: String,
    pub referenced_ct_volume_center: [f64; 3],
    pub patient_position: String,
    pub beam_numbers: Vec<i64>,
}

pub fn export_eclipse_rtplan(
    source: &EclipseSource,
    patient: &EclipsePatientRecord,
    plan_setup: &EclipsePlanSetupRecord,
    rt_plan: &EclipseRtPlanRecord,
    ct_references: &HashMap<i64, EclipseCtPlanReference>,
    exported_structure_sets: &HashSet<i64>,
    patient_output: &Path,
) -> Result<ExportedEclipseRtPlan, String> {
    let records = &source.snapshot.records;
    let course = records
        .courses
        .iter()
        .find(|course| course.course_ser == plan_setup.course_ser)
        .ok_or_else(|| format!("CourseSer {} is missing", plan_setup.course_ser))?;
    if course.patient_ser != patient.patient_ser {
        return Err(format!(
            "PlanSetupSer {} belongs to PatientSer {}, expected {}",
            plan_setup.plan_setup_ser, course.patient_ser, patient.patient_ser
        ));
    }

    let (struct_instance_uid, ct_reference) =
        if let Some(structure_set_ser) = plan_setup.structure_set_ser {
            if !exported_structure_sets.contains(&structure_set_ser) {
                return Err(format!(
                    "referenced StructureSetSer {} was not exported",
                    structure_set_ser
                ));
            }
            let structure_set = records
                .structure_sets
                .iter()
                .find(|record| record.structure_set_ser == structure_set_ser)
                .ok_or_else(|| format!("StructureSetSer {} is missing", structure_set_ser))?;
            let uid = required_text(
                structure_set.structure_set_uid.as_deref(),
                "StructureSetUID",
            )?;
            validate_dicom_uid(uid, "StructureSetUID")?;
            let image_ser = structure_set
                .image_ser
                .ok_or("StructureSet ImageSer is missing")?;
            let reference = ct_references
                .get(&image_ser)
                .ok_or("Referenced structure CT was not exported")?;
            (uid.to_string(), Some(reference))
        } else {
            (String::new(), None)
        };

    let plan_instance_uid = required_text(rt_plan.plan_uid.as_deref(), "PlanUID")?;
    validate_dicom_uid(plan_instance_uid, "PlanUID")?;
    let plan_series_ser = rt_plan
        .series_ser
        .ok_or_else(|| "RTPlan SeriesSer is missing".to_string())?;
    let plan_series = records
        .series
        .iter()
        .find(|record| record.series_ser == plan_series_ser)
        .ok_or_else(|| format!("RTPlan SeriesSer {} is missing", plan_series_ser))?;
    let study = records
        .studies
        .iter()
        .find(|record| record.study_ser == plan_series.study_ser)
        .ok_or_else(|| format!("RTPlan StudySer {} is missing", plan_series.study_ser))?;
    if study.patient_ser != patient.patient_ser {
        return Err(format!(
            "RTPlan StudySer {} belongs to PatientSer {}, expected {}",
            study.study_ser, study.patient_ser, patient.patient_ser
        ));
    }
    let study_instance_uid = required_text(study.study_uid.as_deref(), "RTPlan StudyUID")?;
    validate_dicom_uid(study_instance_uid, "RTPlan StudyUID")?;
    if ct_reference.is_some_and(|reference| reference.study_instance_uid != study_instance_uid) {
        return Err("RTPlan StudyUID does not match referenced CT study".to_string());
    }
    let frame_of_reference_uid = ct_reference
        .map(|reference| reference.frame_of_reference_uid.as_str())
        .or(plan_series.frame_of_reference_uid.as_deref());
    let frame_of_reference_uid =
        required_text(frame_of_reference_uid, "RTPlan FrameOfReferenceUID")?.to_string();
    validate_dicom_uid(&frame_of_reference_uid, "RTPlan FrameOfReferenceUID")?;

    let number_of_fractions =
        positive_f64(rt_plan.no_fractions.map(f64::from), "RTPlan NoFractions")?;
    let prescribed_dose_per_fraction_gy =
        optional_positive_f64(rt_plan.prescribed_dose, "RTPlan PrescribedDose")?;
    let prescription_total_cgy = prescribed_dose_per_fraction_gy
        .map(|dose_per_fraction| dose_per_fraction * number_of_fractions * 100.0);
    let patient_position = normalize_patient_position(
        plan_setup
            .treatment_orientation
            .as_deref()
            .ok_or_else(|| "PlanSetup TreatmentOrientation is missing".to_string())?,
    )?;

    let mut radiation_rows = records
        .radiations
        .iter()
        .filter(|radiation| radiation.plan_setup_ser == plan_setup.plan_setup_ser)
        .collect::<Vec<_>>();
    radiation_rows.sort_by_key(|radiation| {
        (
            radiation.radiation_order.unwrap_or(i32::MAX),
            radiation.radiation_number.unwrap_or(i32::MAX),
            radiation.radiation_ser,
        )
    });
    if radiation_rows.is_empty() {
        return Err("plan has no Radiation rows".to_string());
    }
    validate_unique_beam_numbers(&radiation_rows)?;

    let mut beams = Vec::with_capacity(radiation_rows.len());
    let mut fluence_modes = Vec::with_capacity(radiation_rows.len());
    let mut accessories = Vec::with_capacity(radiation_rows.len());
    let mut source_isocenters = Vec::with_capacity(radiation_rows.len());
    let mut mlc_distances = Vec::with_capacity(radiation_rows.len());
    let mut beam_tolerances = Vec::new();
    let mut mlc_tolerances = std::collections::BTreeMap::new();
    let mut plan_iso_center = None::<[f64; 3]>;
    let mut plan_leaf_pairs = None::<Vec<LeafPair>>;
    let mut machine_type = None::<String>;
    let mut photon_energies = Vec::<PhotonEnergy>::new();
    let mut source_control_point_count = 0usize;
    for radiation in radiation_rows {
        let projected = project_source_beam(
            source,
            rt_plan,
            radiation,
            prescription_total_cgy.unwrap_or_default(),
        )?;
        if let Some(existing_iso) = plan_iso_center {
            if !source_points_match(existing_iso, projected.iso_center_mm) {
                return Err("plan beams do not share one source isocenter".to_string());
            }
        } else {
            plan_iso_center = Some(projected.iso_center_mm);
        }
        if !projected.leaf_pairs.is_empty() {
            mlc_tolerances.insert(
                projected.beam.beam_number.unwrap() as usize,
                source_mlc_tolerance(records, radiation.radiation_ser)?,
            );
            if let Some(existing) = plan_leaf_pairs.as_ref() {
                if !source_leaf_pairs_match(existing, &projected.leaf_pairs) {
                    return Err(
                        "plan beams use incompatible source MLC leaf boundaries".to_string()
                    );
                }
            } else {
                plan_leaf_pairs = Some(projected.leaf_pairs.clone());
            }
        }
        if machine_type.is_none() {
            machine_type = Some(projected.machine_type.clone());
        }
        if !photon_energies
            .iter()
            .any(|energy| energy.name == projected.energy_name)
        {
            photon_energies.push(PhotonEnergy {
                name: projected.energy_name,
                dose_per_mu_at_calibration: 0.0,
            });
        }
        source_control_point_count += projected.beam.control_points.len();
        if let Some(tolerance) = records
            .external_field_common
            .iter()
            .find(|common| common.radiation_ser == radiation.radiation_ser)
            .and_then(|common| common.tolerance_ser)
        {
            beam_tolerances.push((projected.beam.beam_number.unwrap() as usize, tolerance));
        }
        fluence_modes.push((
            projected.primary_fluence_mode,
            projected.primary_fluence_mode_id,
        ));
        accessories.push((projected.wedge, projected.block_tray_id));
        source_isocenters.push(projected.has_source_isocenter);
        mlc_distances.push(projected.mlc_source_distance_mm);
        beams.push(projected.beam);
    }

    let iso_center = plan_iso_center.ok_or_else(|| "plan isocenter is missing".to_string())?;
    let prescription_name = format!("Rx{}", rt_plan.rt_plan_ser);
    for beam in &mut beams {
        beam.prescription_name = prescription_name.clone();
    }
    let (study_date, study_time) = dicom_date_time(
        rt_plan
            .creation_date
            .as_deref()
            .or(study.creation_date.as_deref()),
    );
    let rtplan_intent = eclipse_rtplan_intent(plan_setup.intent.as_deref())?;
    let approval_status = eclipse_approval_status(plan_setup.status.as_deref())?;
    let label = short_text(
        plan_setup
            .plan_setup_id
            .as_deref()
            .or(rt_plan.rt_plan_id.as_deref())
            .unwrap_or("Eclipse"),
        16,
    );
    let output_file = patient_output.join(format!("RP.{}.dcm", rt_plan.rt_plan_ser));
    let temporary_output_file =
        patient_output.join(format!(".eclipse_plan_{}.dcm", rt_plan.rt_plan_ser));
    let request = WriteRtPlanRequest {
        output_file: temporary_output_file.display().to_string(),
        plan_instance_uid: plan_instance_uid.to_string(),
        struct_instance_uid: struct_instance_uid.to_string(),
        instance_creation_date: study_date.clone(),
        study_date,
        study_time,
        rtplan_date: String::new(),
        rtplan_time: String::new(),
        operators_name: String::new(),
        approval_status,
        rtplan_intent,
        software_versions: vec![source.snapshot.source.eclipse_version.clone()],
        physicians_of_record: String::new(),
        patient_name: dicom_person_name(patient),
        patient_id: patient.patient_id.clone(),
        patient_birth_date: dicom_date(patient.date_of_birth.as_deref()),
        patient_sex: dicom_sex(patient.sex.as_deref()),
        study_id: study.study_id.clone().unwrap_or_default(),
        study_instance_uid: study_instance_uid.to_string(),
        frame_of_reference_uid: frame_of_reference_uid.clone(),
        rtplan_label: label.clone(),
        rtplan_name: rt_plan
            .rt_plan_name
            .clone()
            .or_else(|| plan_setup.plan_setup_name.clone())
            .unwrap_or_else(|| label.clone()),
        rtplan_description: rt_plan.comment.clone().unwrap_or_default(),
        prepare_request: PrepareRtPlanRequest {
            patient_position: patient_position.clone(),
            iso_center: iso_center.to_vec(),
            _machine_name: None,
            _machine_version_timestamp: None,
            machine_type,
            leaf_pairs: plan_leaf_pairs.unwrap_or_default(),
            photon_energies,
            prescriptions: vec![Prescription {
                name: prescription_name,
                number_of_fractions,
                dose_value: prescription_total_cgy,
                dose_volume: None,
                dose_absolute_volume: None,
                prescription_type: Some("SITE".to_string()),
                relative_prescription_level: Some(1.0),
                referenced_roi_number: None,
            }],
            points: vec![PointEntry {
                name: "ISO".to_string(),
                refpoint: iso_center.to_vec(),
            }],
            dose_reference_points: Vec::new(),
            beams,
        },
    };
    let mut response = prepare_rtplan(request.prepare_request.clone()).map_err(|error| {
        let _ = fs::remove_file(&temporary_output_file);
        error
    })?;
    if ct_reference.is_none() {
        response.dataset_meta.rtplan_geometry = "TREATMENT_DEVICE".to_string();
    }
    if response.beam_count != request.prepare_request.beams.len()
        || response.control_point_count != source_control_point_count
    {
        let _ = fs::remove_file(&temporary_output_file);
        return Err(format!(
            "shared RTPLAN writer changed source cardinality: beams {}/{}, control points {}/{}",
            response.beam_count,
            request.prepare_request.beams.len(),
            response.control_point_count,
            source_control_point_count
        ));
    }
    for (beam, (mode, id)) in response.beams.iter_mut().zip(fluence_modes) {
        beam.primary_fluence_mode = mode;
        beam.primary_fluence_mode_id = id;
    }
    for (beam, input) in response
        .beams
        .iter_mut()
        .zip(&request.prepare_request.beams)
    {
        preserve_eclipse_jaws(beam, input)?;
    }
    for (beam, distance) in response.beams.iter_mut().zip(mlc_distances) {
        for device in &mut beam.devices {
            if device.device_type == "MLCX" {
                device.source_distance_mm = distance;
            }
        }
    }
    for (beam, known) in response.beams.iter_mut().zip(source_isocenters) {
        if !known && ct_reference.is_none() {
            for point in &mut beam.control_points {
                point.isocenter_position = None;
            }
            beam.beam_dose_specification_point.clear();
        }
    }
    for (beam, (wedge, tray)) in response.beams.iter_mut().zip(accessories) {
        beam.block_tray_id = tray;
        if let Some(wedge) = wedge {
            beam.number_of_wedges = 1;
            beam.wedge = Some(pms_dicom::rtplan::PreparedWedge {
                wedge_type: wedge.kind,
                wedge_angle: wedge.angle,
                wedge_id: wedge.id,
                wedge_orientation: wedge.orientation.to_string(),
                wedge_factor: String::new(),
            });
            if let Some(first) = beam.control_points.first_mut() {
                first.wedge_position = Some("IN".to_string());
            }
        }
    }
    let (source_date, source_time) = dicom_date_time(study.creation_date.as_deref());
    let (mut tolerance_tables, mut beam_tolerance_numbers) =
        source_tolerances(records, &beam_tolerances)?;
    apply_mlc_tolerances(
        &mut tolerance_tables,
        &mut beam_tolerance_numbers,
        &mlc_tolerances,
    )?;
    let (source_dose_references, beam_reference_coefficients) =
        source_dose_references(records, plan_setup, rt_plan)?;
    let varian_patient_volume_ids = source_dose_references
        .iter()
        .flatten()
        .filter_map(|reference| {
            let point = records
                .ref_points
                .iter()
                .find(|point| point.ref_point_uid == reference.uid)?;
            Some((reference.number, point.patient_volume_id.clone()?))
        })
        .collect();
    apply_source_beam_references(&mut response.beams, records, plan_setup, rt_plan)?;
    let policy = RtPlanWritePolicy {
        empty_unknown_table_positions: true,
        source_dose_references,
        beam_reference_coefficients,
        varian_reference_uids: true,
        varian_patient_volume_ids,
        tolerance_tables,
        beam_tolerance_numbers,
        source_study: Some(SourceStudyMetadata {
            study_date: source_date,
            study_time: source_time,
            study_id: study.study_id.clone().unwrap_or_default(),
            accession_number: study.accession_number.clone().unwrap_or_default(),
            referring_physician_name: study.referring_physician_name.clone().unwrap_or_default(),
        }),
        ..Default::default()
    };
    if let Err(error) = write_rtplan_file_with_policy(&request, &response, &policy) {
        let _ = fs::remove_file(&temporary_output_file);
        return Err(error);
    }
    if !temporary_output_file.is_file() {
        return Err("shared RTPLAN writer returned without a temporary output file".to_string());
    }
    fs::rename(&temporary_output_file, &output_file).map_err(|error| {
        format!(
            "Failed to publish RTPlanSer {} temporary output: {}",
            rt_plan.rt_plan_ser, error
        )
    })?;

    Ok(ExportedEclipseRtPlan {
        rt_plan_ser: rt_plan.rt_plan_ser,
        plan_setup_ser: plan_setup.plan_setup_ser,
        plan_instance_uid: plan_instance_uid.to_string(),
        struct_instance_uid: struct_instance_uid.to_string(),
        output_file,
        study_instance_uid: study_instance_uid.to_string(),
        frame_of_reference_uid,
        referenced_ct_volume_center: ct_reference
            .map(|reference| reference.volume_center)
            .unwrap_or([0.0; 3]),
        patient_position,
        beam_numbers: request
            .prepare_request
            .beams
            .iter()
            .filter_map(|beam| beam.beam_number)
            .collect(),
    })
}

fn source_dose_references(
    records: &pms_eclipse::EclipseSnapshotRecords,
    plan: &EclipsePlanSetupRecord,
    rt_plan: &EclipseRtPlanRecord,
) -> Result<
    (
        Option<Vec<pms_dicom::rtplan::SourceDoseReference>>,
        std::collections::BTreeMap<usize, Vec<(usize, f64)>>,
    ),
    String,
> {
    use pms_dicom::rtplan::SourceDoseReference;
    if records.ref_points.is_empty() {
        return Ok((None, Default::default()));
    }
    let links = records
        .radiation_ref_points
        .iter()
        .filter(|link| link.rt_plan_ser == rt_plan.rt_plan_ser)
        .collect::<Vec<_>>();
    let keys = links
        .iter()
        .map(|link| link.ref_point_ser)
        .collect::<std::collections::BTreeSet<_>>();
    let image = plan
        .structure_set_ser
        .and_then(|key| {
            records
                .structure_sets
                .iter()
                .find(|item| item.structure_set_ser == key)
        })
        .and_then(|item| item.image_ser)
        .or(plan.image_ser);
    let mut references = Vec::new();
    let mut numbers = std::collections::BTreeMap::new();
    for key in keys {
        let mut points = records
            .ref_points
            .iter()
            .filter(|point| point.ref_point_ser == key);
        let point = points.next().ok_or("Missing source dose reference point")?;
        if points.next().is_some() {
            return Err("Duplicate source dose reference point".to_string());
        }
        if point
            .ref_point_type
            .as_deref()
            .is_some_and(|kind| !kind.trim().is_empty())
        {
            return Err("Unverified RefPointType".to_string());
        }
        let coordinates = source_reference_coordinates(records, key, image)?;
        let target = links
            .iter()
            .any(|link| link.ref_point_ser == key && link.dose_specification_flag == Some(1));
        let number = references.len() + 1;
        numbers.insert(key, number);
        references.push(SourceDoseReference {
            number,
            uid: point.ref_point_uid.clone(),
            description: point.ref_point_id.clone().unwrap_or_default(),
            coordinates,
            target,
            prescription_dose: if target {
                source_reference_total_dose(&links, key, rt_plan.no_fractions)?
            } else {
                None
            },
            maximum_dose: point.total_dose_limit,
        });
    }
    let mut beam_coefficients = std::collections::BTreeMap::new();
    for radiation in records
        .radiations
        .iter()
        .filter(|radiation| radiation.plan_setup_ser == plan.plan_setup_ser)
    {
        let number = radiation.radiation_number.ok_or("Beam number is missing")? as usize;
        let mut coefficients = std::collections::BTreeMap::new();
        let beam_links = links
            .iter()
            .copied()
            .filter(|link| link.radiation_ser == radiation.radiation_ser)
            .collect::<Vec<_>>();
        let mut designated = None;
        for link in beam_links
            .iter()
            .filter(|link| link.dose_specification_flag == Some(1))
        {
            let dose = link
                .field_dose
                .filter(|value| value.is_finite() && *value > 0.0)
                .ok_or("Positive designated beam dose needed for dose reference coefficients")?;
            let candidate = (link.ref_point_ser, dose);
            if designated.is_some_and(|existing| existing != candidate) {
                return Err("Conflicting designated beam dose references".to_string());
            }
            designated = Some(candidate);
        }
        for link in beam_links {
            if let Some(dose) = link.field_dose {
                let (_, designated_dose) = designated
                    .ok_or("Designated beam dose needed for dose reference coefficients")?;
                let coefficient = dose / designated_dose;
                if !coefficient.is_finite() || coefficient < 0.0 {
                    return Err("Invalid source dose reference coefficient".to_string());
                }
                let reference = numbers[&link.ref_point_ser];
                if coefficients
                    .insert(reference, coefficient)
                    .is_some_and(|existing: f64| (existing - coefficient).abs() > 1e-9)
                {
                    return Err("Conflicting source reference dose".to_string());
                }
            }
        }
        beam_coefficients.insert(number, coefficients.into_iter().collect());
    }
    Ok((Some(references), beam_coefficients))
}

fn source_reference_total_dose(
    links: &[&pms_eclipse::plan_records::EclipseRadiationRefPointRecord],
    key: i64,
    fractions: Option<i32>,
) -> Result<Option<f64>, String> {
    let Some(fractions) = fractions.filter(|value| *value > 0) else {
        return Ok(None);
    };
    let mut beam_doses = std::collections::BTreeMap::new();
    for link in links.iter().filter(|link| link.ref_point_ser == key) {
        let Some(dose) = link.field_dose else {
            return Ok(None);
        };
        if !dose.is_finite() || dose < 0.0 {
            return Err("Invalid source reference FieldDose".to_string());
        }
        if beam_doses
            .insert(link.radiation_ser, dose)
            .is_some_and(|existing: f64| (existing - dose).abs() > 1e-9)
        {
            return Err("Conflicting beam doses for source reference".to_string());
        }
    }
    if beam_doses.is_empty() {
        return Ok(None);
    }
    let total = beam_doses.values().sum::<f64>() * f64::from(fractions);
    if !total.is_finite() {
        return Err("Non-finite source reference total dose".to_string());
    }
    Ok(Some(total))
}

fn source_reference_coordinates(
    records: &pms_eclipse::EclipseSnapshotRecords,
    key: i64,
    image: Option<i64>,
) -> Result<Option<[f64; 3]>, String> {
    let all_locations = records
        .ref_point_locations
        .iter()
        .filter(|location| location.ref_point_ser == key)
        .collect::<Vec<_>>();
    let selected = all_locations
        .iter()
        .copied()
        .filter(|location| Some(location.image_ser) == image)
        .collect::<Vec<_>>();
    let candidates = if selected.is_empty() {
        all_locations
    } else {
        selected
    };
    let mut coordinates = None;
    for location in candidates {
        let position = pms_eclipse::geometry::decode_reference_position(&location.location)?;
        if coordinates.is_some_and(|existing: [f64; 3]| {
            existing
                .iter()
                .zip(position)
                .any(|(left, right)| (left - right).abs() > 1e-6)
        }) {
            return Err("Conflicting source reference locations for plan image".to_string());
        }
        coordinates = Some(position);
    }
    Ok(coordinates)
}

fn apply_source_beam_references(
    beams: &mut [pms_dicom::rtplan::PreparedBeam],
    records: &pms_eclipse::EclipseSnapshotRecords,
    plan: &EclipsePlanSetupRecord,
    rt_plan: &EclipseRtPlanRecord,
) -> Result<(), String> {
    if records.ref_points.is_empty() {
        return Ok(());
    }
    let image = plan
        .structure_set_ser
        .and_then(|key| {
            records
                .structure_sets
                .iter()
                .find(|item| item.structure_set_ser == key)
        })
        .and_then(|item| item.image_ser)
        .or(plan.image_ser);
    for beam in beams {
        let radiation = records
            .radiations
            .iter()
            .find(|row| {
                row.plan_setup_ser == plan.plan_setup_ser
                    && row.radiation_number == Some(beam.dicom_beam_number as i32)
            })
            .ok_or("Missing source beam for dose reference")?;
        let mut designated = records.radiation_ref_points.iter().filter(|link| {
            link.rt_plan_ser == rt_plan.rt_plan_ser
                && link.radiation_ser == radiation.radiation_ser
                && link.dose_specification_flag == Some(1)
        });
        let Some(link) = designated.next() else {
            continue;
        };
        if designated.next().is_some() {
            return Err("Multiple source dose specification points".to_string());
        }
        let point = records
            .ref_points
            .iter()
            .find(|point| point.ref_point_ser == link.ref_point_ser)
            .ok_or("Missing designated source reference point")?;
        if let Some(uid) = &point.ref_point_uid {
            validate_dicom_uid(uid, "ReferencedDoseReferenceUID")?;
        }
        beam.referenced_dose_reference_uid = point.ref_point_uid.clone();
        beam.beam_dose_specification_point =
            source_reference_coordinates(records, link.ref_point_ser, image)?
                .map(Vec::from)
                .unwrap_or_default();
    }
    Ok(())
}

fn preserve_eclipse_jaws(
    beam: &mut pms_dicom::rtplan::PreparedBeam,
    source: &pms_dicom::BeamInput,
) -> Result<(), String> {
    use pms_dicom::{format_dicom_decimal, rtplan::PreparedDevicePosition};
    if source.set_beam_type == "STATIC" {
        return Ok(());
    }
    if beam.control_points.len() != source.control_points.len() {
        return Err("Eclipse jaw trajectory/control-point count mismatch".to_string());
    }
    for (output, input) in beam.control_points.iter_mut().zip(&source.control_points) {
        let mut positions = Vec::new();
        for device in &beam.devices {
            let pair = match device.device_type.as_str() {
                "ASYMX" => Some([
                    -input.left_jaw_position * 10.0,
                    input.right_jaw_position * 10.0,
                ]),
                "ASYMY" => Some([
                    -input.bottom_jaw_position * 10.0,
                    input.top_jaw_position * 10.0,
                ]),
                "X" => {
                    let extent = input
                        .left_jaw_position
                        .abs()
                        .max(input.right_jaw_position.abs())
                        * 10.0;
                    Some([-extent, extent])
                }
                "Y" => {
                    let extent = input
                        .bottom_jaw_position
                        .abs()
                        .max(input.top_jaw_position.abs())
                        * 10.0;
                    Some([-extent, extent])
                }
                _ => None,
            };
            if let Some(pair) = pair {
                positions.push(PreparedDevicePosition {
                    device_type: device.device_type.clone(),
                    leaf_jaw_positions: pair.into_iter().map(format_dicom_decimal).collect(),
                });
            }
        }
        positions.extend(
            output
                .device_positions
                .drain(..)
                .filter(|item| !["X", "Y", "ASYMX", "ASYMY"].contains(&item.device_type.as_str())),
        );
        output.device_positions = positions;
    }
    if let Some(last) = beam.control_points.last_mut() {
        last.gantry_rotation_direction = Some("NONE".to_string());
    }
    Ok(())
}

fn source_mlc_tolerance(
    records: &pms_eclipse::EclipseSnapshotRecords,
    radiation_ser: i64,
) -> Result<f64, String> {
    let mut machines = records
        .field_add_ons
        .iter()
        .filter(|link| link.radiation_ser == radiation_ser)
        .filter_map(|link| {
            records
                .mlcs
                .iter()
                .find(|mlc| mlc.add_on_ser == link.add_on_ser)
        });
    let mlc = machines
        .next()
        .ok_or("Missing source MLC for leaf tolerance")?;
    if machines.next().is_some() {
        return Err("Multiple source MLC tolerance definitions".to_string());
    }
    let field = records
        .external_fields
        .iter()
        .find(|field| field.radiation_ser == radiation_ser);
    let start = field.and_then(|field| field.gantry_rtn).or_else(|| {
        records
            .control_points
            .iter()
            .filter(|point| point.radiation_ser == radiation_ser)
            .find_map(|point| point.gantry_rtn)
    });
    let rotating = start.is_some_and(|start| {
        field
            .and_then(|field| field.stop_angle)
            .is_some_and(|stop| (stop - start).abs() > 1e-6)
            || records
                .control_points
                .iter()
                .filter(|point| point.radiation_ser == radiation_ser)
                .filter_map(|point| point.gantry_rtn)
                .any(|angle| (angle - start).abs() > 1e-6)
    });
    let value = if rotating {
        mlc.arc_dynamic_leaf_tolerance
    } else {
        mlc.dose_dynamic_leaf_tolerance
    };
    let millimeters =
        value.ok_or("MLC leaf tolerance is missing; regenerate the Eclipse SQL snapshot")? * 10.0;
    if !millimeters.is_finite() || millimeters < 0.0 {
        return Err("Invalid source MLC leaf tolerance".to_string());
    }
    Ok(millimeters)
}

fn apply_mlc_tolerances(
    tables: &mut Vec<SourceToleranceTable>,
    beam_numbers: &mut std::collections::BTreeMap<usize, usize>,
    limits: &std::collections::BTreeMap<usize, f64>,
) -> Result<(), String> {
    for (beam, limit) in limits {
        let Some(number) = beam_numbers.get(beam).copied() else {
            continue;
        };
        let index = tables
            .iter()
            .position(|table| table.number == number)
            .ok_or("Missing beam tolerance table for MLC")?;
        match tables[index].devices.get("MLCX") {
            None => {
                tables[index].devices.insert("MLCX".to_string(), *limit);
            }
            Some(existing) if (*existing - *limit).abs() < 1e-9 => {}
            Some(_) => {
                let mut variant = tables[index].clone();
                variant.devices.insert("MLCX".to_string(), *limit);
                let number = match tables.iter().find(|table| {
                    table.label == variant.label
                        && table.values == variant.values
                        && table.devices == variant.devices
                }) {
                    Some(table) => table.number,
                    None => {
                        variant.number = tables.len() + 1;
                        let number = variant.number;
                        tables.push(variant);
                        number
                    }
                };
                beam_numbers.insert(*beam, number);
            }
        }
    }
    Ok(())
}

fn source_tolerances(
    records: &pms_eclipse::EclipseSnapshotRecords,
    beams: &[(usize, i64)],
) -> Result<
    (
        Vec<SourceToleranceTable>,
        std::collections::BTreeMap<usize, usize>,
    ),
    String,
> {
    use dicom_core::Tag;
    let mut tables = Vec::new();
    let mut source_numbers = std::collections::BTreeMap::new();
    let mut beam_numbers = std::collections::BTreeMap::new();
    for (beam, source_key) in beams {
        let number = if let Some(number) = source_numbers.get(source_key) {
            *number
        } else {
            let mut definitions = records
                .tolerances
                .iter()
                .filter(|item| item.tolerance_ser == *source_key);
            let definition = definitions
                .next()
                .ok_or("Tolerance definition is missing; regenerate the Eclipse SQL snapshot")?;
            if definitions.next().is_some() {
                return Err("Duplicate source tolerance definition".to_string());
            }
            let mut table = SourceToleranceTable {
                number: tables.len() + 1,
                label: definition.tolerance_id.clone().unwrap_or_default(),
                ..Default::default()
            };
            for limit in records
                .tolerance_limits
                .iter()
                .filter(|limit| limit.tolerance_ser == *source_key)
            {
                if !limit.tolerance_value.is_finite() || limit.tolerance_value < 0.0 {
                    return Err("Invalid source tolerance limit".to_string());
                }
                let value = limit.tolerance_value;
                let field = match limit.parameter_type.as_str() {
                    "GantryRtn" => (Tag(0x300A, 0x0044), value),
                    "CollRtn" => (Tag(0x300A, 0x0046), value),
                    "PatientSupportAngle" => (Tag(0x300A, 0x004C), value),
                    "CouchVrt" => (Tag(0x300A, 0x0051), value * 10.0),
                    "CouchLng" => (Tag(0x300A, 0x0052), value * 10.0),
                    "CouchLat" => (Tag(0x300A, 0x0053), value * 10.0),
                    "CollX" | "CollX1/X2" | "CollY" | "CollY1/Y2" => {
                        let kind = match limit.parameter_type.as_str() {
                            "CollX" => "X",
                            "CollY" => "Y",
                            "CollX1/X2" => "ASYMX",
                            _ => "ASYMY",
                        };
                        if table
                            .devices
                            .insert(kind.to_string(), value * 10.0)
                            .is_some()
                        {
                            return Err("Duplicate device tolerance".to_string());
                        }
                        continue;
                    }
                    _ => return Err("Unsupported source tolerance parameter".to_string()),
                };
                if table.values.insert(field.0, field.1).is_some() {
                    return Err("Duplicate source tolerance parameter".to_string());
                }
            }
            if table.values.is_empty() && table.devices.is_empty() {
                return Err("Source tolerance table has no supported limits".to_string());
            }
            let number = table.number;
            source_numbers.insert(*source_key, number);
            tables.push(table);
            number
        };
        beam_numbers.insert(*beam, number);
    }
    Ok((tables, beam_numbers))
}

fn required_text<'a>(value: Option<&'a str>, label: &str) -> Result<&'a str, String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("{} is missing", label))
}

fn required_f64(value: Option<f64>, label: &str) -> Result<f64, String> {
    value
        .filter(|value| value.is_finite())
        .ok_or_else(|| format!("{} is missing or non-finite", label))
}

fn positive_f64(value: Option<f64>, label: &str) -> Result<f64, String> {
    required_f64(value, label).and_then(|value| {
        if value > 0.0 {
            Ok(value)
        } else {
            Err(format!("{} must be positive, got {}", label, value))
        }
    })
}

fn normalize_patient_position(raw: &str) -> Result<String, String> {
    let value = raw.trim().to_ascii_uppercase();
    [
        "HFP", "HFS", "HFDR", "HFDL", "FFP", "FFS", "FFDR", "FFDL", "LFP", "LFS", "RFP", "RFS",
        "AFDR", "AFDL", "PFDR", "PFDL",
    ]
    .contains(&value.as_str())
    .then_some(value)
    .ok_or_else(|| format!("unsupported TreatmentOrientation {:?}", raw))
}

fn eclipse_rtplan_intent(raw: Option<&str>) -> Result<String, String> {
    let value = raw.unwrap_or_default().trim().to_ascii_uppercase();
    if value.is_empty() {
        return Ok(String::new());
    }
    [
        "CURATIVE",
        "PALLIATIVE",
        "PROPHYLACTIC",
        "VERIFICATION",
        "MACHINE_QA",
        "RESEARCH",
        "SERVICE",
    ]
    .contains(&value.as_str())
    .then_some(value)
    .ok_or_else(|| format!("unsupported PlanSetup Intent {:?}", raw))
}

fn eclipse_approval_status(raw: Option<&str>) -> Result<String, String> {
    match raw.unwrap_or_default().trim().to_ascii_lowercase().as_str() {
        "planapproval" | "treatapproval" => Ok("APPROVED".to_string()),
        "" | "unapproved" | "externalapproval" | "completed" | "completedearly" => {
            Ok("UNAPPROVED".to_string())
        }
        value => Err(format!("unsupported PlanSetup Status {:?}", value)),
    }
}

fn short_text(value: &str, max_chars: usize) -> String {
    value.trim().chars().take(max_chars).collect()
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

fn optional_positive_f64(value: Option<f64>, label: &str) -> Result<Option<f64>, String> {
    match value {
        Some(value) if value.is_finite() && value > 0.0 => Ok(Some(value)),
        Some(value) if value.is_finite() && value == 0.0 => Ok(None),
        Some(value) => Err(format!(
            "{} must be finite and non-negative, got {}",
            label, value
        )),
        None => Ok(None),
    }
}

fn validate_unique_beam_numbers(radiations: &[&EclipseRadiationRecord]) -> Result<(), String> {
    let mut beam_numbers = HashSet::new();
    for radiation in radiations {
        let number = radiation
            .radiation_number
            .filter(|number| *number > 0)
            .ok_or_else(|| {
                format!(
                    "RadiationSer {} RadiationNumber is missing or non-positive",
                    radiation.radiation_ser
                )
            })?;
        if !beam_numbers.insert(number) {
            return Err(format!("duplicate RadiationNumber {}", number));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use EclipseRadiationRecord;

    fn radiation(radiation_ser: i64, radiation_number: Option<i32>) -> EclipseRadiationRecord {
        EclipseRadiationRecord {
            radiation_ser,
            resource_ser: Some(1),
            plan_setup_ser: 1,
            radiation_id: None,
            radiation_name: None,
            radiation_type: None,
            comment: None,
            radiation_number,
            technique_label: None,
            radiation_order: None,
            ref_image_uid: None,
            creation_date: None,
        }
    }

    #[test]
    fn rejects_duplicate_source_beam_numbers() {
        let first = radiation(1, Some(1));
        let duplicate = radiation(2, Some(1));
        assert!(validate_unique_beam_numbers(&[&first, &duplicate])
            .unwrap_err()
            .contains("duplicate RadiationNumber"));
    }

    #[test]
    fn reference_total_dose_sums_unique_beams_and_rejects_conflicts() {
        let mut records: pms_eclipse::EclipseSnapshotRecords =
            serde_json::from_value(serde_json::json!({
                "radiation_ref_points": [
                    {"RTPlanSer": 1, "RadiationSer": 2, "RefPointSer": 3, "FieldDose": 0.75},
                    {"RTPlanSer": 1, "RadiationSer": 4, "RefPointSer": 3, "FieldDose": 0.25},
                    {"RTPlanSer": 1, "RadiationSer": 2, "RefPointSer": 3, "FieldDose": 0.75}
                ]
            }))
            .unwrap();
        let links = records.radiation_ref_points.iter().collect::<Vec<_>>();
        assert_eq!(
            source_reference_total_dose(&links, 3, Some(30)).unwrap(),
            Some(30.0)
        );
        assert_eq!(
            source_reference_total_dose(&links, 9, Some(30)).unwrap(),
            None
        );
        records.radiation_ref_points[2].field_dose = Some(0.8);
        assert!(source_reference_total_dose(
            &records.radiation_ref_points.iter().collect::<Vec<_>>(),
            3,
            Some(30)
        )
        .is_err());
        records.radiation_ref_points[2].field_dose = None;
        assert_eq!(
            source_reference_total_dose(
                &records.radiation_ref_points.iter().collect::<Vec<_>>(),
                3,
                Some(30)
            )
            .unwrap(),
            None
        );
    }

    #[test]
    fn mlc_tolerances_preserve_source_units_and_distinct_beam_limits() {
        let mut records: pms_eclipse::EclipseSnapshotRecords = serde_json::from_value(serde_json::json!({
            "field_add_ons": [{"AddOnSer": 7, "RadiationSer": 2}],
            "mlcs": [{"AddOnSer": 7, "DoseDynamicLeafTolerance": 0.2, "ArcDynamicLeafTolerance": 0.3}],
            "external_fields": [{"RadiationSer": 2, "GantryRtn": 0.0, "StopAngle": 90.0}]
        })).unwrap();
        assert_eq!(source_mlc_tolerance(&records, 2).unwrap(), 3.0);
        records.external_fields[0].stop_angle = Some(0.0);
        assert_eq!(source_mlc_tolerance(&records, 2).unwrap(), 2.0);
        records.mlcs[0].dose_dynamic_leaf_tolerance = None;
        assert!(source_mlc_tolerance(&records, 2)
            .unwrap_err()
            .contains("regenerate"));
        records.mlcs[0].dose_dynamic_leaf_tolerance = Some(f64::NAN);
        assert!(source_mlc_tolerance(&records, 2).is_err());

        let mut tables = vec![SourceToleranceTable {
            number: 1,
            ..Default::default()
        }];
        let mut beams = std::collections::BTreeMap::from([(1, 1), (2, 1), (3, 1), (4, 1)]);
        let limits = std::collections::BTreeMap::from([(1, 2.0), (2, 3.0), (3, 3.0)]);
        apply_mlc_tolerances(&mut tables, &mut beams, &limits).unwrap();
        assert_eq!(tables.len(), 2);
        assert_eq!(tables[0].devices["MLCX"], 2.0);
        assert_eq!(tables[1].devices["MLCX"], 3.0);
        assert_eq!(
            beams,
            std::collections::BTreeMap::from([(1, 1), (2, 2), (3, 2), (4, 1)])
        );
    }

    #[test]
    fn dose_reference_coefficients_use_each_beams_designated_dose() {
        let mut records: pms_eclipse::EclipseSnapshotRecords = serde_json::from_value(serde_json::json!({
            "plan_setups": [{"PlanSetupSer": 1, "CourseSer": 1}],
            "rt_plans": [{"RTPlanSer": 1, "PlanSetupSer": 1, "NoFractions": 30}],
            "radiations": [
                {"RadiationSer": 2, "PlanSetupSer": 1, "RadiationNumber": 1},
                {"RadiationSer": 5, "PlanSetupSer": 1, "RadiationNumber": 2}
            ],
            "ref_points": [
                {"RefPointSer": 3, "RefPointUID": "1.2.3"},
                {"RefPointSer": 4, "RefPointUID": "1.2.4"}
            ],
            "radiation_ref_points": [
                {"RTPlanSer": 1, "RadiationSer": 2, "RefPointSer": 3, "DoseSpecificationFlag": 1, "FieldDose": 0.75},
                {"RTPlanSer": 1, "RadiationSer": 2, "RefPointSer": 4, "DoseSpecificationFlag": 0, "FieldDose": 0.3},
                {"RTPlanSer": 1, "RadiationSer": 5, "RefPointSer": 3, "DoseSpecificationFlag": 1, "FieldDose": 0.25},
                {"RTPlanSer": 1, "RadiationSer": 5, "RefPointSer": 4, "DoseSpecificationFlag": 0, "FieldDose": 0.1}
            ]
        })).unwrap();
        let project = |records: &pms_eclipse::EclipseSnapshotRecords| {
            source_dose_references(records, &records.plan_setups[0], &records.rt_plans[0])
        };
        let (_, coefficients) = project(&records).unwrap();
        for beam_number in [1, 2] {
            assert_eq!(coefficients[&beam_number][0], (1, 1.0));
            assert_eq!(coefficients[&beam_number][1].0, 2);
            assert!((coefficients[&beam_number][1].1 - 0.4).abs() < 1e-12);
        }
        let original = records.radiation_ref_points[0].clone();
        for invalid in [
            None,
            Some(0.0),
            Some(-0.75),
            Some(f64::NAN),
            Some(f64::INFINITY),
        ] {
            records.radiation_ref_points[0].field_dose = invalid;
            assert!(project(&records).is_err());
        }
        records.radiation_ref_points[0] = original.clone();
        records.radiation_ref_points[0].dose_specification_flag = Some(0);
        assert!(project(&records).is_err());
        records.radiation_ref_points[0] = original;
        records.radiation_ref_points[1].dose_specification_flag = Some(1);
        assert!(project(&records).is_err());
        records.radiation_ref_points[1].dose_specification_flag = Some(0);
        records
            .radiation_ref_points
            .push(records.radiation_ref_points[0].clone());
        assert!(project(&records).is_ok());
    }

    #[test]
    fn writes_source_fff_description_and_study_metadata() {
        use crate::eclipse_archive::EclipseSqlSnapshot;
        use dicom_dictionary_std::tags;
        use serde_json::json;

        let output =
            std::env::temp_dir().join(format!("pms-eclipse-fff-readback-{}", std::process::id()));
        fs::create_dir_all(&output).unwrap();
        let mut snapshot: EclipseSqlSnapshot = serde_json::from_str(include_str!(
            "../../test/fixtures/eclipse/eclipse_sql_snapshot.json"
        ))
        .unwrap();
        snapshot.records = serde_json::from_value(json!({
            "patients": [{"PatientSer": 1, "PatientId": "SYNTHETIC"}],
            "courses": [{"CourseSer": 1, "PatientSer": 1}],
            "studies": [{"StudySer": 1, "PatientSer": 1, "StudyUID": "1.2.3.1", "StudyId": "SOURCE", "AccessionNumber": "AUDIT-ACC", "ReferringPhysicianName": "Synthetic^Doctor", "CreationDate": "2020-01-02T03:04:05"}],
            "series": [{"SeriesSer": 1, "StudySer": 1}],
            "structure_sets": [{"StructureSetSer": 1, "ImageSer": 2, "StructureSetUID": "1.2.3.2"}],
            "plan_setups": [{"PlanSetupSer": 1, "CourseSer": 1, "StructureSetSer": 1, "TreatmentOrientation": "HFS", "PlanSetupId": "AUDIT"}],
            "rt_plans": [{"RTPlanSer": 1, "PlanSetupSer": 1, "SeriesSer": 1, "PlanUID": "1.2.3.3", "NoFractions": 30, "PrescribedDose": 2.0}],
            "radiations": [{"RadiationSer": 2, "ResourceSer": 3, "PlanSetupSer": 1, "RadiationNumber": 1, "RadiationName": "B1", "Comment": "Source beam description"}],
            "external_field_common": [{"RadiationSer": 2, "SetupFieldFlag": 0, "EnergyModeSer": 4, "ToleranceSer": 42, "IsoCenterPositionX": 0.0, "IsoCenterPositionY": 0.0, "IsoCenterPositionZ": 0.0, "PatientSupportAngle": 0.0}],
            "external_fields": [{"RadiationSer": 2, "GantryRtn": 0.0, "CollRtn": 0.0, "CollX1": -5.0, "CollX2": 5.0, "CollY1": -5.0, "CollY2": 5.0, "GantryRtnDirection": "NONE"}],
            "field_mus": [{"RTPlanSer": 1, "PlanSetupSer": 1, "RadiationSer": 2, "MU": 100.0}],
            "machines": [{"ResourceSer": 3, "MachineId": "SyntheticMachine"}],
            "energy_modes": [{"EnergyModeSer": 4, "ResourceSer": 3, "RadiationType": "X", "Energy": 6000.0}],
            "add_ons": [{"AddOnSer": 5, "ResourceSer": 3, "AddOnType": "PrimaryFluenceMode", "AddOnId": "FFF"}],
            "field_add_ons": [{"AddOnSer": 5, "RadiationSer": 2}],
            "tolerances": [{"ToleranceSer": 42, "ToleranceId": "SOURCE"}],
            "tolerance_limits": [{"ToleranceSer": 42, "ParameterType": "CouchVrt", "ToleranceValue": 0.3}, {"ToleranceSer": 42, "ParameterType": "CollX1/X2", "ToleranceValue": 0.1}],
            "radiation_ref_points": [{"RTPlanSer": 1, "RadiationSer": 2, "RefPointSer": 3, "DoseSpecificationFlag": 1, "FieldDose": 0.75}],
            "ref_points": [{"RefPointSer": 3, "RefPointUID": "1.2.3.50", "RefPointId": "SOURCE-TARGET", "PatientVolumeId": "SOURCE-VOLUME", "TotalDoseLimit": 60.0}],
            "ref_point_locations": [{"RefPointSer": 3, "ImageSer": 2, "Location": "AAAAAAAA8D8AAAAAAAAAQAAAAAAAAAhA"}]
        })).unwrap();
        let source = EclipseSource {
            snapshot_path: output.join("eclipse_sql_snapshot.json"),
            file_data_root: output.clone(),
            snapshot,
        };
        let references = HashMap::from([(
            2,
            EclipseCtPlanReference {
                study_instance_uid: "1.2.3.1".to_string(),
                frame_of_reference_uid: "1.2.3.4".to_string(),
                volume_center: [0.0; 3],
            },
        )]);
        let exported = export_eclipse_rtplan(
            &source,
            &source.snapshot.records.patient_records[0],
            &source.snapshot.records.plan_setups[0],
            &source.snapshot.records.rt_plans[0],
            &references,
            &HashSet::from([1]),
            &output,
        )
        .unwrap();
        let object = dicom_object::open_file(&exported.output_file).unwrap();
        assert_eq!(
            object
                .element(tags::ACCESSION_NUMBER)
                .unwrap()
                .to_str()
                .unwrap(),
            "AUDIT-ACC"
        );
        assert_eq!(
            object.element(tags::STUDY_DATE).unwrap().to_str().unwrap(),
            "20200102"
        );
        let beam = &object
            .element(tags::BEAM_SEQUENCE)
            .unwrap()
            .items()
            .unwrap()[0];
        assert_eq!(
            beam.element(tags::BEAM_DESCRIPTION)
                .unwrap()
                .to_str()
                .unwrap(),
            "Source beam description"
        );
        let fluence = &beam
            .element(tags::PRIMARY_FLUENCE_MODE_SEQUENCE)
            .unwrap()
            .items()
            .unwrap()[0];
        assert_eq!(
            fluence
                .element(tags::FLUENCE_MODE)
                .unwrap()
                .to_str()
                .unwrap(),
            "NON_STANDARD"
        );
        assert_eq!(
            fluence
                .element(tags::FLUENCE_MODE_ID)
                .unwrap()
                .to_str()
                .unwrap(),
            "FFF"
        );
        assert_eq!(
            beam.element(tags::REFERENCED_TOLERANCE_TABLE_NUMBER)
                .unwrap()
                .to_str()
                .unwrap(),
            "1"
        );
        let tolerance = &object
            .element(tags::TOLERANCE_TABLE_SEQUENCE)
            .unwrap()
            .items()
            .unwrap()[0];
        assert_eq!(
            tolerance
                .element(tags::TABLE_TOP_VERTICAL_POSITION_TOLERANCE)
                .unwrap()
                .to_float64()
                .unwrap(),
            3.0
        );
        let device = &tolerance
            .element(tags::BEAM_LIMITING_DEVICE_TOLERANCE_SEQUENCE)
            .unwrap()
            .items()
            .unwrap()[0];
        assert_eq!(
            device
                .element(tags::RT_BEAM_LIMITING_DEVICE_TYPE)
                .unwrap()
                .to_str()
                .unwrap(),
            "ASYMX"
        );
        assert_eq!(
            device
                .element(tags::BEAM_LIMITING_DEVICE_POSITION_TOLERANCE)
                .unwrap()
                .to_float64()
                .unwrap(),
            1.0
        );
        let group = &object
            .element(tags::FRACTION_GROUP_SEQUENCE)
            .unwrap()
            .items()
            .unwrap()[0];
        let reference = &group
            .element(tags::REFERENCED_BEAM_SEQUENCE)
            .unwrap()
            .items()
            .unwrap()[0];
        assert_eq!(
            reference
                .element(tags::BEAM_DOSE)
                .unwrap()
                .to_float64()
                .unwrap(),
            0.75
        );
        assert_eq!(
            reference
                .element(dicom_core::Tag(0x300A, 0x0082))
                .unwrap()
                .to_multi_float64()
                .unwrap(),
            vec![1.0, 2.0, 3.0]
        );
        assert_eq!(
            reference
                .element(tags::REFERENCED_DOSE_REFERENCE_UID)
                .unwrap()
                .to_str()
                .unwrap(),
            "1.2.3.50"
        );
        assert_eq!(
            reference
                .element(dicom_core::Tag(0x3249, 0x0010))
                .unwrap()
                .to_str()
                .unwrap(),
            "Varian Medical Systems VISION 3249"
        );
        assert_eq!(
            String::from_utf8(
                reference
                    .element(dicom_core::Tag(0x3249, 0x1010))
                    .unwrap()
                    .to_bytes()
                    .unwrap()
                    .into_owned()
            )
            .unwrap()
            .trim_end_matches(['\0', ' ']),
            "1.2.3.50"
        );
        assert!(reference
            .element(tags::REFERENCED_DOSE_REFERENCE_SEQUENCE)
            .is_err());
        let dose_reference = &object
            .element(tags::DOSE_REFERENCE_SEQUENCE)
            .unwrap()
            .items()
            .unwrap()[0];
        assert_eq!(
            dose_reference
                .element(tags::DOSE_REFERENCE_UID)
                .unwrap()
                .to_str()
                .unwrap(),
            "1.2.3.50"
        );
        assert_eq!(
            dose_reference
                .element(tags::DOSE_REFERENCE_DESCRIPTION)
                .unwrap()
                .to_str()
                .unwrap(),
            "SOURCE-TARGET"
        );
        assert_eq!(
            dose_reference
                .element(dicom_core::Tag(0x3267, 0x0010))
                .unwrap()
                .to_str()
                .unwrap(),
            "Varian Medical Systems VISION 3267"
        );
        assert_eq!(
            String::from_utf8(
                dose_reference
                    .element(dicom_core::Tag(0x3267, 0x1000))
                    .unwrap()
                    .to_bytes()
                    .unwrap()
                    .into_owned()
            )
            .unwrap()
            .trim_end_matches(['\0', ' ']),
            "SOURCE-VOLUME"
        );
        assert_eq!(
            dose_reference
                .element(tags::DELIVERY_MAXIMUM_DOSE)
                .unwrap()
                .to_float64()
                .unwrap(),
            60.0
        );
        assert_eq!(
            dose_reference
                .element(tags::TARGET_PRESCRIPTION_DOSE)
                .unwrap()
                .to_float64()
                .unwrap(),
            22.5
        );
        let last_point = beam
            .element(tags::CONTROL_POINT_SEQUENCE)
            .unwrap()
            .items()
            .unwrap()
            .last()
            .unwrap();
        let first_point = &beam
            .element(tags::CONTROL_POINT_SEQUENCE)
            .unwrap()
            .items()
            .unwrap()[0];
        assert_eq!(
            first_point
                .element(tags::TABLE_TOP_LATERAL_POSITION)
                .unwrap()
                .to_str()
                .unwrap(),
            ""
        );
        let coefficient = &last_point
            .element(tags::REFERENCED_DOSE_REFERENCE_SEQUENCE)
            .unwrap()
            .items()
            .unwrap()[0];
        assert_eq!(
            coefficient
                .element(tags::CUMULATIVE_DOSE_REFERENCE_COEFFICIENT)
                .unwrap()
                .to_float64()
                .unwrap(),
            1.0
        );
        let mut missing = source.snapshot.records.clone();
        missing.tolerances.clear();
        assert!(source_tolerances(&missing, &[(1, 42)]).is_err());
        let mut source = source;
        source.snapshot.records.add_ons.push(serde_json::from_value(json!({"AddOnSer": 6, "ResourceSer": 3, "AddOnType": "Wedge", "AddOnId": "SOURCE-WEDGE"})).unwrap());
        source.snapshot.records.add_ons.push(serde_json::from_value(json!({"AddOnSer": 7, "ResourceSer": 3, "AddOnType": "Tray", "AddOnId": "SOURCE-TRAY"})).unwrap());
        source
            .snapshot
            .records
            .field_add_ons
            .push(serde_json::from_value(json!({"AddOnSer": 6, "RadiationSer": 2})).unwrap());
        source
            .snapshot
            .records
            .field_add_ons
            .push(serde_json::from_value(json!({"AddOnSer": 7, "RadiationSer": 2})).unwrap());
        source.snapshot.records.wedges.push(serde_json::from_value(json!({"AddOnSer": 6, "WedgeType": "StandardWedge", "WedgeAngle": 15, "ThinEdgeToX1Flag": 1, "ThinEdgeToX2Flag": 0, "ThinEdgeToY1Flag": 0, "ThinEdgeToY2Flag": 0})).unwrap());
        source.snapshot.records.external_fields[0].gantry_rtn_direction = Some("CW".to_string());
        source.snapshot.records.external_fields[0].stop_angle = Some(180.0);
        let wedge_output = output.join("arc-wedge");
        fs::create_dir_all(&wedge_output).unwrap();
        let exported = export_eclipse_rtplan(
            &source,
            &source.snapshot.records.patient_records[0],
            &source.snapshot.records.plan_setups[0],
            &source.snapshot.records.rt_plans[0],
            &references,
            &HashSet::from([1]),
            &wedge_output,
        )
        .unwrap();
        let object = dicom_object::open_file(exported.output_file).unwrap();
        let beam = &object
            .element(tags::BEAM_SEQUENCE)
            .unwrap()
            .items()
            .unwrap()[0];
        assert_eq!(
            beam.element(tags::BEAM_TYPE).unwrap().to_str().unwrap(),
            "DYNAMIC"
        );
        assert_eq!(
            beam.element(tags::BLOCK_TRAY_ID).unwrap().to_str().unwrap(),
            "SOURCE-TRAY"
        );
        let wedge = &beam.element(tags::WEDGE_SEQUENCE).unwrap().items().unwrap()[0];
        assert_eq!(
            wedge.element(tags::WEDGE_ID).unwrap().to_str().unwrap(),
            "SOURCE-WEDGE"
        );
        assert_eq!(
            wedge
                .element(tags::WEDGE_ORIENTATION)
                .unwrap()
                .to_float64()
                .unwrap(),
            90.0
        );
        let points = beam
            .element(tags::CONTROL_POINT_SEQUENCE)
            .unwrap()
            .items()
            .unwrap();
        assert_eq!(
            points
                .last()
                .unwrap()
                .element(tags::GANTRY_ANGLE)
                .unwrap()
                .to_float64()
                .unwrap(),
            180.0
        );
        assert_eq!(
            points
                .last()
                .unwrap()
                .element(tags::GANTRY_ROTATION_DIRECTION)
                .unwrap()
                .to_str()
                .unwrap(),
            "NONE"
        );
        assert_eq!(
            points[0]
                .element(tags::WEDGE_POSITION_SEQUENCE)
                .unwrap()
                .items()
                .unwrap()[0]
                .element(tags::WEDGE_POSITION)
                .unwrap()
                .to_str()
                .unwrap(),
            "IN"
        );
        source.snapshot.records.external_fields[0].gantry_rtn_direction = Some("NONE".to_string());
        source.snapshot.records.external_fields[0].stop_angle = None;
        let mut standalone = source;
        standalone.snapshot.records.plan_setups[0].structure_set_ser = None;
        standalone.snapshot.records.rt_plans[0].rt_plan_ser = 2;
        standalone.snapshot.records.rt_plans[0].plan_uid = Some("1.2.3.8".to_string());
        standalone.snapshot.records.series[0].frame_of_reference_uid = Some("1.2.3.4".to_string());
        standalone.snapshot.records.external_field_common[0].iso_center_position_x = None;
        standalone.snapshot.records.external_field_common[0].iso_center_position_y = None;
        standalone.snapshot.records.external_field_common[0].iso_center_position_z = None;
        let exported = export_eclipse_rtplan(
            &standalone,
            &standalone.snapshot.records.patient_records[0],
            &standalone.snapshot.records.plan_setups[0],
            &standalone.snapshot.records.rt_plans[0],
            &HashMap::new(),
            &HashSet::new(),
            &output,
        )
        .unwrap();
        let object = dicom_object::open_file(exported.output_file).unwrap();
        assert_eq!(
            object
                .element(tags::RT_PLAN_GEOMETRY)
                .unwrap()
                .to_str()
                .unwrap(),
            "TREATMENT_DEVICE"
        );
        assert!(object
            .element(tags::REFERENCED_STRUCTURE_SET_SEQUENCE)
            .is_err());
        let beam = &object
            .element(tags::BEAM_SEQUENCE)
            .unwrap()
            .items()
            .unwrap()[0];
        assert!(beam
            .element(tags::CONTROL_POINT_SEQUENCE)
            .unwrap()
            .items()
            .unwrap()[0]
            .element(tags::ISOCENTER_POSITION)
            .is_err());
        fs::remove_dir_all(&output).unwrap();
    }

    #[test]
    fn maps_only_verified_eclipse_plan_metadata() {
        assert_eq!(eclipse_rtplan_intent(Some("curative")).unwrap(), "CURATIVE");
        assert_eq!(
            eclipse_rtplan_intent(Some("VERIFICATION")).unwrap(),
            "VERIFICATION"
        );
        assert_eq!(eclipse_rtplan_intent(None).unwrap(), "");
        assert!(eclipse_rtplan_intent(Some("UNKNOWN")).is_err());

        assert_eq!(
            eclipse_approval_status(Some("PlanApproval")).unwrap(),
            "APPROVED"
        );
        assert_eq!(
            eclipse_approval_status(Some("TreatApproval")).unwrap(),
            "APPROVED"
        );
        assert!(eclipse_approval_status(Some("FutureStatus")).is_err());
    }
}
