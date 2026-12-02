use http2_flow_auditor::{frame_kind, Analyzer, Config, DecodeEvent, Decoder, Finding};
use std::{
    env,
    fs::File,
    io::{self, Read},
    process,
};

fn main() {
    if let Err(e) = run() {
        eprintln!("http2-flow-auditor: {e}");
        process::exit(2);
    }
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut config = Config::default();
    let mut path = None;
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--max-frame" => {
                config.max_frame_size = args.next().ok_or("--max-frame needs a value")?.parse()?
            }
            "--max-input" => {
                config.max_input_bytes = args.next().ok_or("--max-input needs a value")?.parse()?
            }
            "--max-streams" => {
                config.max_streams = args.next().ok_or("--max-streams needs a value")?.parse()?
            }
            "--max-findings" => {
                config.max_findings = args.next().ok_or("--max-findings needs a value")?.parse()?
            }
            "--initial-window" => {
                config.initial_window = args
                    .next()
                    .ok_or("--initial-window needs a value")?
                    .parse()?
            }
            "--jsonl" => {}
            "-h" | "--help" => {
                println!("Usage: http2-flow-auditor [--jsonl] [--max-frame N] [--max-input N] [--max-streams N] [--max-findings N] [--initial-window N] [FILE]");
                return Ok(());
            }
            _ if path.is_none() => path = Some(arg),
            _ => return Err("unexpected argument".into()),
        }
    }
    let mut reader: Box<dyn Read> = if let Some(p) = path {
        Box::new(File::open(p)?)
    } else {
        Box::new(io::stdin())
    };
    let mut decoder = Decoder::new(config.clone());
    let mut analyzer = Analyzer::new(config);
    let mut buf = [0u8; 8192];
    let mut emitted = 0usize;
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        for event in decoder.feed(&buf[..n]) {
            handle(event, &mut analyzer, &mut emitted);
        }
    }
    for event in decoder.finish() {
        handle(event, &mut analyzer, &mut emitted);
    }
    let (connection_window, streams) = analyzer.windows();
    for (id, s) in streams {
        emit(
            serde_json::json!({"version":1,"kind":"stream","stream_id":id,"window":s.window,"sent_data_bytes":s.sent_data,"closed":s.closed}),
        );
    }
    let summary = analyzer.summary();
    emit(
        serde_json::json!({"version":1,"kind":"summary","frames":summary.frames,"data_frames":summary.data_frames,"data_bytes":summary.data_bytes,"streams":summary.streams,"connection_window":connection_window,"findings":summary.findings}),
    );
    Ok(())
}
fn handle(event: DecodeEvent, analyzer: &mut Analyzer, emitted: &mut usize) {
    match event {
        DecodeEvent::Finding(f) => {
            analyzer.finding(f);
            emit_new_findings(analyzer, emitted);
        }
        DecodeEvent::Frame(frame) => {
            analyzer.process(&frame);
            let (conn, streams) = analyzer.windows();
            let stream = streams.get(&frame.stream_id).map(|s| s.window);
            emit(
                serde_json::json!({"version":1,"kind":"frame","offset":frame.offset,"type":frame.frame_type,"flags":frame.flags,"stream_id":frame.stream_id,"length":frame.length,"connection_window":conn,"stream_window":stream}),
            );
            emit_new_findings(analyzer, emitted);
        }
    }
}
fn emit_new_findings(analyzer: &Analyzer, emitted: &mut usize) {
    let findings = analyzer.findings();
    for f in &findings[*emitted..] {
        emit_finding(f);
    }
    *emitted = findings.len();
}
fn emit_finding(f: &Finding) {
    emit(
        serde_json::json!({"version":1,"kind":"finding","finding":frame_kind(f.code),"code":f.code,"offset":f.offset,"stream_id":f.stream_id,"message":f.message}),
    );
}
fn emit(value: serde_json::Value) {
    println!("{value}");
}
