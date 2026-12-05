//! PMS command-line interface.
//!
//! `dvh` is the first fully implemented command; `convert` is reserved for
//! the TPS plan parsers that are implemented in a later phase (see ROADMAP).

use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand, ValueEnum};
use pms_dvh::{compute_dvh, DoseGrid, DvhParams, Roi};
use serde::{Deserialize, Serialize};

#[derive(Parser)]
#[command(name = "pms", version, about = "Planning Management System")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Extract DVH curves and dose metrics from a dose grid and ROI contours.
    Dvh {
        #[command(subcommand)]
        command: DvhCommand,
    },
    /// Convert treatment plan data to DICOM RT (planned, not yet implemented).
    Convert {
        #[arg(help = "Source plan directory or archive")]
        input: PathBuf,
        #[arg(help = "Output directory")]
        output: PathBuf,
    },
    /// Parse a local Pinnacle archive or patient directory.
    Pinnacle {
        #[command(subcommand)]
        command: PinnacleCommand,
    },
}

#[derive(Subcommand)]
enum PinnacleCommand {
    /// Convert a Pinnacle planning CT image set to DICOM CT.
    Ct {
        /// Patient directory or `.tar` archive.
        #[arg(long, short = 'i')]
        input: PathBuf,
        /// Output directory for the DICOM CT slices.
        #[arg(long, short = 'o')]
        output: PathBuf,
        /// Image set index (defaults to the planning CT at index 0).
        #[arg(long, default_value_t = 0)]
        image_set: usize,
    },
    /// Convert a Pinnacle plan's ROIs and points to DICOM RTSTRUCT.
    Rtstruct {
        /// Patient directory or `.tar` archive.
        #[arg(long, short = 'i')]
        input: PathBuf,
        /// Output DICOM RTSTRUCT file path.
        #[arg(long, short = 'o')]
        output: PathBuf,
        /// Plan index (defaults to 0).
        #[arg(long, default_value_t = 0)]
        plan: usize,
        /// Image set index that carries the referenced CT UIDs.
        #[arg(long, default_value_t = 0)]
        image_set: usize,
    },
}

#[derive(Subcommand)]
enum DvhCommand {
    /// Compute DVH from a JSON input file.
    Extract {
        /// JSON file containing `grid`, `rois` and optional `params`.
        #[arg(long, short = 'i')]
        input: PathBuf,
        /// Output format.
        #[arg(long, short = 'f', value_enum, default_value_t = DvhFormat::Json)]
        format: DvhFormat,
        /// Output file; defaults to stdout.
        #[arg(long, short = 'o')]
        out: Option<PathBuf>,
    },
}

#[derive(Copy, Clone, ValueEnum)]
enum DvhFormat {
    Json,
    Csv,
}

#[derive(Deserialize)]
struct DvhInput {
    grid: DoseGrid,
    rois: Vec<Roi>,
    #[serde(default)]
    params: DvhParams,
}

#[derive(Serialize)]
struct JsonOutput {
    dose_unit: String,
    results: Vec<pms_dvh::DvhResult>,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.command {
        Command::Dvh { command } => run_dvh(command),
        Command::Convert { input, output } => {
            eprintln!(
                "convert is not implemented yet: plan source '{}' -> '{}'",
                input.display(),
                output.display()
            );
            eprintln!("See ROADMAP.md for the TPS reader implementation plan.");
            ExitCode::from(1)
        }
        Command::Pinnacle { command } => run_pinnacle(command),
    }
}

fn run_dvh(command: DvhCommand) -> ExitCode {
    let DvhCommand::Extract { input, format, out } = command;

    let text = match fs::read_to_string(&input) {
        Ok(text) => text,
        Err(error) => {
            eprintln!("failed to read {}: {error}", input.display());
            return ExitCode::from(1);
        }
    };

    let parsed: DvhInput = match serde_json::from_str(&text) {
        Ok(parsed) => parsed,
        Err(error) => {
            eprintln!("failed to parse {}: {error}", input.display());
            return ExitCode::from(1);
        }
    };

    let mut results = Vec::new();
    for roi in &parsed.rois {
        match compute_dvh(&parsed.grid, roi, &parsed.params) {
            Ok(result) => results.push(result),
            Err(error) => {
                eprintln!("skipping ROI '{}': {error}", roi.name);
            }
        }
    }

    let rendered = match format {
        DvhFormat::Json => match serde_json::to_string_pretty(&JsonOutput {
            dose_unit: parsed.grid.dose_unit,
            results,
        }) {
            Ok(json) => json,
            Err(error) => {
                eprintln!("failed to encode output: {error}");
                return ExitCode::from(1);
            }
        },
        DvhFormat::Csv => render_csv(&results),
    };

    match out {
        Some(path) => {
            if let Err(error) = fs::write(&path, rendered) {
                eprintln!("failed to write {}: {error}", path.display());
                return ExitCode::from(1);
            }
        }
        None => {
            let mut stdout = io::stdout().lock();
            if stdout.write_all(rendered.as_bytes()).is_err() || stdout.write_all(b"\n").is_err() {
                return ExitCode::from(1);
            }
        }
    }
    ExitCode::SUCCESS
}

