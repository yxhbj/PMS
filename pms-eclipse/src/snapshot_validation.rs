//! Eclipse SQL snapshot validation.
//!
//! Pure validation over a deserialized `EclipseSnapshotDocument`. It owns the
//! metadata contract, declared/actual record counts, referential integrity of
//! the source graph, and the per-patient inventory reconciliation.

use std::collections::{HashMap, HashSet};

use crate::snapshot_records::EclipseSnapshotRecords;
use crate::validate_planning_resources;
use crate::{EclipseSnapshotDocument, SNAPSHOT_SCHEMA, SNAPSHOT_SCHEMA_VERSION};

/// Eclipse application releases whose snapshot contract is implemented here.
///
/// `13.6` is the historically validated release. `16.1` was added for the
/// Eclipse 16.1.5 site whose private FileData payloads (HNBL 1.1, structure
/// 13.0.1 SEGMENT, DOSE 1.1) and database version (782) match 13.6 while the
/// application release and the `VARIAN` database name changed. A release that
/// is not listed here has neither a schema nor a payload contract and must fail
/// closed until it is validated against real data.
pub const SUPPORTED_ECLIPSE_RELEASES: [&str; 2] = ["13.6", "16.1"];

/// Eclipse database names that carry the `variansystem` schema.
///
/// Eclipse 13.6 named the database `variansystem`; the 16.1 upgrade creates
/// `VARIAN` with the same schema version. Both are accepted case-insensitively;
/// any other name fails closed.
pub const SUPPORTED_DATABASE_NAMES: [&str; 2] = ["variansystem", "VARIAN"];

/// Validates the stable metadata contract of an Eclipse snapshot document.
pub fn validate_snapshot_metadata<Records>(
    snapshot: &EclipseSnapshotDocument<Records>,
) -> Result<(), String> {
    if snapshot.schema != SNAPSHOT_SCHEMA {
        return Err(format!(
            "Unsupported Eclipse SQL snapshot schema {:?}; expected {:?}",
            snapshot.schema, SNAPSHOT_SCHEMA
        ));
    }
    if snapshot.schema_version != SNAPSHOT_SCHEMA_VERSION {
        return Err(format!(
            "Unsupported Eclipse SQL snapshot version {}; expected {}",
            snapshot.schema_version, SNAPSHOT_SCHEMA_VERSION
        ));
    }
    if !SUPPORTED_DATABASE_NAMES
        .iter()
        .any(|name| snapshot.source.database_name.eq_ignore_ascii_case(name))
    {
        return Err(format!(
            "Eclipse SQL snapshot database_name must be one of {:?}, got {:?}",
            SUPPORTED_DATABASE_NAMES, snapshot.source.database_name
        ));
    }
    let release = snapshot
        .source
        .eclipse_version
        .split('.')
        .take(2)
        .collect::<Vec<_>>()
        .join(".");
    if !SUPPORTED_ECLIPSE_RELEASES.contains(&release.as_str()) {
        return Err(format!(
            "Unsupported Eclipse release {:?}; supported releases are {:?}",
            snapshot.source.eclipse_version, SUPPORTED_ECLIPSE_RELEASES
        ));
    }
    if snapshot.source.database_version != 782 {
        return Err(format!(
            "Unsupported Eclipse database version {}; expected 782",
            snapshot.source.database_version
        ));
    }
    if snapshot.source.connected_database.trim().is_empty() {
        return Err("Eclipse SQL snapshot connected_database is empty".to_string());
    }
    if ![
        "dbo.vv_DBHistory",
        "Varian ProgramData VersionInfo.txt",
        "DICOM SoftwareVersions",
        "command-line assertion (vv_DBHistory does not identify the application release)",
        "synthetic fixture",
    ]
    .contains(&snapshot.source.eclipse_version_provenance.as_str())
    {
        return Err(format!(
            "Unsupported Eclipse version provenance {:?}",
            snapshot.source.eclipse_version_provenance
        ));
    }
    if ![
        "msdb.restorehistory/backupset",
        "command-line assertion (restore history unavailable)",
        "synthetic fixture",
    ]
    .contains(&snapshot.source.database_version_provenance.as_str())
    {
        return Err(format!(
            "Unsupported Eclipse database version provenance {:?}",
            snapshot.source.database_version_provenance
        ));
    }
    if snapshot.counts.patient_count != snapshot.patients.len() {
        return Err(format!(
            "Eclipse SQL snapshot patient_count {} does not match {} patient inventory rows",
            snapshot.counts.patient_count,
            snapshot.patients.len()
        ));
    }
    Ok(())
}

