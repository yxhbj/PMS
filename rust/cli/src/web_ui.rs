//! Local web backend for the PMS GUI: serves the Vue frontend plus a
//! conversion task queue and the viewer endpoints (CT slice, DVH, DRR, BEV).

use std::collections::HashMap;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use include_dir::{include_dir, Dir};
#[cfg(any(target_os = "windows", target_os = "macos"))]
use rfd::FileDialog;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// The built Vue frontend (see `app/`). Run `npm run build` there before
/// `cargo build` so this directory exists.
static WEB: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/../../app/dist");

/// Fallback page for `pms serve` when the Vue frontend has not been built.
pub const FALLBACK_HTML: &str = include_str!("web/index.html");

#[derive(Clone, Serialize)]
struct Task {
    id: String,
    source: String,
    data: String,
    output: String,
    tps: String,
    plan_id: String,
    status: String,
    log: String,
    files: Vec<String>,
}

type TaskMap = Arc<Mutex<HashMap<String, Task>>>;

#[derive(Deserialize)]
struct AddTaskRequest {
    source: String,
    output: String,
    #[serde(default)]
    tps: String,
    #[serde(default)]
    plan_id: Option<String>,
    #[serde(default)]
    data: Option<String>,
}

pub fn serve(port: u16) -> Result<(), String> {
    let server = tiny_http::Server::http(("127.0.0.1", port))
        .map_err(|error| format!("cannot bind 127.0.0.1:{port}: {error}"))?;
    let tasks: TaskMap = Arc::new(Mutex::new(HashMap::new()));
    println!("PMS GUI: http://127.0.0.1:{port}");
    for mut request in server.incoming_requests() {
        let url = request.url().to_string();
        let method = request.method().as_str().to_string();

        // Serve the built Vue frontend (and its hashed assets) for GET requests.
        if method == "GET" && !url.starts_with("/api/") {
            if let Some(path) = url.strip_prefix('/') {
                if let Some(file) = WEB.get_file(path) {
                    let _ = request.respond(binary_response(file.contents(), content_type(path)));
                    continue;
                }
            }
            // SPA fallback: any non-asset path serves the app shell.
            if let Some(index) = WEB.get_file("index.html") {
                let _ = request.respond(binary_response(
                    index.contents(),
                    "text/html; charset=utf-8",
                ));
            } else {
                let _ = request.respond(html_response(FALLBACK_HTML));
            }
            continue;
        }

        let mut body = String::new();
        let _ = request.as_reader().read_to_string(&mut body);
        let value: Value = serde_json::from_str(&body).unwrap_or(Value::Null);

        let response = match (method.as_str(), url.as_str()) {
            ("POST", "/api/add-task") => {
                let req: AddTaskRequest = match serde_json::from_value(value) {
                    Ok(req) => req,
                    Err(error) => {
                        let _ = request.respond(json_response(
                            &json!({ "error": error.to_string() }).to_string(),
                        ));
                        continue;
                    }
                };
                let id = add_task(&tasks, req);
                json!({ "id": id })
            }
            ("POST", "/api/list-tasks") => list_tasks(&tasks),
            ("POST", "/api/remove-task") => {
                if let Some(id) = value.get("taskId").and_then(Value::as_str) {
                    json!(remove_task(&tasks, id))
                } else {
                    json!(false)
                }
            }
            ("POST", "/api/viewer-inputs") => viewer_inputs(&value),
            ("POST", "/api/viewer-slice") => viewer_slice(&value),
            ("POST", "/api/viewer-dvh") => viewer_dvh(&value),
            ("POST", "/api/viewer-drr") => viewer_drr(&value),
            ("POST", "/api/viewer-bev") => viewer_bev(&value),
            ("POST", "/api/native-pick") => native_pick(&value),
            _ => json!({ "error": "not found" }),
        };

        let _ = request.respond(json_response(&response.to_string()));
    }
    Ok(())
}

fn html_response(html: &str) -> tiny_http::Response<std::io::Cursor<Vec<u8>>> {
    tiny_http::Response::from_string(html.to_string()).with_header(
        tiny_http::Header::from_bytes(&b"Content-Type"[..], &b"text/html; charset=utf-8"[..])
            .expect("valid header"),
    )
}

fn binary_response(
    body: &[u8],
    content_type: &str,
) -> tiny_http::Response<std::io::Cursor<Vec<u8>>> {
    tiny_http::Response::from_data(body.to_vec()).with_header(
        tiny_http::Header::from_bytes(&b"Content-Type"[..], content_type.as_bytes())
            .expect("valid header"),
    )
}

