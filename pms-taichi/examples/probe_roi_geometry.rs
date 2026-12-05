//! Developer probe: source-only projected geometry and pixel evidence.

use std::{env, fs, io, path::Path};

use pms_taichi::{
    scan_image_geometry, TaichiImageGeometryScan, TaichiModelCollectionScan, TaichiModelSelection,
    TaichiPointMarker, TaichiRoiGeometryScan,
};
use serde::Serialize;

#[derive(Serialize)]
struct PixelEvidence {
    image_uid: String,
    checksum: u64,
}

#[derive(Serialize)]
struct ProjectedContour {
    source_frame_uid: String,
    source_contour_uid: Option<String>,
    source_reference_kind: u8,
    source_point_count: usize,
    image_uid: Option<String>,
    points: Option<Vec<[f64; 3]>>,
    error: Option<String>,
}

#[derive(Serialize)]
struct ProjectedRoi {
    uid: String,
    name: String,
    offset: usize,
    contours: Vec<ProjectedContour>,
}

#[derive(Serialize)]
struct ProjectedMarker {
    source: TaichiPointMarker,
    point: Option<[f64; 3]>,
    error: Option<String>,
}

#[derive(Serialize)]
struct Report {
    image_geometry: TaichiImageGeometryScan,
    image_pixels: Vec<PixelEvidence>,
    rois: Vec<ProjectedRoi>,
    markers: Vec<ProjectedMarker>,
    model_collections: TaichiModelCollectionScan,
    selection: TaichiModelSelection,
}

fn report(
    root: &Path,
    geometry: TaichiImageGeometryScan,
    rois: TaichiRoiGeometryScan,
    models: TaichiModelCollectionScan,
    model_uid: &str,
) -> Result<Report, Box<dyn std::error::Error>> {
    let selection = models
        .select(model_uid, &rois, &geometry)
        .map_err(|error| {
            format!(
                "{error}; model diagnostics: {:?}",
                models.rejected_candidates
            )
        })?;
    if geometry.truncated
        || !geometry.rejected_candidates.is_empty()
        || rois.truncated
        || !rois.rejected_candidates.is_empty()
    {
        return Err(format!(
            "Incomplete source discovery: image diagnostics {:?}; ROI diagnostics {:?}; truncated={}/{}",
            geometry.rejected_candidates, rois.rejected_candidates, geometry.truncated, rois.truncated
        ).into());
    }
    let mut image_pixels = Vec::new();
    let mut paths = fs::read_dir(root)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<Vec<_>, _>>()?;
    paths.sort();
    let mut seen = std::collections::HashSet::new();
    for image in &geometry.images {
        // Reject duplicate identities instead of letting later joins choose one.
        geometry.image(&image.uid)?;
    }
    for path in paths {
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let name = name.to_ascii_lowercase();
        if !name.starts_with("patientimage-") || !name.ends_with(".img") {
            continue;
        }
        let bytes =
            fs::read(&path).map_err(|error| format!("Cannot read {}: {error}", path.display()))?;
        let block = pms_taichi::container::parse_block_bytes(&bytes)
            .map_err(|error| format!("Invalid image container {}: {error}", path.display()))?;
        let image = geometry
            .image(&block.block_name)
            .map_err(|error| format!("Image identity in {}: {error}", path.display()))?;
        if !seen.insert(image.uid.clone()) {
            return Err(format!(
                "Duplicate image block identity {} in {}",
                image.uid,
                path.display()
            )
            .into());
        }
        let decoded = pms_taichi::decode_image_payload(block.payload_bytes(&bytes))
            .map_err(|error| format!("Invalid image payload {}: {error}", path.display()))?;
        if decoded.columns != Some(image.dimensions[0] as usize)
            || decoded.rows != Some(image.dimensions[1] as usize)
        {
            return Err(
                format!("Image dimensions differ from metadata: {}", path.display()).into(),
            );
        }
        image_pixels.push(PixelEvidence {
            image_uid: image.uid.clone(),
            checksum: decoded.pixel_checksum(),
        });
    }
    if let Some(image) = geometry
        .images
        .iter()
        .find(|image| !seen.contains(&image.uid))
    {
        return Err(format!("Missing image block for source metadata {}", image.uid).into());
    }
    let rois = rois
        .rois
        .into_iter()
        .map(|roi| ProjectedRoi {
            uid: roi.uid,
            name: roi.name,
            offset: roi.offset,
            contours: roi
                .contours
                .into_iter()
                .map(|contour| {
                    let projection = geometry.project_contour(&contour).and_then(|points| {
                        Ok((
                            geometry.frame(&contour.primary_uid)?.image_uid.clone(),
                            points,
                        ))
                    });
                    let (image_uid, points, error) = match projection {
                        Ok((uid, points)) => (Some(uid), Some(points), None),
                        Err(error) => (None, None, Some(error)),
                    };
                    ProjectedContour {
                        source_frame_uid: contour.primary_uid,
                        source_contour_uid: contour.secondary_uid,
                        source_reference_kind: contour.reference_kind,
                        source_point_count: contour.points.len(),
                        image_uid,
                        points,
                        error,
                    }
                })
                .collect(),
        })
        .collect();
    let markers = models
        .models
        .iter()
        .flat_map(|model| model.markers.iter())
        .map(|marker| {
            let (point, error) = match geometry.project_marker(marker) {
                Ok(point) => (Some(point), None),
                Err(error) => (None, Some(error)),
            };
            ProjectedMarker {
                source: marker.clone(),
                point,
                error,
            }
        })
        .collect();
    Ok(Report {
        image_geometry: geometry,
        image_pixels,
        rois,
        markers,
        model_collections: models,
        selection,
    })
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args_os().skip(1);
    let path = args
        .next()
        .ok_or("Usage: probe_roi_geometry <PatientData.dat> --model-uid <source UID>")?;
    if args.next().as_deref() != Some(std::ffi::OsStr::new("--model-uid")) {
        return Err("An explicit --model-uid is required; use __taichi_probe_archive --patient-data to list source models".into());
    }
    let uid = args.next().ok_or("Missing --model-uid value")?;
    let uid = uid.to_str().ok_or("Model UID is not UTF-8")?;
    if args.next().is_some() {
        return Err("Usage: probe_roi_geometry <PatientData.dat> --model-uid <source UID>".into());
    }
    let path = Path::new(&path);
    let bytes = fs::read(path)?;
    let block = pms_taichi::container::parse_block_bytes(&bytes)?;
    let data = pms_taichi::decompress_payload(block.payload_bytes(&bytes))?;
    let geometry = scan_image_geometry(&data);
    let rois = pms_taichi::scan_roi_geometry(&data);
    let models = pms_taichi::scan_model_collections(&data, &rois, &geometry);
    let report = report(
        path.parent().ok_or("Source file has no parent directory")?,
        geometry,
        rois,
        models,
        uid,
    )?;
    serde_json::to_writer(io::stdout().lock(), &report)?;
    Ok(())
}
