//! PMS command-line interface.

mod dicom_dvh;
mod slice_view;
mod web_ui;

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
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
    /// Convert a Pinnacle plan (CT + RTSTRUCT + RTPLAN + RTDOSE) to DICOM RT.
    Convert {
        /// Source patient directory or `.tar` archive.
        #[arg(long, short = 'i')]
        input: PathBuf,
        /// Output directory (receives CT/, RTSTRUCT, RTPLAN and RTDOSE).
        #[arg(long, short = 'o')]
        output: PathBuf,
        /// Plan index (defaults to 0).
        #[arg(long, default_value_t = 0)]
        plan: usize,
        /// Image set index that carries the referenced CT UIDs.
        #[arg(long, default_value_t = 0)]
        image_set: usize,
    },
    /// Parse a local Pinnacle archive or patient directory.
    Pinnacle {
        #[command(subcommand)]
        command: PinnacleCommand,
    },
    /// Compute a digitally reconstructed radiograph (DRR) from a CT series.
    Drr {
        /// Directory containing the CT DICOM slices.
        #[arg(long, short = 'i')]
        input: PathBuf,
        /// Output 16-bit PGM image file.
        #[arg(long, short = 'o')]
        output: PathBuf,
        /// Gantry angle in degrees.
        #[arg(long, default_value_t = 0.0)]
        gantry: f64,
        /// Image width in pixels.
        #[arg(long, default_value_t = 256)]
        width: u32,
        /// Image height in pixels.
        #[arg(long, default_value_t = 256)]
        height: u32,
    },
    /// Compute a beam's-eye-view (BEV) aperture from a DICOM RT Plan.
    Bev {
        /// DICOM RT Plan file.
        #[arg(long, short = 'i')]
        input: PathBuf,
        /// Beam number to extract.
        #[arg(long, default_value_t = 1)]
        beam: usize,
        /// Output JSON file (defaults to stdout). When `--ct` is given, this is
        /// the output PNG path for the BEV image (DRR + aperture overlay).
        #[arg(long, short = 'o')]
        output: Option<PathBuf>,
        /// Optional CT series directory; when provided, render the BEV as a PNG
        /// with the DRR background and the aperture overlaid.
        #[arg(long)]
        ct: Option<PathBuf>,
    },
    /// Convert a non-Pinnacle TPS source (Eclipse, Monaco, TOMO, TaiChi, VenusX,
    /// RayStation) to DICOM RT.
    ConvertTps {
        /// Source directory or archive for the selected TPS.
        #[arg(long, short = 'i')]
        source: PathBuf,
        /// Output directory receiving the DICOM RT objects.
        #[arg(long, short = 'o')]
        output: PathBuf,
        /// Target TPS; no auto-detection, choose the matching source format.
        #[arg(long)]
        tps: TpsChoice,
        /// TaiChi source model UID; auto-selected when the source has one model.
        #[arg(long)]
        plan_id: Option<String>,
        /// Eclipse FileData root; overrides the snapshot's declared root.
        #[arg(long)]
        data: Option<PathBuf>,
    },
    /// Start the local web GUI (select a data source and convert).
    Serve {
        /// TCP port to listen on.
        #[arg(long, default_value_t = 8079)]
        port: u16,
    },
    /// Render one CT slice (with optional dose colorwash and contour overlay)
    /// to a PNG image.
    Slice {
        /// Directory containing the CT DICOM slices.
        #[arg(long, short = 'i')]
        input: PathBuf,
        /// Slice index (0-based) along the superior-inferior axis.
        #[arg(long, default_value_t = 0)]
        index: usize,
        /// Output PNG file.
        #[arg(long, short = 'o')]
        output: PathBuf,
        /// Optional RTDOSE file for dose colorwash overlay.
        #[arg(long)]
        dose: Option<PathBuf>,
        /// Optional RTSTRUCT file for contour overlay.
        #[arg(long)]
        structure: Option<PathBuf>,
        /// ROI name(s) to draw; omit to draw every ROI.
        #[arg(long)]
        roi: Vec<String>,
        /// Window width in HU.
        #[arg(long, default_value_t = 400.0)]
        window: f64,
        /// Window level in HU.
        #[arg(long, default_value_t = 40.0)]
        level: f64,
    },
}