fn render_csv(results: &[pms_dvh::DvhResult]) -> String {
    let mut out = String::from("roi_number,roi_name,dose,volume_fraction\n");
    for result in results {
        for point in &result.cumulative {
            out.push_str(&format!(
                "{},{},{:.6},{:.9}\n",
                result.roi_number, result.roi_name, point.dose, point.volume
            ));
        }
    }
    out
}

fn run_pinnacle(command: PinnacleCommand) -> ExitCode {
    let (input, output, image_set) = match command {
        PinnacleCommand::Ct {
            input,
            output,
            image_set,
        } => (input, output, image_set),
        PinnacleCommand::Rtstruct {
            input,
            output,
            plan,
            image_set,
        } => return run_pinnacle_rtstruct(input, output, plan, image_set),
    };

    let source = match pms_pinnacle::detect_source(&input) {
        Ok(source) => source,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(1);
        }
    };

    let image = match pms_pinnacle::read_image_set(source.patient_dir(), image_set) {
        Ok(image) => image,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(1);
        }
    };

    let header = &image.header;
    if header.modality != "CT" {
        eprintln!(
            "warning: ImageSet_{image_set} modality is {:?}, expected CT",
            header.modality
        );
    }

    let seed = format!("{}:{}", source.original_path().display(), image_set);
    let study_uid = pms_dicom::generate_dicom_series_uid("CT", &format!("{seed}:study"));
    let series_uid = pms_dicom::generate_dicom_series_uid("CT", &format!("{seed}:series"));
    let frame_of_reference_uid =
        pms_dicom::generate_dicom_series_uid("CT", &format!("{seed}:frame"));

    let (study_date, study_time) = parse_series_datetime(
        &header
            .raw
            .get("SeriesDateTime")
            .cloned()
            .unwrap_or_default(),
    );

    let spacing = header.pixel_spacing_mm();
    let orientation = header.image_orientation_patient();
    let thickness = header.slice_thickness_mm();
    let nx = header.x_dim;
    let ny = header.y_dim;
    let nz = header.z_dim;
    let z_positions = image.dicom_z_positions_mm();

    for k in 0..nz {
        let mut position = header.image_position_mm(k);
        position[2] = z_positions[k as usize];
        let mut pixel_data = Vec::with_capacity((nx * ny) as usize * 2);
        for j in 0..ny {
            for i in 0..nx {
                pixel_data.extend_from_slice(&image.pixel(i, j, k).to_le_bytes());
            }
        }

        let sop_uid = pms_dicom::generate_dicom_series_uid("CT", &format!("{seed}:{k}"));
        let request = pms_dicom::CtSliceWriteRequest {
            output_file: output.join(format!("CT_{k:04}.dcm")),
            sop_instance_uid: sop_uid,
            study_instance_uid: study_uid.clone(),
            series_instance_uid: series_uid.clone(),
            frame_of_reference_uid: frame_of_reference_uid.clone(),
            patient_name: header.patient_name.clone(),
            patient_id: header.patient_id.clone(),
            patient_birth_date: String::new(),
            patient_sex: String::new(),
            patient_position: Some(header.patient_position.clone()),
            position_reference_indicator: String::new(),
            acquisition_number: None,
            kvp: None,
            study_date: study_date.clone(),
            study_time: study_time.clone(),
            series_date: None,
            acquisition_date: study_date.clone(),
            acquisition_time: study_time.clone(),
            study_id: String::new(),
            accession_number: String::new(),
            referring_physician_name: String::new(),
            study_description: header.series_description.clone(),
            series_description: header.series_description.clone(),
            derivation_description: String::new(),
            series_number: image_set as i32,
            instance_number: k as i32,
            image_position_patient: position,
            image_orientation_patient: orientation,
            pixel_spacing: spacing,
            slice_thickness: thickness,
            slice_location: Some(position[2]),
            rows: ny as u16,
            columns: nx as u16,
            bits_allocated: 16,
            bits_stored: 16,
            high_bit: 15,
            pixel_representation: 0,
            rescale_intercept: -1000.0,
            rescale_slope: 1.0,
            window_center: None,
            window_width: None,
            pixel_data,
        };

        if let Err(error) = pms_dicom::write_ct_slice(&request) {
            eprintln!("failed to write slice {k}: {error}");
            return ExitCode::from(1);
        }
    }

    println!(
        "wrote {} CT slices ({}x{}x{}) to {}",
        nz,
        nx,
        ny,
        nz,
        output.display()
    );
    ExitCode::SUCCESS
}

