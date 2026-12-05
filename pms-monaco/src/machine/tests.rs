use std::{
    fs::{self, File},
    io::Write,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};

use super::export_monaco_machine_archive;

static NEXT_ARCHIVE: AtomicU64 = AtomicU64::new(0);

#[test]
fn zip_machine_members_keep_cp437_names_and_reject_decoded_collisions() {
    let index = NEXT_ARCHIVE.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "pms-monaco-zip-names-{}-{index}.zip",
        std::process::id()
    ));
    for duplicate in [false, true] {
        let mut zip = ZipWriter::new(File::create(&path).unwrap());
        zip.start_file_with_options(SimpleFileOptions::default().name(b"Machine\x82/spectrum"))
            .unwrap();
        zip.write_all(b"source spectrum").unwrap();
        if duplicate {
            zip.start_file("Machine\u{e9}/spectrum", SimpleFileOptions::default())
                .unwrap();
            zip.write_all(b"different spectrum").unwrap();
        }
        zip.finish().unwrap();
        let result = super::archive::load_zip(&path);
        if duplicate {
            assert!(result
                .err()
                .unwrap()
                .contains("duplicate decoded member name"));
        } else {
            let archive = result.unwrap();
            assert_eq!(archive.root_directory, "Machine\u{e9}");
            assert_eq!(archive.files["Machine\u{e9}/spectrum"], b"source spectrum");
        }
    }
    fs::remove_file(path).unwrap();
}

#[test]
fn synthetic_monaco_archive_is_parsed_without_becoming_an_executable_source() {
    let path = synthetic_archive(false, "0002100d\n2\n2.5,5\n0.6,0.8\n0\n");
    let inventory = export_monaco_machine_archive(&path, "synthetic-monaco")
        .expect("parse synthetic Monaco archive");
    fs::remove_file(path).expect("remove synthetic archive");

    assert_eq!(inventory.measurements.depth_dose_curves.len(), 1);
    assert_eq!(inventory.measurements.profiles.len(), 1);
    assert_eq!(inventory.xvmc_source_prior.parameters.len(), 20);
    assert_eq!(inventory.mlc_geometry.mlc_type, "elektaMLCi2");
    assert_eq!(
        inventory.monaco_pencil_beam_reference.sections[0]
            .named_tables
            .len(),
        5
    );
    assert!(!inventory.xvmc_source_prior.executable_gemini_source);
    assert!(!inventory.xvmc_source_prior.particle_phase_space);
    let spectrum = inventory.spectrum.as_ref().expect("spectrum present");
    assert_eq!(spectrum.component_count, 2);
    assert_eq!(spectrum.energy_bins_native.len(), 3);
    assert_eq!(spectrum.components_native.len(), 2);
    assert!(inventory.diagnostic_only);
    assert!(!inventory.clinical_dose);
    assert_eq!(inventory.source.input_kind, "zip-archive");
}

#[test]
fn malformed_monaco_curve_count_is_rejected() {
    let path = synthetic_archive(true, "0002100d\n2\n2.5,5\n0.6,0.8\n0\n");
    let error = export_monaco_machine_archive(&path, "synthetic-malformed")
        .expect_err("reject malformed Monaco archive");
    fs::remove_file(path).expect("remove malformed archive");

    assert!(error.contains("declares 3 points"));
}

#[test]
fn output_factor_with_trailing_label_is_parsed() {
    let path = synthetic_archive(false, "0002100d\n2\n2.5,5\n0.6,0.8\nSynergyM06X\n");
    let inventory = export_monaco_machine_archive(&path, "synthetic-monaco-label")
        .expect("parse Monaco archive with output-factor label");
    fs::remove_file(path).expect("remove synthetic archive");

    assert_eq!(inventory.output_factors.relative_output_factors.len(), 2);
    assert!(inventory.output_factors.trailer_native.is_empty());
}