/// Validates declared snapshot counts against the deserialized record sets.
pub fn validate_snapshot_record_counts(
    snapshot: &EclipseSnapshotDocument<EclipseSnapshotRecords>,
) -> Result<(), String> {
    let records = &snapshot.records;
    for (label, declared, actual) in [
        (
            "patient_count",
            snapshot.counts.patient_count,
            records.patient_records.len(),
        ),
        (
            "course_count",
            snapshot.counts.course_count,
            records.courses.len(),
        ),
        (
            "plan_count",
            snapshot.counts.plan_count,
            records.rt_plans.len(),
        ),
        (
            "beam_count",
            snapshot.counts.beam_count,
            records.external_fields.len(),
        ),
        (
            "field_mu_count",
            snapshot.counts.field_mu_count,
            records.field_mus.len(),
        ),
        (
            "control_point_count",
            snapshot.counts.control_point_count,
            records.control_points.len(),
        ),
        (
            "image_count",
            snapshot.counts.image_count,
            records.images.len(),
        ),
        (
            "slice_count",
            snapshot.counts.slice_count,
            records.slices.len(),
        ),
        (
            "ct_slice_count",
            snapshot.counts.ct_slice_count,
            records.slice_ct.len(),
        ),
        (
            "structure_set_count",
            snapshot.counts.structure_set_count,
            records.structure_sets.len(),
        ),
        (
            "structure_count",
            snapshot.counts.structure_count,
            records.structures.len(),
        ),
        (
            "dose_matrix_count",
            snapshot.counts.dose_matrix_count,
            records.dose_matrices.len(),
        ),
    ] {
        if declared != actual {
            return Err(format!(
                "Eclipse SQL snapshot {} {} does not match {} records",
                label, declared, actual
            ));
        }
    }
    Ok(())
}

