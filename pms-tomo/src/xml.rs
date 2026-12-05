//! TOMO patient / plan / machine / ROI-curve XML parsing.

use std::collections::BTreeSet;

use crate::inventory::{
    TomoDeliveryPlanSummary, TomoImageSummary, TomoMachineSummary, TomoPatientSummary,
    TomoPlanSummary, TomoPrescriptionSummary, TomoRoiContourSummary, TomoRoiCurveFileSummary,
    TomoRoiSummary, TomoStructureSetSummary,
};

pub fn parse_patient_summary(text: &str) -> Result<TomoPatientSummary, String> {
    let document = roxmltree::Document::parse(text)
        .map_err(|error| format!("Failed to parse TOMO patient XML: {}", error))?;

    Ok(TomoPatientSummary {
        patient_name: first_text(&document, "patientName"),
        patient_id: first_text(&document, "patientID"),
        birth_date: first_text(&document, "patientBirthDate"),
        gender: first_text(&document, "patientGender"),
        last_archive_date: child_text_under_first(&document, "lastArchiveTimestamp", "date"),
        last_archive_time: child_text_under_first(&document, "lastArchiveTimestamp", "time"),
        last_archive_user: first_text(&document, "lastArchiveUserName"),
        last_archive_hostname: first_text(&document, "lastArchiveHostname"),
        disease_names: unique_texts(&document, "diseaseName", 12),
        structure_set_labels: unique_texts(&document, "structureSetLabel", 24),
        plan_labels: unique_texts(&document, "planLabel", 24),
        image_types: unique_texts(&document, "imageType", 24),
        roi_name_sample: unique_texts(&document, "name", 32),
        full_image_data_count: count_tag(&document, "fullImageDataArray"),
        full_delivery_plan_data_count: count_tag(&document, "fullDeliveryPlanDataArray"),
        full_plan_data_count: count_tag(&document, "fullPlanDataArray"),
        full_structure_set_data_count: count_tag(&document, "fullStructureSetDataArray"),
        binary_image_file_ref_count: count_tag(&document, "binaryFileName"),
        binary_dose_file_ref_count: count_tag(&document, "binaryFileNameArray"),
        structure_sets: parse_structure_sets(&document),
        images: parse_full_image_data_arrays(&document),
        plans: parse_plans(&document),
        dose_volumes: parse_dose_volumes(&document),
        delivery_plans: parse_delivery_plans(&document),
    })
}

pub fn parse_structure_sets(document: &roxmltree::Document<'_>) -> Vec<TomoStructureSetSummary> {
    document
        .descendants()
        .filter(|node| node.has_tag_name("structureSet"))
        .map(|node| {
            let rois = node
                .descendants()
                .filter(|child| {
                    child.has_tag_name("roiList")
                        && first_child_element_name(child) == Some("dbInfo")
                })
                .map(parse_roi_summary)
                .collect::<Vec<_>>();
            TomoStructureSetSummary {
                database_uid: db_uid(node),
                label: child_text(node, "structureSetLabel"),
                associated_image_uid: child_text(node, "associatedImage"),
                dicom_ref_struct_set_uid: child_text(node, "dicomRefStructSetUID"),
                roi_count: rois.len(),
                rois,
            }
        })
        .collect()
}

pub fn parse_roi_summary(node: roxmltree::Node<'_, '_>) -> TomoRoiSummary {
    let database_uid = db_uid(node);
    TomoRoiSummary {
        curve_file_name: if database_uid.is_empty() {
            String::new()
        } else {
            format!("{}_set.xml", database_uid)
        },
        database_uid,
        structure_number: child_text(node, "structureNumber")
            .parse::<usize>()
            .unwrap_or_default(),
        interpreted_type: child_text(node, "interpretedType"),
        name: child_text(node, "name"),
        color_rgb: child_node(node, "color").map(|color| {
            [
                child_text(color, "red").parse::<i32>().unwrap_or_default(),
                child_text(color, "green")
                    .parse::<i32>()
                    .unwrap_or_default(),
                child_text(color, "blue").parse::<i32>().unwrap_or_default(),
            ]
        }),
        physical_volume_cc: child_text(node, "physicalVolume").parse::<f64>().ok(),
    }
}

pub fn parse_full_image_data_arrays(document: &roxmltree::Document<'_>) -> Vec<TomoImageSummary> {
    document
        .descendants()
        .filter(|node| {
            node.has_tag_name("fullImageDataArray") && child_node(*node, "image").is_some()
        })
        .filter_map(|node| child_node(node, "image").map(parse_image_summary))
        .collect()
}

pub fn parse_dose_volumes(document: &roxmltree::Document<'_>) -> Vec<TomoImageSummary> {
    document
        .descendants()
        .filter(|node| {
            node.has_tag_name("doseVolumeList") && first_child_element_name(node) == Some("dbInfo")
        })
        .map(parse_image_summary)
        .collect()
}

pub fn parse_image_summary(node: roxmltree::Node<'_, '_>) -> TomoImageSummary {
    let array_header = child_node(node, "arrayHeader");
    let dimensions = array_header
        .and_then(|header| child_node(header, "dimensions"))
        .map(parse_usize_triplet)
        .unwrap_or_default();
    let start_cm = array_header
        .and_then(|header| child_node(header, "start"))
        .map(parse_f64_triplet)
        .unwrap_or_default();
    let element_size_cm = array_header
        .and_then(|header| child_node(header, "elementSize"))
        .map(parse_f64_triplet)
        .unwrap_or_default();

    TomoImageSummary {
        database_uid: db_uid(node),
        image_type: child_text(node, "imageType"),
        patient_position: child_text(node, "patientPosition"),
        frame_of_reference_uid: filter_placeholder(&child_text(node, "frameOfReference")),
        dicom_series_uid: filter_placeholder(&child_text(node, "dicomSeriesUID")),
        associated_machine_uid: filter_placeholder(&child_text(node, "associatedMachine")),
        binary_file_name: array_header
            .as_ref()
            .map(|header| child_text(*header, "binaryFileName"))
            .unwrap_or_default(),
        dimensions,
        start_cm,
        element_size_cm,
        start_mm: scale_triplet(start_cm, 10.0),
        element_size_mm: scale_triplet(element_size_cm, 10.0),
        compression_type: array_header
            .as_ref()
            .map(|header| child_text(*header, "compressionType"))
            .unwrap_or_default(),
        data_type: array_header
            .as_ref()
            .map(|header| child_text(*header, "dataType"))
            .unwrap_or_default(),
    }
}