#[test]
fn machine_directory_input_matches_archive_parsing() {
    let index = NEXT_ARCHIVE.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!(
        "pms-monaco-machine-dir-{}-{index}",
        std::process::id()
    ));
    let machine = root.join("Test6MV");
    for (name, content) in synthetic_members(false, "0002100d\n2\n2.5,5\n0.6,0.8\n0\n") {
        let path = machine.join(name.trim_start_matches("Test6MV/"));
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create synthetic machine directory");
        }
        fs::write(&path, content).expect("write synthetic machine member");
    }

    let inventory = super::export_monaco_machine_directory(&machine, "synthetic-monaco-directory")
        .expect("parse Monaco machine directory");
    fs::remove_dir_all(root).expect("remove synthetic machine directory");

    assert_eq!(inventory.source.input_kind, "directory");
    assert_eq!(inventory.source.root_directory, "Test6MV");
    assert_eq!(inventory.measurements.depth_dose_curves.len(), 1);
    assert_eq!(inventory.measurements.profiles.len(), 1);
    assert_eq!(inventory.mlc_geometry.mlc_type, "elektaMLCi2");
    assert!(inventory
        .mlc_geometry
        .native_parameters
        .contains_key("PJawPlanePosition"));
    assert_eq!(
        inventory
            .members
            .iter()
            .filter(|member| !member.directory)
            .count(),
        7
    );
    assert!(inventory
        .members
        .iter()
        .filter(|member| !member.directory)
        .all(|member| member.crc32 != 0));
}

#[test]
fn machine_evidence_reports_x_jaws_from_mlc_geometry() {
    let index = NEXT_ARCHIVE.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!(
        "pms-monaco-machine-evidence-{}-{index}",
        std::process::id()
    ));
    fs::create_dir_all(&root).expect("create evidence directory");
    fs::write(root.join("MlcGeometry.xml"), synthetic_mlc()).expect("write MLC geometry");

    let evidence = super::probe_monaco_machine_evidence(&root).expect("probe machine evidence");
    fs::remove_dir_all(&root).expect("remove evidence directory");

    assert_eq!(evidence.x_jaw_evidence, "present");
    assert_eq!(evidence.p_jaw_plane_position_native, Some(394.0));
    assert_eq!(evidence.t_jaw_plane_position_native, Some(431.0));
    assert_eq!(evidence.p_jaw_transmission_native, Some(0.095));
    assert_eq!(
        evidence
            .mlc_geometry
            .as_ref()
            .map(|mlc| mlc.mlc_type.as_str()),
        Some("elektaMLCi2")
    );
}

#[test]
fn machine_evidence_without_mlc_geometry_is_unknown() {
    let index = NEXT_ARCHIVE.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!(
        "pms-monaco-machine-evidence-missing-{}-{index}",
        std::process::id()
    ));
    fs::create_dir_all(&root).expect("create evidence directory");
    fs::write(
        root.join("spectrum"),
        "00001051\n2\n0, 0.125\n1\n0.25\n1\n2\n",
    )
    .expect("write spectrum");

    let evidence = super::probe_monaco_machine_evidence(&root).expect("probe machine evidence");
    fs::remove_dir_all(&root).expect("remove evidence directory");

    assert_eq!(evidence.x_jaw_evidence, "unknown");
    assert!(evidence.mlc_geometry.is_none());
    assert!(evidence.x_jaw_evidence_basis.contains("MlcGeometry.xml"));
}

fn synthetic_archive(malformed_depth_dose: bool, op_content: &'static str) -> PathBuf {
    let index = NEXT_ARCHIVE.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("pms-monaco-{}-{index}.zip", std::process::id()));
    let file = File::create(&path).expect("create synthetic archive");
    let mut zip = ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for (name, content) in synthetic_members(malformed_depth_dose, op_content) {
        zip.start_file(name, options)
            .expect("start synthetic member");
        zip.write_all(content.as_bytes())
            .expect("write synthetic member");
    }
    zip.finish().expect("finish synthetic archive");
    path
}

