//! Counted source audit records, not current approval or active-model state.

use serde::Serialize;

use crate::serialization::Reader;

const MAX_EVENTS: usize = 4096;

#[derive(Clone, Debug, Serialize)]
pub struct TaichiAuditEvent {
    pub offset: usize,
    pub end_offset: usize,
    pub label: String,
    pub values: [u32; 2],
    pub details: String,
    pub user_fields: [String; 2],
    /// Two framed integers. Only the first agrees with recorded event times;
    /// the second is retained without assigning a session/timezone meaning.
    pub time_values: [u64; 2],
}

#[derive(Clone, Debug, Serialize)]
pub struct TaichiPatientRecord {
    pub offset: usize,
    pub end_offset: usize,
    pub name_fields: [String; 2],
    pub id: String,
    pub birth_julian_day: u32,
    pub sex_code: u32,
    pub text_fields: [String; 5],
    /// Leading pair, later patient-property value, then suffix value.
    /// The latter two agree with last/first saved events in both samples.
    pub timestamp_values: [u64; 4],
}

#[derive(Clone, Debug, Serialize)]
pub struct TaichiGraphAudit {
    pub user: String,
    pub producer: String,
    pub history_offset: usize,
    pub history_end_offset: usize,
    pub events: Vec<TaichiAuditEvent>,
    pub patient_record: TaichiPatientRecord,
}

#[derive(Clone, Debug, Serialize)]
pub struct TaichiPatientSaveEvidence {
    pub first_event_offset: usize,
    pub last_event_offset: usize,
    pub first_time_value: u64,
    pub last_time_value: u64,
}

pub fn parse_graph_audit(data: &[u8]) -> Result<TaichiGraphAudit, String> {
    let mut reader = Reader { data, offset: 0 };
    reader.uid()?;
    reader.uid()?;
    expect_flag(&mut reader, 1)?;
    let user = reader.string()?;
    let producer = reader.string()?;
    reader.zero()?;
    let count = reader.count(MAX_EVENTS, "audit events")?;
    let history_offset = reader.offset;
    let mut events = Vec::new();
    for _ in 0..count {
        let offset = reader.offset;
        reader.zero()?;
        let label = reader.string()?;
        if label.is_empty() || label.chars().any(char::is_control) {
            return Err(format!("Invalid source audit label at {offset}"));
        }
        let values = [reader.u32()?, reader.u32()?];
        let details = reader.string()?;
        let first_user = reader.string()?;
        let time_values = [reader.u64()?, reader.u64()?];
        let second_user = reader.string()?;
        events.push(TaichiAuditEvent {
            offset,
            end_offset: reader.offset,
            label,
            values,
            details,
            user_fields: [first_user, second_user],
            time_values,
        });
    }
    let history_end_offset = reader.offset;
    let patient_record = patient_record(&mut reader)?;
    Ok(TaichiGraphAudit {
        user,
        producer,
        history_offset,
        history_end_offset,
        events,
        patient_record,
    })
}

impl TaichiGraphAudit {
    /// Checks source-internal evidence in serialized order; never assigns a
    /// model-save date, present approval state or clinical model selection.
    pub fn patient_save_evidence(&self) -> Result<TaichiPatientSaveEvidence, String> {
        let mut saved = self
            .events
            .iter()
            .filter(|event| event.label == "Patient Saved");
        let first = saved
            .next()
            .ok_or("No recorded source Patient Saved event")?;
        let last = saved.next_back().unwrap_or(first);
        if self.patient_record.timestamp_values[2] != last.time_values[0]
            || self.patient_record.timestamp_values[3] != first.time_values[0]
        {
            return Err("Source patient timestamp properties disagree with first/last recorded Patient Saved events".into());
        }
        Ok(TaichiPatientSaveEvidence {
            first_event_offset: first.offset,
            last_event_offset: last.offset,
            first_time_value: first.time_values[0],
            last_time_value: last.time_values[0],
        })
    }
}

