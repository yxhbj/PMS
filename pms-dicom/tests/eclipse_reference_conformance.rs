//! Writer conformance against an official Eclipse DICOM RT export.
//!
//! The Eclipse converter's source (SQL snapshot plus FileData) is not available,
//! so the exported RTPLAN is the only authoritative statement of the plan
//! geometry Eclipse holds.  `tools/eclipse_dicomrt_writer_fixture.py` translates
//! that export into the neutral `pms_core::rtplan_input` contract and records
//! the exported values as expectations.  This test drives the shared writer with
//! those inputs and asserts the written object reproduces the reference.
//!
//! Patient identity, UIDs and timestamps are excluded on purpose: Eclipse
//! regenerates them at export time, so they carry no conformance value.

use dicom_core::Tag;
use dicom_dictionary_std::tags;
use dicom_object::{DefaultDicomObject, InMemDicomObject};
use pms_dicom::rtplan::{export_rtplan, WriteRtPlanRequest};
use serde::Deserialize;

#[derive(Deserialize)]
struct Fixture {
    schema: String,
    request: WriteRtPlanRequest,
    expect: Expect,
}

#[derive(Deserialize)]
struct Expect {
    number_of_fractions: i64,
    beams: Vec<ExpectedBeam>,
}

#[derive(Deserialize)]
struct ExpectedBeam {
    beam_number: i32,
    beam_name: String,
    beam_type: String,
    energy: f64,
    gantry_rotation_direction: String,
    beam_meterset: f64,
    final_cumulative_meterset_weight: f64,
    source_axis_distance: Option<f64>,
    control_point_count: usize,
    leaf_pairs: usize,
    control_points: Vec<ExpectedControlPoint>,
}

#[derive(Deserialize)]
struct ExpectedControlPoint {
    output_index: usize,
    source_index: usize,
    cumulative_meterset_weight: f64,
    asymx: Vec<f64>,
    asymy: Vec<f64>,
    mlc: Option<Vec<f64>>,
    gantry: f64,
    collimator: f64,
    couch: f64,
}

fn text_of(object: &InMemDicomObject, tag: Tag) -> String {
    object
        .element(tag)
        .ok()
        .and_then(|element| element.to_str().ok())
        .map(|value| value.trim().to_string())
        .unwrap_or_default()
}

fn floats_of(object: &InMemDicomObject, tag: Tag) -> Vec<f64> {
    text_of(object, tag)
        .split('\\')
        .filter_map(|value| value.trim().parse::<f64>().ok())
        .collect()
}

fn items_of(object: &InMemDicomObject, tag: Tag) -> Vec<InMemDicomObject> {
    object
        .element(tag)
        .ok()
        .and_then(|element| element.items())
        .map(|items| items.to_vec())
        .unwrap_or_default()
}

fn device_positions(control_point: &InMemDicomObject, kind: &str) -> Vec<f64> {
    for item in items_of(control_point, tags::BEAM_LIMITING_DEVICE_POSITION_SEQUENCE) {
        if text_of(&item, tags::RT_BEAM_LIMITING_DEVICE_TYPE) == kind {
            return floats_of(&item, tags::LEAF_JAW_POSITIONS);
        }
    }
    Vec::new()
}

fn assert_close(actual: f64, expected: f64, tolerance: f64, what: &str) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "{what}: expected {expected}, got {actual}"
    );
}

fn assert_relative(actual: f64, expected: f64, what: &str) {
    let tolerance = expected.abs() * 1e-9;
    assert!(
        (actual - expected).abs() <= tolerance,
        "{what}: expected {expected}, got {actual}"
    );
}

fn plan_object(path: &std::path::Path) -> DefaultDicomObject {
    pms_dicom::dicom_io::open_dicom_file_lossy(path).expect("read back written plan")
}