fn synthetic_members(
    malformed_depth_dose: bool,
    op_content: &'static str,
) -> Vec<(&'static str, &'static str)> {
    let depth_dose = if malformed_depth_dose {
        "00031020\n3\n0,1\n100,80\n0\n"
    } else {
        "00031020\n2\n0,1\n100,80\n0\n"
    };
    vec![
        ("Test6MV/meas/pr900.100.100", depth_dose),
        (
            "Test6MV/meas/ocrr.900.0.100.100",
            "00021005\n1\n10\n3\n-1,0,1\n0,100,0\n40\n",
        ),
        ("Test6MV/op", op_content),
        ("Test6MV/XVMC/linac.bdt", synthetic_bdt()),
        ("Test6MV/MlcGeometry.xml", synthetic_mlc()),
        ("Test6MV/MonPB/linac.RPB", synthetic_rpb()),
        (
            "Test6MV/spectrum",
            "00001051\n2\n0, 0.125\n3\n0.25,0.5,0.75\n1,2,3\n4,5,6\n",
        ),
    ]
}

fn synthetic_bdt() -> &'static str {
    "000010bd\nBASE-DATA-FILE-VERSION: 1.6\nBASE-DATA-ENTRY\nPARTICLE-TYPE: Photons\nNOMINAL-ENERGY: 6\nBEAM-MODEL-ID: 1\nBEGIN-PARAMETERS\nPRIMARY-PHOTONS: 0.8\nPRIMARY-SIGMA: 0.1\nSCATTER-DIST: 11.9\nSCATTER-SIGMA: 2.7\nNORM-VALUE: 0.08\nGY/MU-DMAX: 0.01\nENERGY-MIN: 0.5\nENERGY-MAX: 7\nB-VALUE: 1\nA-VALUE: 24\nZ-VALUE: 0.2\nCHARGED-PARTICLES: 0.01\nCHARGED-DIST: 16\nCHARGED-RADIUS: 2\nCHARGED-E-MEAN: 1.2\nCHARGED-E-MAX: 5.4\nOAS-UNIT: 0.5\nOAS-PROFILE: 1 0.9\nCOMMONSCOREPLANE: 0\nMAX-FIELD-RADIUS: 0.28\nEND-PARAMETERS\n"
}

fn synthetic_mlc() -> &'static str {
    "<?xml version=\"1.0\"?><ns:XmlFileIo xmlns:ns=\"Infrastructure.Persistence.Xml.dll\"><Metadata><Version>2</Version></Metadata><Data><MlcGeometryData><Type>elektaMLCi2</Type><LeafGap>5</LeafGap><LeafTransmission>0.0073</LeafTransmission><LeafGrooveWidth>0.7</LeafGrooveWidth><TJawTransmission>0.0101</TJawTransmission><PJawTransmission>0.095</PJawTransmission><InterLeafLeakage>5</InterLeafLeakage><LeafTipLeakage>1.1</LeafTipLeakage><TJawTipLeakage>1</TJawTipLeakage><PJawTipLeakage>1</PJawTipLeakage><TJawPlanePosition>431</TJawPlanePosition><PJawPlanePosition>394</PJawPlanePosition><TJawBackscatter>0</TJawBackscatter><PJawBackscatter>0</PJawBackscatter><LeafOffset>0</LeafOffset><CheckSum>6616</CheckSum></MlcGeometryData></Data></ns:XmlFileIo>"
}

fn synthetic_rpb() -> &'static str {
    "000010bc\nCommissionedReferenceDose=1\nRescaledReferenceDose=1\nNominalEnergy=6\nDepthUnit=2\nTableLength=2\nFieldSizes=30\nOffsets=0,5,10\nMaxWidening=1\nKernelLength=0\nSectionFieldSize=30\nTPRListOffset=0\n1\n0.9\nTPRListOffset=5\n0.8\n0.7\nTPRListOffset=10\n0.6\n0.5\nPrimaryX\n1\n0.9\nPrimaryY\n1\n0.9\nSecondaryX\n0.2\n0.1\nSecondaryY\n0.2\n0.1\nPrimarySecondaryRatio\n0.8\n0.7\nEndSection\n"
}
