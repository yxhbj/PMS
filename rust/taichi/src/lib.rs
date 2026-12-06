//! TaiChiPro source boundary.
//!
//! TaiChiPro writes one patient folder containing `PatientHeader.dat`,
//! `PatientData.dat`, `PatientImage-*.img` blocks and `PatientPacket-*.pkt`
//! dose-grid packets. Every
//! file is a UTF-16 little-endian header followed by one binary payload:
//!
//! ```text
//! \u{feff}<Version: 6.30.4981 >\r\n
//! [patient lines ...]
//! <DataBlock>\r\n
//! <block name or "Empty">\r\n
//! <format marker> <payload bytes> <content checksum>\r\n
//! <payload bytes>
//! <\DataBlock>\r\n
//! ```
//!
//! A payload is a four-byte prefix followed by a zstd frame. An image payload
//! decompresses to a 42-byte header and two `rows * columns` int16 arrays; the
//! second array is the axial image in Hounsfield units, stored bottom-up.
//!
//! This crate recognizes that layout, inventories it, and decodes image blocks.
//! `PatientData.dat` is a compressed vendor object graph. String discovery and
//! nonempty ROI geometry, image metadata, slice-frame links and point markers
//! are decoded. Observed square/isotropic axial geometry can be projected using
//! source fields alone. Observed model collections expose explicit image/volume
//! and counted control-ROI membership, with context-specific ROI properties,
//! for UID-selected diagnostics and research CT/RTSTRUCT writing in the
//! `convert` crate. A counted audit prefix exposes historical events and patient
//! save evidence, not current model approval. Source study/series/frame identities
//! and series plane bounds are decoded. Counted arc collections expose source
//! control points and HFS geometry. Sequential plan metadata and counted beam
//! tails establish same-plan fraction, packet and image links for meterset,
//! point-dose and version-scoped Gy-grid projections. Raw packet decoding alone
//! is uncalibrated. Counted document/display settings are parsed through EOF;
//! their saved current-model text is not promoted to clinical model selection.
//! A sequential counted model list links each grid/plan/beam/delivery/ROI
//! envelope from the audit patient boundary without forward searching.
//! Counted complete image/series records continue from that boundary through
//! document settings to EOF, retaining unresolved fields without tag inference.
//! Source machine geometry is not yet reconstructed. Automatic
//! active-model selection and production clinical conversion remain disabled.

use std::fs;
use std::path::{Path, PathBuf};

pub mod beam;
pub mod container;
pub mod document_settings;
pub mod graph_audit;
pub mod image;
pub mod image_geometry;
pub mod image_list;
pub mod inventory;
pub mod model_collections;
pub mod model_controls;
pub mod model_list;
pub mod packet;
pub mod patient_data;
pub mod plan;
pub mod roi_geometry;
pub mod roi_properties;
mod serialization;
pub mod series;

pub use beam::{
    parse_beam_collection_at, scan_beam_collections, TaichiArcBeam, TaichiArcControlPoint,
    TaichiArcGeometry, TaichiBeamCollection, TaichiBeamCollectionScan, TaichiMetersetProjection,
};
pub use container::{
    decompress_payload, parse_block, TaichiBlock, TaichiCompression, TAICHI_HEADER_ENCODING,
};
pub use document_settings::{
    parse_document_settings, parse_document_settings_at, TaichiDocumentSettings,
    TaichiSettingEntry, TaichiSettingValue,
};
pub use graph_audit::{
    parse_graph_audit, TaichiAuditEvent, TaichiGraphAudit, TaichiPatientRecord,
    TaichiPatientSaveEvidence,
};
pub use image::{decode_image_payload, TaichiImageBlock, IMAGE_HEADER_BYTES};
pub use image_geometry::{
    parse_image_geometry_record_at, scan_image_geometry, TaichiImageFrame, TaichiImageGeometry,
    TaichiImageGeometryRecord, TaichiImageGeometryScan, TaichiPointMarker,
};
pub use image_list::{
    parse_image_list_at, TaichiImageList, TaichiImageProperties, TaichiImageRecord,
    TaichiImageSeries, TaichiImageValues,
};
pub use inventory::{
    probe_patient_directory, probe_patient_directory_with_options, probe_root,
    probe_root_with_options, TaiChiBlockKind, TaichiBlockEntry, TaichiImageSummary,
    TaichiInventory, TaichiPatientData, TaichiProbe, TaichiProbeOptions,
};
pub use model_collections::{
    parse_model_collection_at, scan_model_collections, TaichiModelCollection,
    TaichiModelCollectionScan, TaichiModelSelection, TaichiModelVolume,
};
pub use model_list::{parse_model_list_at, TaichiModelEnvelope, TaichiModelList};
pub use patient_data::{
    scan_patient_data, TaichiPatientDataScan, TaichiPatientDataString, TaichiStringKind,
};
pub use plan::{
    parse_plan_delivery_at, parse_plan_metadata_at, scan_plan_metadata, TaichiPlanConstraint,
    TaichiPlanConstraintEntry, TaichiPlanDelivery, TaichiPlanMetadata, TaichiPlanMetadataScan,
};
pub use roi_geometry::{
    parse_roi_geometry_at, scan_roi_geometry, TaichiRoiGeometry, TaichiRoiGeometryInventory,
    TaichiRoiGeometryScan, TaichiSourceContour,
};
pub use series::{
    parse_graph_identity, parse_series_metadata_at, parse_series_patient_at,
    parse_series_patient_before, scan_series_metadata, TaichiGraphIdentity, TaichiSeriesMetadata,
    TaichiSeriesPatient, TaichiSeriesScan,
};

/// A TaiChiPro source path supplied by a caller.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TaichiInput {
    path: PathBuf,
}

impl TaichiInput {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Why a folder was or was not accepted as a TaiChiPro patient directory.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TaichiCandidateReport {
    pub is_candidate: bool,
    pub reasons: Vec<String>,
}

/// Recognizes a TaiChiPro patient directory without reading payloads.
pub fn detect_patient_directory(path: &Path) -> TaichiCandidateReport {
    let mut report = TaichiCandidateReport::default();
    if !path.is_dir() {
        return report;
    }
    let mut has_header = false;
    let mut has_data = false;
    let mut image_count = 0usize;
    if let Ok(entries) = fs::read_dir(path) {
        for entry in entries.filter_map(Result::ok) {
            let name = entry.file_name().to_string_lossy().to_string();
            let lower = name.to_ascii_lowercase();
            if lower == "patientheader.dat" {
                has_header = true;
            } else if lower == "patientdata.dat" {
                has_data = true;
            } else if lower.starts_with("patientimage-") && lower.ends_with(".img") {
                image_count += 1;
            }
        }
    }
    if has_data && has_header {
        report
            .reasons
            .push("TaiChiPro patient layout detected".to_string());
    }
    if image_count > 0 {
        report
            .reasons
            .push(format!("{image_count} PatientImage block(s) found"));
    }
    report.is_candidate = has_data && has_header;
    report
}

/// Returns true when the path holds a TaiChiPro patient directory.
pub fn is_patient_directory(path: &Path) -> bool {
    detect_patient_directory(path).is_candidate
}
