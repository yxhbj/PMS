//! Minimal local web UI: a single page that submits a conversion job and
//! reuses the `pms` CLI (via `current_exe`) to perform the conversion.

use std::path::Path;
use std::process::Command;

use serde::{Deserialize, Serialize};

pub const INDEX_HTML: &str = include_str!("web/index.html");

#[derive(Deserialize)]
pub struct ConvertRequest {
    pub source: String,
    pub output: String,
    pub tps: String,
    #[serde(default)]
    pub plan_id: Option<String>,
}

#[derive(Serialize)]
pub struct ConvertResponse {
    pub status: String,
    pub log: String,
    pub files: Vec<String>,
}

pub fn serve(port: u16) -> Result<(), String> {
    let server = tiny_http::Server::http(("127.0.0.1", port))
        .map_err(|error| format!("cannot bind 127.0.0.1:{port}: {error}"))?;
    println!("PMS GUI: http://127.0.0.1:{port}");
    for mut request in server.incoming_requests() {
        let url = request.url().to_string();
        let method = request.method().as_str().to_string();
        match (method.as_str(), url.as_str()) {
            ("GET", "/") | ("GET", "/index.html") => {
                let _ = request.respond(html_response(INDEX_HTML));
            }
            ("POST", "/api/convert") => {
                let parsed = {
                    let mut body = String::new();
                    let _ = request.as_reader().read_to_string(&mut body);
                    serde_json::from_str::<ConvertRequest>(&body)
                };
                let response = match parsed {
                    Ok(req) => run_conversion(&req),
                    Err(error) => ConvertResponse {
                        status: "error".into(),
                        log: format!("invalid request: {error}"),
                        files: Vec::new(),
                    },
                };
                let json = serde_json::to_string(&response).unwrap_or_else(|_| "{}".into());
                let _ = request.respond(json_response(&json));
            }
            _ => {
                let _ = request
                    .respond(tiny_http::Response::from_string("not found").with_status_code(404));
            }
        }
    }
    Ok(())
}

fn html_response(html: &str) -> tiny_http::Response<std::io::Cursor<Vec<u8>>> {
    tiny_http::Response::from_string(html.to_string()).with_header(
        tiny_http::Header::from_bytes(&b"Content-Type"[..], &b"text/html; charset=utf-8"[..])
            .expect("valid header"),
    )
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

fn run_conversion(request: &ConvertRequest) -> ConvertResponse {
    let exe = std::env::current_exe().unwrap_or_else(|_| Path::new("pms").to_path_buf());
    let mut args: Vec<String> = Vec::new();
    if request.tps == "pinnacle" {
        args.extend(["convert".into(), "--input".into(), request.source.clone()]);
        args.extend(["--output".into(), request.output.clone()]);
    } else {
        args.extend(["convert-tps".into(), "--tps".into(), request.tps.clone()]);
        args.extend(["--source".into(), request.source.clone()]);
        args.extend(["--output".into(), request.output.clone()]);
        if let Some(plan_id) = request.plan_id.as_deref().filter(|value| !value.is_empty()) {
            args.extend(["--plan-id".into(), plan_id.to_string()]);
        }
    }

    match Command::new(&exe).args(&args).output() {
        Ok(output) => {
            let mut log = String::from_utf8_lossy(&output.stdout).into_owned();
            log.push_str(&String::from_utf8_lossy(&output.stderr));
            let files = list_output_files(Path::new(&request.output));
            ConvertResponse {
                status: if output.status.success() {
                    "success".into()
                } else {
                    "error".into()
                },
                log,
                files,
            }
        }
        Err(error) => ConvertResponse {
            status: "error".into(),
            log: format!("failed to start conversion: {error}"),
            files: Vec::new(),
        },
    }
}

fn list_output_files(output: &Path) -> Vec<String> {
    let mut files = collect_output_files(output).unwrap_or_default();
    files.sort();
    if files.len() > 500 {
        files.truncate(500);
        files.push("... (truncated)".to_string());
    }
    files
}

fn collect_output_files(dir: &Path) -> std::io::Result<Vec<String>> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            out.extend(collect_output_files(&path)?);
        } else if let Some(extension) = path.extension().and_then(|ext| ext.to_str()) {
            if extension.eq_ignore_ascii_case("dcm") || extension.eq_ignore_ascii_case("json") {
                out.push(path.display().to_string());
            }
        }
    }
    Ok(out)
}
