//! Other-TPS conversion orchestration (RayStation, Monaco, TOMO, Eclipse,
//! TaiChiPro, VenusX). Pinnacle conversion lives in `pms-pinnacle` and is not
//! part of this crate.
//!
//! Migrated as-is from the proprietary PMS codebase; these pre-existing
//! stylistic lints are preserved to avoid altering the original logic.
#![allow(
    clippy::cloned_ref_to_slice_refs,
    clippy::collapsible_if,
    clippy::collapsible_str_replace,
    clippy::excessive_precision,
    clippy::field_reassign_with_default,
    clippy::get_first,
    clippy::items_after_test_module,
    clippy::manual_contains,
    clippy::manual_inspect,
    clippy::manual_range_contains,
    clippy::needless_lifetimes,
    clippy::needless_range_loop,
    clippy::nonminimal_bool,
    clippy::obfuscated_if_else,
    clippy::redundant_closure,
    clippy::too_many_arguments,
    clippy::type_complexity,
    clippy::unnecessary_map_or
)]

use std::fmt;
use std::path::{Path, PathBuf};

pub mod conversion_outcome;
pub mod dose;
pub mod eclipse_archive;
pub mod eclipse_dose_export;
pub mod eclipse_export;
pub mod eclipse_plan_export;
pub mod export_context;
pub mod export_model;
pub mod geometry_diagnostics;
pub mod monaco_archive;
pub mod options;
pub mod output_dir;
pub mod points;
pub mod process_cleanup;
pub mod raystation_deformation_export;
pub mod raystation_image;
pub mod raystation_registration_export;
pub mod raystation_rtstruct_export;
pub mod rtstruct_match;
pub mod stage_profile;
pub mod taichi_archive;
pub mod taichi_model_export;
pub mod taichi_plan_export;
pub mod tomo_archive;
pub mod uids;
pub mod venusx_archive;
mod venusx_plan_export;