#[derive(Copy, Clone, ValueEnum)]
enum TpsChoice {
    Eclipse,
    Monaco,
    Tomo,
    Taichi,
    Venusx,
    Raystation,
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
    /// Convert a Pinnacle plan to DICOM RTPLAN.
    Rtplan {
        /// Patient directory or `.tar` archive.
        #[arg(long, short = 'i')]
        input: PathBuf,
        /// Output DICOM RTPLAN file path.
        #[arg(long, short = 'o')]
        output: PathBuf,
        /// Plan index (defaults to 0).
        #[arg(long, default_value_t = 0)]
        plan: usize,
        /// Image set index that carries the referenced CT UIDs.
        #[arg(long, default_value_t = 0)]
        image_set: usize,
    },
    /// Convert a Pinnacle plan's summed dose to DICOM RTDOSE.
    Rtdose {
        /// Patient directory or `.tar` archive.
        #[arg(long, short = 'i')]
        input: PathBuf,
        /// Output DICOM RTDOSE file path.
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
    /// Compute DVH directly from DICOM RTDOSE and RTSTRUCT files.
    FromDicom {
        /// DICOM RTDOSE file.
        #[arg(long)]
        dose: PathBuf,
        /// DICOM RTSTRUCT file.
        #[arg(long)]
        structure: PathBuf,
        /// ROI name(s) to compute; omit for all ROIs.
        #[arg(long)]
        roi: Vec<String>,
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

fn redirect_temp_if_needed() {
    let temp = std::env::temp_dir();
    let probe = temp.join(format!("pms-probe-{}.tmp", std::process::id()));
    if fs::write(&probe, b"ok").is_ok() {
        let _ = fs::remove_file(&probe);
        return;
    }
    let fallback = std::env::current_dir()
        .map(|dir| dir.join(".pms-tmp"))
        .unwrap_or_else(|_| PathBuf::from(".pms-tmp"));
    if fs::create_dir_all(&fallback).is_ok() {
        std::env::set_var("TMP", &fallback);
        std::env::set_var("TEMP", &fallback);
    }
}

fn run_serve(port: u16) -> ExitCode {
    match web_ui::serve(port) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::from(1)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_slice(
    input: PathBuf,
    index: usize,
    output: PathBuf,
    dose: Option<PathBuf>,
    structure: Option<PathBuf>,
    roi_filter: Vec<String>,
    window: f64,
    level: f64,
) -> ExitCode {
    let volume = match pms_drr::read_ct_series(&input) {
        Ok(volume) => volume,
        Err(error) => {
            eprintln!("failed to read CT series {}: {error}", input.display());
            return ExitCode::from(1);
        }
    };

    let dose_grid = match dose {
        Some(path) => match dicom_dvh::read_rtdose(&path) {
            Ok(grid) => Some(grid),
            Err(error) => {
                eprintln!("failed to read RTDOSE {}: {error}", path.display());
                return ExitCode::from(1);
            }
        },
        None => None,
    };

    let rois = match structure {
        Some(path) => match dicom_dvh::read_rtstruct(&path) {
            Ok(rois) => Some(rois),
            Err(error) => {
                eprintln!("failed to read RTSTRUCT {}: {error}", path.display());
                return ExitCode::from(1);
            }
        },
        None => None,
    };

    let rendered = slice_view::render_ct_slice(
        &volume,
        index,
        window,
        level,
        dose_grid.as_ref(),
        rois.as_deref(),
        &roi_filter,
    );

    if let Err(error) =
        slice_view::write_png(&output, rendered.width, rendered.height, &rendered.rgba)
    {
        eprintln!("failed to write {}: {error}", output.display());
        return ExitCode::from(1);
    }

    println!(
        "wrote CT slice {}/{} ({}x{}) to {}",
        index.min((volume.slices - 1) as usize),
        volume.slices,
        rendered.width,
        rendered.height,
        output.display()
    );
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    redirect_temp_if_needed();
    let cli = Cli::parse();
    match cli.command {
        Command::Dvh { command } => run_dvh(command),
        Command::Convert {
            input,
            output,
            plan,
            image_set,
        } => run_convert(input, output, plan, image_set),
        Command::Pinnacle { command } => run_pinnacle(command),
        Command::Drr {
            input,
            output,
            gantry,
            width,
            height,
        } => run_drr(input, output, gantry, width, height),
        Command::Bev {
            input,
            beam,
            output,
            ct,
        } => run_bev(input, beam, output, ct),
        Command::ConvertTps {
            source,
            output,
            tps,
            plan_id,
            data,
        } => run_convert_tps(source, output, tps, plan_id, data),
        Command::Serve { port } => run_serve(port),
        Command::Slice {
            input,
            index,
            output,
            dose,
            structure,
            roi,
            window,
            level,
        } => run_slice(input, index, output, dose, structure, roi, window, level),
    }
}

fn run_dvh(command: DvhCommand) -> ExitCode {
    match command {
        DvhCommand::Extract { input, format, out } => run_dvh_extract(input, format, out),
        DvhCommand::FromDicom {
            dose,
            structure,
            roi,
            format,
            out,
        } => run_dvh_from_dicom(dose, structure, roi, format, out),
    }
}

fn run_dvh_extract(input: PathBuf, format: DvhFormat, out: Option<PathBuf>) -> ExitCode {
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

    emit_dvh_output(&parsed.grid, &parsed.rois, &parsed.params, format, out)
}

fn run_dvh_from_dicom(
    dose: PathBuf,
    structure: PathBuf,
    roi_filter: Vec<String>,
    format: DvhFormat,
    out: Option<PathBuf>,
) -> ExitCode {
    let grid = match dicom_dvh::read_rtdose(&dose) {
        Ok(grid) => grid,
        Err(error) => {
            eprintln!("failed to read RTDOSE {}: {error}", dose.display());
            return ExitCode::from(1);
        }
    };
    let mut rois = match dicom_dvh::read_rtstruct(&structure) {
        Ok(rois) => rois,
        Err(error) => {
            eprintln!("failed to read RTSTRUCT {}: {error}", structure.display());
            return ExitCode::from(1);
        }
    };
    if !roi_filter.is_empty() {
        rois.retain(|roi| roi_filter.iter().any(|name| name == &roi.name));
    }
    emit_dvh_output(&grid, &rois, &DvhParams::default(), format, out)
}

fn emit_dvh_output(
    grid: &DoseGrid,
    rois: &[Roi],
    params: &DvhParams,
    format: DvhFormat,
    out: Option<PathBuf>,
) -> ExitCode {
    let mut results = Vec::new();
    for roi in rois {
        match compute_dvh(grid, roi, params) {
            Ok(result) => results.push(result),
            Err(error) => {
                eprintln!("skipping ROI '{}': {error}", roi.name);
            }
        }
    }

    let rendered = match format {
        DvhFormat::Json => match serde_json::to_string_pretty(&JsonOutput {
            dose_unit: grid.dose_unit.clone(),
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
    match command {
        PinnacleCommand::Ct {
            input,
            output,
            image_set,
        } => run_pinnacle_ct(input, output, image_set),
        PinnacleCommand::Rtstruct {
            input,
            output,
            plan,
            image_set,
        } => run_pinnacle_rtstruct(input, output, plan, image_set),
        PinnacleCommand::Rtplan {
            input,
            output,
            plan,
            image_set,
        } => run_pinnacle_rtplan(input, output, plan, image_set),
        PinnacleCommand::Rtdose {
            input,
            output,
            plan,
            image_set,
        } => run_pinnacle_rtdose(input, output, plan, image_set),
    }
}

/// Computes a DRR from a DICOM CT series and writes a 16-bit PGM image.
fn run_drr(input: PathBuf, output: PathBuf, gantry: f64, width: u32, height: u32) -> ExitCode {
    let volume = match pms_drr::read_ct_series(&input) {
        Ok(volume) => volume,
        Err(error) => {
            eprintln!("failed to read CT series {}: {error}", input.display());
            return ExitCode::from(1);
        }
    };

    let mut params = pms_drr::DrrParams::for_volume(&volume);
    params.gantry_angle_deg = gantry;
    params.width = width;
    params.height = height;

    let drr = pms_drr::compute_drr(&volume, &params);

    if let Err(error) = write_pgm16(&output, width, height, &drr) {
        eprintln!("failed to write {}: {error}", output.display());
        return ExitCode::from(1);
    }

    println!(
        "wrote {}x{} DRR (gantry {gantry} deg) from {} CT slices to {}",
        width,
        height,
        volume.slices,
        output.display()
    );
    ExitCode::SUCCESS
}

/// Computes a BEV aperture from a DICOM RT Plan and prints it as JSON. When a
/// CT series directory is provided, instead renders the beam's-eye view as a
/// PNG: a DRR of the patient from the beam's eye with the aperture overlaid.
#[allow(clippy::too_many_arguments)]
fn run_bev(input: PathBuf, beam: usize, output: Option<PathBuf>, ct: Option<PathBuf>) -> ExitCode {
    let aperture = match pms_bev::compute_bev(&input, beam) {
        Ok(aperture) => aperture,
        Err(error) => {
            eprintln!("failed to compute BEV for {}: {error}", input.display());
            return ExitCode::from(1);
        }
    };

    if let Some(ct_dir) = ct {
        let output_path = match output {
            Some(path) => path,
            None => {
                eprintln!("--output <png> is required when --ct is provided");
                return ExitCode::from(1);
            }
        };
        let volume = match pms_drr::read_ct_series(&ct_dir) {
            Ok(volume) => volume,
            Err(error) => {
                eprintln!("failed to read CT series {}: {error}", ct_dir.display());
                return ExitCode::from(1);
            }
        };
        let rendered = slice_view::render_bev_drr(&volume, &aperture);
        if let Err(error) = slice_view::write_png(
            &output_path,
            rendered.width,
            rendered.height,
            &rendered.rgba,
        ) {
            eprintln!("failed to write {}: {error}", output_path.display());
            return ExitCode::from(1);
        }
        println!(
            "wrote BEV (gantry {} deg) with DRR background and aperture overlay to {}",
            aperture.gantry_deg,
            output_path.display()
        );
        return ExitCode::SUCCESS;
    }

    let rendered = match serde_json::to_string_pretty(&aperture) {
        Ok(json) => json,
        Err(error) => {
            eprintln!("failed to encode BEV output: {error}");
            return ExitCode::from(1);
        }
    };

    match output {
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

/// Writes a big-endian 16-bit P5 PGM, scaling `values` to `[0, 65535]`.
fn write_pgm16(
    path: &std::path::Path,
    width: u32,
    height: u32,
    values: &[f32],
) -> Result<(), String> {
    let (min, max) = values
        .iter()
        .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), v| {
            (lo.min(*v), hi.max(*v))
        });

    let mut bytes = Vec::with_capacity(16 + values.len() * 2);
    bytes.extend_from_slice(format!("P5\n{width} {height}\n65535\n").as_bytes());

    if max > min {
        let scale = 65535.0 / (max - min);
        for value in values {
            let gray = ((value - min) * scale).round().clamp(0.0, 65535.0) as u16;
            bytes.extend_from_slice(&gray.to_be_bytes());
        }
    } else {
        for _ in values {
            bytes.extend_from_slice(&0u16.to_be_bytes());
        }
    }

    std::fs::write(path, bytes).map_err(|e| e.to_string())
}

/// Runs the full Pinnacle conversion chain (CT, RTSTRUCT, RTPLAN, RTDOSE).
fn run_convert(input: PathBuf, output: PathBuf, plan: usize, image_set: usize) -> ExitCode {
    if let Err(error) = fs::create_dir_all(&output) {
        eprintln!(
            "failed to create output directory {}: {error}",
            output.display()
        );
        return ExitCode::from(1);
    }

    let ct_dir = output.join("CT");
    eprintln!("[CT] converting...");
    if run_pinnacle_ct(input.clone(), ct_dir, image_set) != ExitCode::SUCCESS {
        return ExitCode::from(1);
    }

    let rtstruct = output.join(format!("RTSTRUCT_plan{plan:02}.dcm"));
    eprintln!("[RTSTRUCT] converting...");
    if run_pinnacle_rtstruct(input.clone(), rtstruct, plan, image_set) != ExitCode::SUCCESS {
        return ExitCode::from(1);
    }

    let rtplan = output.join(format!("RTPLAN_plan{plan:02}.dcm"));
    eprintln!("[RTPLAN] converting...");
    if run_pinnacle_rtplan(input.clone(), rtplan, plan, image_set) != ExitCode::SUCCESS {
        return ExitCode::from(1);
    }

    let rtdose = output.join(format!("RTDOSE_plan{plan:02}.dcm"));
    eprintln!("[RTDOSE] converting...");
    if run_pinnacle_rtdose(input.clone(), rtdose, plan, image_set) != ExitCode::SUCCESS {
        return ExitCode::from(1);
    }

    println!(
        "converted plan {} (CT + RTSTRUCT + RTPLAN + RTDOSE) to {}",
        plan,
        output.display()
    );
    ExitCode::SUCCESS
}

fn run_convert_tps(
    source: PathBuf,
    output: PathBuf,
    tps: TpsChoice,
    plan_id: Option<String>,
    data: Option<PathBuf>,
) -> ExitCode {
    let progress = |message: &str| eprintln!("[pms] {message}");

    let (source_root, extracted) = match maybe_extract_source(&source, &output) {
        Ok(resolved) => resolved,
        Err(error) => {
            eprintln!("failed to prepare source: {error}");
            return ExitCode::from(1);
        }
    };

    let mut options = pms_convert::ExportOptions::default();
    if let Some(model_uid) = plan_id {
        options.plan_ids = vec![model_uid];
    }

    if matches!(tps, TpsChoice::Taichi) {
        let patient_dir = match resolve_taichi_patient(&source_root) {
            Ok(dir) => dir,
            Err(error) => {
                cleanup_extracted(extracted, &source_root);
                eprintln!("{error}");
                return ExitCode::from(1);
            }
        };
        if options.plan_ids.is_empty() {
            match discover_taichi_model(&patient_dir) {
                Ok(model_uid) => {
                    eprintln!("[pms] TaiChi model auto-selected: {model_uid}");
                    options.plan_ids = vec![model_uid];
                }
                Err(error) => {
                    cleanup_extracted(extracted, &source_root);
                    eprintln!("{error}");
                    return ExitCode::from(1);
                }
            }
        }
        let status = run_convert_taichi(&patient_dir, &output, &options);
        cleanup_extracted(extracted, &source_root);
        return status;
    }

    if matches!(tps, TpsChoice::Raystation) {
        let status = run_convert_raystation_multi(&source_root, &output, &options);
        cleanup_extracted(extracted, &source_root);
        return status;
    }

    let result = match tps {
        TpsChoice::Eclipse => match data {
            Some(file_data_root) => pms_convert::eclipse_export::export_eclipse_archive_with_root(
                &source_root,
                &file_data_root,
                &output,
                &options,
                &progress,
            ),
            None => pms_convert::eclipse_export::export_eclipse_archive(
                &source_root,
                &output,
                &options,
                &progress,
            ),
        },
        TpsChoice::Monaco => pms_convert::monaco_archive::export_monaco_directory(
            &source_root,
            &output,
            &options,
            &progress,
        ),
        TpsChoice::Tomo => pms_convert::tomo_archive::export_tomo_archive(
            &source_root,
            &output,
            &options,
            &progress,
        ),
        TpsChoice::Venusx => pms_convert::venusx_archive::export_venusx_source(
            &source_root,
            &output,
            &options,
            &progress,
        ),
        TpsChoice::Taichi | TpsChoice::Raystation => {
            unreachable!("TaiChi and RayStation are dispatched before this match")
        }
    };

    cleanup_extracted(extracted, &source_root);

    match result {
        Ok(0) => {
            println!(
                "converted {} source to {}",
                tps_label(tps),
                output.display()
            );
            ExitCode::SUCCESS
        }
        Ok(status) => {
            eprintln!("conversion finished with status {status}");
            ExitCode::from(1)
        }
        Err(error) => {
            eprintln!("conversion failed: {error}");
            ExitCode::from(1)
        }
    }
}

/// When `source` is a `.zip` archive, extract it to a sibling staging
/// directory next to `output` and return the staging root. Otherwise return
/// the source path unchanged. The staging directory is removed by
/// [`cleanup_extracted`] once conversion finishes.
fn maybe_extract_source(source: &Path, output: &Path) -> Result<(PathBuf, bool), String> {
    let is_zip = source.is_file()
        && source
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"));
    if !is_zip {
        return Ok((source.to_path_buf(), false));
    }

    let staging = PathBuf::from(format!("{}.extracted", output.display()));
    if staging.exists() {
        fs::remove_dir_all(&staging)
            .map_err(|error| format!("cannot clear staging {}: {error}", staging.display()))?;
    }
    fs::create_dir_all(&staging)
        .map_err(|error| format!("cannot create staging {}: {error}", staging.display()))?;
    extract_zip(source, &staging)?;
    Ok((staging, true))
}

fn cleanup_extracted(extracted: bool, staging: &Path) {
    if extracted {
        let _ = fs::remove_dir_all(staging);
    }
}

fn extract_zip(source: &Path, dest: &Path) -> Result<(), String> {
    let file = fs::File::open(source)
        .map_err(|error| format!("cannot open archive {}: {error}", source.display()))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|error| format!("cannot read archive {}: {error}", source.display()))?;
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|error| format!("cannot read entry {index}: {error}"))?;
        let Some(rel_path) = entry.enclosed_name() else {
            continue;
        };
        let out_path = dest.join(rel_path);
        if entry.is_dir() {
            fs::create_dir_all(&out_path)
                .map_err(|error| format!("cannot create {}: {error}", out_path.display()))?;
        } else {
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent)
                    .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
            }
            let mut out_file = fs::File::create(&out_path)
                .map_err(|error| format!("cannot create {}: {error}", out_path.display()))?;
            io::copy(&mut entry, &mut out_file)
                .map_err(|error| format!("cannot write {}: {error}", out_path.display()))?;
        }
    }
    Ok(())
}

/// Resolve a TaiChi patient directory from either a patient directory itself
/// or a root containing patient directories. Errors when a root holds more
/// than one patient so the caller can select a single source.
fn resolve_taichi_patient(input: &Path) -> Result<PathBuf, String> {
    if pms_taichi::detect_patient_directory(input).is_candidate {
        return Ok(input.to_path_buf());
    }
    if !input.is_dir() {
        return Err(format!(
            "TaiChi source {} is not a directory",
            input.display()
        ));
    }
    let mut candidates = fs::read_dir(input)
        .map_err(|error| format!("cannot read TaiChi root {}: {error}", input.display()))?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_dir() && pms_taichi::detect_patient_directory(path).is_candidate)
        .collect::<Vec<_>>();
    candidates.sort();
    match candidates.len() {
        1 => Ok(candidates.remove(0)),
        0 => Err(format!(
            "no TaiChi patient directory found under {}",
            input.display()
        )),
        count => Err(format!(
            "{count} TaiChi patient directories found under {}; extract and pass one patient directory as --source",
            input.display()
        )),
    }
}

/// Discover the TaiChi source model UID from the patient packet. Returns an
/// error listing the choices when the source carries more than one model.
fn discover_taichi_model(input: &Path) -> Result<String, String> {
    let options = pms_taichi::TaichiProbeOptions {
        scan_patient_data: true,
        decode_images: false,
    };
    let probe = pms_taichi::probe_root_with_options(input, options)
        .map_err(|error| format!("TaiChi probe failed: {error}"))?;
    let inventory = probe
        .inventory
        .ok_or_else(|| "TaiChi source has no patient inventory".to_string())?;
    let mut models: Vec<(String, String)> = Vec::new();
    for case in &inventory.cases {
        if let Some(scan) = &case.patient_data {
            if let Some(model_list) = &scan.model_list {
                for model in &model_list.models {
                    let entry = (model.model_uid.clone(), model.model_name.clone());
                    if !models.contains(&entry) {
                        models.push(entry);
                    }
                }
            }
        }
    }
    match models.as_slice() {
        [] => Err(
            "no TaiChi model discovered from patient data; pass --plan-id <model-uid> explicitly"
                .to_string(),
        ),
        [(uid, _)] => Ok(uid.clone()),
        many => {
            let listing = many
                .iter()
                .map(|(uid, name)| format!("  {name} = {uid}"))
                .collect::<Vec<_>>()
                .join("\n");
            Err(format!(
                "multiple TaiChi models discovered; pass --plan-id explicitly:\n{listing}"
            ))
        }
    }
}

fn run_convert_taichi(
    source: &Path,
    output: &Path,
    options: &pms_convert::ExportOptions,
) -> ExitCode {
    match pms_convert::taichi_archive::export_taichi_directory_best_effort(source, output, options)
    {
        Ok(attempt) => {
            let status = pms_convert::conversion_outcome::conversion_status(
                attempt.output_count,
                &attempt.object_issues,
            );
            for issue in &attempt.object_issues {
                eprintln!("[pms] {}: {}", issue.object, issue.reason);
            }
            match status {
                pms_convert::conversion_outcome::ConversionStatus::Success
                | pms_convert::conversion_outcome::ConversionStatus::PartialSuccess => {
                    println!("converted TaiChi source to {}", output.display());
                    ExitCode::SUCCESS
                }
                _ => {
                    eprintln!("TaiChi conversion produced no complete output");
                    ExitCode::from(1)
                }
            }
        }
        Err(error) => {
            eprintln!("TaiChi conversion failed: {error}");
            ExitCode::from(1)
        }
    }
}

fn collect_rsbak_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_rsbak_files(&path, out);
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("rsbak"))
        {
            out.push(path);
        }
    }
}

