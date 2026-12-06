//! PMS command-line interface and reusable conversion/viewer library.

pub mod dicom_dvh;
pub mod slice_view;
pub mod web_ui;

use std::cell::RefCell;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Mutex, OnceLock};

use base64::Engine as _;
use dvh::{compute_dvh, DoseGrid, DvhParams, Roi};
use serde::{Deserialize, Serialize};

thread_local! {
    static LOG: RefCell<String> = const { RefCell::new(String::new()) };
}

/// In-process cache of decoded viewer inputs (CT volume, dose grid, ROI set),
/// keyed by file/directory path. The Node service is long-lived, so reusing
/// these across slice renders avoids re-reading hundreds of DICOM files for
/// every paging step. Each map is capped so the cache cannot grow unbounded.
struct ViewerCache {
    volumes: std::collections::HashMap<PathBuf, drr::CtVolume>,
    doses: std::collections::HashMap<PathBuf, DoseGrid>,
    dose_max: std::collections::HashMap<PathBuf, f64>,
    structs: std::collections::HashMap<PathBuf, Vec<Roi>>,
}

fn viewer_cache() -> &'static Mutex<ViewerCache> {
    static CACHE: OnceLock<Mutex<ViewerCache>> = OnceLock::new();
    CACHE.get_or_init(|| {
        Mutex::new(ViewerCache {
            volumes: std::collections::HashMap::new(),
            doses: std::collections::HashMap::new(),
            dose_max: std::collections::HashMap::new(),
            structs: std::collections::HashMap::new(),
        })
    })
}

const VIEWER_CACHE_CAPACITY: usize = 3;

fn cached_ct_volume(ct_dir: &Path) -> Result<drr::CtVolume, String> {
    let mut cache = viewer_cache().lock().unwrap();
    if let Some(volume) = cache.volumes.get(ct_dir) {
        return Ok(volume.clone());
    }
    let volume = drr::read_ct_series(ct_dir)
        .map_err(|error| format!("failed to read CT series {}: {error}", ct_dir.display()))?;
    if cache.volumes.len() >= VIEWER_CACHE_CAPACITY {
        cache.volumes.clear();
    }
    cache.volumes.insert(ct_dir.to_path_buf(), volume.clone());
    Ok(volume)
}

fn cached_dose_grid(path: &Path) -> Result<DoseGrid, String> {
    let mut cache = viewer_cache().lock().unwrap();
    if let Some(grid) = cache.doses.get(path) {
        return Ok(grid.clone());
    }
    let grid = dicom_dvh::read_rtdose(path)
        .map_err(|error| format!("failed to read RTDOSE {}: {error}", path.display()))?;
    if cache.doses.len() >= VIEWER_CACHE_CAPACITY {
        cache.doses.clear();
        cache.dose_max.clear();
    }
    let max = grid.values.iter().copied().fold(0.0f32, f32::max) as f64;
    cache.doses.insert(path.to_path_buf(), grid.clone());
    cache.dose_max.insert(path.to_path_buf(), max);
    Ok(grid)
}

fn cached_dose_max(path: &Path) -> f64 {
    viewer_cache()
        .lock()
        .unwrap()
        .dose_max
        .get(path)
        .copied()
        .unwrap_or(0.0)
}

fn cached_rtstruct(path: &Path) -> Result<Vec<Roi>, String> {
    let mut cache = viewer_cache().lock().unwrap();
    if let Some(rois) = cache.structs.get(path) {
        return Ok(rois.clone());
    }
    let rois = dicom_dvh::read_rtstruct(path)
        .map_err(|error| format!("failed to read RTSTRUCT {}: {error}", path.display()))?;
    if cache.structs.len() >= VIEWER_CACHE_CAPACITY {
        cache.structs.clear();
    }
    cache.structs.insert(path.to_path_buf(), rois.clone());
    Ok(rois)
}

/// Clears the per-thread diagnostic log (used by the Node addon before running
/// a conversion so errors can be returned with their details).
pub fn clear_log() {
    LOG.with(|log| log.borrow_mut().clear());
}

/// Returns and clears the per-thread diagnostic log.
pub fn take_log() -> String {
    LOG.with(|log| std::mem::take(&mut *log.borrow_mut()))
}

macro_rules! log_out {
    ($($arg:tt)*) => {
        LOG.with(|log| {
            log.borrow_mut().push_str(&format!($($arg)*));
            log.borrow_mut().push('\n');
        })
    };
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum Tps {
    Eclipse,
    Monaco,
    Tomo,
    Taichi,
    Venusx,
    Raystation,
}

impl Tps {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "eclipse" => Some(Self::Eclipse),
            "monaco" => Some(Self::Monaco),
            "tomo" => Some(Self::Tomo),
            "taichi" => Some(Self::Taichi),
            "venusx" => Some(Self::Venusx),
            "raystation" => Some(Self::Raystation),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Eclipse => "Eclipse",
            Self::Monaco => "Monaco",
            Self::Tomo => "TOMO",
            Self::Taichi => "TaiChi",
            Self::Venusx => "VenusX",
            Self::Raystation => "RayStation",
        }
    }
}

