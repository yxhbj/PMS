//! RayStation case metadata model.
//!
//! Pure typed model for a parsed RayStation backup case. These types carry no
//! SQLite, DICOM, or CLI dependency; the CLI parses SQLite/XML/payload sources
//! into them.

use crate::archive::RayStationArchiveSummary;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RayStationSqlitePatient {
    pub patient_id: String,
    pub gender: String,
    pub date_of_birth: String,
    pub body_site: String,
    pub physician: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RayStationExamination {
    pub id: Option<String>,
    pub name: String,
    pub patient_position: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RayStationRoiContour {
    pub points_mm: Vec<f64>,
    pub line_type: String,
    pub is_closed: bool,
    pub decode_mode: RayStationContourDecodeMode,
    pub source_point_count: Option<usize>,
    pub source_slot_count: Option<usize>,
    pub source_byte_len: usize,
    pub source_family_signature: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum RayStationContourDecodeMode {
    #[default]
    Unknown,
    SourcePoint3,
    CompactRectangle288,
    CompactClosedRectangle288,
    CompactExternalRectangle,
    CompactOd1dLanePolyline,
    CompactOd1dAnchorPairs,
    CompactOd1dFamilyWalk,
    CompactAltSmallLanePolyline,
    CompactAltSmallAnchorPairs,
    CompactAltSmallFamilyWalk,
    CompactAltSmallCoordishSequence,
    CompactAltSmallSparseCoordishPolygon,
    FallbackOd1dBbox,
    FallbackAltSmall0d,
}

impl RayStationContourDecodeMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            RayStationContourDecodeMode::Unknown => "unknown",
            RayStationContourDecodeMode::SourcePoint3 => "source-point3",
            RayStationContourDecodeMode::CompactRectangle288 => "compact-rectangle-288",
            RayStationContourDecodeMode::CompactClosedRectangle288 => {
                "compact-closed-rectangle-288"
            }
            RayStationContourDecodeMode::CompactExternalRectangle => "compact-external-rectangle",
            RayStationContourDecodeMode::CompactOd1dLanePolyline => "compact-od1d-lane-polyline",
            RayStationContourDecodeMode::CompactOd1dAnchorPairs => "compact-od1d-anchor-pairs",
            RayStationContourDecodeMode::CompactOd1dFamilyWalk => "compact-od1d-family-walk",
            RayStationContourDecodeMode::CompactAltSmallLanePolyline => {
                "compact-alt-small-lane-polyline"
            }
            RayStationContourDecodeMode::CompactAltSmallAnchorPairs => {
                "compact-alt-small-anchor-pairs"
            }
            RayStationContourDecodeMode::CompactAltSmallFamilyWalk => {
                "compact-alt-small-family-walk"
            }
            RayStationContourDecodeMode::CompactAltSmallCoordishSequence => {
                "compact-alt-small-coordish-sequence"
            }
            RayStationContourDecodeMode::CompactAltSmallSparseCoordishPolygon => {
                "compact-alt-small-sparse-coordish-polygon"
            }
            RayStationContourDecodeMode::FallbackOd1dBbox => "fallback-od1d-bbox",
            RayStationContourDecodeMode::FallbackAltSmall0d => "fallback-alt-small-0d",
        }
    }

    pub fn is_fallback(&self) -> bool {
        matches!(
            self,
            RayStationContourDecodeMode::FallbackOd1dBbox
                | RayStationContourDecodeMode::FallbackAltSmall0d
        )
    }
}