/// Converts a RayStation source that is either a single `.rsbak` archive or a
/// directory: a directory is searched recursively for all `.rsbak` backups and
/// each one is converted into `output`.
fn run_convert_raystation_multi(
    source: &Path,
    output: &Path,
    options: &pms_convert::ExportOptions,
) -> ExitCode {
    let mut backups = Vec::new();
    if source.is_dir() {
        collect_rsbak_files(source, &mut backups);
        backups.sort();
        if backups.is_empty() {
            eprintln!(
                "RayStation source {} contains no .rsbak backup files",
                source.display()
            );
            return ExitCode::from(1);
        }
        eprintln!(
            "[pms] found {} RayStation backup file(s) under {}",
            backups.len(),
            source.display()
        );
    } else {
        backups.push(source.to_path_buf());
    }

    let mut succeeded = 0usize;
    for backup in &backups {
        eprintln!("[pms] converting {}", backup.display());
        if run_convert_raystation(backup, output, options) == ExitCode::SUCCESS {
            succeeded += 1;
        }
    }

    if succeeded == 0 {
        eprintln!(
            "RayStation conversion produced no output from {} backup file(s)",
            backups.len()
        );
        ExitCode::from(1)
    } else {
        eprintln!(
            "converted {}/{} RayStation backup file(s) to {}",
            succeeded,
            backups.len(),
            output.display()
        );
        ExitCode::SUCCESS
    }
}