/// Pinnacle subcommands.
#[derive(clap::Subcommand)]
pub enum PinnacleCommand {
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

/// DVH subcommands.
#[derive(clap::Subcommand)]
pub enum DvhCommand {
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

#[derive(Copy, Clone, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum DvhFormat {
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
    results: Vec<dvh::DvhResult>,
}

pub fn redirect_temp_if_needed() {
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

pub fn run_serve(port: u16) -> ExitCode {
    match web_ui::serve(port) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            log_out!("{error}");
            ExitCode::from(1)
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn run_slice(
    input: PathBuf,
    index: usize,
    output: PathBuf,
    dose: Option<PathBuf>,
    structure: Option<PathBuf>,
    roi_filter: Vec<String>,
    window: f64,
    level: f64,
) -> ExitCode {
    let volume = match cached_ct_volume(&input) {
        Ok(volume) => volume,
        Err(error) => {
            log_out!("{error}");
            return ExitCode::from(1);
        }
    };

    let dose_grid = match &dose {
        Some(path) => match cached_dose_grid(path) {
            Ok(grid) => Some(grid),
            Err(error) => {
                log_out!("{error}");
                return ExitCode::from(1);
            }
        },
        None => None,
    };

    let max_dose = dose.as_ref().map(|p| cached_dose_max(p)).unwrap_or(0.0);

    let rois = match structure {
        Some(path) => match cached_rtstruct(&path) {
            Ok(rois) => Some(rois),
            Err(error) => {
                log_out!("{error}");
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
        max_dose,
    );

    if let Err(error) =
        slice_view::write_png(&output, rendered.width, rendered.height, &rendered.rgba)
    {
        log_out!("failed to write {}: {error}", output.display());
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

pub fn run_dvh(command: DvhCommand) -> ExitCode {
    match command {
        DvhCommand::Extract { input, format, out } => run_dvh_extract(input, format, out),
        DvhCommand::FromDicom {
            dose,
            structure,
            roi,
            format,
            out,
        } => run_dvh_from_dicom(dose, structure, roi, DvhParams::default(), format, out),
    }
}

fn run_dvh_extract(input: PathBuf, format: DvhFormat, out: Option<PathBuf>) -> ExitCode {
    let text = match fs::read_to_string(&input) {
        Ok(text) => text,
        Err(error) => {
            log_out!("failed to read {}: {error}", input.display());
            return ExitCode::from(1);
        }
    };

    let parsed: DvhInput = match serde_json::from_str(&text) {
        Ok(parsed) => parsed,
        Err(error) => {
            log_out!("failed to parse {}: {error}", input.display());
            return ExitCode::from(1);
        }
    };

    emit_dvh_output(&parsed.grid, &parsed.rois, &parsed.params, format, out)
}

pub fn run_dvh_from_dicom(
    dose: PathBuf,
    structure: PathBuf,
    roi_filter: Vec<String>,
    params: DvhParams,
    format: DvhFormat,
    out: Option<PathBuf>,
) -> ExitCode {
    let grid = match cached_dose_grid(&dose) {
        Ok(grid) => grid,
        Err(error) => {
            log_out!("{error}");
            return ExitCode::from(1);
        }
    };
    let mut rois = match cached_rtstruct(&structure) {
        Ok(rois) => rois,
        Err(error) => {
            log_out!("{error}");
            return ExitCode::from(1);
        }
    };
    if !roi_filter.is_empty() {
        rois.retain(|roi| roi_filter.iter().any(|name| name == &roi.name));
    }
    emit_dvh_output(&grid, &rois, &params, format, out)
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
                log_out!("skipping ROI '{}': {error}", roi.name);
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
                log_out!("failed to encode output: {error}");
                return ExitCode::from(1);
            }
        },
        DvhFormat::Csv => render_csv(&results),
    };

    match out {
        Some(path) => {
            if let Err(error) = fs::write(&path, rendered) {
                log_out!("failed to write {}: {error}", path.display());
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

fn render_csv(results: &[dvh::DvhResult]) -> String {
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

pub fn run_pinnacle(command: PinnacleCommand) -> ExitCode {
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
        } => run_pinnacle_rtstruct(input, output, plan, 0, image_set),
        PinnacleCommand::Rtplan {
            input,
            output,
            plan,
            image_set,
        } => run_pinnacle_rtplan(input, output, plan, 0, image_set),
        PinnacleCommand::Rtdose {
            input,
            output,
            plan,
            image_set,
        } => run_pinnacle_rtdose(input, output, plan, 0, image_set),
    }
}

/// Computes a DRR from a DICOM CT series and writes a 16-bit PGM image.
pub fn run_drr(input: PathBuf, output: PathBuf, gantry: f64, width: u32, height: u32) -> ExitCode {
    let volume = match drr::read_ct_series(&input) {
        Ok(volume) => volume,
        Err(error) => {
            log_out!("failed to read CT series {}: {error}", input.display());
            return ExitCode::from(1);
        }
    };

    let mut params = drr::DrrParams::for_volume(&volume);
    params.gantry_angle_deg = gantry;
    params.width = width;
    params.height = height;

    let drr = drr::compute_drr(&volume, &params);

    if let Err(error) = write_pgm16(&output, width, height, &drr) {
        log_out!("failed to write {}: {error}", output.display());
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
pub fn run_bev(
    input: PathBuf,
    beam: usize,
    output: Option<PathBuf>,
    ct: Option<PathBuf>,
    cp_index: Option<usize>,
    zoom: f64,
) -> ExitCode {
    let aperture = match cp_index {
        Some(index) => bev::compute_bev_at(&input, beam, index),
        None => bev::compute_bev(&input, beam),
    };
    let aperture = match aperture {
        Ok(aperture) => aperture,
        Err(error) => {
            log_out!("failed to compute BEV for {}: {error}", input.display());
            return ExitCode::from(1);
        }
    };

    if let Some(ct_dir) = ct {
        let output_path = match output {
            Some(path) => path,
            None => {
                log_out!("--output <png> is required when --ct is provided");
                return ExitCode::from(1);
            }
        };
        let volume = match cached_ct_volume(&ct_dir) {
            Ok(volume) => volume,
            Err(error) => {
                log_out!("{error}");
                return ExitCode::from(1);
            }
        };
        let rendered = slice_view::render_bev_drr(&volume, &aperture, zoom);
        if let Err(error) = slice_view::write_png(
            &output_path,
            rendered.width,
            rendered.height,
            &rendered.rgba,
        ) {
            log_out!("failed to write {}: {error}", output_path.display());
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
            log_out!("failed to encode BEV output: {error}");
            return ExitCode::from(1);
        }
    };

    match output {
        Some(path) => {
            if let Err(error) = fs::write(&path, rendered) {
                log_out!("failed to write {}: {error}", path.display());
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

/// Runs the full Pinnacle conversion chain (CT, RTSTRUCT, RTPLAN, RTDOSE)
/// for a single plan and trial (used by the CLI commands).
pub fn run_convert(input: PathBuf, output: PathBuf, plan: usize, image_set: usize) -> ExitCode {
    if let Err(error) = fs::create_dir_all(&output) {
        log_out!(
            "failed to create output directory {}: {error}",
            output.display()
        );
        return ExitCode::from(1);
    }

    let ct_dir = output.join("CT");
    log_out!("[CT] converting...");
    if run_pinnacle_ct(input.clone(), ct_dir, image_set) != ExitCode::SUCCESS {
        return ExitCode::from(1);
    }

    let rtstruct = output.join(format!("RTSTRUCT_plan{plan:02}.dcm"));
    log_out!("[RTSTRUCT] converting...");
    if run_pinnacle_rtstruct(input.clone(), rtstruct, plan, 0, image_set) != ExitCode::SUCCESS {
        return ExitCode::from(1);
    }

    let rtplan = output.join(format!("RTPLAN_plan{plan:02}.dcm"));
    log_out!("[RTPLAN] converting...");
    if run_pinnacle_rtplan(input.clone(), rtplan, plan, 0, image_set) != ExitCode::SUCCESS {
        return ExitCode::from(1);
    }

    let rtdose = output.join(format!("RTDOSE_plan{plan:02}.dcm"));
    log_out!("[RTDOSE] converting...");
    if run_pinnacle_rtdose(input.clone(), rtdose, plan, 0, image_set) != ExitCode::SUCCESS {
        return ExitCode::from(1);
    }

    println!(
        "converted plan {} (CT + RTSTRUCT + RTPLAN + RTDOSE) to {}",
        plan,
        output.display()
    );
    ExitCode::SUCCESS
}

/// Discovers the `Plan_N` directory indices under a Pinnacle patient folder.
fn discover_plan_indices(patient_dir: &Path) -> Vec<usize> {
    let mut plans = Vec::new();
    if let Ok(entries) = fs::read_dir(patient_dir) {
        for entry in entries.flatten() {
            if !entry.path().is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if let Some(suffix) = name.strip_prefix("Plan_") {
                if let Ok(index) = suffix.parse::<usize>() {
                    plans.push(index);
                }
            }
        }
    }
    plans.sort_unstable();
    plans
}

/// Sanitizes a trial name into a safe directory component.
fn sanitize_component(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect::<String>()
}

/// Recursively copies a directory tree.
fn copy_dir_all(from: &Path, to: &Path) -> Result<(), String> {
    fs::create_dir_all(to).map_err(|error| format!("cannot create {}: {error}", to.display()))?;
    for entry in fs::read_dir(from)
        .map_err(|error| error.to_string())?
        .flatten()
    {
        let target = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy_dir_all(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), &target).map_err(|error| error.to_string())?;
        }
    }
    Ok(())
}

/// Converts every plan (and every trial within each plan) of a Pinnacle
/// patient. A single plan/trial keeps the flat output layout; multiple units
/// are each written into their own `PlanNN_TrialMM_<name>` sub-directory so
/// they can be browsed independently in the result list.
pub fn run_convert_patient(input: PathBuf, output: PathBuf) -> ExitCode {
    let source = match pinnacle::detect_source(&input) {
        Ok(source) => source,
        Err(error) => {
            log_out!("{error}");
            return ExitCode::from(1);
        }
    };
    let patient_dir = source.patient_dir();
    let plans = discover_plan_indices(patient_dir);
    if plans.is_empty() {
        log_out!(
            "no Plan_* directories found under {}",
            patient_dir.display()
        );
        return ExitCode::from(1);
    }

    let mut units: Vec<(usize, usize, String)> = Vec::new();
    for plan in &plans {
        let plan_dir = patient_dir.join(format!("Plan_{plan}"));
        let trial_text = match pinnacle::read_plan_text(&plan_dir, "plan.Trial") {
            Ok(text) => text,
            Err(error) => {
                log_out!("{error}");
                continue;
            }
        };
        let trials = pinnacle::parse_trials(&trial_text);
        if trials.is_empty() {
            units.push((*plan, 0, format!("Plan_{plan}")));
            continue;
        }
        for (trial_index, trial_plan) in trials.iter().enumerate() {
            let label = if trial_plan.name.is_empty() {
                format!("Plan_{plan}_Trial_{trial_index}")
            } else {
                trial_plan.name.clone()
            };
            units.push((*plan, trial_index, label));
        }
    }
    if units.is_empty() {
        log_out!("no trials found under {}", patient_dir.display());
        return ExitCode::from(1);
    }
    let single = units.len() == 1;

    if let Err(error) = fs::create_dir_all(&output) {
        log_out!(
            "failed to create output directory {}: {error}",
            output.display()
        );
        return ExitCode::from(1);
    }

    // Convert the CT series once, then copy it into every result set.
    let ct_staging = output.join("._ct_staging");
    let _ = fs::remove_dir_all(&ct_staging);
    log_out!("[CT] converting...");
    if run_pinnacle_ct(input.clone(), ct_staging.clone(), 0) != ExitCode::SUCCESS {
        let _ = fs::remove_dir_all(&ct_staging);
        return ExitCode::from(1);
    }

    let mut failures = 0usize;
    for (plan, trial_index, label) in &units {
        clear_log();
        let result_dir = if single {
            output.clone()
        } else {
            output.join(format!(
                "Plan{plan:02}_Trial{trial_index:02}_{}",
                sanitize_component(label)
            ))
        };
        if let Err(error) = fs::create_dir_all(&result_dir) {
            log_out!("failed to create {}: {error}", result_dir.display());
            failures += 1;
            continue;
        }
        if let Err(error) = copy_dir_all(&ct_staging, &result_dir.join("CT")) {
            log_out!("failed to stage CT into {}: {error}", result_dir.display());
            failures += 1;
            continue;
        }

        let plan_label = format!("plan{plan:02}");
        let rtstruct = result_dir.join(format!("RTSTRUCT_{plan_label}.dcm"));
        let rtplan = result_dir.join(format!("RTPLAN_{plan_label}.dcm"));
        let rtdose = result_dir.join(format!("RTDOSE_{plan_label}.dcm"));

        if run_pinnacle_rtstruct(input.clone(), rtstruct, *plan, *trial_index, 0)
            != ExitCode::SUCCESS
            || run_pinnacle_rtplan(input.clone(), rtplan, *plan, *trial_index, 0)
                != ExitCode::SUCCESS
            || run_pinnacle_rtdose(input.clone(), rtdose, *plan, *trial_index, 0)
                != ExitCode::SUCCESS
        {
            log_out!("failed to convert plan {plan} trial {trial_index}");
            failures += 1;
        }
    }

    let _ = fs::remove_dir_all(&ct_staging);
    if failures > 0 {
        log_out!("{failures} of {} plan/trial set(s) failed", units.len());
        return ExitCode::from(1);
    }

    println!(
        "converted {} plan/trial set(s) (CT + RTSTRUCT + RTPLAN + RTDOSE) to {}",
        units.len(),
        output.display()
    );
    ExitCode::SUCCESS
}

pub fn run_convert_tps(
    source: PathBuf,
    output: PathBuf,
    tps: Tps,
    plan_id: Option<String>,
    data: Option<PathBuf>,
) -> ExitCode {
    let progress = |message: &str| log_out!("[pms] {message}");

    let (source_root, extracted) = match maybe_extract_source(&source, &output) {
        Ok(resolved) => resolved,
        Err(error) => {
            log_out!("failed to prepare source: {error}");
            return ExitCode::from(1);
        }
    };

    let mut options = convert::ExportOptions::default();
    if let Some(model_uid) = plan_id {
        options.plan_ids = vec![model_uid];
    }

    if matches!(tps, Tps::Taichi) {
        let patient_dir = match resolve_taichi_patient(&source_root) {
            Ok(dir) => dir,
            Err(error) => {
                cleanup_extracted(extracted, &source_root);
                log_out!("{error}");
                return ExitCode::from(1);
            }
        };
        if options.plan_ids.is_empty() {
            match discover_taichi_model(&patient_dir) {
                Ok(model_uid) => {
                    log_out!("[pms] TaiChi model auto-selected: {model_uid}");
                    options.plan_ids = vec![model_uid];
                }
                Err(error) => {
                    cleanup_extracted(extracted, &source_root);
                    log_out!("{error}");
                    return ExitCode::from(1);
                }
            }
        }
        let status = run_convert_taichi(&patient_dir, &output, &options);
        cleanup_extracted(extracted, &source_root);
        return status;
    }

    if matches!(tps, Tps::Raystation) {
        let status = run_convert_raystation_multi(&source_root, &output, &options);
        cleanup_extracted(extracted, &source_root);
        return status;
    }

    let result = match tps {
        Tps::Eclipse => match data {
            Some(file_data_root) => convert::eclipse_export::export_eclipse_archive_with_root(
                &source_root,
                &file_data_root,
                &output,
                &options,
                &progress,
            ),
            None => convert::eclipse_export::export_eclipse_archive(
                &source_root,
                &output,
                &options,
                &progress,
            ),
        },
        Tps::Monaco => convert::monaco_archive::export_monaco_directory(
            &source_root,
            &output,
            &options,
            &progress,
        ),
        Tps::Tomo => {
            convert::tomo_archive::export_tomo_archive(&source_root, &output, &options, &progress)
        }
        Tps::Venusx => convert::venusx_archive::export_venusx_source(
            &source_root,
            &output,
            &options,
            &progress,
        ),
        Tps::Taichi | Tps::Raystation => {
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
            log_out!("conversion finished with status {status}");
            ExitCode::from(1)
        }
        Err(error) => {
            log_out!("conversion failed: {error}");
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
    if taichi::detect_patient_directory(input).is_candidate {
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
        .filter(|path| path.is_dir() && taichi::detect_patient_directory(path).is_candidate)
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
    let options = taichi::TaichiProbeOptions {
        scan_patient_data: true,
        decode_images: false,
    };
    let probe = taichi::probe_root_with_options(input, options)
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

fn run_convert_taichi(source: &Path, output: &Path, options: &convert::ExportOptions) -> ExitCode {
    match convert::taichi_archive::export_taichi_directory_best_effort(source, output, options) {
        Ok(attempt) => {
            let status = convert::conversion_outcome::conversion_status(
                attempt.output_count,
                &attempt.object_issues,
            );
            for issue in &attempt.object_issues {
                log_out!("[pms] {}: {}", issue.object, issue.reason);
            }
            match status {
                convert::conversion_outcome::ConversionStatus::Success
                | convert::conversion_outcome::ConversionStatus::PartialSuccess => {
                    println!("converted TaiChi source to {}", output.display());
                    ExitCode::SUCCESS
                }
                _ => {
                    log_out!("TaiChi conversion produced no complete output");
                    ExitCode::from(1)
                }
            }
        }
        Err(error) => {
            log_out!("TaiChi conversion failed: {error}");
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
    options: &convert::ExportOptions,
) -> ExitCode {
    let mut backups = Vec::new();
    if source.is_dir() {
        collect_rsbak_files(source, &mut backups);
        backups.sort();
        if backups.is_empty() {
            log_out!(
                "RayStation source {} contains no .rsbak backup files",
                source.display()
            );
            return ExitCode::from(1);
        }
        log_out!(
            "[pms] found {} RayStation backup file(s) under {}",
            backups.len(),
            source.display()
        );
    } else {
        backups.push(source.to_path_buf());
    }

    let mut succeeded = 0usize;
    for backup in &backups {
        log_out!("[pms] converting {}", backup.display());
        if run_convert_raystation(backup, output, options) == ExitCode::SUCCESS {
            succeeded += 1;
        }
    }

    if succeeded == 0 {
        log_out!(
            "RayStation conversion produced no output from {} backup file(s)",
            backups.len()
        );
        ExitCode::from(1)
    } else {
        log_out!(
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
    options: &convert::ExportOptions,
) -> ExitCode {
    let _ = options;
    let context = match convert::RayStationPatientContext::load(source) {
        Ok(context) => context,
        Err(error) => {
            log_out!("RayStation conversion failed: {error}");
            return ExitCode::from(1);
        }
    };

    if let Err(error) = convert::write_raystation_export_summary(output, &context) {
        log_out!("[pms] summary: {error}");
    }

    let mut exported_image_sets: Vec<String> = Vec::new();
    for image in &context.images {
        if !image.image_stack.has_dicom_dataset_payload || !image.image_stack.has_pixel_data_payload
        {
            log_out!(
                "[pms] skipping image set {}: missing DICOM dataset or pixel payload",
                image.image_set_id
            );
            continue;
        }
        match convert::raystation_image::export_raystation_image_set(
            context.case.patient_dir(),
            &image.image_stack,
            &image.export_input,
            context.patient_meta(),
            output,
        ) {
            Ok(result) => {
                log_out!(
                    "[pms] RayStation image set {} -> {} slices",
                    image.image_set_id,
                    result.output_files.len()
                );
                exported_image_sets.push(image.image_set_id.clone());
            }
            Err(error) => log_out!("[pms] image set {} failed: {error}", image.image_set_id),
        }
    }

    let mut exported_rtstruct_plan_ids: Vec<String> = Vec::new();
    for plan in &context.plans {
        let Some(primary_image) = context
            .images
            .iter()
            .find(|image| image.image_set_id == plan.primary_image_set_id)
        else {
            log_out!(
                "[pms] RTSTRUCT skip {}: primary image {} missing",
                plan.export_input.plan_name,
                plan.primary_image_set_id
            );
            continue;
        };
        if !exported_image_sets
            .iter()
            .any(|id| id == &plan.primary_image_set_id)
        {
            log_out!(
                "[pms] RTSTRUCT skip {}: primary image was not written",
                plan.export_input.plan_name
            );
            continue;
        }
        if !convert::raystation_rtstruct_blockers(plan, Some(primary_image)).is_empty() {
            log_out!(
                "[pms] RTSTRUCT skip {}: source blockers",
                plan.export_input.plan_name
            );
            continue;
        }
        match convert::raystation_rtstruct_export::export_raystation_rtstruct_for_plan(
            &context,
            plan,
            primary_image,
            output,
        ) {
            Ok(path) => {
                log_out!("[pms] RTSTRUCT {path}");
                exported_rtstruct_plan_ids.push(plan.plan_id.clone());
            }
            Err(error) => log_out!(
                "[pms] RTSTRUCT {} failed: {error}",
                plan.export_input.plan_name
            ),
        }
    }

    let mut exported_rtplan_plan_ids: Vec<String> = Vec::new();
    for plan in &context.plans {
        if !exported_rtstruct_plan_ids.contains(&plan.plan_id) {
            log_out!(
                "[pms] RTPLAN skip {}: referenced RTSTRUCT was not written",
                plan.export_input.plan_name
            );
            continue;
        }
        match context.build_plan_rtplan_export_request(&plan.plan_id, output) {
            Ok(Some(request)) => match dicom::export_rtplan(&request.write_request) {
                Ok(response) if response.beam_count > 0 => {
                    log_out!("[pms] RTPLAN {} beams", response.beam_count);
                    exported_rtplan_plan_ids.push(plan.plan_id.clone());
                }
                Ok(_) => log_out!("[pms] RTPLAN {}: zero beams", plan.export_input.plan_name),
                Err(error) => log_out!(
                    "[pms] RTPLAN {} failed: {error}",
                    plan.export_input.plan_name
                ),
            },
            Ok(None) => log_out!("[pms] RTPLAN skip {}", plan.export_input.plan_name),
            Err(error) => log_out!(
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
                match convert::export_preordered_rtdose_f64(
                    &request.write_request,
                    &request.preordered_values_f64,
                ) {
                    Ok(response) if response.has_output => {
                        log_out!("[pms] RTDOSE");
                        dose_count += 1;
                    }
                    Ok(_) => log_out!("[pms] RTDOSE {}: no output", plan.export_input.plan_name),
                    Err(error) => log_out!(
                        "[pms] RTDOSE {} failed: {error}",
                        plan.export_input.plan_name
                    ),
                }
            }
            Ok(None) => {}
            Err(error) => log_out!(
                "[pms] RTDOSE {} failed: {error}",
                plan.export_input.plan_name
            ),
        }
        let fraction_requests =
            match context.build_plan_fraction_rtdose_export_requests(&plan.plan_id, output) {
                Ok(requests) => requests,
                Err(error) => {
                    log_out!(
                        "[pms] fraction RTDOSE {} failed: {error}",
                        plan.export_input.plan_name
                    );
                    continue;
                }
            };
        for request in fraction_requests {
            match convert::export_preordered_rtdose_f64(
                &request.write_request,
                &request.preordered_values_f64,
            ) {
                Ok(response) if response.has_output => dose_count += 1,
                Ok(_) => log_out!(
                    "[pms] fraction RTDOSE {}: no output",
                    plan.export_input.plan_name
                ),
                Err(error) => log_out!(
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
        log_out!("RayStation conversion produced no output");
        return ExitCode::from(1);
    }

    println!("converted RayStation source to {}", output.display());
    ExitCode::SUCCESS
}

fn tps_label(tps: Tps) -> &'static str {
    match tps {
        Tps::Eclipse => "Eclipse",
        Tps::Monaco => "Monaco",
        Tps::Tomo => "TOMO",
        Tps::Taichi => "TaiChi",
        Tps::Venusx => "VenusX",
        Tps::Raystation => "RayStation",
    }
}

fn run_pinnacle_ct(input: PathBuf, output: PathBuf, image_set: usize) -> ExitCode {
    let source = match pinnacle::detect_source(&input) {
        Ok(source) => source,
        Err(error) => {
            log_out!("{error}");
            return ExitCode::from(1);
        }
    };

    let image = match pinnacle::read_image_set(source.patient_dir(), image_set) {
        Ok(image) => image,
        Err(error) => {
            log_out!("{error}");
            return ExitCode::from(1);
        }
    };

    let header = &image.header;
    if header.modality != "CT" {
        log_out!(
            "warning: ImageSet_{image_set} modality is {:?}, expected CT",
            header.modality
        );
    }

    let seed = format!("{}:{}", source.original_path().display(), image_set);
    let study_uid = dicom::generate_dicom_series_uid("CT", &format!("{seed}:study"));
    let series_uid = dicom::generate_dicom_series_uid("CT", &format!("{seed}:series"));
    let frame_of_reference_uid = dicom::generate_dicom_series_uid("CT", &format!("{seed}:frame"));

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

        let sop_uid = dicom::generate_dicom_series_uid("CT", &format!("{seed}:{k}"));
        let request = dicom::CtSliceWriteRequest {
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

        if let Err(error) = dicom::write_ct_slice(&request) {
            log_out!("failed to write slice {k}: {error}");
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
    trial_index: usize,
    image_set: usize,
) -> ExitCode {
    let source = match pinnacle::detect_source(&input) {
        Ok(source) => source,
        Err(error) => {
            log_out!("{error}");
            return ExitCode::from(1);
        }
    };

    let image = match pinnacle::read_image_set(source.patient_dir(), image_set) {
        Ok(image) => image,
        Err(error) => {
            log_out!("{error}");
            return ExitCode::from(1);
        }
    };

    let plan_dir = source.patient_dir().join(format!("Plan_{plan}"));
    if !plan_dir.is_dir() {
        log_out!("plan directory {} does not exist", plan_dir.display());
        return ExitCode::from(1);
    }

    let roi_text = match pinnacle::read_plan_text(&plan_dir, "plan.roi") {
        Ok(text) => text,
        Err(error) => {
            log_out!("{error}");
            return ExitCode::from(1);
        }
    };
    let points_text = match pinnacle::read_plan_text(&plan_dir, "plan.Points") {
        Ok(text) => text,
        Err(error) => {
            log_out!("{error}");
            return ExitCode::from(1);
        }
    };
    let trial_text = pinnacle::read_plan_text(&plan_dir, "plan.Trial").unwrap_or_default();

    let rois = pinnacle::parse_roi_file(&roi_text);
    let pois = pinnacle::parse_points_file(&points_text);

    let fallback_seed = format!("{}:plan{plan}", input.display());
    let frame_of_reference_uid = image
        .image_info
        .first()
        .map(|e| e.frame_uid.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| dicom::generate_dicom_series_uid("RTSTRUCT", &fallback_seed));
    let study_instance_uid = image
        .image_info
        .first()
        .map(|e| e.study_instance_uid.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| dicom::generate_dicom_series_uid("RTSTRUCT", &fallback_seed));
    let referenced_series_instance_uid = image
        .image_info
        .first()
        .map(|e| e.series_uid.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| dicom::generate_dicom_series_uid("RTSTRUCT", &fallback_seed));

    let contour_images: Vec<dicom::ContourImageRef> = image
        .image_info
        .iter()
        .map(|entry| dicom::ContourImageRef {
            referenced_sop_class_uid: dicom::CT_IMAGE_SOP_CLASS_UID.to_string(),
            referenced_sop_instance_uid: entry.instance_uid.clone(),
        })
        .collect();

    let mut slice_uid_by_z: std::collections::HashMap<i64, String> =
        std::collections::HashMap::new();
    for entry in &image.image_info {
        let key = (entry.table_position * 10.0).round() as i64;
        slice_uid_by_z.insert(key, entry.instance_uid.clone());
    }

    let structure_set_label = pinnacle::parse_trials(&trial_text)
        .get(trial_index)
        .map(|trial_plan| {
            if trial_plan.name.is_empty() {
                format!("Plan_{plan} Trial_{trial_index}")
            } else {
                trial_plan.name.clone()
            }
        })
        .unwrap_or_else(|| format!("Plan_{plan}"));

    let mut structure_entries: Vec<dicom::StructureEntry> = Vec::new();
    let mut roi_number = 0usize;

    for poi in &pois {
        roi_number += 1;
        let mm = pinnacle::to_dicom_mm(poi.position);
        let z_key = (poi.position[2] * 10.0).round() as i64;
        let referenced_uid = slice_uid_by_z.get(&z_key).cloned();
        let contour = dicom::ContourEntry {
            geometric_type: "POINT".to_string(),
            number_of_points: 1,
            contour_data: mm.iter().map(|v| dicom::format_dicom_decimal(*v)).collect(),
            referenced_sop_class_uid: dicom::CT_IMAGE_SOP_CLASS_UID.to_string(),
            referenced_sop_instance_uid: referenced_uid,
        };
        structure_entries.push(dicom::StructureEntry {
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
                let mm = pinnacle::to_dicom_mm(*point);
                for value in mm {
                    contour_data.push(dicom::format_dicom_decimal(value));
                }
            }
            contours.push(dicom::ContourEntry {
                geometric_type: "CLOSED_PLANAR".to_string(),
                number_of_points: points.len(),
                contour_data,
                referenced_sop_class_uid: dicom::CT_IMAGE_SOP_CLASS_UID.to_string(),
                referenced_sop_instance_uid: referenced_uid,
            });
        }
        structure_entries.push(dicom::StructureEntry {
            roi_number,
            roi_name: roi.name.clone(),
            roi_display_color: pinnacle::roi_color_rgb(&roi.color).map(|color| {
                vec![
                    i32::from(color[0]),
                    i32::from(color[1]),
                    i32::from(color[2]),
                ]
            }),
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
    let request = dicom::WriteRtStructRequest {
        output_file: output.to_string_lossy().to_string(),
        struct_instance_uid: dicom::generate_dicom_series_uid("RTSTRUCT", &fallback_seed),
        struct_series_instance_uid: dicom::generate_dicom_series_uid(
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

    if let Err(error) = dicom::write_rtstruct_file(&request) {
        log_out!("failed to write RTSTRUCT: {error}");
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

/// Whether two points are identical within a small tolerance.
fn same_point(a: [f64; 3], b: [f64; 3]) -> bool {
    a.iter().zip(b.iter()).all(|(x, y)| (x - y).abs() < 1e-9)
}

fn run_pinnacle_rtplan(
    input: PathBuf,
    output: PathBuf,
    plan: usize,
    trial_index: usize,
    image_set: usize,
) -> ExitCode {
    let source = match pinnacle::detect_source(&input) {
        Ok(source) => source,
        Err(error) => {
            log_out!("{error}");
            return ExitCode::from(1);
        }
    };

    let image = match pinnacle::read_image_set(source.patient_dir(), image_set) {
        Ok(image) => image,
        Err(error) => {
            log_out!("{error}");
            return ExitCode::from(1);
        }
    };

    let plan_dir = source.patient_dir().join(format!("Plan_{plan}"));
    if !plan_dir.is_dir() {
        log_out!("plan directory {} does not exist", plan_dir.display());
        return ExitCode::from(1);
    }

    let trial_text = match pinnacle::read_plan_text(&plan_dir, "plan.Trial") {
        Ok(text) => text,
        Err(error) => {
            log_out!("{error}");
            return ExitCode::from(1);
        }
    };
    let points_text = match pinnacle::read_plan_text(&plan_dir, "plan.Points") {
        Ok(text) => text,
        Err(error) => {
            log_out!("{error}");
            return ExitCode::from(1);
        }
    };
    let roi_text = match pinnacle::read_plan_text(&plan_dir, "plan.roi") {
        Ok(text) => text,
        Err(error) => {
            log_out!("{error}");
            return ExitCode::from(1);
        }
    };
    let machine_text =
        pinnacle::read_plan_text(&plan_dir, "plan.Pinnacle.Machines").unwrap_or_default();

    let trial = pinnacle::parse_trials(&trial_text)
        .into_iter()
        .nth(trial_index)
        .unwrap_or_default();
    let pois = pinnacle::parse_points_file(&points_text);
    let rois = pinnacle::parse_roi_file(&roi_text);
    let machine = pinnacle::parse_machine_file(&machine_text);

    if trial.beams.is_empty() {
        log_out!("plan {plan} trial {trial_index} has no beams in plan.Trial");
        return ExitCode::from(1);
    }

    // Isocenter = the plan's "iso" point of interest, mapped to DICOM mm.
    let iso = pois
        .iter()
        .find(|poi| poi.name == "iso")
        .map(|poi| pinnacle::to_dicom_mm(poi.position))
        .unwrap_or([0.0, 0.0, 0.0]);

    // Reference identity from the image set, made unique per plan and trial.
    let fallback_seed = format!("{}:plan{plan}:trial{trial_index}", input.display());
    let frame_of_reference_uid = image
        .image_info
        .first()
        .map(|e| e.frame_uid.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| dicom::generate_dicom_series_uid("RTPLAN", &fallback_seed));
    let study_instance_uid = image
        .image_info
        .first()
        .map(|e| e.study_instance_uid.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| dicom::generate_dicom_series_uid("RTPLAN", &fallback_seed));
    let referenced_rtstruct_uid = image
        .image_info
        .first()
        .map(|e| e.series_uid.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| dicom::generate_dicom_series_uid("RTPLAN", &fallback_seed));

    // Leaf geometry: default to the Edge 60-leaf layout when the machine file
    // is absent.
    let leaf_pairs: Vec<dicom::LeafPair> = machine
        .as_ref()
        .map(|m| m.leaf_pairs.clone())
        .filter(|pairs| !pairs.is_empty())
        .unwrap_or_else(edge_mlc_leaf_pairs)
        .into_iter()
        .map(|leaf| dicom::LeafPair {
            center_position: leaf.y_center_cm,
            width: leaf.width_cm,
        })
        .collect();

    let sad_mm = machine
        .as_ref()
        .map(|m| m.sad_cm * 10.0)
        .filter(|value| *value > 0.0)
        .unwrap_or(1000.0);

    let mut beams: Vec<dicom::BeamInput> = Vec::new();
    for (index, beam) in trial.beams.iter().enumerate() {
        // Each beam references its own prescription by name; resolve the
        // per-beam prescription dose from the full prescription list.
        let prescription_dose = trial
            .prescriptions
            .iter()
            .find(|rx| rx.name == beam.prescription_name)
            .map(|rx| {
                if rx.dose_cgy > 0.0 {
                    rx.dose_cgy
                } else {
                    100.0
                }
            })
            .unwrap_or(100.0);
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

            control_points.push(dicom::ControlPointInput {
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

        beams.push(dicom::BeamInput {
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

    let prepare_request = dicom::PrepareRtPlanRequest {
        patient_position: image.header.patient_position.clone(),
        iso_center: iso.to_vec(),
        _machine_name: None,
        _machine_version_timestamp: None,
        machine_type: machine.as_ref().map(|m| m.name.clone()),
        leaf_pairs,
        photon_energies: vec![dicom::PhotonEnergy {
            name: "6MV".to_string(),
            dose_per_mu_at_calibration: 1.0,
        }],
        prescriptions: trial
            .prescriptions
            .iter()
            .map(|rx| {
                let dose_cgy = if rx.dose_cgy > 0.0 {
                    rx.dose_cgy
                } else {
                    100.0
                };
                dicom::Prescription {
                    name: rx.name.clone(),
                    number_of_fractions: if rx.fractions > 0.0 {
                        rx.fractions
                    } else {
                        1.0
                    },
                    // The RTPLAN writer converts this cGy value to Gy
                    // (TargetPrescriptionDose = dose_value / 100).
                    dose_value: Some(dose_cgy),
                    dose_volume: Some(100.0),
                    dose_absolute_volume: Some(0.0),
                    prescription_type: Some("DoseAtVolume".to_string()),
                    relative_prescription_level: Some(1.0),
                    referenced_roi_number: rois
                        .iter()
                        .position(|roi| roi.name == rx.roi_name)
                        .map(|index| (index + 1) as i64),
                }
            })
            .collect(),
        dose_reference_points: Vec::new(),
        points: pois
            .iter()
            .map(|poi| dicom::PointEntry {
                name: poi.name.clone(),
                refpoint: pinnacle::to_dicom_mm(poi.position).to_vec(),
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

    let request = dicom::WriteRtPlanRequest {
        output_file: output.to_string_lossy().to_string(),
        plan_instance_uid: dicom::generate_dicom_series_uid("RTPLAN", &fallback_seed),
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

    if let Err(error) = dicom::export_rtplan(&request) {
        log_out!("failed to write RTPLAN: {error}");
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
fn edge_mlc_leaf_pairs() -> Vec<pinnacle::LeafPairGeometry> {
    let mut pairs = Vec::new();
    let mut y = -10.75;
    for index in 0..60 {
        let width = if (14..=45).contains(&index) {
            0.25
        } else {
            0.5
        };
        pairs.push(pinnacle::LeafPairGeometry {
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

fn run_pinnacle_rtdose(
    input: PathBuf,
    output: PathBuf,
    plan: usize,
    trial_index: usize,
    image_set: usize,
) -> ExitCode {
    let source = match pinnacle::detect_source(&input) {
        Ok(source) => source,
        Err(error) => {
            log_out!("{error}");
            return ExitCode::from(1);
        }
    };

    let image = match pinnacle::read_image_set(source.patient_dir(), image_set) {
        Ok(image) => image,
        Err(error) => {
            log_out!("{error}");
            return ExitCode::from(1);
        }
    };

    let plan_dir = source.patient_dir().join(format!("Plan_{plan}"));
    if !plan_dir.is_dir() {
        log_out!("plan directory {} does not exist", plan_dir.display());
        return ExitCode::from(1);
    }

    let trial_text = match pinnacle::read_plan_text(&plan_dir, "plan.Trial") {
        Ok(text) => text,
        Err(error) => {
            log_out!("{error}");
            return ExitCode::from(1);
        }
    };
    let trial = pinnacle::parse_trials(&trial_text)
        .into_iter()
        .nth(trial_index)
        .unwrap_or_default();

    let Some(grid) = trial.dose_grid.clone() else {
        log_out!("plan {plan} trial {trial_index} has no dose grid in plan.Trial");
        return ExitCode::from(1);
    };

    let voxel_count = grid.dimensions[0] * grid.dimensions[1] * grid.dimensions[2];
    let machine_cal =
        pinnacle::machine_dose_per_mu(&plan_dir.join("plan.Pinnacle.Machines")).unwrap_or_default();
    let beam_mu: Vec<f64> = trial
        .beams
        .iter()
        .map(|beam| {
            let prescription = trial
                .prescriptions
                .iter()
                .find(|rx| rx.name == beam.prescription_name);
            let calibration = machine_cal
                .get(&beam.machine_energy_name)
                .copied()
                .unwrap_or(0.0);
            pinnacle::beam_monitor_units(beam, prescription, calibration)
        })
        .collect();
    let beam_indices: Vec<Option<u32>> = trial
        .beams
        .iter()
        .map(|beam| beam.dose_volume_xdr)
        .collect();

    let summed = match pinnacle::sum_dose_volumes(&plan_dir, &beam_mu, &beam_indices, voxel_count) {
        Ok(summed) => summed,
        Err(error) => {
            log_out!("{error}");
            return ExitCode::from(1);
        }
    };

    if summed.iter().all(|value| *value == 0.0) {
        log_out!(
            "dose is empty: no beam monitor units could be resolved for plan {plan} \
             (beam MUForODM missing and MonitorUnitInfo calibration unavailable)"
        );
        return ExitCode::from(1);
    }

    let fractions = trial
        .prescriptions
        .first()
        .map(|rx| rx.fractions)
        .filter(|value| *value > 0.0)
        .unwrap_or(1.0);

    let dicom_values = match pinnacle::to_dicom_order(&summed, &grid, fractions) {
        Ok(values) => values,
        Err(error) => {
            log_out!("{error}");
            return ExitCode::from(1);
        }
    };

    // Same seed as the matching RTPLAN so the dose references the right plan.
    let fallback_seed = format!("{}:plan{plan}:trial{trial_index}", input.display());
    let study_instance_uid = image
        .image_info
        .first()
        .map(|e| e.study_instance_uid.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| dicom::generate_dicom_series_uid("RTDOSE", &fallback_seed));
    let frame_of_reference_uid = image
        .image_info
        .first()
        .map(|e| e.frame_uid.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| dicom::generate_dicom_series_uid("RTDOSE", &fallback_seed));
    // Same plan instance UID as `pms pinnacle rtplan`.
    let rtplan_uid = dicom::generate_dicom_series_uid("RTPLAN", &fallback_seed);

    let image_position = pinnacle::dose_image_position_mm(&grid);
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

    let prepare_request = dicom::PrepareRtDoseRequest {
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
        trial_prescription_dose: trial.prescriptions.first().map(|rx| rx.dose_cgy / 100.0),
        trial_prescription_percent: None,
        beams: Vec::new(),
    };

    let request = dicom::WriteRtDoseRequest {
        output_file: output.to_string_lossy().to_string(),
        dose_instance_uid: dicom::generate_dicom_series_uid("RTDOSE", &fallback_seed),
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

    if let Err(error) = dicom::export_preordered_rtdose_f64(&request, &dicom_values) {
        log_out!("failed to write RTDOSE: {error}");
        return ExitCode::from(1);
    }
    if let Err(error) = std::fs::remove_file(&pixel_path) {
        if pixel_path.exists() {
            log_out!("warning: failed to remove temp pixel file: {error}");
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

// ---- Node addon wrappers ---------------------------------------------------
//
// These run the same conversion/viewer code in-process (no `pms` subprocess),
// so the Node service can drive everything through the N-API addon.

/// Converts a local Pinnacle source to DICOM RT.
///
/// The source may be a `.tar` archive, a single patient directory, an
/// institution/`Mount` root (searched recursively for patient directories
/// containing `ImageSet_*.header`), or a folder of `.tar` backup archives
/// (each converted into `output/<archive-stem>/`).
pub fn convert_pinnacle(source: &Path, output: &Path) -> Result<(), String> {
    clear_log();

    if source.is_file() || is_pinnacle_patient_dir(source) {
        return match run_convert_patient(source.to_path_buf(), output.to_path_buf()) {
            ExitCode::SUCCESS => Ok(()),
            _ => Err(take_log_or("Pinnacle conversion failed")),
        };
    }

    let patients = discover_pinnacle_patients(source);
    if !patients.is_empty() {
        let entries: Vec<(String, PathBuf)> = patients
            .iter()
            .map(|patient| {
                (
                    patient
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or("patient")
                        .to_string(),
                    patient.clone(),
                )
            })
            .collect();
        return convert_each(output, &entries);
    }

    let tars = discover_pinnacle_tars(source);
    if tars.is_empty() {
        return Err(format!(
            "Pinnacle source {} contains no patient directories or .tar archives",
            source.display()
        ));
    }
    let entries: Vec<(String, PathBuf)> = tars
        .iter()
        .map(|tar| {
            (
                tar.file_stem()
                    .and_then(|name| name.to_str())
                    .unwrap_or("patient")
                    .to_string(),
                tar.clone(),
            )
        })
        .collect();
    convert_each(output, &entries)
}

/// Converts each `(name, path)` entry into `output/<name>/`, reporting a
/// best-effort summary when some entries fail.
fn convert_each(output: &Path, entries: &[(String, PathBuf)]) -> Result<(), String> {
    let mut succeeded = 0usize;
    let mut failures = Vec::new();
    for (name, path) in entries {
        clear_log();
        let entry_output = output.join(name);
        if run_convert_patient(path.clone(), entry_output) == ExitCode::SUCCESS {
            succeeded += 1;
        } else {
            let log = take_log();
            let message = log.trim().to_string();
            failures.push(format!(
                "  {name}: {}",
                if message.is_empty() {
                    "conversion failed".to_string()
                } else {
                    message
                }
            ));
        }
    }

    if failures.is_empty() {
        return Ok(());
    }
    Err(format!(
        "converted {succeeded}/{} source(s) to {}\n{}",
        entries.len(),
        output.display(),
        failures.join("\n")
    ))
}

fn take_log_or(fallback: &str) -> String {
    let log = take_log();
    let message = log.trim().to_string();
    if message.is_empty() {
        fallback.to_string()
    } else {
        message
    }
}

fn is_pinnacle_patient_dir(dir: &Path) -> bool {
    std::fs::read_dir(dir)
        .map(|entries| {
            entries.flatten().any(|entry| {
                entry.file_name().to_str().is_some_and(|name| {
                    name.starts_with("ImageSet_") && name.to_ascii_lowercase().ends_with(".header")
                })
            })
        })
        .unwrap_or(false)
}

fn discover_pinnacle_patients(root: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, patients: &mut Vec<PathBuf>) {
        if is_pinnacle_patient_dir(dir) {
            patients.push(dir.to_path_buf());
            return;
        }
        if let Ok(entries) = std::fs::read_dir(dir) {
            let mut children: Vec<PathBuf> = entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.is_dir())
                .collect();
            children.sort();
            for child in children {
                walk(&child, patients);
            }
        }
    }
    let mut patients = Vec::new();
    walk(root, &mut patients);
    patients
}

fn is_pinnacle_tar(path: &Path) -> bool {
    path.is_file()
        && path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("tar"))
}

fn discover_pinnacle_tars(root: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, tars: &mut Vec<PathBuf>) {
        if let Ok(entries) = std::fs::read_dir(dir) {
            let mut children: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
            children.sort();
            for child in children {
                if child.is_dir() {
                    walk(&child, tars);
                } else if is_pinnacle_tar(&child) {
                    tars.push(child);
                }
            }
        }
    }
    let mut tars = Vec::new();
    walk(root, &mut tars);
    tars
}

/// Converts a non-Pinnacle TPS source to DICOM RT.
pub fn convert_tps(
    tps: &str,
    source: &Path,
    data: Option<&Path>,
    plan_id: Option<&str>,
    output: &Path,
) -> Result<(), String> {
    let kind = Tps::parse(tps).ok_or_else(|| format!("unknown TPS: {tps}"))?;
    clear_log();
    match run_convert_tps(
        source.to_path_buf(),
        output.to_path_buf(),
        kind,
        plan_id.map(str::to_string),
        data.map(Path::to_path_buf),
    ) {
        ExitCode::SUCCESS => Ok(()),
        _ => Err(take_log_or(&format!(
            "{} conversion failed for {}",
            kind.label(),
            source.display()
        ))),
    }
}

/// Discovers the viewer inputs (CT dir, RTDOSE/RTSTRUCT/RTPLAN) in `output`.
pub fn viewer_inputs(output: &Path) -> serde_json::Value {
    web_ui::viewer_inputs(&serde_json::json!({
        "output": output.display().to_string(),
    }))
}

/// Lists the converted DICOM RT files (`.dcm` / `.json`) under `output`.
pub fn list_output_files(output: &Path) -> Vec<String> {
    web_ui::list_output_files(output)
}

/// Enumerates the convertible result sets under `output`.
///
/// A result set is a directory that directly contains `.dcm` files (a single
/// patient, or one patient of an institution conversion). Each entry carries
/// the viewer inputs (CT dir, RTDOSE/RTSTRUCT/RTPLAN) so the UI can open the
/// viewer directly on any folder conversion result.
/// Reads the patient name and ID from the first readable DICOM file in `dir`,
/// preferring RTSTRUCT (which carries the patient identity used by conversion).
fn read_dicom_patient_identity(dir: &Path) -> (String, String) {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| {
                    path.is_file()
                        && path
                            .extension()
                            .and_then(|ext| ext.to_str())
                            .is_some_and(|ext| ext.eq_ignore_ascii_case("dcm"))
                })
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    let preferred = files.iter().find(|path| {
        path.file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.to_ascii_uppercase().contains("RTSTRUCT"))
    });
    let target = preferred.or_else(|| files.first());
    let Some(target) = target else {
        return (String::new(), String::new());
    };
    let Ok(object) = dicom_object::open_file(target) else {
        return (String::new(), String::new());
    };
    let name = object
        .element(dicom_dictionary_std::tags::PATIENT_NAME)
        .ok()
        .and_then(|element| element.to_str().ok())
        .map(|value| value.trim().to_string())
        .unwrap_or_default();
    let id = object
        .element(dicom_dictionary_std::tags::PATIENT_ID)
        .ok()
        .and_then(|element| element.to_str().ok())
        .map(|value| value.trim().to_string())
        .unwrap_or_default();
    (name, id)
}

pub fn list_result_sets(output: &Path) -> serde_json::Value {
    fn dir_has_dicom_files(dir: &Path) -> bool {
        std::fs::read_dir(dir)
            .map(|entries| {
                entries.flatten().any(|entry| {
                    entry.path().is_file()
                        && entry
                            .path()
                            .extension()
                            .and_then(|ext| ext.to_str())
                            .is_some_and(|ext| ext.eq_ignore_ascii_case("dcm"))
                })
            })
            .unwrap_or(false)
    }

    let mut results: Vec<serde_json::Value> = Vec::new();
    let mut stack: Vec<PathBuf> = vec![output.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if dir_has_dicom_files(&dir) {
            let inputs = web_ui::viewer_inputs(&serde_json::json!({
                "output": dir.display().to_string(),
            }));
            let dir_label = dir
                .file_name()
                .and_then(|name| name.to_str())
                .map(str::to_string)
                .unwrap_or_else(|| dir.display().to_string());
            let fallback_name = dir_label.clone();
            // Multi-plan / multi-trial result sets are nested under
            // `PlanNN_TrialMM_<name>` directories; surface that label so the
            // records for one patient stay distinguishable.
            let plan_label =
                (dir != output && dir_label.starts_with("Plan")).then(|| dir_label.clone());
            let (patient_name, patient_id) = read_dicom_patient_identity(&dir);
            let base_name = match (patient_name.is_empty(), patient_id.is_empty()) {
                (true, true) => fallback_name,
                (true, false) => patient_id.clone(),
                (false, true) => patient_name.clone(),
                (false, false) => format!("{patient_name} ({patient_id})"),
            };
            let name = match plan_label {
                Some(label) => format!("{base_name} — {label}"),
                None => base_name,
            };
            results.push(serde_json::json!({
                "name": name,
                "patientName": patient_name,
                "patientId": patient_id,
                "path": dir.display().to_string(),
                "ctDir": inputs.get("ctDir").cloned().unwrap_or(serde_json::Value::Null),
                "ctCount": inputs.get("ctCount").cloned().unwrap_or(serde_json::Value::Null),
                "ctRows": inputs.get("ctRows").cloned().unwrap_or(serde_json::Value::Null),
                "ctColumns": inputs.get("ctColumns").cloned().unwrap_or(serde_json::Value::Null),
                "rtdose": inputs.get("rtdose").cloned().unwrap_or(serde_json::Value::Null),
                "rtstruct": inputs.get("rtstruct").cloned().unwrap_or(serde_json::Value::Null),
                "rtplan": inputs.get("rtplan").cloned().unwrap_or(serde_json::Value::Null),
            }));
            continue;
        }
        if let Ok(entries) = std::fs::read_dir(&dir) {
            let mut children: Vec<PathBuf> = entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.is_dir())
                .collect();
            children.sort();
            for child in children {
                stack.push(child);
            }
        }
    }

    results.sort_by(|a, b| a["path"].as_str().cmp(&b["path"].as_str()));
    serde_json::Value::Array(results)
}

/// Enumerates the patients (or backup files) available under a TPS source, so
/// the UI can show a patient list for a selected data source.
///
/// Pinnacle reuses the same discovery as conversion (institution/`Mount`
/// roots). RayStation searches recursively for `.rsbak` backups. Other TPS
/// sources fall back to a shallow directory listing (or the source itself).
pub fn list_source_patients(tps: &str, source: &Path, data: Option<&Path>) -> serde_json::Value {
    fn entry(name: &str, path: &Path, kind: &str) -> serde_json::Value {
        serde_json::json!({ "name": name, "path": path.display().to_string(), "type": kind })
    }

    fn file_stem(path: &Path) -> String {
        path.file_stem()
            .and_then(|name| name.to_str())
            .unwrap_or("source")
            .to_string()
    }

    fn shallow_dirs(root: &Path) -> Vec<PathBuf> {
        let mut dirs: Vec<PathBuf> = std::fs::read_dir(root)
            .map(|entries| {
                entries
                    .flatten()
                    .map(|entry| entry.path())
                    .filter(|path| path.is_dir())
                    .collect()
            })
            .unwrap_or_default();
        dirs.sort();
        dirs
    }

    let mut results: Vec<serde_json::Value> = Vec::new();

    match tps {
        "pinnacle" => {
            if source.is_file() {
                results.push(entry(&file_stem(source), source, "archive"));
            } else if is_pinnacle_patient_dir(source) {
                results.push(entry(
                    source
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or("patient"),
                    source,
                    "patient",
                ));
            } else {
                let patients = discover_pinnacle_patients(source);
                if !patients.is_empty() {
                    for patient in patients {
                        let name = patient
                            .file_name()
                            .and_then(|name| name.to_str())
                            .unwrap_or("patient");
                        results.push(entry(name, &patient, "patient"));
                    }
                } else {
                    for tar in discover_pinnacle_tars(source) {
                        results.push(entry(&file_stem(&tar), &tar, "archive"));
                    }
                }
            }
        }
        "raystation" => {
            fn walk(dir: &Path, results: &mut Vec<PathBuf>) {
                if let Ok(entries) = std::fs::read_dir(dir) {
                    for child in entries.flatten().map(|entry| entry.path()) {
                        if child.is_dir() {
                            walk(&child, results);
                        } else if child
                            .extension()
                            .and_then(|ext| ext.to_str())
                            .is_some_and(|ext| ext.eq_ignore_ascii_case("rsbak"))
                        {
                            results.push(child);
                        }
                    }
                }
            }
            let mut backups: Vec<PathBuf> = Vec::new();
            if source.is_file() {
                backups.push(source.to_path_buf());
            } else {
                walk(source, &mut backups);
            }
            backups.sort();
            if backups.is_empty() {
                for dir in shallow_dirs(source) {
                    let name = dir
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or("patient");
                    results.push(entry(name, &dir, "patient"));
                }
            } else {
                for backup in backups {
                    results.push(entry(&file_stem(&backup), &backup, "archive"));
                }
            }
        }
        _ => {
            if source.is_file() {
                results.push(entry(&file_stem(source), source, "archive"));
            } else {
                let dirs = shallow_dirs(source);
                if dirs.is_empty() {
                    results.push(entry(
                        source
                            .file_name()
                            .and_then(|name| name.to_str())
                            .unwrap_or("source"),
                        source,
                        "patient",
                    ));
                } else {
                    for dir in dirs {
                        let name = dir
                            .file_name()
                            .and_then(|name| name.to_str())
                            .unwrap_or("patient");
                        results.push(entry(name, &dir, "patient"));
                    }
                }
            }
        }
    }

    let _ = data;
    serde_json::Value::Array(results)
}

/// Renders one CT slice (with optional dose colorwash and contour overlay).
pub fn render_slice(
    ct_dir: &Path,
    index: u64,
    dose: Option<&Path>,
    structure: Option<&Path>,
    window: f64,
    level: f64,
) -> Result<Vec<u8>, String> {
    clear_log();
    let tmp = web_ui::temp_png_path();
    let status = run_slice(
        ct_dir.to_path_buf(),
        index as usize,
        tmp.clone(),
        dose.map(Path::to_path_buf),
        structure.map(Path::to_path_buf),
        Vec::new(),
        window,
        level,
    );
    if status != ExitCode::SUCCESS {
        return Err(take_log_or("slice render failed"));
    }
    std::fs::read(&tmp).map_err(|error| error.to_string())
}

/// Renders an axial, coronal or sagittal slice of the CT volume. `index`
/// selects the slice position (axial: slice, coronal: row, sagittal:
/// column); `None` selects the centre of the volume along that axis.
#[allow(clippy::too_many_arguments)]
pub fn render_orthogonal(
    ct_dir: &Path,
    axis: &str,
    index: Option<usize>,
    dose: Option<&Path>,
    structure: Option<&Path>,
    window: f64,
    level: f64,
) -> Result<Vec<u8>, String> {
    let axis = slice_view::MprAxis::parse(axis).ok_or_else(|| format!("unknown axis {axis}"))?;
    clear_log();

    let volume = cached_ct_volume(ct_dir).map_err(|error| take_log_or(&error))?;

    let index = index.unwrap_or(match axis {
        slice_view::MprAxis::Axial => (volume.slices / 2) as usize,
        slice_view::MprAxis::Coronal => (volume.rows / 2) as usize,
        slice_view::MprAxis::Sagittal => (volume.columns / 2) as usize,
    });

    let dose_grid = match dose {
        Some(path) => Some(cached_dose_grid(path).map_err(|error| take_log_or(&error))?),
        None => None,
    };
    let rois = match structure {
        Some(path) => Some(cached_rtstruct(path).map_err(|error| take_log_or(&error))?),
        None => None,
    };

    let max_dose = dose.map(cached_dose_max).unwrap_or(0.0);

    let rendered = slice_view::render_mpr_slice(
        &volume,
        axis,
        index,
        window,
        level,
        dose_grid.as_ref(),
        rois.as_deref(),
        &[],
        max_dose,
    );

    let tmp = web_ui::temp_png_path();
    slice_view::write_png(&tmp, rendered.width, rendered.height, &rendered.rgba)?;
    std::fs::read(&tmp).map_err(|error| error.to_string())
}

/// Exports the decoded CT volume (voxels as base64 little-endian i16) plus
/// its geometry so the browser can render slices client-side and page through
/// them without a round-trip per slice.
pub fn viewer_volume_json(ct_dir: &Path) -> Result<String, String> {
    clear_log();
    let volume = cached_ct_volume(ct_dir).map_err(|error| take_log_or(&error))?;
    let voxels = volume
        .voxels
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect::<Vec<u8>>();
    Ok(serde_json::json!({
        "columns": volume.columns,
        "rows": volume.rows,
        "slices": volume.slices,
        "spacing": volume.spacing_mm,
        "origin": volume.origin_mm,
        "voxels": base64::engine::general_purpose::STANDARD.encode(voxels),
    })
    .to_string())
}

/// Exports the decoded dose grid (samples as base64 little-endian f32) plus
/// its geometry and maximum, for client-side dose colourwash.
pub fn viewer_dose_json(dose: &Path) -> Result<String, String> {
    clear_log();
    let grid = cached_dose_grid(dose).map_err(|error| take_log_or(&error))?;
    let max_dose = cached_dose_max(dose);
    let values = grid
        .values
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect::<Vec<u8>>();
    Ok(serde_json::json!({
        "columns": grid.size[0],
        "rows": grid.size[1],
        "slices": grid.size[2],
        "spacing": grid.spacing,
        "origin": grid.origin,
        "columnDirection": grid.column_direction,
        "rowDirection": grid.row_direction,
        "sliceDirection": grid.slice_direction,
        "values": base64::engine::general_purpose::STANDARD.encode(values),
        "max": max_dose,
        "unit": grid.dose_unit,
    })
    .to_string())
}

/// Exports the decoded RTSTRUCT ROIs (names, colours and planar contours) for
/// client-side contour overlay.
pub fn viewer_rois_json(structure: &Path) -> Result<String, String> {
    clear_log();
    let rois = cached_rtstruct(structure).map_err(|error| take_log_or(&error))?;
    serde_json::to_string(&rois).map_err(|error| format!("failed to serialize ROIs: {error}"))
}

/// Renders a BEV image (DRR background + aperture overlay) for one beam (or
/// one control point / subfield of that beam). `zoom` scales the rendered
/// field of view: values below 1 widen the view to show more of the patient.
pub fn render_bev(
    rtplan: &Path,
    beam: u64,
    ct_dir: Option<&Path>,
    cp_index: Option<usize>,
    zoom: f64,
) -> Result<Vec<u8>, String> {
    clear_log();
    let tmp = web_ui::temp_png_path();
    let status = run_bev(
        rtplan.to_path_buf(),
        beam as usize,
        Some(tmp.clone()),
        ct_dir.map(Path::to_path_buf),
        cp_index,
        zoom,
    );
    if status != ExitCode::SUCCESS {
        return Err(take_log_or("BEV render failed"));
    }
    std::fs::read(&tmp).map_err(|error| error.to_string())
}

/// Computes DVH from DICOM RTDOSE + RTSTRUCT and returns the JSON text.
/// `max_dose` caps the dose axis (when omitted it extends past the data
/// maximum so the curve tail is not clipped) and `dose_step` controls the
/// histogram bin width.
pub fn dvh_from_dicom_json(
    dose: &Path,
    structure: &Path,
    roi_filter: Vec<String>,
    max_dose: Option<f64>,
    dose_step: Option<f64>,
) -> Result<String, String> {
    clear_log();

    let grid = cached_dose_grid(dose).map_err(|error| take_log_or(&error))?;
    let data_max = grid.values.iter().copied().fold(0.0f32, f32::max) as f64;

    let max_dose = max_dose
        .filter(|value| *value > 0.0)
        .or_else(|| {
            // Leave headroom so the low-dose tail is fully visible.
            (data_max > 0.0).then(|| round_up_nice(data_max * 1.1))
        })
        .unwrap_or(1.0);
    let dose_step = dose_step
        .filter(|value| *value > 0.0)
        .unwrap_or(max_dose / 200.0);
    let bin_count = ((max_dose / dose_step).round() as usize).clamp(2, 4000);

    let params = DvhParams {
        bin_count,
        min_dose: Some(0.0),
        max_dose: Some(max_dose),
        eud_a: 1.0,
    };

    let tmp = web_ui::temp_png_path().with_extension("json");
    let status = run_dvh_from_dicom(
        dose.to_path_buf(),
        structure.to_path_buf(),
        roi_filter,
        params,
        DvhFormat::Json,
        Some(tmp.clone()),
    );
    if status != ExitCode::SUCCESS {
        return Err(take_log_or("DVH extraction failed"));
    }
    std::fs::read_to_string(&tmp).map_err(|error| error.to_string())
}

/// Rounds `value` up to a "nice" axis maximum (1, 2 or 5 x 10^k).
fn round_up_nice(value: f64) -> f64 {
    if value <= 0.0 {
        return 1.0;
    }
    let exponent = value.log10().floor();
    let magnitude = 10f64.powf(exponent);
    let normalized = value / magnitude;
    let nice = if normalized <= 1.0 {
        1.0
    } else if normalized <= 2.0 {
        2.0
    } else if normalized <= 5.0 {
        5.0
    } else {
        10.0
    };
    nice * magnitude
}

/// Shows a native file/folder picker and returns the chosen path, if any.
pub fn native_pick(kind: &str, start: &str) -> Option<String> {
    let value = web_ui::native_pick(&serde_json::json!({ "kind": kind, "start": start }));
    value
        .get("path")
        .and_then(|p| p.as_str())
        .map(str::to_string)
}

/// Lists the beams of an RT Plan as JSON (for the BEV beam list/detail pane).
pub fn list_beams_json(rtplan: &Path) -> Result<String, String> {
    let beams = bev::list_beams(rtplan)?;
    serde_json::to_string(&beams).map_err(|error| error.to_string())
}

/// Reads the plan's fractionation and dose-reference information from an RT
/// Plan (for the DVH side panel).
pub fn plan_info(rtplan: &Path) -> serde_json::Value {
    use dicom_core::Tag;
    const FRACTION_GROUP_SEQUENCE: Tag = Tag(0x300A, 0x0070);
    const NUMBER_OF_FRACTIONS_PLANNED: Tag = Tag(0x300A, 0x0078);
    const DOSE_REFERENCE_SEQUENCE: Tag = Tag(0x300A, 0x0010);
    const DOSE_REFERENCE_TYPE: Tag = Tag(0x300A, 0x0020);
    const DOSE_REFERENCE_DESCRIPTION: Tag = Tag(0x300A, 0x0016);
    const TARGET_PRESCRIPTION_DOSE: Tag = Tag(0x300A, 0x0026);
    const BEAM_SEQUENCE: Tag = Tag(0x300A, 0x00B0);

    let Ok(object) = dicom_object::open_file(rtplan) else {
        return serde_json::json!({});
    };

    let fractions = object
        .element(FRACTION_GROUP_SEQUENCE)
        .ok()
        .and_then(|element| element.items())
        .and_then(|items| items.first())
        .and_then(|item| item.element(NUMBER_OF_FRACTIONS_PLANNED).ok())
        .and_then(|element| element.to_float64().ok())
        .unwrap_or(0.0);

    let mut dose_references = Vec::new();
    if let Some(items) = object
        .element(DOSE_REFERENCE_SEQUENCE)
        .ok()
        .and_then(|element| element.items())
    {
        for item in items {
            dose_references.push(serde_json::json!({
                "type": item
                    .element(DOSE_REFERENCE_TYPE)
                    .ok()
                    .and_then(|element| element.to_str().ok())
                    .map(|text| text.trim().to_string())
                    .unwrap_or_default(),
                "description": item
                    .element(DOSE_REFERENCE_DESCRIPTION)
                    .ok()
                    .and_then(|element| element.to_str().ok())
                    .map(|text| text.trim().to_string())
                    .unwrap_or_default(),
                "prescriptionDose": item
                    .element(TARGET_PRESCRIPTION_DOSE)
                    .ok()
                    .and_then(|element| element.to_float64().ok())
                    .unwrap_or(0.0),
            }));
        }
    }

    let beam_count = object
        .element(BEAM_SEQUENCE)
        .ok()
        .and_then(|element| element.items())
        .map(|items| items.len())
        .unwrap_or(0);

    serde_json::json!({
        "fractions": fractions,
        "beamCount": beam_count,
        "doseReferences": dose_references,
    })
}
