//! Source-only counted beam geometry; never reads an official export.

use std::{env, fs, io, path::Path};

use pms_taichi::{
    TaichiArcGeometry, TaichiBeamCollectionScan, TaichiMetersetProjection, TaichiPlanMetadataScan,
};
use serde::Serialize;

#[derive(Serialize)]
struct ProjectedBeam {
    uid: String,
    isocenter_mm: [f64; 3],
    control_points: Vec<TaichiArcGeometry>,
    auxiliary_result_points_mm: Vec<[f64; 3]>,
}

#[derive(Serialize)]
struct ProjectedCollection {
    offset: usize,
    beams: Vec<ProjectedBeam>,
}

#[derive(Serialize)]
struct Report {
    #[serde(flatten)]
    scan: TaichiBeamCollectionScan,
    projected_collections: Vec<ProjectedCollection>,
    plan_metadata: TaichiPlanMetadataScan,
    meterset_probe: Option<MetersetProbe>,
    model_list: pms_taichi::TaichiModelList,
}

#[derive(Serialize)]
struct MetersetBeam {
    uid: String,
    projection: TaichiMetersetProjection,
    auxiliary_doses_1e4_gy: Vec<u64>,
}

#[derive(Serialize)]
struct MetersetCollection {
    offset: usize,
    plan_offset: usize,
    delivery_offset: usize,
    prescription_cgy: f64,
    fractions: u32,
    session_dose_cgy: f64,
    packet_uid: String,
    beams: Vec<MetersetBeam>,
}

#[derive(Serialize)]
struct MetersetProbe {
    clinical_fraction_link_verified: bool,
    collections: Vec<MetersetCollection>,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = env::args().skip(1).collect::<Vec<_>>();
    if args.len() != 1 {
        return Err("Usage: probe_beam_geometry <TaiChi patient directory>; session doses now come from each plan's own prescription and counted fraction field".into());
    }
    let path = Path::new(&args[0]).join("PatientData.dat");
    let bytes = fs::read(&path)?;
    let block = pms_taichi::container::parse_block_bytes(&bytes)?;
    if block.version != "6.30.4981" {
        return Err(format!("Unverified TaiChi arc container version {}", block.version).into());
    }
    let data = pms_taichi::decompress_payload(block.payload_bytes(&bytes))?;
    let scan = pms_taichi::scan_beam_collections(&data);
    if scan.truncated || !scan.rejected_candidates.is_empty() || scan.collections.is_empty() {
        return Err(format!(
            "Incomplete source beam discovery: {:?}",
            scan.rejected_candidates
        )
        .into());
    }
    let plan_metadata = pms_taichi::scan_plan_metadata(&data, &scan.collections);
    if plan_metadata.truncated
        || !plan_metadata.rejected_candidates.is_empty()
        || plan_metadata.plans.len() != scan.collections.len()
    {
        return Err(format!(
            "Incomplete source plan metadata: {:?}",
            plan_metadata.rejected_candidates
        )
        .into());
    }
    let meterset_probe = {
        let collections = scan
            .collections
            .iter()
            .map(|collection| {
                let matching = plan_metadata
                    .plans
                    .iter()
                    .filter(|p| p.beam_collection_offset == collection.offset)
                    .collect::<Vec<_>>();
                if matching.len() != 1 {
                    return Err("No unique source plan for meterset projection".to_string());
                }
                let delivery = plan_metadata
                    .deliveries
                    .iter()
                    .find(|d| d.offset == collection.end_offset)
                    .ok_or("Missing same-plan delivery tail")?;
                let session_dose_cgy = matching[0].session_dose_cgy(collection, delivery)?;
                let beams = collection
                    .beams
                    .iter()
                    .map(|beam| {
                        Ok(MetersetBeam {
                            uid: beam.uid.clone(),
                            projection: beam.project_meterset(session_dose_cgy)?,
                            auxiliary_doses_1e4_gy: beam
                                .auxiliary_result_points
                                .iter()
                                .map(|p| p.project_dose_1e4_gy(session_dose_cgy))
                                .collect::<Result<Vec<_>, _>>()?,
                        })
                    })
                    .collect::<Result<Vec<_>, String>>()?;
                Ok(MetersetCollection {
                    offset: collection.offset,
                    plan_offset: matching[0].offset,
                    delivery_offset: delivery.offset,
                    prescription_cgy: f64::from(matching[0].dose_value),
                    fractions: delivery.fractions,
                    session_dose_cgy,
                    packet_uid: delivery.packet_uid.clone(),
                    beams,
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        Some(MetersetProbe {
            clinical_fraction_link_verified: true,
            collections,
        })
    };
    let images = pms_taichi::scan_image_geometry(&data);
    if images.truncated || !images.rejected_candidates.is_empty() {
        return Err("Incomplete source image geometry for beam projection".into());
    }
    let rois = pms_taichi::scan_roi_geometry(&data);
    let audit = pms_taichi::parse_graph_audit(&data)?;
    let model_list =
        pms_taichi::parse_model_list_at(&data, audit.patient_record.end_offset, &rois, &images)?;
    let image_list = pms_taichi::parse_image_list_at(&data, model_list.end_offset)?;
    image_list.validate_models(&model_list, &images)?;
    if model_list.models.len() != scan.collections.len() {
        return Err("Counted model list and discovered beam collections differ".into());
    }
    let mut projected_collections = Vec::new();
    for collection in &scan.collections {
        model_list.envelope_for_collection(collection.offset)?;
        let mut beams = Vec::new();
        for beam in &collection.beams {
            let first = beam
                .image_results
                .first()
                .ok_or("No source beam result images")?;
            let isocenter_mm =
                images.project_source_point(&first.image_uid, beam.source_isocenter)?;
            for image in &beam.image_results {
                let candidate =
                    images.project_source_point(&image.image_uid, beam.source_isocenter)?;
                if candidate
                    .iter()
                    .zip(isocenter_mm)
                    .any(|(a, b)| (a - b).abs() > 0.0001)
                {
                    return Err(format!(
                        "Inconsistent source isocenter transform for {}",
                        beam.uid
                    )
                    .into());
                }
            }
            beams.push(ProjectedBeam {
                uid: beam.uid.clone(),
                isocenter_mm,
                control_points: beam
                    .control_points
                    .iter()
                    .map(|cp| cp.project_hfs_geometry())
                    .collect::<Result<Vec<_>, _>>()?,
                auxiliary_result_points_mm: beam
                    .auxiliary_result_points
                    .iter()
                    .map(|p| images.project_source_point(&first.image_uid, p.source_point))
                    .collect::<Result<Vec<_>, _>>()?,
            });
        }
        projected_collections.push(ProjectedCollection {
            offset: collection.offset,
            beams,
        });
    }
    serde_json::to_writer_pretty(
        io::stdout().lock(),
        &Report {
            scan,
            projected_collections,
            plan_metadata,
            meterset_probe,
            model_list,
        },
    )?;
    Ok(())
}
