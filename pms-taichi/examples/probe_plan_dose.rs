//! Source-only same-plan dose projection. Writes raw f32 Gy, not RTDOSE.

use std::{
    env, fs,
    io::{self, Write},
    path::Path,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = env::args().skip(1).collect::<Vec<_>>();
    if args.len() != 3 {
        return Err(
            "Usage: probe_plan_dose SOURCE_PATIENT_DIRECTORY COLLECTION_OFFSET NEW_VALUES_F32_PATH"
                .into(),
        );
    }
    let root = Path::new(&args[0]);
    let offset = args[1].parse::<usize>()?;
    let bytes = fs::read(root.join("PatientData.dat"))?;
    let block = pms_taichi::container::parse_block_bytes(&bytes)?;
    if block.version != "6.30.4981" {
        return Err("Unverified TaiChi plan dose container version".into());
    }
    let data = pms_taichi::decompress_payload(block.payload_bytes(&bytes))?;
    let beams = pms_taichi::scan_beam_collections(&data);
    let plans = pms_taichi::scan_plan_metadata(&data, &beams.collections);
    let images = pms_taichi::scan_image_geometry(&data);
    let rois = pms_taichi::scan_roi_geometry(&data);
    let models = pms_taichi::scan_model_collections(&data, &rois, &images);
    if beams.truncated
        || plans.truncated
        || images.truncated
        || rois.truncated
        || models.truncated
        || !beams.rejected_candidates.is_empty()
        || !plans.rejected_candidates.is_empty()
        || !images.rejected_candidates.is_empty()
        || !rois.rejected_candidates.is_empty()
        || !models.rejected_candidates.is_empty()
    {
        return Err("Incomplete TaiChi source discovery for dose projection".into());
    }
    let matching = beams
        .collections
        .iter()
        .filter(|c| c.offset == offset)
        .collect::<Vec<_>>();
    if matching.len() != 1 {
        return Err("No unique explicitly selected source beam collection".into());
    }
    let beams = matching[0];
    let matching = plans
        .plans
        .iter()
        .filter(|p| p.beam_collection_offset == offset)
        .collect::<Vec<_>>();
    if matching.len() != 1 {
        return Err("No unique source prescription for selected beam collection".into());
    }
    let plan = matching[0];
    let matching = plans
        .deliveries
        .iter()
        .filter(|d| d.offset == beams.end_offset)
        .collect::<Vec<_>>();
    if matching.len() != 1 {
        return Err("No unique source delivery tail for selected beam collection".into());
    }
    let delivery = matching[0];
    let audit = pms_taichi::parse_graph_audit(&data)?;
    let model_list =
        pms_taichi::parse_model_list_at(&data, audit.patient_record.end_offset, &rois, &images)?;
    let image_list = pms_taichi::parse_image_list_at(&data, model_list.end_offset)?;
    image_list.validate_models(&model_list, &images)?;
    let envelope = model_list.envelope_for_collection(offset)?;
    if envelope.plan_offset != plan.offset
        || envelope.delivery_offset != delivery.offset
        || envelope.model_uid != delivery.model(&models)?.uid
        || envelope.prefix.packet_uid != delivery.packet_uid
    {
        return Err("Selected dose plan differs from its counted model envelope".into());
    }
    let mut packet = None;
    for entry in fs::read_dir(root)? {
        let path = entry?.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        if !lower.starts_with("patientpacket-") || !lower.ends_with(".pkt") {
            continue;
        }
        let bytes = fs::read(&path)?;
        let block = pms_taichi::container::parse_block_bytes(&bytes)?;
        if block.block_name != delivery.packet_uid {
            continue;
        }
        if packet.is_some() {
            return Err("Duplicate TaiChi packet container identity".into());
        }
        if block.version != "6.30.4981" {
            return Err("Unverified TaiChi packet version".into());
        }
        packet = Some(pms_taichi::packet::decode_packet_payload(
            block.payload_bytes(&bytes),
        )?);
    }
    let packet = packet.ok_or("Source plan's declared packet container is missing")?;
    let grid = pms_taichi::packet::find_packet_grid(&data, &delivery.packet_uid)?;
    let projected = packet.project_plan_dose(&grid, plan, beams, delivery, &images, &models)?;
    if grid.offset != envelope.prefix.grid_offset {
        return Err("Source dose grid differs from its counted model envelope".into());
    }
    let file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&args[2])?;
    let mut writer = io::BufWriter::new(file);
    for value in &projected.values_gy {
        writer.write_all(&value.to_le_bytes())?;
    }
    writer.flush()?;
    serde_json::to_writer_pretty(io::stdout().lock(), &projected)?;
    Ok(())
}