fn run_convert_raystation(
    source: &Path,
    output: &Path,
    options: &pms_convert::ExportOptions,
) -> ExitCode {
    let _ = options;
    let context = match pms_convert::RayStationPatientContext::load(source) {
        Ok(context) => context,
        Err(error) => {
            eprintln!("RayStation conversion failed: {error}");
            return ExitCode::from(1);
        }
    };

    if let Err(error) = pms_convert::write_raystation_export_summary(output, &context) {
        eprintln!("[pms] summary: {error}");
    }

    let mut exported_image_sets: Vec<String> = Vec::new();
    for image in &context.images {
        if !image.image_stack.has_dicom_dataset_payload || !image.image_stack.has_pixel_data_payload
        {
            eprintln!(
                "[pms] skipping image set {}: missing DICOM dataset or pixel payload",
                image.image_set_id
            );
            continue;
        }
        match pms_convert::raystation_image::export_raystation_image_set(
            context.case.patient_dir(),
            &image.image_stack,
            &image.export_input,
            context.patient_meta(),
            output,
        ) {
            Ok(result) => {
                eprintln!(
                    "[pms] RayStation image set {} -> {} slices",
                    image.image_set_id,
                    result.output_files.len()
                );
                exported_image_sets.push(image.image_set_id.clone());
            }
            Err(error) => eprintln!("[pms] image set {} failed: {error}", image.image_set_id),
        }
    }

    let mut exported_rtstruct_plan_ids: Vec<String> = Vec::new();
    for plan in &context.plans {
        let Some(primary_image) = context
            .images
            .iter()
            .find(|image| image.image_set_id == plan.primary_image_set_id)
        else {
            eprintln!(
                "[pms] RTSTRUCT skip {}: primary image {} missing",
                plan.export_input.plan_name, plan.primary_image_set_id
            );
            continue;
        };
        if !exported_image_sets
            .iter()
            .any(|id| id == &plan.primary_image_set_id)
        {
            eprintln!(
                "[pms] RTSTRUCT skip {}: primary image was not written",
                plan.export_input.plan_name
            );
            continue;
        }
        if !pms_convert::raystation_rtstruct_blockers(plan, Some(primary_image)).is_empty() {
            eprintln!(
                "[pms] RTSTRUCT skip {}: source blockers",
                plan.export_input.plan_name
            );
            continue;
        }
        match pms_convert::raystation_rtstruct_export::export_raystation_rtstruct_for_plan(
            &context,
            plan,
            primary_image,
            output,
        ) {
            Ok(path) => {
                eprintln!("[pms] RTSTRUCT {path}");
                exported_rtstruct_plan_ids.push(plan.plan_id.clone());
            }
            Err(error) => eprintln!(
                "[pms] RTSTRUCT {} failed: {error}",
                plan.export_input.plan_name
            ),
        }
    }

    let mut exported_rtplan_plan_ids: Vec<String> = Vec::new();
    for plan in &context.plans {
        if !exported_rtstruct_plan_ids.contains(&plan.plan_id) {
            eprintln!(
                "[pms] RTPLAN skip {}: referenced RTSTRUCT was not written",
                plan.export_input.plan_name
            );
            continue;
        }
        match context.build_plan_rtplan_export_request(&plan.plan_id, output) {
            Ok(Some(request)) => match pms_dicom::export_rtplan(&request.write_request) {
                Ok(response) if response.beam_count > 0 => {
                    eprintln!("[pms] RTPLAN {} beams", response.beam_count);
                    exported_rtplan_plan_ids.push(plan.plan_id.clone());
                }
                Ok(_) => eprintln!("[pms] RTPLAN {}: zero beams", plan.export_input.plan_name),
                Err(error) => eprintln!(
                    "[pms] RTPLAN {} failed: {error}",
                    plan.export_input.plan_name
                ),
            },
            Ok(None) => eprintln!("[pms] RTPLAN skip {}", plan.export_input.plan_name),
            Err(error) => eprintln!(
                "[pms] RTPLAN {} failed: {error}",
                plan.export_input.plan_name
            ),
        }
    }

    let mut dose_count = 0;
    for plan in &context.plans {
        if !exported_rtplan_plan_ids.contains(&plan.plan_id) {
            continue;
        }
        match context.build_plan_rtdose_export_request(&plan.plan_id, output) {
            Ok(Some(request)) => {
                match pms_convert::export_preordered_rtdose_f64(
                    &request.write_request,
                    &request.preordered_values_f64,
                ) {
                    Ok(response) if response.has_output => {
                        eprintln!("[pms] RTDOSE");
                        dose_count += 1;
                    }
                    Ok(_) => eprintln!("[pms] RTDOSE {}: no output", plan.export_input.plan_name),
                    Err(error) => eprintln!(
                        "[pms] RTDOSE {} failed: {error}",
                        plan.export_input.plan_name
                    ),
                }
            }
            Ok(None) => {}
            Err(error) => eprintln!(
                "[pms] RTDOSE {} failed: {error}",
                plan.export_input.plan_name
            ),
        }
        let fraction_requests =
            match context.build_plan_fraction_rtdose_export_requests(&plan.plan_id, output) {
                Ok(requests) => requests,
                Err(error) => {
                    eprintln!(
                        "[pms] fraction RTDOSE {} failed: {error}",
                        plan.export_input.plan_name
                    );
                    continue;
                }
            };
        for request in fraction_requests {
            match pms_convert::export_preordered_rtdose_f64(
                &request.write_request,
                &request.preordered_values_f64,
            ) {
                Ok(response) if response.has_output => dose_count += 1,
                Ok(_) => eprintln!(
                    "[pms] fraction RTDOSE {}: no output",
                    plan.export_input.plan_name
                ),
                Err(error) => eprintln!(
                    "[pms] fraction RTDOSE {} failed: {error}",
                    plan.export_input.plan_name
                ),
            }
        }
    }

    if exported_image_sets.is_empty()
        && exported_rtstruct_plan_ids.is_empty()
        && exported_rtplan_plan_ids.is_empty()
        && dose_count == 0
    {
        eprintln!("RayStation conversion produced no output");
        return ExitCode::from(1);
    }

    println!("converted RayStation source to {}", output.display());
    ExitCode::SUCCESS
}