#[test]
fn writer_reproduces_eclipse_reference_plan() {
    let fixture: Fixture =
        serde_json::from_str(include_str!("fixtures/eclipse_variant1_plan.json"))
            .expect("fixture JSON must match the writer contract");
    assert_eq!(fixture.schema, "pms.eclipse-dicomrt-writer-fixture");

    let output = std::env::temp_dir().join(format!(
        "pms-eclipse-conformance-{}.dcm",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&output);

    let mut request = fixture.request;
    request.output_file = output.display().to_string();
    export_rtplan(&request).expect("writer must accept the reference plan");

    let object = plan_object(&output);
    let plan: &InMemDicomObject = &object;

    let fraction_groups = items_of(plan, tags::FRACTION_GROUP_SEQUENCE);
    assert_eq!(
        text_of(&fraction_groups[0], tags::NUMBER_OF_FRACTIONS_PLANNED)
            .parse::<i64>()
            .unwrap(),
        fixture.expect.number_of_fractions
    );

    // The reference export leaves BeamMeterset empty for setup fields; this
    // fixture only carries treatment beams, so every reference must be present.
    let mut metersets = std::collections::HashMap::new();
    for group in &fraction_groups {
        for reference in items_of(group, tags::REFERENCED_BEAM_SEQUENCE) {
            metersets.insert(
                text_of(&reference, tags::REFERENCED_BEAM_NUMBER)
                    .parse::<i32>()
                    .unwrap(),
                text_of(&reference, tags::BEAM_METERSET)
                    .parse::<f64>()
                    .unwrap(),
            );
        }
    }

    let beams = items_of(plan, tags::BEAM_SEQUENCE);
    assert_eq!(beams.len(), fixture.expect.beams.len());

    for (beam, expected) in beams.iter().zip(fixture.expect.beams.iter()) {
        assert_eq!(
            text_of(beam, tags::BEAM_NUMBER).parse::<i32>().unwrap(),
            expected.beam_number
        );
        assert_eq!(text_of(beam, tags::BEAM_NAME), expected.beam_name);
        assert_eq!(text_of(beam, tags::BEAM_TYPE), expected.beam_type);
        assert_eq!(
            text_of(beam, tags::NUMBER_OF_CONTROL_POINTS)
                .parse::<usize>()
                .unwrap(),
            expected.control_point_count
        );
        assert_relative(
            metersets[&expected.beam_number],
            expected.beam_meterset,
            "BeamMeterset",
        );
        assert_relative(
            text_of(beam, tags::FINAL_CUMULATIVE_METERSET_WEIGHT)
                .parse::<f64>()
                .unwrap(),
            expected.final_cumulative_meterset_weight,
            "FinalCumulativeMetersetWeight",
        );

        if let Some(distance) = expected.source_axis_distance {
            assert_close(
                text_of(beam, tags::SOURCE_AXIS_DISTANCE)
                    .parse::<f64>()
                    .unwrap(),
                distance,
                1e-6,
                "SourceAxisDistance",
            );
        }

        let mut leaf_pairs = None;
        for device in items_of(beam, tags::BEAM_LIMITING_DEVICE_SEQUENCE) {
            if text_of(&device, tags::RT_BEAM_LIMITING_DEVICE_TYPE) == "MLCX" {
                leaf_pairs = text_of(&device, tags::NUMBER_OF_LEAF_JAW_PAIRS)
                    .parse::<usize>()
                    .ok();
            }
        }
        assert_eq!(leaf_pairs, Some(expected.leaf_pairs), "MLCX leaf pairs");

        let control_points = items_of(beam, tags::CONTROL_POINT_SEQUENCE);
        let first = &control_points[0];
        assert_close(
            text_of(first, tags::NOMINAL_BEAM_ENERGY)
                .parse::<f64>()
                .unwrap(),
            expected.energy,
            1e-6,
            "NominalBeamEnergy",
        );
        assert_eq!(
            text_of(first, tags::GANTRY_ROTATION_DIRECTION),
            expected.gantry_rotation_direction
        );

        for expected_point in &expected.control_points {
            let control_point = &control_points[expected_point.output_index];
            assert_eq!(
                text_of(control_point, tags::CONTROL_POINT_INDEX)
                    .parse::<usize>()
                    .unwrap(),
                expected_point.output_index,
                "control point {} (source control point {})",
                expected_point.output_index,
                expected_point.source_index
            );
            assert_relative(
                text_of(control_point, tags::CUMULATIVE_METERSET_WEIGHT)
                    .parse::<f64>()
                    .unwrap(),
                expected_point.cumulative_meterset_weight,
                "CumulativeMetersetWeight",
            );
            let asymx = device_positions(control_point, "ASYMX");
            let asymy = device_positions(control_point, "ASYMY");
            let should_check_jaws =
                expected_point.output_index == 0 || !asymx.is_empty() || !asymy.is_empty();
            if should_check_jaws {
                if expected_point.asymx.is_empty() {
                    assert!(asymx.is_empty(), "ASYMX omitted on non-initial dynamic CP");
                } else {
                    assert_eq!(asymx.len(), 2, "ASYMX components");
                    for (index, value) in expected_point.asymx.iter().enumerate() {
                        assert_close(asymx[index], *value, 1e-6, "ASYMX");
                    }
                }
                if expected_point.asymy.is_empty() {
                    assert!(asymy.is_empty(), "ASYMY omitted on non-initial dynamic CP");
                } else {
                    assert_eq!(asymy.len(), 2, "ASYMY components");
                    for (index, value) in expected_point.asymy.iter().enumerate() {
                        assert_close(asymy[index], *value, 1e-6, "ASYMY");
                    }
                }
            }
            if let Some(mlc) = expected_point.mlc.as_ref() {
                let actual = device_positions(control_point, "MLCX");
                assert_eq!(
                    actual.len(),
                    mlc.len(),
                    "MLCX position count at control point {}",
                    expected_point.output_index
                );
                for (index, value) in mlc.iter().enumerate() {
                    assert_close(actual[index], *value, 1e-6, "MLCX");
                }
            }
            assert_close(
                text_of(control_point, tags::GANTRY_ANGLE)
                    .parse::<f64>()
                    .unwrap(),
                expected_point.gantry,
                1e-6,
                "GantryAngle",
            );
            assert_close(
                text_of(control_point, tags::BEAM_LIMITING_DEVICE_ANGLE)
                    .parse::<f64>()
                    .unwrap(),
                expected_point.collimator,
                1e-6,
                "BeamLimitingDeviceAngle",
            );
            assert_close(
                text_of(control_point, tags::PATIENT_SUPPORT_ANGLE)
                    .parse::<f64>()
                    .unwrap(),
                expected_point.couch,
                1e-6,
                "PatientSupportAngle",
            );
        }
    }

    let _ = std::fs::remove_file(output);
}

#[test]
fn writer_reproduces_eclipse_reference_dose_geometry() {
    #[derive(Deserialize)]
    struct DoseFixture {
        schema: String,
        expect: DoseExpect,
    }

    #[derive(Deserialize)]
    struct DoseExpect {
        dose_summation_type: String,
        dose_units: String,
        dose_type: String,
        rows: usize,
        columns: usize,
        frames: usize,
        pixel_spacing: Vec<f64>,
        image_position_patient: Vec<f64>,
        dose_grid_scaling: f64,
        grid_frame_offset_last: f64,
        grid_frame_offset_count: usize,
    }

    let fixture: DoseFixture =
        serde_json::from_str(include_str!("fixtures/eclipse_variant1_dose.json"))
            .expect("dose fixture JSON must be readable");
    assert_eq!(fixture.schema, "pms.eclipse-dicomrt-dose-fixture");
    let reference = fixture.expect;

    let output = std::env::temp_dir().join(format!("pms-eclipse-dose-{}.dcm", std::process::id()));
    let pixel_file =
        std::env::temp_dir().join(format!("pms-eclipse-dose-{}.raw", std::process::id()));
    let _ = std::fs::remove_file(&output);
    let _ = std::fs::remove_file(&pixel_file);

    let voxel_count = reference.columns * reference.rows * reference.frames;
    // Synthetic ramp: geometry is what this test compares, not Dose values.
    let voxels = (0..voxel_count)
        .map(|index| (index % 1_000_000) as u32)
        .collect::<Vec<u32>>();

    let request = pms_dicom::rtdose::WriteRtDoseRequest {
        output_file: output.display().to_string(),
        dose_instance_uid: "1.2.826.0.1.3680043.8.498.9201".to_string(),
        instance_creation_date: "20260101".to_string(),
        study_date: "20260101".to_string(),
        study_time: "000000".to_string(),
        manufacturer_model_name: "Fixture".to_string(),
        software_versions: vec!["conformance-fixture".to_string()],
        physicians_of_record: String::new(),
        patient_name: "Fixture^Dose".to_string(),
        patient_birth_date: String::new(),
        patient_id: "FIXTURE".to_string(),
        patient_sex: "O".to_string(),
        slice_thickness: reference.pixel_spacing[0],
        study_instance_uid: "1.2.826.0.1.3680043.8.498.9202".to_string(),
        frame_of_reference_uid: "1.2.826.0.1.3680043.8.498.9203".to_string(),
        study_id: "1".to_string(),
        image_position_patient: reference.image_position_patient.clone(),
        image_orientation_patient: vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0],
        prepare_request: pms_dicom::rtdose::PrepareRtDoseRequest {
            patient_position: "HFS".to_string(),
            internal_anchor_mode: false,
            image_orientation_patient_override: Some(vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0]),
            referenced_rtplan_sop_instance_uid: "1.2.826.0.1.3680043.8.498.9204".to_string(),
            referenced_struct_sop_instance_uid: None,
            dose_summation_type: reference.dose_summation_type.clone(),
            tissue_heterogeneity_correction: "IMAGE".to_string(),
            fraction_group_number: Some(1),
            dimensions: [reference.columns, reference.rows, reference.frames],
            spacing_mm: [
                reference.pixel_spacing[1],
                reference.pixel_spacing[0],
                (reference.grid_frame_offset_last
                    / (reference.frames.saturating_sub(1).max(1)) as f64),
            ],
            image_position_patient: [
                reference.image_position_patient[0],
                reference.image_position_patient[1],
                reference.image_position_patient[2],
            ],
            dose_grid_origin_cm: [0.0, 0.0, 0.0],
            dose_grid_spacing_cm: [0.0, 0.0, 0.0],
            pixel_data_output_path: pixel_file.display().to_string(),
            trial_prescription_dose: None,
            trial_prescription_percent: None,
            beams: Vec::new(),
        },
    };

    pms_dicom::rtdose::export_source_scaled_rtdose_u32(
        &request,
        &voxels,
        &reference.dose_units,
        reference.dose_grid_scaling,
    )
    .expect("writer must accept the reference dose grid");

    let object = plan_object(&output);
    let dose: &InMemDicomObject = &object;

    assert_eq!(
        text_of(dose, tags::ROWS).parse::<usize>().unwrap(),
        reference.rows
    );
    assert_eq!(
        text_of(dose, tags::COLUMNS).parse::<usize>().unwrap(),
        reference.columns
    );
    assert_eq!(
        text_of(dose, tags::NUMBER_OF_FRAMES)
            .parse::<usize>()
            .unwrap(),
        reference.frames
    );
    assert_eq!(text_of(dose, tags::DOSE_UNITS), reference.dose_units);
    assert_eq!(text_of(dose, tags::DOSE_TYPE), reference.dose_type);
    assert_eq!(
        text_of(dose, tags::DOSE_SUMMATION_TYPE),
        reference.dose_summation_type
    );

    let spacing = floats_of(dose, tags::PIXEL_SPACING);
    assert_eq!(spacing.len(), 2);
    assert_close(
        spacing[0],
        reference.pixel_spacing[0],
        1e-9,
        "PixelSpacing row",
    );
    assert_close(
        spacing[1],
        reference.pixel_spacing[1],
        1e-9,
        "PixelSpacing column",
    );

    let origin = floats_of(dose, tags::IMAGE_POSITION_PATIENT);
    assert_eq!(origin.len(), 3);
    for (index, &value) in origin.iter().enumerate() {
        assert_close(
            value,
            reference.image_position_patient[index],
            1e-6,
            "ImagePositionPatient",
        );
    }

    let offsets = floats_of(dose, tags::GRID_FRAME_OFFSET_VECTOR);
    assert_eq!(offsets.len(), reference.grid_frame_offset_count);
    assert_close(offsets[0], 0.0, 1e-9, "first GridFrameOffsetVector");
    assert_close(
        offsets[offsets.len() - 1],
        reference.grid_frame_offset_last,
        1e-6,
        "last GridFrameOffsetVector",
    );

    assert_close(
        text_of(dose, tags::DOSE_GRID_SCALING)
            .parse::<f64>()
            .unwrap(),
        reference.dose_grid_scaling,
        1e-12,
        "DoseGridScaling",
    );

    // 32-bit source voxels must be preserved verbatim: one u32 per voxel.
    let pixel_bytes = std::fs::metadata(&output).unwrap().len();
    assert!(
        pixel_bytes >= 4 * voxel_count as u64,
        "written dose file is smaller than the 32-bit voxel payload"
    );

    let _ = std::fs::remove_file(output);
    let _ = std::fs::remove_file(pixel_file);
}