pub fn parse_plans(document: &roxmltree::Document<'_>) -> Vec<TomoPlanSummary> {
    document
        .descendants()
        .filter(|node| node.has_tag_name("plan"))
        .map(|node| {
            let brief = child_node(node, "briefPlan");
            let plan_structure_set_uid =
                filter_placeholder(&child_text(node, "planStructureSetUID"));
            let reference_structure_set_uid = if plan_structure_set_uid.is_empty() {
                brief
                    .map(|brief| filter_placeholder(&child_text(brief, "referenceStructureSet")))
                    .unwrap_or_default()
            } else {
                plan_structure_set_uid
            };
            let approved_plan_trial_uid = brief
                .map(|brief| filter_placeholder(&child_text(brief, "approvedPlanTrialUID")))
                .unwrap_or_default();
            let selected_trial = node
                .parent()
                .and_then(|owner| select_tomo_plan_trial(owner, &approved_plan_trial_uid));
            let prescription_scope = selected_trial.unwrap_or(node);
            let planned_fraction_count = count_planned_fractions(prescription_scope);
            let fraction_dose_gy = first_nonzero_text_as_f64(prescription_scope, "fractionDose")
                .or_else(|| first_nonzero_text_as_f64(prescription_scope, "fractionDoseInGray"));
            let scheduled_total_dose_gy = sum_planned_fraction_doses(prescription_scope);
            let prescriptions = prescription_scope
                .descendants()
                .filter(|child| child.has_tag_name("prescription"))
                .map(|child| {
                    enrich_prescription(
                        parse_prescription(child),
                        planned_fraction_count,
                        fraction_dose_gy,
                        scheduled_total_dose_gy,
                    )
                })
                .collect::<Vec<_>>();
            let approved_trial_delivery_uids = selected_trial
                .map(|trial| {
                    trial
                        .descendants()
                        .filter(|node| node.has_tag_name("procDeliveryPlanUID"))
                        .filter_map(|node| node.text())
                        .map(filter_placeholder)
                        .filter(|uid| !uid.is_empty())
                        .collect::<BTreeSet<_>>()
                })
                .unwrap_or_default();
            let scheduled_procedure_uids = node
                .parent()
                .map(|owner| {
                    owner
                        .descendants()
                        .filter(|node| node.has_tag_name("scheduledProcedure"))
                        .map(|node| {
                            filter_placeholder(&child_text(node, "realizedDeliveryPlanUID"))
                        })
                        .filter(|uid| !uid.is_empty())
                        .collect::<BTreeSet<_>>()
                })
                .unwrap_or_default();
            let scheduled_procedure_count = node
                .parent()
                .map(|owner| {
                    owner
                        .descendants()
                        .filter(|node| node.has_tag_name("scheduledProcedure"))
                        .count()
                })
                .unwrap_or_default();
            TomoPlanSummary {
                database_uid: brief.map(db_uid).unwrap_or_default(),
                planning_image_uid: node
                    .parent()
                    .map(|owner| {
                        let images = owner
                            .descendants()
                            .filter(|n| n.has_tag_name("fullImageDataArray"))
                            .filter_map(|n| child_node(n, "image"))
                            .filter(|image| {
                                child_text(*image, "imageType").eq_ignore_ascii_case("KVCT")
                            })
                            .map(db_uid)
                            .collect::<BTreeSet<_>>();
                        if images.len() == 1 {
                            images.into_iter().next().unwrap()
                        } else {
                            String::new()
                        }
                    })
                    .unwrap_or_default(),
                approved_trial_delivery_plan_uids: approved_trial_delivery_uids
                    .iter()
                    .cloned()
                    .collect(),
                scheduled_delivery_plan_uids: scheduled_procedure_uids.iter().cloned().collect(),
                scheduled_procedure_count,
                realized_delivery_plan_uids: approved_trial_delivery_uids
                    .intersection(&scheduled_procedure_uids)
                    .cloned()
                    .collect(),
                plan_label: brief
                    .map(|brief| child_text(brief, "planLabel"))
                    .unwrap_or_default(),
                creation_date: brief
                    .map(|brief| db_creation_child_text(brief, "date"))
                    .unwrap_or_default(),
                creation_time: brief
                    .map(|brief| db_creation_child_text(brief, "time"))
                    .unwrap_or_default(),
                reference_structure_set_uid,
                approved_plan_trial_uid,
                plan_delivery_type: brief
                    .map(|brief| child_text(brief, "planDeliveryType"))
                    .unwrap_or_default(),
                plan_mode: child_text(node, "planMode"),
                plan_state: brief
                    .map(|brief| child_text(brief, "planState"))
                    .unwrap_or_default(),
                patient_position: child_text(node, "patientPosition"),
                final_dose_calculation_grid: child_text(node, "finalDoseCalculationGrid"),
                beamlet_ivdt_uid: child_text(node, "beamletIVDT"),
                full_dose_ivdt_uid: child_text(node, "fullDoseIVDT"),
                full_dose_volume_uid: selected_trial
                    .map(|trial| filter_placeholder(&descendant_text(trial, "fullDoseVolumeUID")))
                    .unwrap_or_default(),
                final_dose_volume_uid: selected_trial
                    .map(|trial| filter_placeholder(&descendant_text(trial, "finalDoseVolumeUID")))
                    .unwrap_or_default(),
                fluence_delivery_plan_uid: selected_trial
                    .map(|trial| {
                        filter_placeholder(&descendant_text(trial, "fluenceDeliveryPlanUID"))
                    })
                    .unwrap_or_default(),
                independent_delivery_plan_uid: selected_trial
                    .map(|trial| {
                        filter_placeholder(&descendant_text(trial, "independentDeliveryPlanUID"))
                    })
                    .unwrap_or_default(),
                jaw_front_field_cm: selected_trial
                    .and_then(|trial| descendant_text(trial, "frontField").parse::<f64>().ok()),
                jaw_back_field_cm: selected_trial
                    .and_then(|trial| descendant_text(trial, "backField").parse::<f64>().ok()),
                prescription_count: prescriptions.len(),
                prescriptions,
            }
        })
        .collect()
}