fn tps_label(tps: TpsChoice) -> &'static str {
    match tps {
        TpsChoice::Eclipse => "Eclipse",
        TpsChoice::Monaco => "Monaco",
        TpsChoice::Tomo => "TOMO",
        TpsChoice::Taichi => "TaiChi",
        TpsChoice::Venusx => "VenusX",
        TpsChoice::Raystation => "RayStation",
    }
}

fn run_pinnacle_ct(input: PathBuf, output: PathBuf, image_set: usize) -> ExitCode {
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

fn run_pinnacle_rtplan(input: PathBuf, output: PathBuf, plan: usize, image_set: usize) -> ExitCode {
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

    let trial_text = match pms_pinnacle::read_plan_text(&plan_dir, "plan.Trial") {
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
    let roi_text = match pms_pinnacle::read_plan_text(&plan_dir, "plan.roi") {
        Ok(text) => text,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(1);
        }
    };
    let machine_text =
        pms_pinnacle::read_plan_text(&plan_dir, "plan.Pinnacle.Machines").unwrap_or_default();

    let trial = pms_pinnacle::parse_trial_file(&trial_text);
    let pois = pms_pinnacle::parse_points_file(&points_text);
    let rois = pms_pinnacle::parse_roi_file(&roi_text);
    let machine = pms_pinnacle::parse_machine_file(&machine_text);

    if trial.beams.is_empty() {
        eprintln!("plan {plan} has no beams in plan.Trial");
        return ExitCode::from(1);
    }

    // Isocenter = the plan's "iso" point of interest, mapped to DICOM mm.
    let iso = pois
        .iter()
        .find(|poi| poi.name == "iso")
        .map(|poi| pms_pinnacle::to_dicom_mm(poi.position))
        .unwrap_or([0.0, 0.0, 0.0]);

    // Reference identity from the image set.
    let fallback_seed = input.display().to_string();
    let frame_of_reference_uid = image
        .image_info
        .first()
        .map(|e| e.frame_uid.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| pms_dicom::generate_dicom_series_uid("RTPLAN", &fallback_seed));
    let study_instance_uid = image
        .image_info
        .first()
        .map(|e| e.study_instance_uid.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| pms_dicom::generate_dicom_series_uid("RTPLAN", &fallback_seed));
    let referenced_rtstruct_uid = image
        .image_info
        .first()
        .map(|e| e.series_uid.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| pms_dicom::generate_dicom_series_uid("RTPLAN", &fallback_seed));

    // Leaf geometry: default to the Edge 60-leaf layout when the machine file
    // is absent.
    let leaf_pairs: Vec<pms_dicom::LeafPair> = machine
        .as_ref()
        .map(|m| m.leaf_pairs.clone())
        .filter(|pairs| !pairs.is_empty())
        .unwrap_or_else(edge_mlc_leaf_pairs)
        .into_iter()
        .map(|leaf| pms_dicom::LeafPair {
            center_position: leaf.y_center_cm,
            width: leaf.width_cm,
        })
        .collect();

    let sad_mm = machine
        .as_ref()
        .map(|m| m.sad_cm * 10.0)
        .filter(|value| *value > 0.0)
        .unwrap_or(1000.0);

    // Prescription.
    let prescription = trial.prescription.clone().unwrap_or_default();
    let prescription_dose = if prescription.dose_cgy > 0.0 {
        prescription.dose_cgy
    } else {
        100.0
    };

    let mut beams: Vec<pms_dicom::BeamInput> = Vec::new();
    for (index, beam) in trial.beams.iter().enumerate() {
        let mut control_points = Vec::new();
        // Pinnacle control-point weights are per-segment increments; the
        // writer sums and normalizes them back into cumulative meterset
        // weights.
        for cp in beam.control_points.iter() {
            // DICOM MLCX is bank-major with reversed leaf order: the A (X1)
            // bank is negated, the B (X2) bank is kept.
            let mut raw_values = Vec::with_capacity(cp.mlc.len() * 2);
            for pair in cp.mlc.iter().rev() {
                raw_values.push(format_dicom_decimal_str(-pair.0));
                raw_values.push(format_dicom_decimal_str(pair.1));
            }

            control_points.push(pms_dicom::ControlPointInput {
                weight: cp.weight,
                left_jaw_position: cp.left_jaw,
                right_jaw_position: cp.right_jaw,
                top_jaw_position: cp.top_jaw,
                bottom_jaw_position: cp.bottom_jaw,
                mlc_leaf_positions_raw: if raw_values.is_empty() {
                    None
                } else {
                    Some(raw_values.join(","))
                },
                gantry: cp.gantry,
                collimator: cp.collimator,
                couch: cp.couch,
                wedge_name: None,
                wedge_angle: None,
                wedge_orientation: None,
                isocenter_position: None,
                table_top_vertical_position: None,
                table_top_longitudinal_position: None,
                table_top_lateral_position: None,
                table_top_pitch_angle: None,
                table_top_roll_angle: None,
                private_tags: Vec::new(),
            });
        }

        beams.push(pms_dicom::BeamInput {
            name: beam.name.clone(),
            field_id: None,
            beam_number: Some((index + 1) as i64),
            beam_dose_value: None,
            modality: beam.modality.clone(),
            set_beam_type: beam.set_beam_type.clone(),
            treatment_delivery_type: "TREATMENT".to_string(),
            machine_name_and_version: beam.machine_name_and_version.clone(),
            machine_energy_name: beam.machine_energy_name.clone(),
            source_axis_distance_mm: Some(sad_mm),
            ssd: sad_mm / 10.0,
            dose_rate: None,
            x_jaws: Some(true),
            primary_dosimeter_unit: Some("MU".to_string()),
            beam_description: None,
            device_types: None,
            private_tags: Vec::new(),
            prescription_point_name: Some(beam.isocenter_name.clone()),
            prescription_name: beam.prescription_name.clone(),
            prescription_dose,
            normalized_dose: 0.0,
            monitor_units: if beam.mu > 0.0 { Some(beam.mu) } else { None },
            gantry_is_ccw: None,
            gantry_is_cw: None,
            control_points,
        });
    }

    let prepare_request = pms_dicom::PrepareRtPlanRequest {
        patient_position: image.header.patient_position.clone(),
        iso_center: iso.to_vec(),
        _machine_name: None,
        _machine_version_timestamp: None,
        machine_type: machine.as_ref().map(|m| m.name.clone()),
        leaf_pairs,
        photon_energies: vec![pms_dicom::PhotonEnergy {
            name: "6MV".to_string(),
            dose_per_mu_at_calibration: 1.0,
        }],
        prescriptions: vec![pms_dicom::Prescription {
            name: prescription.name.clone(),
            number_of_fractions: if prescription.fractions > 0.0 {
                prescription.fractions
            } else {
                1.0
            },
            dose_value: Some(prescription_dose / 100.0),
            dose_volume: Some(100.0),
            dose_absolute_volume: Some(0.0),
            prescription_type: Some("DoseAtVolume".to_string()),
            relative_prescription_level: Some(1.0),
            referenced_roi_number: rois
                .iter()
                .position(|roi| roi.name == prescription.roi_name)
                .map(|index| (index + 1) as i64),
        }],
        dose_reference_points: Vec::new(),
        points: pois
            .iter()
            .map(|poi| pms_dicom::PointEntry {
                name: poi.name.clone(),
                refpoint: pms_pinnacle::to_dicom_mm(poi.position).to_vec(),
            })
            .collect(),
        beams,
    };

    let (date, time) = parse_series_datetime(
        &image
            .header
            .raw
            .get("SeriesDateTime")
            .cloned()
            .unwrap_or_default(),
    );

    let request = pms_dicom::WriteRtPlanRequest {
        output_file: output.to_string_lossy().to_string(),
        plan_instance_uid: pms_dicom::generate_dicom_series_uid("RTPLAN", &fallback_seed),
        struct_instance_uid: referenced_rtstruct_uid.clone(),
        instance_creation_date: date.clone(),
        study_date: date.clone(),
        study_time: time.clone(),
        rtplan_date: String::new(),
        rtplan_time: String::new(),
        operators_name: String::new(),
        approval_status: String::new(),
        rtplan_intent: String::new(),
        software_versions: vec![env!("CARGO_PKG_VERSION").to_string()],
        physicians_of_record: String::new(),
        patient_name: image.header.patient_name.clone(),
        patient_id: image.header.patient_id.clone(),
        patient_birth_date: String::new(),
        patient_sex: String::new(),
        study_id: String::new(),
        study_instance_uid,
        frame_of_reference_uid,
        rtplan_label: format!("{}.0", trial.name),
        rtplan_name: trial.name.clone(),
        rtplan_description: String::new(),
        prepare_request,
    };

    if let Err(error) = pms_dicom::export_rtplan(&request) {
        eprintln!("failed to write RTPLAN: {error}");
        return ExitCode::from(1);
    }

    println!(
        "wrote RTPLAN '{}' with {} beams to {}",
        trial.name,
        trial.beams.len(),
        output.display()
    );
    ExitCode::SUCCESS
}

/// Default Varian Edge 60-leaf MLC geometry: outer leaves 0.5 cm wide, central
/// 32 leaves 0.25 cm wide.
fn edge_mlc_leaf_pairs() -> Vec<pms_pinnacle::LeafPairGeometry> {
    let mut pairs = Vec::new();
    let mut y = -10.75;
    for index in 0..60 {
        let width = if (14..=45).contains(&index) {
            0.25
        } else {
            0.5
        };
        pairs.push(pms_pinnacle::LeafPairGeometry {
            y_center_cm: y,
            width_cm: width,
        });
        y += width / 2.0;
        if index < 59 {
            let next_width = if (14..=44).contains(&index) {
                0.25
            } else {
                0.5
            };
            y += next_width / 2.0;
        }
    }
    pairs
}

fn format_dicom_decimal_str(value: f64) -> String {
    format!("{:.6}", value)
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_string()
}

fn run_pinnacle_rtdose(input: PathBuf, output: PathBuf, plan: usize, image_set: usize) -> ExitCode {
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

    let trial_text = match pms_pinnacle::read_plan_text(&plan_dir, "plan.Trial") {
        Ok(text) => text,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(1);
        }
    };
    let trial = pms_pinnacle::parse_trial_file(&trial_text);

    let Some(grid) = trial.dose_grid.clone() else {
        eprintln!("plan {plan} has no dose grid in plan.Trial");
        return ExitCode::from(1);
    };

    let voxel_count = grid.dimensions[0] * grid.dimensions[1] * grid.dimensions[2];
    let beam_mu: Vec<f64> = trial.beams.iter().map(|beam| beam.mu).collect();
    let beam_indices: Vec<Option<u32>> = trial
        .beams
        .iter()
        .map(|beam| beam.dose_volume_xdr)
        .collect();

    let summed =
        match pms_pinnacle::sum_dose_volumes(&plan_dir, &beam_mu, &beam_indices, voxel_count) {
            Ok(summed) => summed,
            Err(error) => {
                eprintln!("{error}");
                return ExitCode::from(1);
            }
        };

    let fractions = trial
        .prescription
        .as_ref()
        .map(|rx| rx.fractions)
        .filter(|value| *value > 0.0)
        .unwrap_or(1.0);

    let dicom_values = match pms_pinnacle::to_dicom_order(&summed, &grid, fractions) {
        Ok(values) => values,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(1);
        }
    };

    let fallback_seed = input.display().to_string();
    let study_instance_uid = image
        .image_info
        .first()
        .map(|e| e.study_instance_uid.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| pms_dicom::generate_dicom_series_uid("RTDOSE", &fallback_seed));
    let frame_of_reference_uid = image
        .image_info
        .first()
        .map(|e| e.frame_uid.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| pms_dicom::generate_dicom_series_uid("RTDOSE", &fallback_seed));
    // Same plan instance UID as `pms pinnacle rtplan`.
    let rtplan_uid = pms_dicom::generate_dicom_series_uid("RTPLAN", &fallback_seed);

    let image_position = pms_pinnacle::dose_image_position_mm(&grid);
    let spacing_mm = [
        grid.voxel_size_cm[0] * 10.0,
        grid.voxel_size_cm[1] * 10.0,
        grid.voxel_size_cm[2] * 10.0,
    ];
    let pixel_path = output.with_extension("pixels");

    let (date, time) = parse_series_datetime(
        &image
            .header
            .raw
            .get("SeriesDateTime")
            .cloned()
            .unwrap_or_default(),
    );

    let prepare_request = pms_dicom::PrepareRtDoseRequest {
        patient_position: image.header.patient_position.clone(),
        internal_anchor_mode: false,
        image_orientation_patient_override: None,
        referenced_rtplan_sop_instance_uid: rtplan_uid.clone(),
        referenced_struct_sop_instance_uid: None,
        dose_summation_type: "FRACTION".to_string(),
        tissue_heterogeneity_correction: "IMAGE".to_string(),
        fraction_group_number: Some(1),
        dimensions: [grid.dimensions[0], grid.dimensions[1], grid.dimensions[2]],
        spacing_mm,
        image_position_patient: image_position,
        dose_grid_origin_cm: grid.origin_cm,
        dose_grid_spacing_cm: grid.voxel_size_cm,
        pixel_data_output_path: pixel_path.to_string_lossy().to_string(),
        trial_prescription_dose: trial.prescription.as_ref().map(|rx| rx.dose_cgy / 100.0),
        trial_prescription_percent: None,
        beams: Vec::new(),
    };

    let request = pms_dicom::WriteRtDoseRequest {
        output_file: output.to_string_lossy().to_string(),
        dose_instance_uid: pms_dicom::generate_dicom_series_uid("RTDOSE", &fallback_seed),
        instance_creation_date: date.clone(),
        study_date: date.clone(),
        study_time: time.clone(),
        manufacturer_model_name: "PMS".to_string(),
        software_versions: vec![env!("CARGO_PKG_VERSION").to_string()],
        physicians_of_record: String::new(),
        patient_name: image.header.patient_name.clone(),
        patient_birth_date: String::new(),
        patient_id: image.header.patient_id.clone(),
        patient_sex: String::new(),
        slice_thickness: spacing_mm[2],
        study_instance_uid,
        frame_of_reference_uid,
        study_id: String::new(),
        image_position_patient: image_position.to_vec(),
        image_orientation_patient: vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0],
        prepare_request,
    };

    if let Err(error) = pms_dicom::export_preordered_rtdose_f64(&request, &dicom_values) {
        eprintln!("failed to write RTDOSE: {error}");
        return ExitCode::from(1);
    }
    if let Err(error) = std::fs::remove_file(&pixel_path) {
        if pixel_path.exists() {
            eprintln!("warning: failed to remove temp pixel file: {error}");
        }
    }

    println!(
        "wrote RTDOSE '{}' ({}x{}x{}) to {}",
        trial.name,
        grid.dimensions[0],
        grid.dimensions[1],
        grid.dimensions[2],
        output.display()
    );
    ExitCode::SUCCESS
}