fn content_type(path: &str) -> &'static str {
    let ext = path
        .rsplit('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    match ext.as_str() {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "application/javascript",
        "css" => "text/css",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "json" => "application/json",
        "ico" => "image/x-icon",
        _ => "application/octet-stream",
    }
}

fn json_response(json: &str) -> tiny_http::Response<std::io::Cursor<Vec<u8>>> {
    tiny_http::Response::from_string(json.to_string()).with_header(
        tiny_http::Header::from_bytes(
            &b"Content-Type"[..],
            &b"application/json; charset=utf-8"[..],
        )
        .expect("valid header"),
    )
}

// ---- task queue ----

fn add_task(tasks: &TaskMap, req: AddTaskRequest) -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let id = format!(
        "{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0)
    );
    tasks.lock().expect("task lock").insert(
        id.clone(),
        Task {
            id: id.clone(),
            source: req.source.clone(),
            data: req.data.clone().unwrap_or_default(),
            output: req.output.clone(),
            tps: if req.tps.is_empty() {
                "pinnacle".to_string()
            } else {
                req.tps.clone()
            },
            plan_id: req.plan_id.clone().unwrap_or_default(),
            status: "queued".to_string(),
            log: String::new(),
            files: Vec::new(),
        },
    );

    let map = Arc::clone(tasks);
    let task_id = id.clone();
    std::thread::spawn(move || run_task(map, id, req));
    task_id
}

fn run_task(tasks: TaskMap, id: String, req: AddTaskRequest) {
    {
        let mut map = tasks.lock().expect("task lock");
        if let Some(task) = map.get_mut(&id) {
            task.status = "running".to_string();
        }
    }

    let exe = std::env::current_exe().unwrap_or_else(|_| Path::new("pms").to_path_buf());
    let mut args: Vec<String> = Vec::new();
    if req.tps == "pinnacle" {
        args.extend(["convert".into(), "--input".into(), req.source.clone()]);
    } else {
        args.extend([
            "convert-tps".into(),
            "--tps".into(),
            req.tps.clone(),
            "--source".into(),
            req.source.clone(),
        ]);
        if let Some(plan_id) = req.plan_id.filter(|value| !value.is_empty()) {
            args.extend(["--plan-id".into(), plan_id]);
        }
        if req.tps == "eclipse" {
            if let Some(data) = req.data.filter(|value| !value.is_empty()) {
                args.extend(["--data".into(), data]);
            }
        }
    }
    args.extend(["--output".into(), req.output.clone()]);

    match Command::new(&exe).args(&args).output() {
        Ok(output) => {
            let mut log = String::from_utf8_lossy(&output.stdout).into_owned();
            log.push_str(&String::from_utf8_lossy(&output.stderr));
            let files = list_output_files(Path::new(&req.output));
            let status = if output.status.success() {
                "success"
            } else {
                "error"
            };
            let mut map = tasks.lock().expect("task lock");
            if let Some(task) = map.get_mut(&id) {
                task.status = status.to_string();
                task.log = log;
                task.files = files;
            }
        }
        Err(error) => {
            let mut map = tasks.lock().expect("task lock");
            if let Some(task) = map.get_mut(&id) {
                task.status = "error".to_string();
                task.log = format!("failed to start conversion: {error}");
            }
        }
    }
}

fn list_tasks(tasks: &TaskMap) -> Value {
    let map = tasks.lock().expect("task lock");
    let mut list: Vec<Value> = map
        .values()
        .map(|task| {
            json!({
                "id": task.id,
                "source": task.source,
                "data": task.data,
                "output": task.output,
                "tps": task.tps,
                "planId": task.plan_id,
                "status": task.status,
                "log": task.log,
                "files": task.files,
            })
        })
        .collect();
    list.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    Value::Array(list)
}

fn remove_task(tasks: &TaskMap, id: &str) -> bool {
    let mut map = tasks.lock().expect("task lock");
    if let Some(task) = map.get(id) {
        if task.status == "running" {
            return false;
        }
    }
    map.remove(id).is_some()
}

// ---- viewer ----

fn pms_exe() -> std::path::PathBuf {
    std::env::current_exe().unwrap_or_else(|_| Path::new("pms").to_path_buf())
}

fn run_pms(args: &[String]) -> Result<String, String> {
    match Command::new(pms_exe()).args(args).output() {
        Ok(output) if output.status.success() => {
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        }
        Ok(output) => {
            let mut err = String::from_utf8_lossy(&output.stderr).into_owned();
            if err.is_empty() {
                err = String::from_utf8_lossy(&output.stdout).into_owned();
            }
            Err(err)
        }
        Err(error) => Err(format!("failed to start pms: {error}")),
    }
}

