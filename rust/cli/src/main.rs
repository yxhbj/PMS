//! PMS command-line interface (thin binary over the `cli` library).

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use cli as app;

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
        command: app::DvhCommand,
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
        command: app::PinnacleCommand,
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
        tps: app::Tps,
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

fn main() -> ExitCode {
    app::redirect_temp_if_needed();
    let parsed = Cli::parse();
    match parsed.command {
        Command::Dvh { command } => app::run_dvh(command),
        Command::Convert {
            input,
            output,
            plan,
            image_set,
        } => app::run_convert(input, output, plan, image_set),
        Command::Pinnacle { command } => app::run_pinnacle(command),
        Command::Drr {
            input,
            output,
            gantry,
            width,
            height,
        } => app::run_drr(input, output, gantry, width, height),
        Command::Bev {
            input,
            beam,
            output,
            ct,
        } => app::run_bev(input, beam, output, ct),
        Command::ConvertTps {
            source,
            output,
            tps,
            plan_id,
            data,
        } => app::run_convert_tps(source, output, tps, plan_id, data),
        Command::Serve { port } => app::run_serve(port),
        Command::Slice {
            input,
            index,
            output,
            dose,
            structure,
            roi,
            window,
            level,
        } => app::run_slice(input, index, output, dose, structure, roi, window, level),
    }
}