/// Collects distinct keys, failing on the first duplicate.
pub fn unique_keys(
    values: impl IntoIterator<Item = i64>,
    label: &str,
) -> Result<HashSet<i64>, String> {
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

/// Requires that a foreign key resolves against an already-validated key set.
pub fn require_reference(keys: &impl ReferenceSet, value: i64, label: &str) -> Result<(), String> {
    if !keys.contains_key(value) {
        return Err(format!(
            "Eclipse SQL snapshot {} {} does not resolve",
            label, value
        ));
    }
    Ok(())
}

/// A set-like view over map keys or plain sets used for reference checks.
pub trait ReferenceSet {
    fn contains_key(&self, value: i64) -> bool;
}

impl<V> ReferenceSet for HashMap<i64, V> {
    fn contains_key(&self, value: i64) -> bool {
        self.contains_key(&value)
    }
}

impl ReferenceSet for HashSet<i64> {
    fn contains_key(&self, value: i64) -> bool {
        self.contains(&value)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PatientInventoryCounts {
    pub courses: usize,
    pub plans: usize,
    pub images: usize,
    pub ct_slices: usize,
    pub structure_sets: usize,
    pub structures: usize,
    pub dose_matrices: usize,
}

/// Validates the source reference graph and per-patient inventory.
pub fn validate_snapshot_records(
    snapshot: &EclipseSnapshotDocument<EclipseSnapshotRecords>,
) -> Result<(), String> {
    let records = &snapshot.records;
    let mut patient_records = HashMap::new();
    for patient in &records.patient_records {
        if patient_records
            .insert(patient.patient_ser, patient.patient_id.as_str())
            .is_some()
        {
            return Err(format!(
                "Eclipse SQL snapshot has duplicate PatientSer {}",
                patient.patient_ser
            ));
        }
    }
    let mut inventory_patients = HashSet::new();
    for patient in &snapshot.patients {
        if !inventory_patients.insert(patient.patient_ser) {
            return Err(format!(
                "Eclipse SQL snapshot inventory has duplicate PatientSer {}",
                patient.patient_ser
            ));
        }
        match patient_records.get(&patient.patient_ser) {
            Some(patient_id) if **patient_id == patient.patient_id => {}
            Some(patient_id) => {
                return Err(format!(
                    "Eclipse SQL snapshot PatientSer {} inventory ID {:?} does not match record ID {:?}",
                    patient.patient_ser, patient.patient_id, patient_id
                ));
            }
            None => {
                return Err(format!(
                    "Eclipse SQL snapshot inventory PatientSer {} has no patient record",
                    patient.patient_ser
                ));
            }
        }
    }

    let study_keys = unique_keys(
        records.studies.iter().map(|record| record.study_ser),
        "StudySer",
    )?;
    let series_keys = unique_keys(
        records.series.iter().map(|record| record.series_ser),
        "SeriesSer",
    )?;
    let image_keys = unique_keys(
        records.images.iter().map(|record| record.image_ser),
        "ImageSer",
    )?;
    let slice_keys = unique_keys(
        records.slices.iter().map(|record| record.slice_ser),
        "SliceSer",
    )?;
    let structure_set_keys = unique_keys(
        records
            .structure_sets
            .iter()
            .map(|record| record.structure_set_ser),
        "StructureSetSer",
    )?;
    unique_keys(
        records.structures.iter().map(|record| record.structure_ser),
        "StructureSer",
    )?;

    for study in &records.studies {
        require_reference(&patient_records, study.patient_ser, "Study.PatientSer")?;
    }
    for series in &records.series {
        require_reference(&study_keys, series.study_ser, "Series.StudySer")?;
    }
    for image in &records.images {
        require_reference(&patient_records, image.patient_ser, "Image.PatientSer")?;
        require_reference(&series_keys, image.series_ser, "Image.SeriesSer")?;
    }
    let mut image_slice_keys = HashSet::new();
    for relation in &records.image_slices {
        require_reference(&image_keys, relation.image_ser, "ImageSlice.ImageSer")?;
        require_reference(&slice_keys, relation.slice_ser, "ImageSlice.SliceSer")?;
        if !image_slice_keys.insert((relation.image_ser, relation.slice_ser)) {
            return Err(format!(
                "Eclipse SQL snapshot has duplicate ImageSlice ({}, {})",
                relation.image_ser, relation.slice_ser
            ));
        }
    }
    for slice in &records.slices {
        require_reference(&series_keys, slice.series_ser, "Slice.SeriesSer")?;
    }
    for slice in &records.slice_ct {
        require_reference(&slice_keys, slice.slice_ser, "SliceCT.SliceSer")?;
    }
    for structure_set in &records.structure_sets {
        if let Some(series_ser) = structure_set.series_ser {
            require_reference(&series_keys, series_ser, "StructureSet.SeriesSer")?;
        }
        if let Some(image_ser) = structure_set.image_ser {
            require_reference(&image_keys, image_ser, "StructureSet.ImageSer")?;
        }
    }
    for structure in &records.structures {
        require_reference(
            &structure_set_keys,
            structure.structure_set_ser,
            "Structure.StructureSetSer",
        )?;
    }
    validate_plan_record_references(records, &patient_records, &series_keys, &structure_set_keys)?;
    validate_planning_resources(records)?;
    validate_patient_inventory_counts(snapshot, &patient_records)?;
    Ok(())
}

fn validate_plan_record_references(
    records: &EclipseSnapshotRecords,
    patient_records: &HashMap<i64, &str>,
    series_keys: &HashSet<i64>,
    structure_set_keys: &HashSet<i64>,
) -> Result<(), String> {
    let course_keys = unique_keys(
        records.courses.iter().map(|record| record.course_ser),
        "CourseSer",
    )?;
    for course in &records.courses {
        require_reference(patient_records, course.patient_ser, "Course.PatientSer")?;
    }
    let plan_setup_keys = unique_keys(
        records
            .plan_setups
            .iter()
            .map(|record| record.plan_setup_ser),
        "PlanSetupSer",
    )?;
    for plan_setup in &records.plan_setups {
        require_reference(&course_keys, plan_setup.course_ser, "PlanSetup.CourseSer")?;
        if let Some(structure_set_ser) = plan_setup.structure_set_ser {
            require_reference(
                structure_set_keys,
                structure_set_ser,
                "PlanSetup.StructureSetSer",
            )?;
        }
    }
    let rt_plan_keys = unique_keys(
        records.rt_plans.iter().map(|record| record.rt_plan_ser),
        "RTPlanSer",
    )?;
    let rt_plan_owner = records
        .rt_plans
        .iter()
        .map(|record| (record.rt_plan_ser, record.plan_setup_ser))
        .collect::<HashMap<_, _>>();
    for rt_plan in &records.rt_plans {
        require_reference(
            &plan_setup_keys,
            rt_plan.plan_setup_ser,
            "RTPlan.PlanSetupSer",
        )?;
        if let Some(series_ser) = rt_plan.series_ser {
            require_reference(series_keys, series_ser, "RTPlan.SeriesSer")?;
        }
    }
    let radiation_keys = unique_keys(
        records.radiations.iter().map(|record| record.radiation_ser),
        "RadiationSer",
    )?;
    let radiation_owner = records
        .radiations
        .iter()
        .map(|record| (record.radiation_ser, record.plan_setup_ser))
        .collect::<HashMap<_, _>>();
    for radiation in &records.radiations {
        require_reference(
            &plan_setup_keys,
            radiation.plan_setup_ser,
            "Radiation.PlanSetupSer",
        )?;
    }
    unique_keys(
        records
            .control_points
            .iter()
            .map(|record| record.control_point_ser),
        "ControlPointSer",
    )?;
    let mut control_point_keys = HashSet::new();
    for control_point in &records.control_points {
        require_reference(
            &radiation_keys,
            control_point.radiation_ser,
            "ControlPoint.RadiationSer",
        )?;
        if !control_point_keys.insert((
            control_point.radiation_ser,
            control_point.control_point_index,
        )) {
            return Err(format!(
                "Eclipse SQL snapshot has duplicate RadiationSer {} ControlPointIndex {}",
                control_point.radiation_ser, control_point.control_point_index
            ));
        }
    }
    let mut field_mu_keys = HashSet::new();
    for field_mu in &records.field_mus {
        require_reference(
            &radiation_keys,
            field_mu.radiation_ser,
            "FieldMU.RadiationSer",
        )?;
        require_reference(
            &plan_setup_keys,
            field_mu.plan_setup_ser,
            "FieldMU.PlanSetupSer",
        )?;
        require_reference(&rt_plan_keys, field_mu.rt_plan_ser, "FieldMU.RTPlanSer")?;
        if radiation_owner[&field_mu.radiation_ser] != field_mu.plan_setup_ser
            || rt_plan_owner[&field_mu.rt_plan_ser] != field_mu.plan_setup_ser
        {
            return Err(format!(
                "Eclipse SQL snapshot FieldMU ({}, {}, {}) has inconsistent ownership",
                field_mu.radiation_ser, field_mu.plan_setup_ser, field_mu.rt_plan_ser
            ));
        }
        if !field_mu_keys.insert((field_mu.rt_plan_ser, field_mu.radiation_ser)) {
            return Err(format!(
                "Eclipse SQL snapshot has duplicate FieldMU RTPlanSer {} RadiationSer {}",
                field_mu.rt_plan_ser, field_mu.radiation_ser
            ));
        }
    }
    unique_keys(
        records
            .dose_matrices
            .iter()
            .map(|record| record.dose_matrix_ser),
        "DoseMatrixSer",
    )?;
    for dose in &records.dose_matrices {
        require_reference(patient_records, dose.patient_ser, "DoseMatrix.PatientSer")?;
        if let Some(series_ser) = dose.series_ser {
            require_reference(series_keys, series_ser, "DoseMatrix.SeriesSer")?;
        }
        if let Some(plan_setup_ser) = dose.plan_setup_ser {
            require_reference(&plan_setup_keys, plan_setup_ser, "DoseMatrix.PlanSetupSer")?;
        }
        if let Some(radiation_ser) = dose.radiation_ser {
            require_reference(&radiation_keys, radiation_ser, "DoseMatrix.RadiationSer")?;
            if dose
                .plan_setup_ser
                .is_some_and(|plan_setup_ser| plan_setup_ser != radiation_owner[&radiation_ser])
            {
                return Err(format!(
                    "Eclipse SQL snapshot DoseMatrixSer {} has inconsistent plan/radiation ownership",
                    dose.dose_matrix_ser
                ));
            }
        }
    }
    Ok(())
}

pub fn validate_patient_inventory_counts(
    snapshot: &EclipseSnapshotDocument<EclipseSnapshotRecords>,
    patient_records: &HashMap<i64, &str>,
) -> Result<(), String> {
    let records = &snapshot.records;
    let mut counts = patient_records
        .keys()
        .map(|patient_ser| (*patient_ser, PatientInventoryCounts::default()))
        .collect::<HashMap<_, _>>();
    let mut course_patients = HashMap::new();
    for course in &records.courses {
        require_reference(patient_records, course.patient_ser, "Course.PatientSer")?;
        if course_patients
            .insert(course.course_ser, course.patient_ser)
            .is_some()
        {
            return Err(format!(
                "Eclipse SQL snapshot has duplicate CourseSer {}",
                course.course_ser
            ));
        }
        counts
            .get_mut(&course.patient_ser)
            .expect("validated patient")
            .courses += 1;
    }
    let image_patients = records
        .images
        .iter()
        .map(|image| {
            counts
                .get_mut(&image.patient_ser)
                .expect("validated patient")
                .images += 1;
            (image.image_ser, image.patient_ser)
        })
        .collect::<HashMap<_, _>>();
    let ct_slice_keys = records
        .slice_ct
        .iter()
        .map(|slice| slice.slice_ser)
        .collect::<HashSet<_>>();
    let mut patient_ct_slices = HashMap::<i64, HashSet<i64>>::new();
    for relation in &records.image_slices {
        if ct_slice_keys.contains(&relation.slice_ser) {
            let patient_ser = image_patients[&relation.image_ser];
            patient_ct_slices
                .entry(patient_ser)
                .or_default()
                .insert(relation.slice_ser);
        }
    }
    for (patient_ser, slices) in patient_ct_slices {
        counts
            .get_mut(&patient_ser)
            .expect("validated patient")
            .ct_slices = slices.len();
    }
    let mut structure_set_patients = HashMap::new();
    for structure_set in &records.structure_sets {
        let image_ser = structure_set.image_ser.ok_or_else(|| {
            format!(
                "StructureSetSer {} has no ImageSer for patient inventory",
                structure_set.structure_set_ser
            )
        })?;
        let patient_ser = image_patients[&image_ser];
        structure_set_patients.insert(structure_set.structure_set_ser, patient_ser);
        counts
            .get_mut(&patient_ser)
            .expect("validated patient")
            .structure_sets += 1;
    }
    for structure in &records.structures {
        let patient_ser = structure_set_patients[&structure.structure_set_ser];
        counts
            .get_mut(&patient_ser)
            .expect("validated patient")
            .structures += 1;
    }
    let mut plan_setup_patients = HashMap::new();
    for plan_setup in &records.plan_setups {
        let patient_ser = *course_patients.get(&plan_setup.course_ser).ok_or_else(|| {
            format!(
                "PlanSetup.CourseSer {} does not resolve",
                plan_setup.course_ser
            )
        })?;
        if plan_setup_patients
            .insert(plan_setup.plan_setup_ser, patient_ser)
            .is_some()
        {
            return Err(format!(
                "Eclipse SQL snapshot has duplicate PlanSetupSer {}",
                plan_setup.plan_setup_ser
            ));
        }
    }
    for rt_plan in &records.rt_plans {
        let patient_ser = *plan_setup_patients
            .get(&rt_plan.plan_setup_ser)
            .ok_or_else(|| {
                format!(
                    "RTPlan.PlanSetupSer {} does not resolve",
                    rt_plan.plan_setup_ser
                )
            })?;
        counts
            .get_mut(&patient_ser)
            .expect("validated patient")
            .plans += 1;
    }
    for dose_matrix in &records.dose_matrices {
        require_reference(
            patient_records,
            dose_matrix.patient_ser,
            "DoseMatrix.PatientSer",
        )?;
        counts
            .get_mut(&dose_matrix.patient_ser)
            .expect("validated patient")
            .dose_matrices += 1;
    }
    for patient in &snapshot.patients {
        let actual = counts[&patient.patient_ser];
        let declared = PatientInventoryCounts {
            courses: patient.course_count,
            plans: patient.plan_count,
            images: patient.image_count,
            ct_slices: patient.ct_slice_count,
            structure_sets: patient.structure_set_count,
            structures: patient.structure_count,
            dose_matrices: patient.dose_matrix_count,
        };
        if actual != declared {
            return Err(format!(
                "Eclipse SQL snapshot PatientSer {} inventory counts {:?} do not match records {:?}",
                patient.patient_ser, declared, actual
            ));
        }
    }
    Ok(())
}
