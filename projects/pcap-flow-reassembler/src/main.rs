use pcap_flow_reassembler::{decode_packet, read_all, Limits, Reassembler, ReassemblyLimits};
use std::{
    env,
    fs::File,
    io::{self, Write},
};

fn main() {
    if let Err(e) = run() {
        eprintln!("pcap-flow-reassembler: {e}");
        std::process::exit(2);
    }
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let mut path = None;
    let mut output = None;
    let mut max_record = 16 * 1024 * 1024u32;
    let mut max_flow = 4 * 1024 * 1024usize;
    let mut max_total = 64 * 1024 * 1024usize;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--output" => output = args.next(),
            "--max-record" => max_record = args.next().ok_or("missing limit")?.parse()?,
            "--max-flow-bytes" => max_flow = args.next().ok_or("missing limit")?.parse()?,
            "--max-total-bytes" => max_total = args.next().ok_or("missing limit")?.parse()?,
            _ if a.starts_with('-') => return Err(format!("unknown option {a}").into()),
            _ if path.is_none() => path = Some(a),
            _ => return Err("only one input capture is supported".into()),
        }
    }
    let path=path.ok_or("usage: pcap-flow-reassembler CAPTURE [--output FILE] [--max-record N] [--max-flow-bytes N] [--max-total-bytes N]")?;
    let file = File::open(path)?;
    let (link, records) = read_all(
        file,
        Limits {
            max_record_bytes: max_record,
            ..Limits::default()
        },
    )?;
    let mut reasm = Reassembler::new(ReassemblyLimits {
        max_bytes_per_flow: max_flow,
        max_total_bytes: max_total,
        ..ReassemblyLimits::default()
    });
    let mut decoded = 0usize;
    for record in &records {
        if let Some(segment) = decode_packet(link, &record.data)? {
            decoded += 1;
            reasm.ingest(
                segment.source,
                segment.destination,
                segment.sequence,
                segment.syn,
                &segment.payload,
            );
        }
    }
    let streams = reasm.finish();
    let mut out: Box<dyn Write> = if let Some(p) = output {
        Box::new(File::create(p)?)
    } else {
        Box::new(io::stdout())
    };
    writeln!(out,"{{\"type\":\"summary\",\"records\":{},\"tcp_packets\":{},\"streams\":{},\"link_type\":{}}}",records.len(),decoded,streams.len(),link)?;
    for stream in streams {
        writeln!(out,"{{\"type\":\"stream\",\"source\":{},\"destination\":{},\"start_sequence\":{},\"bytes_hex\":\"{}\",\"events\":{}}}",serde_json::to_string(&stream.source)?,serde_json::to_string(&stream.destination)?,stream.start_sequence,stream.bytes.iter().map(|b|format!("{b:02x}")).collect::<String>(),serde_json::to_string(&stream.events)?)?;
    }
    Ok(())
}
