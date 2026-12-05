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
    let PinnacleCommand::Ct {
        input,
        output,
        image_set,
    } = command;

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