pub fn select_tomo_plan_trial<'a, 'input>(
    plan_data: roxmltree::Node<'a, 'input>,
    approved_trial_uid: &str,
) -> Option<roxmltree::Node<'a, 'input>> {
    let trials = child_node(plan_data, "fullPlanTrialArray")?
        .children()
        .filter(|child| child.is_element() && child.has_tag_name("fullPlanTrialArray"))
        .filter(|trial| child_node(*trial, "patientPlanTrial").is_some())
        .collect::<Vec<_>>();
    if !approved_trial_uid.is_empty() {
        return trials
            .iter()
            .copied()
            .find(|trial| tomo_plan_trial_uid(*trial).eq_ignore_ascii_case(approved_trial_uid));
    }

    let current = trials
        .iter()
        .copied()
        .filter(|trial| {
            descendant_text(*trial, "isFinalDoseVolumeCurrent").eq_ignore_ascii_case("true")
                || descendant_text(*trial, "isFullDoseVolumeCurrent").eq_ignore_ascii_case("true")
        })
        .collect::<Vec<_>>();
    if current.len() == 1 {
        return current.into_iter().next();
    }
    (trials.len() == 1).then(|| trials[0])
}

pub fn tomo_plan_trial_uid(trial: roxmltree::Node<'_, '_>) -> String {
    child_node(trial, "patientPlanTrial")
        .map(|patient_trial| {
            let direct_uid = db_uid(patient_trial);
            if !direct_uid.is_empty() {
                direct_uid
            } else {
                child_node(patient_trial, "briefPlanTrial")
                    .map(db_uid)
                    .unwrap_or_default()
            }
        })
        .unwrap_or_default()
}

pub fn parse_prescription(node: roxmltree::Node<'_, '_>) -> TomoPrescriptionSummary {
    TomoPrescriptionSummary {
        prescription_type: child_text(node, "prescriptionType"),
        prescribed_dose_gy: child_text(node, "prescribedDose")
            .parse::<f64>()
            .ok()
            .filter(|value| value.is_finite() && *value > 0.0)
            .or_else(|| sum_planned_fraction_doses(node)),
        dose_volume_percentage: child_text(node, "volumePercentage").parse::<f64>().ok(),
        fraction_dose_gy: child_text(node, "fractionDoseInGray")
            .parse::<f64>()
            .ok()
            .or_else(|| child_text(node, "fractionDose").parse::<f64>().ok()),
        planned_fraction_count: node
            .descendants()
            .filter(|child| child.has_tag_name("scheme"))
            .filter(|child| first_child_element_name(child) == Some("fractionIndex"))
            .count(),
        dose_reference_uid: child_text(node, "doseReferenceUID"),
    }
}

pub fn enrich_prescription(
    mut prescription: TomoPrescriptionSummary,
    planned_fraction_count: usize,
    global_fraction_dose_gy: Option<f64>,
    scheduled_total_dose_gy: Option<f64>,
) -> TomoPrescriptionSummary {
    if prescription.planned_fraction_count == 0 {
        prescription.planned_fraction_count = planned_fraction_count;
    }
    if prescription.fraction_dose_gy.is_none() {
        prescription.fraction_dose_gy = global_fraction_dose_gy;
    }
    if prescription.prescribed_dose_gy.is_none() {
        prescription.prescribed_dose_gy = scheduled_total_dose_gy;
    }
    prescription
}

pub fn parse_delivery_plans(document: &roxmltree::Document<'_>) -> Vec<TomoDeliveryPlanSummary> {
    document
        .descendants()
        .filter(|node| {
            node.has_tag_name("fullDeliveryPlanDataArray")
                && child_node(*node, "deliveryPlan").is_some()
        })
        .filter_map(|node| {
            let delivery_plan = child_node(node, "deliveryPlan")?;
            let state = first_delivery_state(delivery_plan);
            Some(TomoDeliveryPlanSummary {
                database_uid: db_uid(delivery_plan),
                parent_uid: child_node(delivery_plan, "dbInfo")
                    .map(|info| child_text(info, "databaseParent"))
                    .unwrap_or_default(),
                purpose: child_text(delivery_plan, "purpose"),
                scale: child_text(delivery_plan, "scale").parse::<f64>().ok(),
                total_tau: child_text(delivery_plan, "totalTau").parse::<f64>().ok(),
                state_count: delivery_plan
                    .descendants()
                    .filter(|child| {
                        child.has_tag_name("states")
                            && first_child_element_name(child) == Some("tau")
                    })
                    .count(),
                number_of_projections: first_nonzero_usize(delivery_plan, "numberOfProjections"),
                number_of_leaves: first_nonzero_usize(delivery_plan, "numberOfLeaves"),
                lower_leaf_index: descendant_text(delivery_plan, "lowerLeafIndex")
                    .parse::<i64>()
                    .ok(),
                leaf_events_per_projection: first_nonzero_usize(
                    delivery_plan,
                    "leafEventsPerProjection",
                ),
                binary_file_names: node
                    .children()
                    .filter(|child| child.has_tag_name("binaryFileNameArray"))
                    .flat_map(|child| {
                        child
                            .descendants()
                            .filter(|inner| inner.has_tag_name("binaryFileNameArray"))
                            .filter_map(|inner| inner.text().map(clean_text))
                    })
                    .filter(|value| !value.is_empty())
                    .collect(),
                gantry_start_angle_deg: state
                    .and_then(|state| descendant_text(state, "angleDegrees").parse::<f64>().ok()),
                gantry_velocity_deg_per_projection: state
                    .and_then(|state| descendant_text(state, "velocity").parse::<f64>().ok()),
                isocenter_start_cm: state.and_then(|state| {
                    let x = descendant_text(state, "xPosition").parse::<f64>().ok()?;
                    let y = descendant_text(state, "yPosition").parse::<f64>().ok()?;
                    let z = descendant_text(state, "zPosition").parse::<f64>().ok()?;
                    Some([x, y, z])
                }),
                isocenter_velocity_cm_per_projection: state.and_then(|state| {
                    let x = parse_motion_velocity(descendant_text(state, "xVelocity"))?;
                    let y = parse_motion_velocity(descendant_text(state, "yVelocity"))?;
                    let z = parse_motion_velocity(descendant_text(state, "zVelocity"))?;
                    Some([x, y, z])
                }),
                jaw_front_cm: state
                    .and_then(|state| descendant_text(state, "frontPosition").parse::<f64>().ok()),
                jaw_back_cm: state
                    .and_then(|state| descendant_text(state, "backPosition").parse::<f64>().ok()),
            })
        })
        .collect()
}