#[derive(Clone, Debug)]
pub struct DecodedRayStationContour {
    pub points_mm: Vec<f64>,
    pub decode_mode: RayStationContourDecodeMode,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RayStationRoi {
    pub name: String,
    pub roi_number: i64,
    pub roi_type: String,
    pub examination_reference: Option<String>,
    pub contours: Vec<RayStationRoiContour>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RayStationImageStack {
    pub examination_reference: Option<String>,
    pub modality: Option<String>,
    pub dimensions: Vec<i64>,
    pub pixel_size_mm: Vec<f64>,
    pub slice_positions_cm: Vec<f64>,
    pub imported_dicom_slice_uids: Vec<String>,
    pub slice_positions_count: usize,
    pub row_direction: Vec<f64>,
    pub column_direction: Vec<f64>,
    pub slice_direction: Vec<f64>,
    pub corner_mm: Vec<f64>,
    pub has_pixel_data_payload: bool,
    pub pixel_data_payload_size_bytes: Option<usize>,
    pub has_dicom_dataset_payload: bool,
    pub dicom_dataset_payload_size_bytes: Option<usize>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RayStationDoseDistribution {
    pub id: i64,
    pub parent_distribution_id: Option<i64>,
    pub radiation_set_id: Option<i64>,
    pub treatment_setup_id: Option<i64>,
    pub beam_id: Option<i64>,
    pub grid_id: Option<i64>,
    /// Links to a per-fraction evaluation (`RS_DoseOnExamination`).
    pub dose_on_examination_id: Option<i64>,
    /// Links to a deformable structure registration (deformed dose).
    pub deformation_registration_id: Option<i64>,
    /// Fraction number (1-based) for per-fraction delivered dose, resolved
    /// through `RS_DoseOnExamination` -> `RS_FractionEvaluation`.
    pub fraction_number: Option<i64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RayStationDoseGrid {
    pub id: i64,
    pub linked_dose_distribution_id: Option<i64>,
    pub linked_radiation_set_id: Option<i64>,
    pub dose_values_id: Option<i64>,
    pub dimensions: Vec<i64>,
    pub voxel_size_mm: Vec<f64>,
    pub corner_mm: Vec<f64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RayStationDoseValues {
    pub id: i64,
    pub linked_dose_distribution_id: Option<i64>,
    pub payload_size_bytes: usize,
    pub decoded_f64_count: usize,
    pub uses_snappy: bool,
    pub decoded_f64_values: Vec<f64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RayStationPrescription {
    pub name: String,
    pub number_of_fractions: f64,
    pub dose_value: f64,
    pub dose_volume: f64,
    pub dose_absolute_volume: f64,
    pub prescription_type: String,
    pub relative_prescription_level: f64,
    pub referenced_roi_number: Option<i64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RayStationDoseSpecificationPoint {
    pub name: String,
    pub coordinates: Vec<f64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RayStationControlPoint {
    pub segment_number: i64,
    pub relative_weight: f64,
    pub delta_gantry_angle: Option<f64>,
    pub nominal_energy: String,
    pub dose_rate: Option<f64>,
    pub collimator_angle: Option<f64>,
    pub jaw_positions: Vec<f64>,
    pub leaf_positions: Vec<f64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RayStationMlcGeometry {
    pub machine_name: String,
    pub machine_commissioning_time: String,
    pub machine_owner_declared: bool,
    pub number_of_leaf_pairs: usize,
    pub leaf_center_positions_cm: Vec<f64>,
    pub leaf_widths_cm: Vec<f64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RayStationBeamDosePoint {
    pub dose_value: f64,
    pub physical_depth: f64,
    pub radiological_depth: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RayStationBeam {
    pub name: String,
    pub description: String,
    pub modality: String,
    pub machine_reference_summary: String,
    pub machine_reference_machine_name: String,
    pub machine_reference_version_timestamp: String,
    pub machine_reference_commissioning_time: String,
    pub machine_reference_energy: String,
    pub machine_reference_identity_member_name: String,
    pub machine_reference_identity_class_name: String,
    pub machine_reference_identity_object_id: Option<i64>,
    pub beam_number: Option<i64>,
    pub monitor_units: Option<f64>,
    pub gantry_angle: Option<f64>,
    pub arc_stop_gantry_angle: Option<f64>,
    pub couch_angle: Option<f64>,
    pub collimator_angle: Option<f64>,
    pub delivery_technique: String,
    pub arc_rotation_direction: String,
    pub patient_position: String,
    pub isocenter_mm: Vec<f64>,
    pub machine_reference_payload: Vec<u8>,
    pub control_points: Vec<RayStationControlPoint>,
    pub dose_points: Vec<RayStationBeamDosePoint>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RayStationTreatmentPlan {
    pub name: String,
    pub comments: String,
    pub planned_by: String,
    pub is_backup_plan: bool,
    pub radiation_set_id: Option<i64>,
    pub dicom_plan_label: String,
    pub plan_intent: String,
    pub plan_generation_technique: String,
    pub frame_of_reference: String,
    /// Number of fractions from the plan's fractionation pattern, when the
    /// source has no dose-prescription rows.
    pub number_of_fractions: Option<f64>,
    pub prescription_source_note: Option<String>,
    pub prescriptions: Vec<RayStationPrescription>,
    pub dose_specification_points: Vec<RayStationDoseSpecificationPoint>,
    pub beams: Vec<RayStationBeam>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RayStationFrameOfReferenceRegistration {
    pub id: i64,
    pub from_frame_of_reference_uid: String,
    pub to_frame_of_reference_uid: String,
    pub rigid_transformation_matrix: Vec<f64>,
    pub registration_source_id: Option<i64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RayStationStructureRegistration {
    pub id: i64,
    pub type_id: Option<i64>,
    pub name: String,
    pub parent_registration_id: i64,
    pub from_examination_id: Option<i64>,
    pub to_examination_id: Option<i64>,
    pub rigid_transformation_matrix: Vec<f64>,
    pub has_deformation: bool,
    pub deformation_metadata_available: bool,
    pub is_approved_for_dose_accumulation: bool,
    pub deformation: Option<RayStationDeformationField>,
}

/// A decoded RayStation deformable-registration displacement field.
///
/// RayStation stores the deformation as a displacement vector at each grid
/// **node** (corner), i.e. `(NrVoxels + 1)^3` nodes, with three little-endian
/// `f64` components per node interleaved as `x,y,z`. The grid geometry
/// (`NrVoxels`, `VoxelSize`, `Corner`) is serialized on the linked
/// `RS_DoseGrid` row referenced by `ParentId_1360_*`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RayStationDeformationField {
    /// Node counts per axis: `NrVoxels + 1`.
    pub node_counts: [u32; 3],
    /// Grid voxel size in cm (RayStation serializes geometry in cm).
    pub voxel_size_cm: [f64; 3],
    /// Grid corner in cm: position of node (0,0,0).
    pub corner_cm: [f64; 3],
    /// Per-node displacement vectors in cm, node-major interleaved
    /// `x,y,z`; length = `3 * node_counts[0]*node_counts[1]*node_counts[2]`.
    pub displacements_cm: Vec<f64>,
    /// Uncompressed payload byte length declared by the `_info` metadata.
    pub declared_byte_length: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PartialRayStationCaseMetadata {
    pub patient: Option<RayStationSqlitePatient>,
    pub examinations: Vec<RayStationExamination>,
    pub image_stacks: Vec<RayStationImageStack>,
    pub rois: Vec<RayStationRoi>,
    pub dose_distributions: Vec<RayStationDoseDistribution>,
    pub dose_grids: Vec<RayStationDoseGrid>,
    pub dose_values: Vec<RayStationDoseValues>,
    pub raw_dose_value_row_count: Option<usize>,
    pub mlc_geometries: Vec<RayStationMlcGeometry>,
    pub treatment_plans: Vec<RayStationTreatmentPlan>,
    pub frame_of_reference_registrations: Vec<RayStationFrameOfReferenceRegistration>,
    pub structure_registrations: Vec<RayStationStructureRegistration>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RayStationCaseMetadata {
    pub archive: RayStationArchiveSummary,
    pub patient: Option<RayStationSqlitePatient>,
    pub examinations: Vec<RayStationExamination>,
    pub image_stacks: Vec<RayStationImageStack>,
    pub rois: Vec<RayStationRoi>,
    pub dose_distributions: Vec<RayStationDoseDistribution>,
    pub dose_grids: Vec<RayStationDoseGrid>,
    pub dose_values: Vec<RayStationDoseValues>,
    /// None means absence cannot be inferred from the parsed dose-value inventory.
    pub raw_dose_value_row_count: Option<usize>,
    pub mlc_geometries: Vec<RayStationMlcGeometry>,
    pub treatment_plans: Vec<RayStationTreatmentPlan>,
    pub frame_of_reference_registrations: Vec<RayStationFrameOfReferenceRegistration>,
    pub structure_registrations: Vec<RayStationStructureRegistration>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DicomDatasetShape {
    pub modality: String,
    pub rows: usize,
    pub columns: usize,
    pub frames: usize,
    pub samples_per_pixel: usize,
    pub bits_allocated: usize,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RayStationImagePayloadRecord {
    pub image_stack: RayStationImageStack,
    pub pixel_data_payload: Vec<u8>,
    pub dicom_dataset_payload: Vec<u8>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ResolvedRayStationImagePayload {
    pub slice_datasets: Vec<Vec<u8>>,
    pub pixel_data: Vec<u8>,
    pub shape: DicomDatasetShape,
}

impl RayStationCaseMetadata {
    pub fn patient_label(&self) -> String {
        if let Some(patient) = &self.patient {
            if !patient.patient_id.trim().is_empty() {
                return patient.patient_id.trim().to_string();
            }
        }
        if !self.archive.patient.patient_id.trim().is_empty() {
            return self.archive.patient.patient_id.trim().to_string();
        }
        if !self.archive.patient.display_name.trim().is_empty() {
            return self.archive.patient.display_name.trim().to_string();
        }
        "unknown".to_string()
    }

    pub fn plan_names(&self) -> Vec<String> {
        let plans = self
            .treatment_plans
            .iter()
            .map(|plan| plan.name.trim())
            .filter(|name| !name.is_empty())
            .map(ToOwned::to_owned)
            .collect::<Vec<_>>();
        if plans.is_empty() {
            self.archive.plan_names()
        } else {
            plans
        }
    }

    pub fn examination_names(&self) -> Vec<String> {
        self.examinations
            .iter()
            .map(|examination| examination.name.trim())
            .filter(|name| !name.is_empty())
            .map(ToOwned::to_owned)
            .collect()
    }

    pub fn image_stack_summaries(&self) -> Vec<String> {
        self.image_stacks
            .iter()
            .map(RayStationImageStack::summary_label)
            .collect()
    }

    pub fn complete_dose_grid_candidates(&self) -> Vec<&RayStationDoseGrid> {
        self.dose_grids
            .iter()
            .filter(|grid| {
                grid.dimensions.len() == 3
                    && grid.voxel_size_mm.len() == 3
                    && grid.corner_mm.len() == 3
            })
            .collect()
    }

    pub fn single_complete_dose_payload_candidate(
        &self,
    ) -> Option<(&RayStationDoseGrid, &RayStationDoseValues)> {
        let candidates = self
            .complete_dose_grid_candidates()
            .into_iter()
            .filter_map(|grid| {
                let dose_values = self.dose_values_by_id(grid.dose_values_id?)?;
                (dose_values.decoded_f64_count == dose_grid_voxel_count(grid))
                    .then_some((grid, dose_values))
            })
            .collect::<Vec<_>>();

        if candidates.len() == 1 {
            candidates.into_iter().next()
        } else {
            None
        }
    }

    /// Per-fraction delivered dose candidates for a radiation set, keyed by
    /// 1-based fraction number. These are distributions linked to a
    /// dose-on-examination row (resolving a fraction number) that carry no
    /// deformable-registration link — the raw per-fraction dose evaluated on
    /// the reference dose grid.
    pub fn per_fraction_dose_candidates(
        &self,
        radiation_set_id: i64,
    ) -> Vec<(i64, &RayStationDoseGrid, &RayStationDoseValues)> {
        let mut candidates = Vec::new();
        for distribution in self.dose_distributions.iter().filter(|distribution| {
            distribution.radiation_set_id == Some(radiation_set_id)
                && distribution.fraction_number.is_some()
                && distribution.deformation_registration_id.is_none()
        }) {
            let Some(grid) = distribution
                .grid_id
                .and_then(|grid_id| self.dose_grids.iter().find(|grid| grid.id == grid_id))
            else {
                continue;
            };
            if grid.dimensions.len() != 3
                || grid.voxel_size_mm.len() != 3
                || grid.corner_mm.len() != 3
            {
                continue;
            }
            let expected_count = dose_grid_voxel_count(grid);
            let Some(dose_values) = self.dose_values.iter().find(|value| {
                value.linked_dose_distribution_id == Some(distribution.id)
                    && value.decoded_f64_count == expected_count
            }) else {
                continue;
            };
            candidates.push((distribution.fraction_number.unwrap_or(0), grid, dose_values));
        }
        candidates.sort_by_key(|(fraction_number, _, _)| *fraction_number);
        candidates
    }

    pub fn dose_payload_candidate_for_radiation_set(
        &self,
        radiation_set_id: i64,
    ) -> Option<(&RayStationDoseGrid, &RayStationDoseValues)> {
        let distributions = self
            .dose_distributions
            .iter()
            .filter(|distribution| distribution.radiation_set_id == Some(radiation_set_id))
            .collect::<Vec<_>>();
        // Prefer the pure plan-level distribution: no per-beam link, no
        // per-fraction dose-on-examination link and no deformable-registration
        // link. Dose-tracking cases carry all of these for one radiation set,
        // and the plan-level dose is the one the writer should project.
        let preferred_distributions = if distributions.iter().any(|distribution| {
            distribution.beam_id.is_none()
                && distribution.dose_on_examination_id.is_none()
                && distribution.deformation_registration_id.is_none()
        }) {
            distributions
                .into_iter()
                .filter(|distribution| {
                    distribution.beam_id.is_none()
                        && distribution.dose_on_examination_id.is_none()
                        && distribution.deformation_registration_id.is_none()
                })
                .collect::<Vec<_>>()
        } else if distributions
            .iter()
            .any(|distribution| distribution.beam_id.is_none())
        {
            distributions
                .into_iter()
                .filter(|distribution| distribution.beam_id.is_none())
                .collect::<Vec<_>>()
        } else {
            distributions
        };

        let candidates = preferred_distributions
            .into_iter()
            .filter_map(|distribution| {
                let grid = distribution
                    .grid_id
                    .and_then(|grid_id| self.dose_grids.iter().find(|grid| grid.id == grid_id))
                    .or_else(|| {
                        self.dose_grids
                            .iter()
                            .find(|grid| grid.linked_dose_distribution_id == Some(distribution.id))
                    })?;
                if grid.dimensions.len() != 3
                    || grid.voxel_size_mm.len() != 3
                    || grid.corner_mm.len() != 3
                {
                    return None;
                }
                let expected_count = dose_grid_voxel_count(grid);
                let dose_values = self.dose_values.iter().find(|value| {
                    value.linked_dose_distribution_id == Some(distribution.id)
                        && value.decoded_f64_count == expected_count
                })?;
                Some((grid, dose_values))
            })
            .collect::<Vec<_>>();

        if candidates.len() == 1 {
            candidates.into_iter().next()
        } else {
            None
        }
    }

    pub fn dose_values_by_id(&self, id: i64) -> Option<&RayStationDoseValues> {
        self.dose_values.iter().find(|value| value.id == id)
    }

    pub fn merge(&mut self, partial: PartialRayStationCaseMetadata) {
        self.raw_dose_value_row_count = self
            .raw_dose_value_row_count
            .zip(partial.raw_dose_value_row_count)
            .and_then(|(total, count)| total.checked_add(count));
        if self.patient.is_none() {
            self.patient = partial.patient;
        }
        merge_unique(&mut self.examinations, partial.examinations);
        merge_unique(&mut self.image_stacks, partial.image_stacks);
        merge_unique(&mut self.rois, partial.rois);
        merge_unique(&mut self.dose_distributions, partial.dose_distributions);
        merge_unique(&mut self.dose_grids, partial.dose_grids);
        merge_unique(&mut self.dose_values, partial.dose_values);
        merge_unique(&mut self.mlc_geometries, partial.mlc_geometries);
        merge_unique(&mut self.treatment_plans, partial.treatment_plans);
        merge_unique(
            &mut self.frame_of_reference_registrations,
            partial.frame_of_reference_registrations,
        );
        merge_unique(
            &mut self.structure_registrations,
            partial.structure_registrations,
        );
    }
}

impl RayStationImageStack {
    fn summary_label(&self) -> String {
        if self.dimensions.is_empty() && self.pixel_size_mm.is_empty() {
            return match self.modality.as_deref() {
                Some(modality) if !modality.trim().is_empty() => {
                    format!("{} stack metadata", modality)
                }
                _ => "stack metadata".to_string(),
            };
        }

        let dims = if self.dimensions.len() >= 3 {
            format!(
                "{}x{}x{}",
                self.dimensions[0], self.dimensions[1], self.dimensions[2]
            )
        } else if self.dimensions.len() == 2 && self.slice_positions_count > 0 {
            format!(
                "{}x{}x{}",
                self.dimensions[0], self.dimensions[1], self.slice_positions_count
            )
        } else if self.dimensions.is_empty() {
            format!("{} slices", self.slice_positions_count)
        } else {
            self.dimensions
                .iter()
                .map(|value| value.to_string())
                .collect::<Vec<_>>()
                .join("x")
        };
        let spacing = if self.pixel_size_mm.is_empty() {
            "unknown spacing".to_string()
        } else {
            format!(
                "{} mm",
                self.pixel_size_mm
                    .iter()
                    .map(|value| trim_float(*value))
                    .collect::<Vec<_>>()
                    .join("/")
            )
        };
        let modality = self.modality.as_deref().unwrap_or("unknown modality");
        let origin = if self.corner_mm.len() == 3 {
            format!("; origin {} mm", format_float_vector(&self.corner_mm))
        } else {
            String::new()
        };
        let payloads = match (
            self.pixel_data_payload_size_bytes,
            self.dicom_dataset_payload_size_bytes,
        ) {
            (Some(pixel_bytes), Some(dataset_bytes)) => {
                format!("; pixel={}B dicom={}B", pixel_bytes, dataset_bytes)
            }
            (Some(pixel_bytes), None) => format!("; pixel={}B", pixel_bytes),
            (None, Some(dataset_bytes)) => format!("; dicom={}B", dataset_bytes),
            (None, None) => String::new(),
        };
        format!("{} {} ({}{}{})", modality, dims, spacing, origin, payloads)
    }
}

fn merge_unique<T>(target: &mut Vec<T>, additions: Vec<T>)
where
    T: PartialEq,
{
    for item in additions {
        if !target.contains(&item) {
            target.push(item);
        }
    }
}

pub fn dose_grid_voxel_count(grid: &RayStationDoseGrid) -> usize {
    grid.dimensions
        .iter()
        .try_fold(1usize, |product, value| {
            usize::try_from(*value)
                .ok()
                .map(|value| product.saturating_mul(value))
        })
        .unwrap_or(0)
}

pub fn trim_float(value: f64) -> String {
    let mut text = format!("{:.6}", value);
    while text.contains('.') && text.ends_with('0') {
        text.pop();
    }
    if text.ends_with('.') {
        text.pop();
    }
    text
}

pub fn format_float_vector(values: &[f64]) -> String {
    values
        .iter()
        .map(|value| trim_float(*value))
        .collect::<Vec<_>>()
        .join("/")
}