pub use dose::{export_preordered_rtdose_f64, export_source_scaled_rtdose_u32};
pub use export_context::{
    describe_raystation_plan_dose_selection, prepare_raystation_dose_values_for_dicom,
    raystation_plan_export_uids, raystation_rtstruct_blockers, write_raystation_export_summary,
    RayStationImageContext, RayStationPatientContext, RayStationPlanContext,
};
pub use export_model::{
    ExportBeamInput, ExportCaseContext, ExportCaseImage, ExportCasePlan, ExportControlPointInput,
    ExportDoseGridInput, ExportImageInput, ExportImageLookupEntry, ExportImageSliceRef,
    ExportMachineInput, ExportMachineLeafPair, ExportMachinePhotonEnergy, ExportManifest,
    ExportManifestImage, ExportManifestPlan, ExportPlanInput, ExportPrescriptionInput,
    ExportTrialInput,
};
pub use geometry_diagnostics::write_geometry_diagnostics_files;
pub use options::{
    has_help_flag, parse_export_options, CoordinateStrategy, ExportOptions, ExportSelection,
    ImageExportStrategy, RtDoseExportMode, USAGE,
};
pub use points::{convert_points_json, ConvertPointsRequest};
pub use raystation_deformation_export::{
    build_neutral_dvf_artifact, write_neutral_dvf_artifact, NeutralDvfArtifact,
    NEUTRAL_DVF_SCHEMA_VERSION,
};
pub use raystation_registration_export::{
    build_raystation_spatial_registration_export_plan, RayStationSpatialRegistrationExportPlan,
    RayStationSpatialRegistrationExportRequest,
};
pub use rtstruct_match::{
    match_curve_job, match_point_job, CurveJob, CurveMatchRequest, CurveMatchResult, PointJob,
    PointMatchRequest, PointMatchResult,
};
pub use uids::{
    generate_deterministic_uid, generate_plan_uids, generate_plan_uids_from_fields,
    generate_plan_uids_from_fields_with_struct_entropy, GeneratePlanUidsRequest,
    GeneratePlanUidsResponse,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TpsKind {
    RayStation,
    Monaco,
    Tomo,
    Eclipse,
    TaiChi,
    Venusx,
}

impl TpsKind {
    pub fn key(self) -> &'static str {
        match self {
            Self::RayStation => "raystation",
            Self::Monaco => "monaco",
            Self::Tomo => "tomo",
            Self::Eclipse => "eclipse",
            Self::TaiChi => "taichi",
            Self::Venusx => "venusx",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::RayStation => "RayStation",
            Self::Monaco => "Monaco",
            Self::Tomo => "TOMO",
            Self::Eclipse => "Eclipse",
            Self::TaiChi => "TaiChiPro",
            Self::Venusx => "VenusX",
        }
    }

    pub fn probe_command(self) -> Option<&'static str> {
        match self {
            Self::Monaco => Some("__monaco_probe_archive"),
            Self::Tomo => Some("__tomo_probe_archive"),
            Self::TaiChi => Some("__taichi_probe_archive"),
            Self::Venusx => Some("__venusx_probe_archive"),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConversionRoute {
    RayStation,
    Monaco,
    Tomo,
    Eclipse,
    TaiChi,
    Venusx,
}

impl ConversionRoute {
    pub fn key(self) -> &'static str {
        match self {
            Self::RayStation => "raystation",
            Self::Monaco => "monaco",
            Self::Tomo => "tomo",
            Self::Eclipse => "eclipse",
            Self::TaiChi => "taichi",
            Self::Venusx => "venusx",
        }
    }
}

impl From<TpsKind> for ConversionRoute {
    fn from(kind: TpsKind) -> Self {
        match kind {
            TpsKind::RayStation => Self::RayStation,
            TpsKind::Monaco => Self::Monaco,
            TpsKind::Tomo => Self::Tomo,
            TpsKind::Eclipse => Self::Eclipse,
            TpsKind::TaiChi => Self::TaiChi,
            TpsKind::Venusx => Self::Venusx,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConversionInputKind {
    PatientDirectory,
    Archive,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RayStationSignals {
    pub archive_type_is_patient: bool,
    pub has_readable_sqlite_payload: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EclipseSignals {
    pub ct_export_ready: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InventorySignals {
    pub has_patient_inventory: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConversionSignals {
    pub raystation: Option<RayStationSignals>,
    pub eclipse: Option<EclipseSignals>,
    pub monaco: Option<InventorySignals>,
    pub tomo: Option<InventorySignals>,
    pub venusx: Option<InventorySignals>,
}

impl ConversionSignals {
    pub fn raystation(archive_type_is_patient: bool, has_readable_sqlite_payload: bool) -> Self {
        Self {
            raystation: Some(RayStationSignals {
                archive_type_is_patient,
                has_readable_sqlite_payload,
            }),
            ..Self::default()
        }
    }

    pub fn eclipse(ct_export_ready: bool) -> Self {
        Self {
            eclipse: Some(EclipseSignals { ct_export_ready }),
            ..Self::default()
        }
    }

    pub fn monaco(has_patient_inventory: bool) -> Self {
        Self {
            monaco: Some(InventorySignals {
                has_patient_inventory,
            }),
            ..Self::default()
        }
    }

    pub fn tomo(has_patient_inventory: bool) -> Self {
        Self {
            tomo: Some(InventorySignals {
                has_patient_inventory,
            }),
            ..Self::default()
        }
    }

    pub fn venusx(has_patient_inventory: bool) -> Self {
        Self {
            venusx: Some(InventorySignals {
                has_patient_inventory,
            }),
            ..Self::default()
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConversionInput {
    PatientDirectory {
        path: PathBuf,
    },
    Archive {
        path: PathBuf,
        signals: ConversionSignals,
    },
}

impl ConversionInput {
    pub fn patient_directory(path: impl Into<PathBuf>) -> Self {
        Self::PatientDirectory { path: path.into() }
    }

    pub fn archive(path: impl Into<PathBuf>, signals: ConversionSignals) -> Self {
        Self::Archive {
            path: path.into(),
            signals,
        }
    }

    pub fn path(&self) -> &Path {
        match self {
            Self::PatientDirectory { path } | Self::Archive { path, .. } => path,
        }
    }

    pub fn kind(&self) -> ConversionInputKind {
        match self {
            Self::PatientDirectory { .. } => ConversionInputKind::PatientDirectory,
            Self::Archive { .. } => ConversionInputKind::Archive,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConversionCapabilities {
    pub path: PathBuf,
    pub input_kind: ConversionInputKind,
    pub kind: TpsKind,
    pub supported_export: bool,
}

impl ConversionCapabilities {
    pub fn route(&self) -> ConversionRoute {
        self.kind.into()
    }

    pub fn supports_export(&self) -> bool {
        self.supported_export
    }

    pub fn require_export(&self) -> Result<(), ConversionClassificationError> {
        if self.supported_export {
            return Ok(());
        }

        Err(ConversionClassificationError::NotConvertible {
            kind: self.kind,
            path: self.path.clone(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConversionClassificationError {
    UnsupportedPatientDirectory { path: PathBuf },
    UnsupportedArchive { path: PathBuf },
    NotConvertible { kind: TpsKind, path: PathBuf },
}

impl fmt::Display for ConversionClassificationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedPatientDirectory { path } => write!(
                formatter,
                "Unable to detect TPS for patient directory {}; expected a recognized patient layout.",
                path.display()
            ),
            Self::UnsupportedArchive { path } => write!(
                formatter,
                "Unable to detect TPS for archive {}; expected a recognized archive layout.",
                path.display()
            ),
            Self::NotConvertible { kind, path } => match kind {
                TpsKind::RayStation => write!(
                    formatter,
                    "RayStation archive {} is not a convertible patient backup; expected ArchiveType=Patient and at least one SQLite3 payload.",
                    path.display()
                ),
                TpsKind::Eclipse => write!(
                    formatter,
                    "Eclipse source {} is missing typed CT records or a readable FileData root.",
                    path.display()
                ),
                TpsKind::Monaco => write!(
                    formatter,
                    "Monaco source {} has no parsed patient inventory.",
                    path.display()
                ),
                TpsKind::Tomo => write!(
                    formatter,
                    "TOMO source {} has no parsed patient inventory.",
                    path.display()
                ),
                TpsKind::TaiChi => write!(
                    formatter,
                    "TaiChi source {} requires a complete patient directory and explicit source model selection.",
                    path.display()
                ),
                TpsKind::Venusx => write!(
                    formatter,
                    "VenusX source {} requires a backup-bound read-only venusx_sql_snapshot.json and its binary payloads; a .bak inventory is not clinical conversion.",
                    path.display()
                ),
            },
        }
    }
}

impl std::error::Error for ConversionClassificationError {}

pub fn classify_conversion_input(
    input: &ConversionInput,
) -> Result<ConversionCapabilities, ConversionClassificationError> {
    let (kind, supported_export) = match input {
        ConversionInput::PatientDirectory { .. } => {
            if pms_taichi::detect_patient_directory(input.path()).is_candidate {
                (TpsKind::TaiChi, true)
            } else {
                return Err(ConversionClassificationError::UnsupportedPatientDirectory {
                    path: input.path().to_path_buf(),
                });
            }
        }
        ConversionInput::Archive { signals, .. } => {
            if let Some(raystation) = &signals.raystation {
                (
                    TpsKind::RayStation,
                    raystation.archive_type_is_patient && raystation.has_readable_sqlite_payload,
                )
            } else if let Some(eclipse) = &signals.eclipse {
                (TpsKind::Eclipse, eclipse.ct_export_ready)
            } else if let Some(monaco) = &signals.monaco {
                (TpsKind::Monaco, monaco.has_patient_inventory)
            } else if let Some(tomo) = &signals.tomo {
                (TpsKind::Tomo, tomo.has_patient_inventory)
            } else if let Some(venusx) = &signals.venusx {
                (TpsKind::Venusx, venusx.has_patient_inventory)
            } else {
                return Err(ConversionClassificationError::UnsupportedArchive {
                    path: input.path().to_path_buf(),
                });
            }
        }
    };

    Ok(ConversionCapabilities {
        path: input.path().to_path_buf(),
        input_kind: input.kind(),
        kind,
        supported_export,
    })
}