fn first_delivery_state<'a, 'input>(
    delivery_plan: roxmltree::Node<'a, 'input>,
) -> Option<roxmltree::Node<'a, 'input>> {
    let states_array = child_node(delivery_plan, "states")?;
    states_array
        .children()
        .find(|child| child.is_element() && child.has_tag_name("states"))
}

fn parse_motion_velocity(value: String) -> Option<f64> {
    let parsed = value.parse::<f64>().ok()?;
    // Double.MAX_VALUE is the source's explicit no-motion sentinel.
    if parsed == f64::MAX {
        Some(0.0)
    } else {
        parsed.is_finite().then_some(parsed)
    }
}

pub fn parse_machine_summary(text: &str) -> Result<TomoMachineSummary, String> {
    let document = roxmltree::Document::parse(text)
        .map_err(|error| format!("Failed to parse TOMO machine XML: {}", error))?;
    let machine = document
        .descendants()
        .find(|node| node.has_tag_name("machine"))
        .ok_or_else(|| "TOMO machine XML has no machine node".to_string())?;
    let brief = child_node(machine, "briefMachine");
    let mlc = child_node(machine, "mlc");
    let accelerator = child_node(machine, "accelerator");

    Ok(TomoMachineSummary {
        machine_uid: brief.map(db_uid).unwrap_or_default(),
        machine_name: brief
            .map(|brief| child_text(brief, "machineName"))
            .unwrap_or_default(),
        machine_model_type: brief
            .map(|brief| child_text(brief, "machineModelType"))
            .unwrap_or_default(),
        machine_type_description: child_text(machine, "machineTypeDescription"),
        is_currently_commissioned: brief
            .map(|brief| child_text(brief, "isCurrentlyCommissioned").eq_ignore_ascii_case("true"))
            .unwrap_or(false),
        is_complete: brief
            .map(|brief| child_text(brief, "isComplete").eq_ignore_ascii_case("true"))
            .unwrap_or(false),
        number_of_leaves: mlc.and_then(|mlc| first_nonzero_usize(mlc, "numberOfLeaves")),
        nominal_leaf_width_at_iso_cm: mlc
            .and_then(|mlc| child_text(mlc, "nominalLeafWidthAtIso").parse::<f64>().ok()),
        source_axis_distance_cm: accelerator.and_then(|accelerator| {
            child_text(accelerator, "sourceAxisDistance")
                .parse::<f64>()
                .ok()
        }),
        collimator_axis_distance_cm: mlc.and_then(|mlc| {
            child_text(mlc, "collimatorAxisDistance")
                .parse::<f64>()
                .ok()
        }),
        source_collimator_distance_cm: mlc.and_then(|mlc| {
            child_text(mlc, "sourceCollimatorDistance")
                .parse::<f64>()
                .ok()
        }),
        accelerator_model_type: accelerator
            .map(|accelerator| child_text(accelerator, "acceleratorModelType"))
            .unwrap_or_default(),
    })
}

pub fn parse_roi_curve_file(
    file_name: &str,
    text: &str,
) -> Result<TomoRoiCurveFileSummary, String> {
    let document = roxmltree::Document::parse(text).map_err(|error| {
        format!(
            "Failed to parse TOMO ROI curve XML {}: {}",
            file_name, error
        )
    })?;
    let root = document.root_element();
    let curve_count_declared = root
        .attribute("curveCount")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or_default();
    let mut total_points = 0usize;
    let mut min_z_cm = None::<f64>;
    let mut max_z_cm = None::<f64>;
    let mut orientations = BTreeSet::<String>::new();
    let mut point_parse_error_count = 0usize;
    let contours = root
        .children()
        .filter(|node| node.is_element() && node.tag_name().name().starts_with("ROICurve_"))
        .map(|curve| {
            let curve_index = child_text(curve, "curveIndex")
                .parse::<usize>()
                .unwrap_or_else(|_| parse_curve_index_from_tag(curve.tag_name().name()));
            let orientation = child_text(curve, "sliceOrientation");
            if !orientation.is_empty() {
                orientations.insert(orientation.clone());
            }
            let slice_value_cm = child_text(curve, "sliceValue").parse::<f64>().ok();
            if let Some(z) = slice_value_cm {
                min_z_cm = Some(min_z_cm.map_or(z, |value| value.min(z)));
                max_z_cm = Some(max_z_cm.map_or(z, |value| value.max(z)));
            }
            let point_data_text = child_text(curve, "pointData");
            let (points, errors) = parse_point_triplets(&point_data_text);
            point_parse_error_count += errors;
            total_points += points.len();
            TomoRoiContourSummary {
                curve_index,
                orientation,
                slice_value_cm,
                slice_value_mm: slice_value_cm.map(|value| value * 10.0),
                slice_plane_index: child_text(curve, "slicePlaneIndex").parse::<i64>().ok(),
                declared_point_count: curve
                    .attribute("numDataPoints")
                    .and_then(|value| value.parse::<usize>().ok())
                    .unwrap_or_default(),
                parsed_point_count: points.len(),
                first_point_cm: points.first().copied(),
                first_point_mm: points.first().map(|point| scale_triplet(*point, 10.0)),
                points_mm: points
                    .iter()
                    .map(|point| scale_triplet(*point, 10.0))
                    .collect(),
            }
        })
        .collect::<Vec<_>>();

    Ok(TomoRoiCurveFileSummary {
        file_name: file_name.to_string(),
        roi_uid: file_name
            .strip_suffix("_set.xml")
            .unwrap_or(file_name)
            .to_string(),
        curve_count_declared,
        curve_count_parsed: contours.len(),
        total_points,
        coordinate_unit: "cm".to_string(),
        dicom_coordinate_scale_to_mm: 10.0,
        min_z_cm,
        max_z_cm,
        min_z_mm: min_z_cm.map(|value| value * 10.0),
        max_z_mm: max_z_cm.map(|value| value * 10.0),
        orientations: orientations.into_iter().collect(),
        point_parse_error_count,
        contours,
    })
}

