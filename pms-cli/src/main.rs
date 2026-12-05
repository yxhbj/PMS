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
