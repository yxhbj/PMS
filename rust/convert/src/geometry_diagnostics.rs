use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::Value as JsonValue;

#[derive(Debug)]
struct WriteGeometryDiagnosticsRequest {
    dest: String,
    image_records: Vec<JsonValue>,
    plan_records: Vec<JsonValue>,
}

#[derive(Debug, Serialize)]
struct GeometryDiagnosticsRoot {
    summary: GeometryDiagnosticsSummary,
    unsupported_plans: Vec<UnsupportedPlan>,
    images: Vec<JsonValue>,
    plans: Vec<JsonValue>,
}

#[derive(Debug, Serialize)]
struct GeometryDiagnosticsSummary {
    image_count: usize,
    plan_count: usize,
    invalid_image_sets: usize,
    plans_using_dicom_image_anchor: usize,
    plans_using_plan_trial_volume_anchor: usize,
    plans_with_consistent_dose_anchor: usize,
    plans_with_anchor_point: usize,
    unsupported_plan_count: usize,
}

#[derive(Clone, Debug, Serialize)]
struct UnsupportedPlan {
    plan_name: JsonValue,
    plan_path: JsonValue,
    plan_type: JsonValue,
    unsupported_plan_type: JsonValue,
    support_reason: JsonValue,
}

#[derive(Debug, Serialize)]
struct UnsupportedPlansRoot {
    unsupported_plan_count: usize,
    plans: Vec<UnsupportedPlan>,
}

fn write_geometry_diagnostics(request: WriteGeometryDiagnosticsRequest) -> Result<(), String> {
    let mut summary = GeometryDiagnosticsSummary {
        image_count: request.image_records.len(),
        plan_count: request.plan_records.len(),
        invalid_image_sets: 0,
        plans_using_dicom_image_anchor: 0,
        plans_using_plan_trial_volume_anchor: 0,
        plans_with_consistent_dose_anchor: 0,
        plans_with_anchor_point: 0,
        unsupported_plan_count: 0,
    };

    for image in &request.image_records {
        if !json_bool(image.get("inferred_coordinate_system_valid")).unwrap_or(false) {
            summary.invalid_image_sets += 1;
        }
    }

    let mut unsupported_plans = Vec::new();
    for plan in &request.plan_records {
        let internal_anchor = plan
            .get("internal_anchor_summary")
            .and_then(|value| value.as_object());
        let anchor_mode = internal_anchor
            .and_then(|value| value.get("anchor_mode"))
            .and_then(|value| value.as_str());
        if !json_bool(plan.get("supported")).unwrap_or(true) {
            summary.unsupported_plan_count += 1;
            unsupported_plans.push(UnsupportedPlan {
                plan_name: plan.get("plan_name").cloned().unwrap_or(JsonValue::Null),
                plan_path: plan.get("plan_path").cloned().unwrap_or(JsonValue::Null),
                plan_type: plan.get("plan_type").cloned().unwrap_or(JsonValue::Null),
                unsupported_plan_type: plan
                    .get("unsupported_plan_type")
                    .cloned()
                    .unwrap_or(JsonValue::Null),
                support_reason: plan
                    .get("support_reason")
                    .cloned()
                    .unwrap_or(JsonValue::Null),
            });
        }
        if internal_anchor
            .and_then(|value| value.get("dose_anchor_consistent"))
            .and_then(|value| value.as_bool())
            .unwrap_or(false)
        {
            summary.plans_with_consistent_dose_anchor += 1;
        }
        if internal_anchor
            .and_then(|value| value.get("anchor_point"))
            .filter(|value| !value.is_null())
            .is_some()
        {
            summary.plans_with_anchor_point += 1;
        }
        match anchor_mode {
            Some("dicom_image") => summary.plans_using_dicom_image_anchor += 1,
            Some("plan_trial_volume") => summary.plans_using_plan_trial_volume_anchor += 1,
            _ => {}
        }
    }

    let dest = PathBuf::from(&request.dest);
    let out_path = dest.join("geometry_diagnostics.json");
    let root = GeometryDiagnosticsRoot {
        summary,
        unsupported_plans: unsupported_plans.clone(),
        images: request.image_records,
        plans: request.plan_records,
    };
    write_pretty_json(&out_path, &root)?;

    if !unsupported_plans.is_empty() {
        let unsupported_path = dest.join("unsupported_plan_types.json");
        write_pretty_json(
            &unsupported_path,
            &UnsupportedPlansRoot {
                unsupported_plan_count: unsupported_plans.len(),
                plans: unsupported_plans,
            },
        )?;
    }

    Ok(())
}

fn write_pretty_json<T: Serialize>(path: &PathBuf, value: &T) -> Result<(), String> {
    let file = File::create(path)
        .map_err(|error| format!("Failed to create {}: {}", path.display(), error))?;
    let writer = BufWriter::new(file);
    serde_json::to_writer_pretty(writer, value)
        .map_err(|error| format!("Failed to write {}: {}", path.display(), error))
}

fn json_bool(value: Option<&JsonValue>) -> Option<bool> {
    value.and_then(|value| value.as_bool())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn aggregates_geometry_summary_and_unsupported_plan_counts() {
        let temp_dir = std::env::temp_dir().join("pms-write-geometry-diagnostics-test");
        let _ = std::fs::create_dir_all(&temp_dir);

        write_geometry_diagnostics(WriteGeometryDiagnosticsRequest {
            dest: temp_dir.display().to_string(),
            image_records: vec![json!({"inferred_coordinate_system_valid": false})],
            plan_records: vec![json!({
                "supported": false,
                "plan_name": "P1",
                "plan_path": "X",
                "plan_type": "brachy_like",
                "unsupported_plan_type": "brachy_like_no_external_beam",
                "support_reason": "reason",
                "internal_anchor_summary": {
                    "anchor_mode": "plan_trial_volume",
                    "dose_anchor_consistent": true,
                    "anchor_point": {"name": "Iso"}
                }
            })],
        })
        .unwrap();

        let output = std::fs::read_to_string(temp_dir.join("geometry_diagnostics.json")).unwrap();
        assert!(output.contains("\"invalid_image_sets\": 1"));
        assert!(output.contains("\"unsupported_plan_count\": 1"));
        assert!(output.contains("\"plans_using_plan_trial_volume_anchor\": 1"));

        let _ = std::fs::remove_file(temp_dir.join("geometry_diagnostics.json"));
        let _ = std::fs::remove_file(temp_dir.join("unsupported_plan_types.json"));
        let _ = std::fs::remove_dir(&temp_dir);
    }
}

pub fn write_geometry_diagnostics_files(
    dest: &Path,
    image_records: Vec<JsonValue>,
    plan_records: Vec<JsonValue>,
) -> Result<(), String> {
    write_geometry_diagnostics(WriteGeometryDiagnosticsRequest {
        dest: dest.to_string_lossy().to_string(),
        image_records,
        plan_records,
    })
}