pub fn collect_dcm(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect_dcm(&path, out);
            } else if path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("dcm"))
            {
                out.push(path);
            }
        }
    }
}

pub fn find_file(root: &Path, predicate: impl Fn(&str) -> bool) -> Option<std::path::PathBuf> {
    let mut files = Vec::new();
    collect_dcm(root, &mut files);
    files
        .into_iter()
        .find(|p| predicate(p.file_name().and_then(|n| n.to_str()).unwrap_or_default()))
}

pub fn find_ct_dir(root: &Path) -> Option<std::path::PathBuf> {
    fn walk(dir: &Path) -> Option<std::path::PathBuf> {
        let entries = std::fs::read_dir(dir).ok()?;
        let mut has_ct = false;
        let mut children = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file()
                && path.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                    n.starts_with("CT") && n.to_ascii_lowercase().ends_with(".dcm")
                })
            {
                has_ct = true;
            } else if path.is_dir() {
                children.push(path);
            }
        }
        if has_ct {
            return Some(dir.to_path_buf());
        }
        for child in children {
            if let Some(found) = walk(&child) {
                return Some(found);
            }
        }
        None
    }
    walk(root)
}

pub fn viewer_inputs(value: &Value) -> Value {
    let output = Path::new(
        value
            .get("output")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    );
    let ct_dir = find_ct_dir(output);
    let ct_count = ct_dir
        .as_ref()
        .and_then(|dir| std::fs::read_dir(dir).ok())
        .map(|entries| {
            entries
                .flatten()
                .filter(|e| {
                    e.file_name().to_str().is_some_and(|n| {
                        n.starts_with("CT") && n.to_ascii_lowercase().ends_with(".dcm")
                    })
                })
                .count()
        })
        .unwrap_or(0);
    let (ct_rows, ct_columns) = ct_dir
        .as_ref()
        .and_then(|dir| read_ct_dimensions(dir))
        .unwrap_or((0, 0));
    json!({
        "rtplan": find_file(output, |n| n.starts_with("RP.") || n.contains("RTPLAN")),
        "rtdose": find_file(output, |n| n.starts_with("RD.") || n.contains("RTDOSE")),
        "rtstruct": find_file(output, |n| n.starts_with("RS.") || n.contains("RTSTRUCT")),
        "ctDir": ct_dir,
        "ctCount": ct_count,
        "ctRows": ct_rows,
        "ctColumns": ct_columns,
    })
}

/// Reads Rows/Columns from the first readable DICOM file in a CT directory.
fn read_ct_dimensions(ct_dir: &Path) -> Option<(i64, i64)> {
    let entries = std::fs::read_dir(ct_dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file()
            || !path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("dcm"))
        {
            continue;
        }
        if let Ok(object) = dicom_object::open_file(&path) {
            let rows = object
                .element(dicom_dictionary_std::tags::ROWS)
                .ok()
                .and_then(|element| element.to_int::<i64>().ok())
                .unwrap_or(0);
            let columns = object
                .element(dicom_dictionary_std::tags::COLUMNS)
                .ok()
                .and_then(|element| element.to_int::<i64>().ok())
                .unwrap_or(0);
            if rows > 0 && columns > 0 {
                return Some((rows, columns));
            }
        }
    }
    None
}

fn viewer_slice(value: &Value) -> Value {
    let ct_dir = value
        .get("ctDir")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let index = value.get("index").and_then(Value::as_u64).unwrap_or(0);
    let tmp = temp_png_path();
    let mut args = vec![
        "slice".to_string(),
        "--input".to_string(),
        ct_dir.to_string(),
        "--index".to_string(),
        index.to_string(),
        "--output".to_string(),
        tmp.display().to_string(),
    ];
    if let Some(dose) = value
        .get("rtdose")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        args.extend(["--dose".into(), dose.to_string()]);
    }
    if let Some(structure) = value
        .get("rtstruct")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        args.extend(["--structure".into(), structure.to_string()]);
    }
    match run_pms(&args) {
        Ok(_) => read_image(&tmp),
        Err(error) => json!({ "ok": false, "error": error }),
    }
}

fn viewer_drr(value: &Value) -> Value {
    let ct_dir = value
        .get("ctDir")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let gantry = value.get("gantry").and_then(Value::as_f64).unwrap_or(0.0);
    let tmp = temp_pgm_path();
    let args = vec![
        "drr".to_string(),
        "--input".to_string(),
        ct_dir.to_string(),
        "--gantry".to_string(),
        gantry.to_string(),
        "--output".to_string(),
        tmp.display().to_string(),
    ];
    match run_pms(&args) {
        Ok(_) => read_pgm(&tmp),
        Err(error) => json!({ "ok": false, "error": error }),
    }
}