pub fn tomo_prescription_total_cgy(prescription: Option<&TomoPrescriptionSummary>) -> Option<f64> {
    let prescription = prescription?;
    let valid_positive = |value: f64| value.is_finite() && value > 0.0;
    let total_gy = prescription
        .prescribed_dose_gy
        .filter(|value| valid_positive(*value))
        .or_else(|| {
            let fractions = prescription.planned_fraction_count;
            (fractions > 0)
                .then_some(prescription.fraction_dose_gy)
                .flatten()
                .filter(|value| valid_positive(*value))
                .map(|fraction_dose| fraction_dose * fractions as f64)
        })?;
    Some(total_gy * 100.0)
}

fn first_text(document: &roxmltree::Document<'_>, tag_name: &str) -> String {
    document
        .descendants()
        .find(|node| node.has_tag_name(tag_name))
        .and_then(|node| node.text())
        .map(clean_text)
        .unwrap_or_default()
}

fn first_nonzero_usize(node: roxmltree::Node<'_, '_>, tag_name: &str) -> Option<usize> {
    node.descendants()
        .filter(|child| child.has_tag_name(tag_name))
        .filter_map(|child| child.text().map(clean_text))
        .filter_map(|text| text.parse::<usize>().ok())
        .find(|value| *value > 0)
}

fn first_nonzero_text_as_f64(node: roxmltree::Node<'_, '_>, tag_name: &str) -> Option<f64> {
    node.descendants()
        .filter(|node| node.has_tag_name(tag_name))
        .filter_map(|node| node.text().map(clean_text))
        .filter_map(|text| text.parse::<f64>().ok())
        .find(|value| *value > 0.0)
}

fn count_planned_fractions(node: roxmltree::Node<'_, '_>) -> usize {
    node.descendants()
        .filter(|node| node.has_tag_name("scheme"))
        .filter(|node| first_child_element_name(node) == Some("fractionIndex"))
        .count()
}

fn sum_planned_fraction_doses(node: roxmltree::Node<'_, '_>) -> Option<f64> {
    let schemes = node
        .descendants()
        .filter(|node| node.has_tag_name("scheme"))
        .filter(|node| first_child_element_name(node) == Some("fractionIndex"))
        .collect::<Vec<_>>();
    if schemes.is_empty() {
        return None;
    }
    let doses = schemes
        .iter()
        .filter_map(|scheme| {
            ["fractionDoseInGray", "fractionDose"]
                .iter()
                .find_map(|tag| {
                    child_text(*scheme, tag)
                        .parse::<f64>()
                        .ok()
                        .filter(|value| value.is_finite() && *value > 0.0)
                })
        })
        .collect::<Vec<_>>();
    (doses.len() == schemes.len()).then(|| doses.into_iter().sum())
}

fn db_uid(node: roxmltree::Node<'_, '_>) -> String {
    child_node(node, "dbInfo")
        .map(|db_info| child_text(db_info, "databaseUID"))
        .unwrap_or_default()
}

fn db_creation_child_text(node: roxmltree::Node<'_, '_>, child_tag: &str) -> String {
    child_node(node, "dbInfo")
        .and_then(|db_info| child_node(db_info, "creationTimestamp"))
        .map(|timestamp| child_text(timestamp, child_tag))
        .unwrap_or_default()
}

fn child_node<'a, 'input>(
    node: roxmltree::Node<'a, 'input>,
    tag_name: &str,
) -> Option<roxmltree::Node<'a, 'input>> {
    node.children()
        .find(|child| child.is_element() && child.has_tag_name(tag_name))
}

fn child_text(node: roxmltree::Node<'_, '_>, tag_name: &str) -> String {
    child_node(node, tag_name)
        .and_then(|child| child.text())
        .map(clean_text)
        .unwrap_or_default()
}

fn descendant_text(node: roxmltree::Node<'_, '_>, tag_name: &str) -> String {
    node.descendants()
        .find(|child| child.is_element() && child.has_tag_name(tag_name))
        .and_then(|child| child.text())
        .map(clean_text)
        .unwrap_or_default()
}

fn first_child_element_name<'input>(node: &roxmltree::Node<'_, 'input>) -> Option<&'input str> {
    node.children()
        .find(|child| child.is_element())
        .map(|child| child.tag_name().name())
}

fn parse_usize_triplet(node: roxmltree::Node<'_, '_>) -> [usize; 3] {
    [
        child_text(node, "x").parse::<usize>().unwrap_or_default(),
        child_text(node, "y").parse::<usize>().unwrap_or_default(),
        child_text(node, "z").parse::<usize>().unwrap_or_default(),
    ]
}

fn parse_f64_triplet(node: roxmltree::Node<'_, '_>) -> [f64; 3] {
    [
        child_text(node, "x").parse::<f64>().unwrap_or_default(),
        child_text(node, "y").parse::<f64>().unwrap_or_default(),
        child_text(node, "z").parse::<f64>().unwrap_or_default(),
    ]
}

fn scale_triplet(value: [f64; 3], scale: f64) -> [f64; 3] {
    [value[0] * scale, value[1] * scale, value[2] * scale]
}

fn filter_placeholder(value: &str) -> String {
    if value.contains("DO NOT CHANGE THIS STRING VALUE") {
        String::new()
    } else {
        value.to_string()
    }
}

fn parse_curve_index_from_tag(tag_name: &str) -> usize {
    tag_name
        .strip_prefix("ROICurve_")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or_default()
}

fn parse_point_triplets(text: &str) -> (Vec<[f64; 3]>, usize) {
    let mut points = Vec::<[f64; 3]>::new();
    let mut errors = 0usize;
    for raw in text.split(';') {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let values = trimmed
            .split(',')
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|value| value.parse::<f64>())
            .collect::<Vec<_>>();
        if values.len() != 3 || values.iter().any(Result::is_err) {
            errors += 1;
            continue;
        }
        points.push([
            values[0].as_ref().copied().unwrap_or_default(),
            values[1].as_ref().copied().unwrap_or_default(),
            values[2].as_ref().copied().unwrap_or_default(),
        ]);
    }
    (points, errors)
}