/// Parses a Pinnacle `SeriesDateTime : "YYYY-MM-DD HH:MM:SS"` value into
/// DICOM date/time strings, returning empty strings when unparseable.
fn parse_series_datetime(value: &str) -> (String, String) {
    let value = value.trim().trim_matches('"');
    let mut parts = value.split_whitespace();
    let Some(date) = parts.next() else {
        return (String::new(), String::new());
    };
    let time = parts.next().unwrap_or("00:00:00");
    let date = date.replace('-', "");
    let time = time.replace(':', "");
    (date, time)
}

fn run_pinnacle_rtstruct(
    input: PathBuf,
    output: PathBuf,
    plan: usize,
    image_set: usize,
) -> ExitCode {
    let source = match pms_pinnacle::detect_source(&input) {
        Ok(source) => source,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(1);
        }
    };

    let image = match pms_pinnacle::read_image_set(source.patient_dir(), image_set) {
        Ok(image) => image,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(1);
        }
    };

    let plan_dir = source.patient_dir().join(format!("Plan_{plan}"));
    if !plan_dir.is_dir() {
        eprintln!("plan directory {} does not exist", plan_dir.display());
        return ExitCode::from(1);
    }

    let roi_text = match pms_pinnacle::read_plan_text(&plan_dir, "plan.roi") {
        Ok(text) => text,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(1);
        }
    };
    let points_text = match pms_pinnacle::read_plan_text(&plan_dir, "plan.Points") {
        Ok(text) => text,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(1);
        }
    };
    let trial_text = pms_pinnacle::read_plan_text(&plan_dir, "plan.Trial").unwrap_or_default();

    let rois = pms_pinnacle::parse_roi_file(&roi_text);
    let pois = pms_pinnacle::parse_points_file(&points_text);

    let fallback_seed = input.display().to_string();
    let frame_of_reference_uid = image
        .image_info
        .first()
        .map(|e| e.frame_uid.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| pms_dicom::generate_dicom_series_uid("RTSTRUCT", &fallback_seed));
    let study_instance_uid = image
        .image_info
        .first()
        .map(|e| e.study_instance_uid.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| pms_dicom::generate_dicom_series_uid("RTSTRUCT", &fallback_seed));
    let referenced_series_instance_uid = image
        .image_info
        .first()
        .map(|e| e.series_uid.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| pms_dicom::generate_dicom_series_uid("RTSTRUCT", &fallback_seed));

    let contour_images: Vec<pms_dicom::ContourImageRef> = image
        .image_info
        .iter()
        .map(|entry| pms_dicom::ContourImageRef {
            referenced_sop_class_uid: pms_dicom::CT_IMAGE_SOP_CLASS_UID.to_string(),
            referenced_sop_instance_uid: entry.instance_uid.clone(),
        })
        .collect();

    let mut slice_uid_by_z: std::collections::HashMap<i64, String> =
        std::collections::HashMap::new();
    for entry in &image.image_info {
        let key = (entry.table_position * 10.0).round() as i64;
        slice_uid_by_z.insert(key, entry.instance_uid.clone());
    }

    let structure_set_label =
        extract_trial_name(&trial_text).unwrap_or_else(|| format!("Plan_{plan}"));

    let mut structure_entries: Vec<pms_dicom::StructureEntry> = Vec::new();
    let mut roi_number = 0usize;

    for poi in &pois {
        roi_number += 1;
        let mm = pms_pinnacle::to_dicom_mm(poi.position);
        let z_key = (poi.position[2] * 10.0).round() as i64;
        let referenced_uid = slice_uid_by_z.get(&z_key).cloned();
        let contour = pms_dicom::ContourEntry {
            geometric_type: "POINT".to_string(),
            number_of_points: 1,
            contour_data: mm
                .iter()
                .map(|v| pms_dicom::format_dicom_decimal(*v))
                .collect(),
            referenced_sop_class_uid: pms_dicom::CT_IMAGE_SOP_CLASS_UID.to_string(),
            referenced_sop_instance_uid: referenced_uid,
        };
        structure_entries.push(pms_dicom::StructureEntry {
            roi_number,
            roi_name: poi.name.clone(),
            roi_display_color: None,
            generation_algorithm: String::new(),
            referenced_frame_of_reference_uid: frame_of_reference_uid.clone(),
            roi_volume: None,
            populate_observation_fields: false,
            observation_number: roi_number,
            interpreted_type: "MARKER".to_string(),
            roi_interpreter: String::new(),
            contours: vec![contour],
        });
    }

    for roi in &rois {
        roi_number += 1;
        let mut contours = Vec::new();
        for curve in &roi.curves {
            let mut points = curve.points.clone();
            // Pinnacle stores closed contours with the first point repeated at
            // the end; DICOM CLOSED_PLANAR drops that duplicate.
            if points.len() >= 2 && same_point(points[0], *points.last().unwrap()) {
                points.pop();
            }
            let z_key = (curve.points[0][2] * 10.0).round() as i64;
            let referenced_uid = slice_uid_by_z.get(&z_key).cloned();
            let mut contour_data = Vec::with_capacity(points.len() * 3);
            for point in &points {
                let mm = pms_pinnacle::to_dicom_mm(*point);
                for value in mm {
                    contour_data.push(pms_dicom::format_dicom_decimal(value));
                }
            }
            contours.push(pms_dicom::ContourEntry {
                geometric_type: "CLOSED_PLANAR".to_string(),
                number_of_points: points.len(),
                contour_data,
                referenced_sop_class_uid: pms_dicom::CT_IMAGE_SOP_CLASS_UID.to_string(),
                referenced_sop_instance_uid: referenced_uid,
            });
        }
        structure_entries.push(pms_dicom::StructureEntry {
            roi_number,
            roi_name: roi.name.clone(),
            roi_display_color: None,
            generation_algorithm: String::new(),
            referenced_frame_of_reference_uid: frame_of_reference_uid.clone(),
            roi_volume: None,
            populate_observation_fields: false,
            observation_number: roi_number,
            interpreted_type: map_interpreted_type(&roi.interpreted_type),
            roi_interpreter: String::new(),
            contours,
        });
    }

    let (date, time) = parse_series_datetime(
        &image
            .header
            .raw
            .get("SeriesDateTime")
            .cloned()
            .unwrap_or_default(),
    );
    let entry_count = structure_entries.len();
    let request = pms_dicom::WriteRtStructRequest {
        output_file: output.to_string_lossy().to_string(),
        struct_instance_uid: pms_dicom::generate_dicom_series_uid("RTSTRUCT", &fallback_seed),
        struct_series_instance_uid: pms_dicom::generate_dicom_series_uid(
            "RTSTRUCT",
            &format!("{fallback_seed}:series"),
        ),
        instance_creation_date: date.clone(),
        instance_creation_time: time.clone(),
        study_date: date.clone(),
        study_time: time.clone(),
        structure_set_date: None,
        structure_set_time: None,
        patient_name: image.header.patient_name.clone(),
        patient_id: image.header.patient_id.clone(),
        patient_birth_date: String::new(),
        patient_sex: String::new(),
        referring_physician_name: String::new(),
        physicians_of_record: String::new(),
        study_description: image.header.series_description.clone(),
        structure_set_label,
        study_id: String::new(),
        manufacturer_model_name: "PMS".to_string(),
        software_versions: vec![env!("CARGO_PKG_VERSION").to_string()],
        study_instance_uid: study_instance_uid.clone(),
        referenced_study_instance_uid: String::new(),
        frame_of_reference_uid: frame_of_reference_uid.clone(),
        referenced_series_instance_uid,
        structure_set_name: String::new(),
        series_number: String::new(),
        contour_images,
        structure_entries,
    };

    if let Err(error) = pms_dicom::write_rtstruct_file(&request) {
        eprintln!("failed to write RTSTRUCT: {error}");
        return ExitCode::from(1);
    }

    println!(
        "wrote RTSTRUCT with {entry_count} ROIs to {}",
        output.display()
    );
    ExitCode::SUCCESS
}

/// Maps a Pinnacle ROI interpreted type to a DICOM ROIInterpretedType value.
fn map_interpreted_type(value: &str) -> String {
    match value {
        "ORGAN" | "AVOIDANCE" | "GTV" | "CTV" | "PTV" | "MARKER" | "EXTERNAL" | "BOLUS" => {
            value.to_string()
        }
        _ => String::new(),
    }
}

/// Extracts the trial name (`Trial ={ Name = "..."`) from a `plan.Trial` file.
fn extract_trial_name(text: &str) -> Option<String> {
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with("};") {
            break;
        }
        if let Some(pos) = line.find('=') {
            let key = line[..pos].trim();
            if key == "Name" {
                let value = line[pos + 1..].trim().trim_end_matches(';').trim();
                return Some(value.trim_matches('"').to_string());
            }
        }
    }
    None
}

/// Whether two points are identical within a small tolerance.
fn same_point(a: [f64; 3], b: [f64; 3]) -> bool {
    a.iter().zip(b.iter()).all(|(x, y)| (x - y).abs() < 1e-9)
}