fn viewer_dvh(value: &Value) -> Value {
    let rtdose = value
        .get("rtdose")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let rtstruct = value
        .get("rtstruct")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let args = vec![
        "dvh".to_string(),
        "from-dicom".to_string(),
        "--dose".to_string(),
        rtdose.to_string(),
        "--structure".to_string(),
        rtstruct.to_string(),
        "--format".to_string(),
        "json".to_string(),
    ];
    match run_pms(&args) {
        Ok(stdout) => match serde_json::from_str::<Value>(&stdout) {
            Ok(data) => json!({ "ok": true, "data": data }),
            Err(error) => json!({ "ok": false, "error": format!("invalid DVH JSON: {error}") }),
        },
        Err(error) => json!({ "ok": false, "error": error }),
    }
}

fn viewer_bev(value: &Value) -> Value {
    let rtplan = value
        .get("rtplan")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let beam = value.get("beam").and_then(Value::as_u64).unwrap_or(1);
    let ct_dir = value
        .get("ctDir")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if ct_dir.is_empty() {
        // No CT: fall back to the aperture JSON (rendered as an SVG outline).
        let args = vec![
            "bev".to_string(),
            "--input".to_string(),
            rtplan.to_string(),
            "--beam".to_string(),
            beam.to_string(),
        ];
        match run_pms(&args) {
            Ok(stdout) => match serde_json::from_str::<Value>(&stdout) {
                Ok(aperture) => json!({ "ok": true, "aperture": aperture }),
                Err(error) => json!({ "ok": false, "error": format!("invalid BEV JSON: {error}") }),
            },
            Err(error) => json!({ "ok": false, "error": error }),
        }
    } else {
        let tmp = temp_png_path();
        let args = vec![
            "bev".to_string(),
            "--input".to_string(),
            rtplan.to_string(),
            "--beam".to_string(),
            beam.to_string(),
            "--ct".to_string(),
            ct_dir.to_string(),
            "--output".to_string(),
            tmp.display().to_string(),
        ];
        match run_pms(&args) {
            Ok(_) => read_image(&tmp),
            Err(error) => json!({ "ok": false, "error": error }),
        }
    }
}

pub fn temp_png_path() -> std::path::PathBuf {
    std::env::temp_dir().join(format!("pms-viewer-{}.png", std::process::id()))
}

pub fn temp_pgm_path() -> std::path::PathBuf {
    std::env::temp_dir().join(format!("pms-viewer-{}.pgm", std::process::id()))
}

fn read_image(path: &Path) -> Value {
    match std::fs::read(path) {
        Ok(bytes) => {
            let _ = std::fs::remove_file(path);
            json!({ "ok": true, "png": base64::engine::general_purpose::STANDARD.encode(bytes) })
        }
        Err(error) => json!({ "ok": false, "error": error.to_string() }),
    }
}

fn read_pgm(path: &Path) -> Value {
    match std::fs::read(path) {
        Ok(bytes) => {
            let _ = std::fs::remove_file(path);
            json!({ "ok": true, "pgm": base64::engine::general_purpose::STANDARD.encode(bytes) })
        }
        Err(error) => json!({ "ok": false, "error": error.to_string() }),
    }
}

pub fn list_output_files(output: &Path) -> Vec<String> {
    let mut files = Vec::new();
    fn walk(dir: &Path, files: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, files);
            } else if path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("dcm") || e.eq_ignore_ascii_case("json"))
            {
                files.push(path.display().to_string());
            }
        }
    }
    walk(output, &mut files);
    files.sort();
    if files.len() > 500 {
        files.truncate(500);
        files.push("... (truncated)".to_string());
    }
    files
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
pub fn native_pick(value: &Value) -> Value {
    let kind = value
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("folder");
    let start = value
        .get("start")
        .and_then(Value::as_str)
        .unwrap_or_default();

    let mut dialog = FileDialog::new();
    if !start.is_empty() && Path::new(start).exists() {
        dialog = dialog.set_directory(start);
    }

    let picked = if kind == "file" {
        dialog
            .add_filter("计划数据", &["tar", "zip", "rsbak", "bak", "dcm"])
            .add_filter("所有文件", &["*"])
            .pick_file()
    } else {
        dialog.pick_folder()
    };

    match picked {
        Some(path) => json!({ "ok": true, "path": path.display().to_string() }),
        None => json!({ "ok": true, "cancelled": true }),
    }
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
pub fn native_pick(_value: &Value) -> Value {
    json!({ "ok": true, "cancelled": true })
}