fn expect_u32(reader: &mut Reader<'_>, expected: u32) -> Result<(), String> {
    let offset = reader.offset;
    if reader.u32()? != expected {
        return Err(format!("Unsupported source patient property at {offset}"));
    }
    Ok(())
}

fn expect_flag(reader: &mut Reader<'_>, expected: u8) -> Result<(), String> {
    let offset = reader.offset;
    if reader.buffer(1)? != [expected] {
        return Err(format!("Unsupported source audit/patient flag at {offset}"));
    }
    Ok(())
}

fn patient_record(reader: &mut Reader<'_>) -> Result<TaichiPatientRecord, String> {
    let offset = reader.offset;
    let leading_times = [reader.u64()?, reader.u64()?];
    expect_u32(reader, 0)?;
    expect_flag(reader, 1)?;
    let name_fields = [reader.string()?, reader.string()?];
    let id = reader.string()?;
    if id.is_empty() || id.chars().any(char::is_control) {
        return Err(format!("Invalid source patient ID at {offset}"));
    }
    let birth_julian_day = reader.u32()?;
    let sex_code = reader.u32()?;
    let a = reader.string()?;
    expect_flag(reader, 1)?;
    let b = reader.string()?;
    let c = reader.string()?;
    expect_u32(reader, 0)?;
    expect_u32(reader, 0)?;
    let d = reader.string()?;
    let e = reader.string()?;
    let later_time = reader.u64()?;
    for value in [0, 1, 0, 1, u32::MAX] {
        expect_u32(reader, value)?;
    }
    let suffix_time = reader.u64()?;
    Ok(TaichiPatientRecord {
        offset,
        end_offset: reader.offset,
        name_fields,
        id,
        birth_julian_day,
        sex_code,
        text_fields: [a, b, c, d, e],
        timestamp_values: [leading_times[0], leading_times[1], later_time, suffix_time],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buffer(data: &mut Vec<u8>, bytes: &[u8]) {
        data.extend([
            0,
            if bytes.len() < 256 {
                bytes.len() as u8
            } else {
                0
            },
        ]);
        data.extend(bytes);
    }
    fn integer(data: &mut Vec<u8>, value: u32) {
        buffer(data, &value.to_le_bytes());
    }
    fn timestamp(data: &mut Vec<u8>, value: u64) {
        buffer(data, &value.to_le_bytes());
    }
    fn text(data: &mut Vec<u8>, value: &str) {
        let bytes = value
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        integer(data, (bytes.len() / 2) as u32);
        if !bytes.is_empty() {
            buffer(data, &bytes);
        }
    }
    fn fixture() -> Vec<u8> {
        let mut data = Vec::new();
        text(&mut data, "1.2.3");
        text(&mut data, "1.2.4");
        buffer(&mut data, &[1]);
        text(&mut data, "user");
        text(&mut data, "Prowess Panther 18");
        data.push(0);
        integer(&mut data, 4);
        for (label, details, value) in [
            ("Patient Saved", "Initial save", 100),
            (
                "Patient Model Accepted.",
                "Patient Model 'same name' Accepted by User 'user'.",
                110,
            ),
            (
                "Patient Model Accepted.",
                "Patient Model 'QA' Accepted by User 'user'.",
                120,
            ),
            (
                "Patient Saved",
                "Long text preserved: \u{60a3}\u{8005}",
                130,
            ),
        ] {
            data.push(0);
            text(&mut data, label);
            integer(&mut data, 4);
            integer(&mut data, 0);
            text(&mut data, details);
            text(&mut data, "user");
            timestamp(&mut data, value);
            timestamp(&mut data, 90);
            text(&mut data, "user");
        }
        timestamp(&mut data, 91);
        timestamp(&mut data, 91);
        integer(&mut data, 0);
        buffer(&mut data, &[1]);
        text(&mut data, "Source^Patient");
        text(&mut data, "Source Patient");
        text(&mut data, "P-001");
        integer(&mut data, 2440588);
        integer(&mut data, 1);
        text(&mut data, "UNKNOWN");
        buffer(&mut data, &[1]);
        text(&mut data, "UNKNOWN");
        text(&mut data, "");
        integer(&mut data, 0);
        integer(&mut data, 0);
        text(&mut data, "");
        text(&mut data, "UNKNOWN");
        timestamp(&mut data, 130);
        for value in [0, 1, 0, 1, u32::MAX] {
            integer(&mut data, value);
        }
        timestamp(&mut data, 100);
        data
    }

    #[test]
    fn reads_counted_audit_and_patient_record_not_string_scan_hits() {
        let data = fixture();
        let audit = parse_graph_audit(&data).unwrap();
        assert_eq!(audit.events.len(), 4);
        assert_eq!(audit.patient_record.end_offset, data.len());
        assert_eq!(audit.patient_record.id, "P-001");
        assert_eq!(audit.events[1].time_values, [110, 90]);
        assert_eq!(
            audit.events[3].details,
            "Long text preserved: \u{60a3}\u{8005}"
        );
        let saved = audit.patient_save_evidence().unwrap();
        assert_eq!((saved.first_time_value, saved.last_time_value), (100, 130));
        let json = serde_json::to_value(&audit).unwrap();
        assert!(json.get("active_model_uid").is_none());
        assert!(json.get("approval_status").is_none());
        let mut with_following_data = data.clone();
        with_following_data.extend([255; 20]);
        assert_eq!(
            parse_graph_audit(&with_following_data)
                .unwrap()
                .patient_record
                .end_offset,
            data.len()
        );
    }

    #[test]
    fn truncation_and_excessive_counts_fail_without_partial_history() {
        let data = fixture();
        for end in 0..data.len() {
            assert!(parse_graph_audit(&data[..end]).is_err(), "{end}");
        }
        let audit = parse_graph_audit(&data).unwrap();
        let mut corrupt = data.clone();
        corrupt[audit.history_offset - 4..audit.history_offset]
            .copy_from_slice(&4097_u32.to_le_bytes());
        assert!(parse_graph_audit(&corrupt).unwrap_err().contains("limit"));
        corrupt = data.clone();
        corrupt[audit.events[0].offset] = 1;
        assert!(parse_graph_audit(&corrupt).is_err());
        corrupt = data;
        corrupt[audit.patient_record.offset + 26] = 255;
        assert!(parse_graph_audit(&corrupt).is_err());
    }

    #[test]
    fn historical_acceptance_and_timestamp_order_do_not_choose_a_model_or_date() {
        let mut audit = parse_graph_audit(&fixture()).unwrap();
        assert_eq!(
            audit
                .events
                .iter()
                .filter(|e| e.label == "Patient Model Accepted.")
                .count(),
            2
        );
        audit.events[0].time_values[0] = 1000;
        audit.patient_record.timestamp_values[3] = 1000;
        assert_eq!(audit.patient_save_evidence().unwrap().last_time_value, 130);
        audit.patient_record.timestamp_values[2] = 131;
        assert!(audit
            .patient_save_evidence()
            .unwrap_err()
            .contains("disagree"));
        audit.events.retain(|event| event.label != "Patient Saved");
        assert!(audit.patient_save_evidence().is_err());
    }

    #[test]
    fn inventory_preserves_audit_diagnostics_instead_of_silently_dropping_history() {
        let data = fixture();
        let scan = crate::scan_patient_data(&data);
        assert_eq!(scan.graph_audit.unwrap().events.len(), 4);
        assert!(scan.graph_audit_error.is_none());
        let scan = crate::scan_patient_data(&data[..data.len() - 1]);
        assert!(scan.graph_audit.is_none());
        assert!(scan.graph_audit_error.is_some());
        assert!(scan.graph_identity.is_some());
    }
}
