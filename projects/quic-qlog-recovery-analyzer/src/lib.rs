use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::BufRead;

pub const DEFAULT_MAX_LINE_BYTES: usize = 1_048_576;
pub const DEFAULT_MAX_EVENTS: usize = 1_000_000;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Event {
    pub time: f64,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub data: Value,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub line: usize,
    pub message: String,
}

#[derive(Debug)]
pub struct IngestResult {
    pub events: Vec<Event>,
    pub diagnostics: Vec<Diagnostic>,
}

pub fn read_jsonl<R: BufRead>(reader: R, max_line_bytes: usize) -> std::io::Result<IngestResult> {
    let mut events = Vec::new();
    let mut diagnostics = Vec::new();
    let mut previous = None;
    let mut reader = reader;
    let mut line_no = 0;
    loop {
        let mut bytes = Vec::with_capacity(max_line_bytes.min(8192));
        let mut byte = [0u8; 1];
        let mut overlong = false;
        loop {
            match reader.read(&mut byte)? {
                0 => break,
                _ if byte[0] == b'\n' => break,
                _ if bytes.len() < max_line_bytes => bytes.push(byte[0]),
                _ => overlong = true,
            }
        }
        if bytes.is_empty() && !overlong { break; }
        line_no += 1;
        if bytes.is_empty() { continue; }
        if overlong {
            diagnostics.push(Diagnostic { line: line_no, message: "line exceeds byte limit".into() });
            continue;
        }
        let parsed: Result<Event, _> = serde_json::from_slice(&bytes);
        match parsed {
            Err(error) => diagnostics.push(Diagnostic { line: line_no, message: format!("invalid event: {error}") }),
            Ok(mut event) => {
                if !event.time.is_finite() || event.time < 0.0 {
                    diagnostics.push(Diagnostic { line: line_no, message: "timestamp must be finite and non-negative".into() });
                    continue;
                }
                if let Some(last) = previous {
                    if event.time < last {
                        diagnostics.push(Diagnostic { line: line_no, message: "timestamp precedes prior event; normalized to prior timestamp".into() });
                        event.time = last;
                    }
                }
                previous = Some(event.time);
                if events.len() >= DEFAULT_MAX_EVENTS {
                    if !diagnostics.iter().any(|d| d.message == "event count exceeds limit") {
                        diagnostics.push(Diagnostic { line: line_no, message: "event count exceeds limit".into() });
                    }
                    continue;
                }
                events.push(event);
            }
        }
    }
    Ok(IngestResult { events, diagnostics })
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Packet {
    pub space: String,
    pub number: u64,
    pub sent_time: f64,
    pub bytes: u64,
    pub acknowledged_time: Option<f64>,
    pub lost_time: Option<f64>,
    pub retransmitted_as: Option<u64>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct RecoveryEpisode {
    pub id: usize,
    pub start_time: f64,
    pub end_time: Option<f64>,
    pub loss_to_detection: f64,
    pub lost_packets: Vec<u64>,
    pub retransmission_count: usize,
    pub peak_bytes_in_flight: u64,
    pub recovery_duration: Option<f64>,
    pub explanation: Vec<String>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Report {
    pub packets: Vec<Packet>,
    pub episodes: Vec<RecoveryEpisode>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Default)]
struct Active {
    start: f64,
    detection_delay: f64,
    losses: Vec<u64>,
    retransmissions: usize,
    peak_flight: u64,
    explanation: Vec<String>,
}

pub fn analyze(events: &[Event], mut diagnostics: Vec<Diagnostic>) -> Report {
    let mut packets: BTreeMap<(String, u64), Packet> = BTreeMap::new();
    let mut episodes = Vec::new();
    let mut active: Option<Active> = None;
    let mut largest_acked: BTreeMap<String, u64> = BTreeMap::new();
    for (idx, event) in events.iter().enumerate() {
        let d = &event.data;
        let space = d.get("packet_number_space").or_else(|| d.get("space")).and_then(Value::as_str).unwrap_or("application_data").to_string();
        let number = d.get("packet_number").or_else(|| d.get("packet_number_sent")).and_then(Value::as_u64);
        let name = event.name.as_str();
        if name.ends_with("packet_sent") {
            if let Some(number) = number {
                let bytes = d.get("raw").and_then(Value::as_object).and_then(|o| o.get("length")).and_then(Value::as_u64)
                    .or_else(|| d.get("bytes").and_then(Value::as_u64)).unwrap_or(0);
                if packets.insert((space.clone(), number), Packet { space: space.clone(), number, sent_time: event.time, bytes, acknowledged_time: None, lost_time: None, retransmitted_as: None }).is_some() {
                    diagnostics.push(Diagnostic { line: idx + 1, message: format!("duplicate sent packet {space}:{number}") });
                }
            } else { diagnostics.push(Diagnostic { line: idx + 1, message: "sent event missing packet number".into() }); }
        } else if name.ends_with("packet_acked") {
            let largest = d.get("acked_ranges").and_then(Value::as_array).and_then(|a| a.iter().filter_map(Value::as_array).filter_map(|r| r.last().and_then(Value::as_u64)).max()).or(number);
            if let Some(n) = largest {
                largest_acked.entry(space.clone()).and_modify(|x| *x = (*x).max(n)).or_insert(n);
                if let Some(packet) = packets.get_mut(&(space.clone(), n)) { packet.acknowledged_time = Some(event.time); }
                if let Some(mut current) = active.take() {
                    if current.losses.is_empty() {
                        active = Some(current);
                        continue;
                    }
                    current.explanation.push(format!("{:.3}: acknowledgement advanced recovery", event.time));
                    episodes.push(finish_episode(current, episodes.len(), event.time));
                }
            }
        } else if name.ends_with("packet_lost") {
            if let Some(n) = number {
                if let Some(packet) = packets.get_mut(&(space.clone(), n)) {
                    if packet.acknowledged_time.is_none() { packet.lost_time = Some(event.time); }
                } else { diagnostics.push(Diagnostic { line: idx + 1, message: format!("loss references unknown packet {space}:{n}") }); }
                let delay = packets.get(&(space.clone(), n)).map_or(0.0, |packet| (event.time - packet.sent_time).max(0.0));
                let current = active.get_or_insert_with(|| Active { start: event.time, detection_delay: delay, ..Active::default() });
                if !current.losses.contains(&n) { current.losses.push(n); }
                current.explanation.push(format!("{:.3}: packet {space}:{n} declared lost", event.time));
                current.peak_flight = current.peak_flight.max(packets.values().filter(|p| p.acknowledged_time.is_none() && p.lost_time.is_none()).map(|p| p.bytes).sum());
            }
        } else if name.ends_with("packet_retransmitted") || name.ends_with("packet_retransmission") {
            if let Some(new_n) = number {
                if let Some(current) = active.as_mut() { current.retransmissions += 1; current.explanation.push(format!("{:.3}: retransmission packet {new_n}", event.time)); }
                if let Some(old) = d.get("old_packet_number").and_then(Value::as_u64) {
                    if let Some(packet) = packets.get_mut(&(space.clone(), old)) { packet.retransmitted_as = Some(new_n); }
                }
            }
        } else {
            diagnostics.push(Diagnostic { line: idx + 1, message: format!("unsupported event type: {name}") });
        }
    }
    if let Some(current) = active { episodes.push(finish_episode(current, episodes.len(), events.last().map_or(0.0, |e| e.time))); }
    Report { packets: packets.into_values().collect(), episodes, diagnostics }
}

fn finish_episode(active: Active, id: usize, end: f64) -> RecoveryEpisode {
    RecoveryEpisode { id, start_time: active.start, end_time: Some(end), loss_to_detection: active.detection_delay,
        lost_packets: active.losses, retransmission_count: active.retransmissions, peak_bytes_in_flight: active.peak_flight,
        recovery_duration: Some((end - active.start).max(0.0)), explanation: active.explanation }
}

pub fn analyze_jsonl<R: BufRead>(reader: R, max_line_bytes: usize) -> std::io::Result<Report> {
    let result = read_jsonl(reader, max_line_bytes)?;
    Ok(analyze(&result.events, result.diagnostics))
}