fn child_text_under_first(
    document: &roxmltree::Document<'_>,
    parent_tag: &str,
    child_tag: &str,
) -> String {
    let Some(parent) = document
        .descendants()
        .find(|node| node.has_tag_name(parent_tag))
    else {
        return String::new();
    };

    parent
        .children()
        .find(|node| node.has_tag_name(child_tag))
        .and_then(|node| node.text())
        .map(clean_text)
        .unwrap_or_default()
}

fn unique_texts(document: &roxmltree::Document<'_>, tag_name: &str, limit: usize) -> Vec<String> {
    let mut seen = BTreeSet::<String>::new();
    let mut values = Vec::<String>::new();
    for node in document
        .descendants()
        .filter(|node| node.has_tag_name(tag_name))
    {
        let value = clean_text(node.text().unwrap_or_default());
        if value.is_empty() || value.contains("DO NOT CHANGE THIS STRING VALUE") {
            continue;
        }
        if seen.insert(value.clone()) {
            values.push(value);
            if values.len() >= limit {
                break;
            }
        }
    }
    values
}

fn count_tag(document: &roxmltree::Document<'_>, tag_name: &str) -> usize {
    document
        .descendants()
        .filter(|node| node.has_tag_name(tag_name))
        .count()
}

fn clean_text(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_roi_curve_file_keeps_full_point_geometry() {
        let xml = r#"
            <ROICurveFile curveCount="1">
                <ROICurve_0 numDataPoints="3">
                    <curveIndex>0</curveIndex>
                    <sliceOrientation>TRANSVERSE</sliceOrientation>
                    <sliceValue>2.5</sliceValue>
                    <slicePlaneIndex>4</slicePlaneIndex>
                    <pointData>1,2,2.5; 4,5,2.5; 7,8,2.5</pointData>
                </ROICurve_0>
            </ROICurveFile>
        "#;
        let summary = parse_roi_curve_file("roi-1_set.xml", xml).unwrap();
        assert_eq!(summary.contours.len(), 1);
        let contour = &summary.contours[0];
        assert_eq!(contour.parsed_point_count, 3);
        assert_eq!(
            contour.points_mm,
            vec![[10.0, 20.0, 25.0], [40.0, 50.0, 25.0], [70.0, 80.0, 25.0]]
        );
    }

    #[test]
    fn parse_plans_prefers_plan_local_structure_and_links_approved_or_current_trial() {
        let xml = r#"
            <patient>
                <fullPlanDataArray>
                    <plan>
                        <briefPlan>
                            <dbInfo><databaseUID>plan-approved</databaseUID></dbInfo>
                            <referenceStructureSet>source-set</referenceStructureSet>
                            <approvedPlanTrialUID>trial-approved</approvedPlanTrialUID>
                        </briefPlan>
                        <planStructureSetUID>plan-local-set</planStructureSetUID>
                    </plan>
                    <fullImageDataArray><image><dbInfo><databaseUID>kvct-approved</databaseUID></dbInfo><imageType>KVCT</imageType></image></fullImageDataArray>
                    <fullImageDataArray><image><dbInfo><databaseUID>procedure-mvct</databaseUID></dbInfo><imageType>MVCT</imageType></image></fullImageDataArray>
                    <scheduledProcedure><realizedDeliveryPlanUID>delivery-approved</realizedDeliveryPlanUID></scheduledProcedure>
                    <scheduledProcedure><realizedDeliveryPlanUID>delivery-approved</realizedDeliveryPlanUID></scheduledProcedure>
                    <fullPlanTrialArray>
                        <fullPlanTrialArray>
                            <patientPlanTrial><briefPlanTrial><dbInfo><databaseUID>trial-current</databaseUID></dbInfo></briefPlanTrial></patientPlanTrial>
                            <isFullDoseVolumeCurrent>true</isFullDoseVolumeCurrent>
                            <fullDoseVolumeUID>dose-current</fullDoseVolumeUID>
                        </fullPlanTrialArray>
                        <fullPlanTrialArray>
                            <patientPlanTrial><briefPlanTrial><dbInfo><databaseUID>trial-approved</databaseUID></dbInfo></briefPlanTrial></patientPlanTrial>
                            <archiveFractionationResult><procDeliveryPlanUID>delivery-approved</procDeliveryPlanUID></archiveFractionationResult>
                            <fullDoseVolumeUID>dose-approved</fullDoseVolumeUID>
                            <finalDoseVolumeUID>dose-approved-final</finalDoseVolumeUID>
                        </fullPlanTrialArray>
                    </fullPlanTrialArray>
                </fullPlanDataArray>
                <fullPlanDataArray>
                    <plan>
                        <briefPlan>
                            <dbInfo><databaseUID>plan-current</databaseUID></dbInfo>
                            <referenceStructureSet>fallback-set</referenceStructureSet>
                        </briefPlan>
                    </plan>
                    <fullPlanTrialArray>
                        <fullPlanTrialArray>
                            <patientPlanTrial><briefPlanTrial><dbInfo><databaseUID>trial-old</databaseUID></dbInfo></briefPlanTrial></patientPlanTrial>
                            <fullDoseVolumeUID>dose-old</fullDoseVolumeUID>
                        </fullPlanTrialArray>
                        <fullPlanTrialArray>
                            <patientPlanTrial><briefPlanTrial><dbInfo><databaseUID>trial-current</databaseUID></dbInfo></briefPlanTrial></patientPlanTrial>
                            <isFinalDoseVolumeCurrent>true</isFinalDoseVolumeCurrent>
                            <finalDoseVolumeUID>dose-current-final</finalDoseVolumeUID>
                        </fullPlanTrialArray>
                    </fullPlanTrialArray>
                </fullPlanDataArray>
            </patient>
        "#;
        let document = roxmltree::Document::parse(xml).unwrap();
        let plans = parse_plans(&document);

        assert_eq!(plans.len(), 2);
        assert_eq!(plans[0].reference_structure_set_uid, "plan-local-set");
        assert_eq!(plans[0].planning_image_uid, "kvct-approved");
        assert_eq!(
            plans[0].approved_trial_delivery_plan_uids,
            vec!["delivery-approved"]
        );
        assert_eq!(
            plans[0].scheduled_delivery_plan_uids,
            vec!["delivery-approved"]
        );
        assert_eq!(plans[0].scheduled_procedure_count, 2);
        assert_eq!(
            plans[0].realized_delivery_plan_uids,
            vec!["delivery-approved"]
        );
        assert!(plans[1].planning_image_uid.is_empty());
        assert!(plans[1].approved_trial_delivery_plan_uids.is_empty());
        assert!(plans[1].scheduled_delivery_plan_uids.is_empty());
        assert_eq!(plans[1].scheduled_procedure_count, 0);
        assert!(plans[1].realized_delivery_plan_uids.is_empty());
        assert_eq!(plans[0].full_dose_volume_uid, "dose-approved");
        assert_eq!(plans[0].final_dose_volume_uid, "dose-approved-final");
        assert_eq!(plans[1].reference_structure_set_uid, "fallback-set");
        assert_eq!(plans[1].final_dose_volume_uid, "dose-current-final");
    }

    #[test]
    fn parse_plans_preserves_approved_trial_delivery_without_scheduled_procedure() {
        let xml = r#"
            <patient>
                <fullPlanDataArray>
                    <plan>
                        <briefPlan>
                            <dbInfo><databaseUID>plan-planned</databaseUID></dbInfo>
                            <approvedPlanTrialUID>trial-approved</approvedPlanTrialUID>
                        </briefPlan>
                    </plan>
                    <fullPlanTrialArray>
                        <fullPlanTrialArray>
                            <patientPlanTrial><briefPlanTrial><dbInfo><databaseUID>trial-approved</databaseUID></dbInfo></briefPlanTrial></patientPlanTrial>
                            <archiveFractionationResult>
                                <procDeliveryPlanUID>delivery-plan-owned</procDeliveryPlanUID>
                            </archiveFractionationResult>
                        </fullPlanTrialArray>
                    </fullPlanTrialArray>
                </fullPlanDataArray>
            </patient>
        "#;
        let document = roxmltree::Document::parse(xml).unwrap();
        let plans = parse_plans(&document);

        assert_eq!(plans.len(), 1);
        assert_eq!(
            plans[0].approved_trial_delivery_plan_uids,
            vec!["delivery-plan-owned"]
        );
        assert!(plans[0].scheduled_delivery_plan_uids.is_empty());
        assert_eq!(plans[0].scheduled_procedure_count, 0);
        assert!(plans[0].realized_delivery_plan_uids.is_empty());

        let unresolved_schedule = xml.replace("</plan>", "</plan><scheduledProcedure/>");
        let document = roxmltree::Document::parse(&unresolved_schedule).unwrap();
        let plans = parse_plans(&document);
        assert_eq!(plans[0].scheduled_procedure_count, 1);
        assert!(plans[0].scheduled_delivery_plan_uids.is_empty());
        assert!(plans[0].realized_delivery_plan_uids.is_empty());
    }

    #[test]
    fn approved_trial_supports_direct_db_info_and_never_falls_back_if_missing() {
        let xml = r#"<fullPlanDataArray><fullPlanTrialArray>
            <fullPlanTrialArray><patientPlanTrial><dbInfo><databaseUID>approved</databaseUID></dbInfo></patientPlanTrial></fullPlanTrialArray>
            <fullPlanTrialArray><patientPlanTrial><dbInfo><databaseUID>current</databaseUID></dbInfo></patientPlanTrial>
            <isFinalDoseVolumeCurrent>true</isFinalDoseVolumeCurrent></fullPlanTrialArray>
            </fullPlanTrialArray></fullPlanDataArray>"#;
        let document = roxmltree::Document::parse(xml).unwrap();
        let selected = select_tomo_plan_trial(document.root_element(), "approved").unwrap();
        assert_eq!(tomo_plan_trial_uid(selected), "approved");
        assert!(select_tomo_plan_trial(document.root_element(), "missing-approved").is_none());
        assert_eq!(
            tomo_plan_trial_uid(select_tomo_plan_trial(document.root_element(), "").unwrap()),
            "current"
        );
    }

    #[test]
    fn motion_sentinel_is_explicit_but_missing_or_invalid_is_not_zero() {
        assert_eq!(parse_motion_velocity(f64::MAX.to_string()), Some(0.0));
        assert_eq!(parse_motion_velocity("0.014136".into()), Some(0.014136));
        assert_eq!(parse_motion_velocity(String::new()), None);
        assert_eq!(parse_motion_velocity("NaN".into()), None);
        assert_eq!(parse_motion_velocity("inf".into()), None);
    }

    #[test]
    fn parse_plans_scopes_prescriptions_and_fractions_to_selected_trial() {
        let xml = r#"
            <patient>
                <fullPlanDataArray>
                    <plan><briefPlan><dbInfo><databaseUID>plan-a</databaseUID></dbInfo></briefPlan></plan>
                    <fullPlanTrialArray><fullPlanTrialArray>
                        <patientPlanTrial>
                            <briefPlanTrial><dbInfo><databaseUID>trial-a</databaseUID></dbInfo></briefPlanTrial>
                            <prescription><prescribedDose>60</prescribedDose></prescription>
                            <plannedFractions>
                                <scheme><fractionIndex>1</fractionIndex><fractionDose>30</fractionDose></scheme>
                                <scheme><fractionIndex>2</fractionIndex><fractionDose>30</fractionDose></scheme>
                            </plannedFractions>
                        </patientPlanTrial>
                    </fullPlanTrialArray></fullPlanTrialArray>
                </fullPlanDataArray>
                <fullPlanDataArray>
                    <plan><briefPlan><dbInfo><databaseUID>plan-b</databaseUID></dbInfo></briefPlan></plan>
                    <fullPlanTrialArray><fullPlanTrialArray>
                        <patientPlanTrial>
                            <briefPlanTrial><dbInfo><databaseUID>trial-b</databaseUID></dbInfo></briefPlanTrial>
                            <prescription><prescribedDose>45</prescribedDose></prescription>
                            <plannedFractions>
                                <scheme><fractionIndex>1</fractionIndex><fractionDose>15</fractionDose></scheme>
                                <scheme><fractionIndex>2</fractionIndex><fractionDose>15</fractionDose></scheme>
                                <scheme><fractionIndex>3</fractionIndex><fractionDose>15</fractionDose></scheme>
                            </plannedFractions>
                        </patientPlanTrial>
                    </fullPlanTrialArray></fullPlanTrialArray>
                </fullPlanDataArray>
            </patient>
        "#;
        let document = roxmltree::Document::parse(xml).unwrap();
        let plans = parse_plans(&document);

        assert_eq!(plans.len(), 2);
        assert_eq!(plans[0].prescriptions[0].prescribed_dose_gy, Some(60.0));
        assert_eq!(plans[0].prescriptions[0].planned_fraction_count, 2);
        assert_eq!(plans[1].prescriptions[0].prescribed_dose_gy, Some(45.0));
        assert_eq!(plans[1].prescriptions[0].planned_fraction_count, 3);
    }

    #[test]
    fn tomo_prescription_total_cgy_respects_shared_writer_units() {
        let total = TomoPrescriptionSummary {
            prescribed_dose_gy: Some(60.0),
            planned_fraction_count: 30,
            ..Default::default()
        };
        let per_fraction = TomoPrescriptionSummary {
            fraction_dose_gy: Some(2.0),
            planned_fraction_count: 30,
            ..Default::default()
        };

        assert_eq!(tomo_prescription_total_cgy(Some(&total)), Some(6000.0));
        assert_eq!(
            tomo_prescription_total_cgy(Some(&per_fraction)),
            Some(6000.0)
        );

        let invalid_total_with_fallback = TomoPrescriptionSummary {
            prescribed_dose_gy: Some(0.0),
            fraction_dose_gy: Some(2.0),
            planned_fraction_count: 30,
            ..Default::default()
        };
        assert_eq!(
            tomo_prescription_total_cgy(Some(&invalid_total_with_fallback)),
            Some(6000.0)
        );

        let missing_fraction_count = TomoPrescriptionSummary {
            fraction_dose_gy: Some(2.0),
            planned_fraction_count: 0,
            ..Default::default()
        };
        assert_eq!(
            tomo_prescription_total_cgy(Some(&missing_fraction_count)),
            None
        );

        let nonuniform = roxmltree::Document::parse(
            r#"<prescription>
                <plannedFractions>
                    <scheme><fractionIndex>1</fractionIndex><fractionDose>2</fractionDose></scheme>
                    <scheme><fractionIndex>2</fractionIndex><fractionDose>3</fractionDose></scheme>
                </plannedFractions>
            </prescription>"#,
        )
        .unwrap();
        let parsed_nonuniform = parse_prescription(nonuniform.root_element());
        assert_eq!(parsed_nonuniform.planned_fraction_count, 2);
        assert_eq!(parsed_nonuniform.prescribed_dose_gy, Some(5.0));
        assert_eq!(
            tomo_prescription_total_cgy(Some(&parsed_nonuniform)),
            Some(500.0)
        );
    }

    #[test]
    fn parse_delivery_plans_captures_helical_trajectory() {
        let xml = r#"
            <patient>
                <fullDeliveryPlanDataArray>
                    <deliveryPlan>
                        <dbInfo><databaseUID>delivery-fluence</databaseUID></dbInfo>
                        <purpose>Fluence</purpose>
                        <scale>11.0</scale>
                        <totalTau>3289.0</totalTau>
                        <states>
                            <states>
                                <tau>0.0</tau>
                                <unsynchronizeActions>
                                    <unsynchronizeActions>
                                        <gantryPosition><angleDegrees>356.47</angleDegrees></gantryPosition>
                                    </unsynchronizeActions>
                                    <unsynchronizeActions>
                                        <jawPosition>
                                            <frontPosition>1.256</frontPosition>
                                            <backPosition>-1.256</backPosition>
                                        </jawPosition>
                                    </unsynchronizeActions>
                                    <unsynchronizeActions>
                                        <isocenterPosition>
                                            <xPosition>-0.04</xPosition>
                                            <yPosition>0.05</yPosition>
                                            <zPosition>-21.18</zPosition>
                                        </isocenterPosition>
                                    </unsynchronizeActions>
                                </unsynchronizeActions>
                                <numberOfProjections>3289</numberOfProjections>
                                <numberOfLeaves>27</numberOfLeaves>
                                <synchronizeActions>
                                    <synchronizeActions>
                                        <gantryVelocity><tau>0.0</tau><velocity>7.0588</velocity></gantryVelocity>
                                    </synchronizeActions>
                                    <synchronizeActions>
                                        <isocenterVelocity>
                                            <tau>0.0</tau>
                                            <xVelocity>1.7976931348623157E308</xVelocity>
                                            <yVelocity>1.7976931348623157E308</yVelocity>
                                            <zVelocity>0.014136</zVelocity>
                                        </isocenterVelocity>
                                    </synchronizeActions>
                                </synchronizeActions>
                            </states>
                        </states>
                    </deliveryPlan>
                    <binaryFileNameArray>
                        <binaryFileNameArray>delivery.dpe</binaryFileNameArray>
                    </binaryFileNameArray>
                </fullDeliveryPlanDataArray>
            </patient>
        "#;
        let document = roxmltree::Document::parse(xml).unwrap();
        let plans = parse_delivery_plans(&document);

        assert_eq!(plans.len(), 1);
        let delivery = &plans[0];
        assert_eq!(delivery.purpose, "Fluence");
        assert_eq!(delivery.number_of_projections, Some(3289));
        assert_eq!(delivery.number_of_leaves, Some(27));
        assert_eq!(delivery.gantry_start_angle_deg, Some(356.47));
        assert_eq!(delivery.gantry_velocity_deg_per_projection, Some(7.0588));
        let isocenter_start = delivery.isocenter_start_cm.unwrap();
        assert!((isocenter_start[0] + 0.04).abs() < 1e-9);
        assert!((isocenter_start[1] - 0.05).abs() < 1e-9);
        assert!((isocenter_start[2] + 21.18).abs() < 1e-9);
        let isocenter_velocity = delivery.isocenter_velocity_cm_per_projection.unwrap();
        assert_eq!(isocenter_velocity[0], 0.0);
        assert_eq!(isocenter_velocity[1], 0.0);
        assert!((isocenter_velocity[2] - 0.014136).abs() < 1e-9);
        assert_eq!(delivery.jaw_front_cm, Some(1.256));
        assert_eq!(delivery.jaw_back_cm, Some(-1.256));
        assert_eq!(delivery.binary_file_names, vec!["delivery.dpe".to_string()]);
    }
}
