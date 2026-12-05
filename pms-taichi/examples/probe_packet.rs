//! Source-only packet/grid probe. Does not infer a physical dose scale.

use pms_taichi::{container, packet};
use serde::Serialize;
use std::{env, fs, io, path::Path};

#[derive(Serialize)]
struct PacketReport {
    path: String,
    block_uid: String,
    container_checksum_unverified: u64,
    decompressed_bytes: usize,
    packet: packet::TaichiPacketSummary,
    grid: packet::TaichiPacketGrid,
    diagnostic: &'static str,
}

fn probe(root: &Path) -> Result<Vec<PacketReport>, Box<dyn std::error::Error>> {
    let data_bytes = fs::read(root.join("PatientData.dat"))?;
    let block = container::parse_block_bytes(&data_bytes)?;
    let graph = container::decompress_payload(block.payload_bytes(&data_bytes))?;
    let mut paths = fs::read_dir(root)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<Vec<_>, _>>()?;
    paths.sort();
    let mut reports = Vec::new();
    for path in paths {
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !name.starts_with("PatientPacket-") || !name.ends_with(".pkt") {
            continue;
        }
        let bytes = fs::read(&path)?;
        let block = container::parse_block_bytes(&bytes)?;
        let decoded = packet::decode_packet_payload(block.payload_bytes(&bytes))?;
        let grid = packet::find_packet_grid(&graph, &block.block_name)?;
        decoded.validate_grid(&grid)?;
        reports.push(PacketReport {
            path: path.display().to_string(),
            block_uid: block.block_name,
            container_checksum_unverified: block.content_checksum,
            decompressed_bytes: 21 + decoded.values.len() * 5,
            packet: decoded.summary(),
            grid,
            diagnostic: "Raw source values only; same-plan calibration/membership requires probe_plan_dose. No RTDOSE conversion or current approval asserted.",
        });
    }
    if reports.is_empty() {
        return Err("No TaiChi packet containers found".into());
    }
    Ok(reports)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = env::args_os()
        .nth(1)
        .ok_or("Usage: probe_packet SOURCE_PATIENT_DIRECTORY")?;
    serde_json::to_writer_pretty(io::stdout().lock(), &probe(Path::new(&root))?)?;
    Ok(())
}
