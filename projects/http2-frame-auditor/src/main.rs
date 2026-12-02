use http2_frame_auditor::{Analyzer, Config, Decoder, Event};
use std::{
    env,
    fs::File,
    io::{self, Read},
};
fn main() {
    if let Err(e) = run() {
        eprintln!("http2-frame-auditor: {e}");
        std::process::exit(2)
    }
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut cfg = Config::default();
    let mut path = None;
    let mut args = env::args().skip(1);
    while let Some(x) = args.next() {
        match x.as_str() {
            "--max-frame" => {
                cfg.max_frame_size = args.next().ok_or("missing max frame")?.parse()?
            }
            "--max-input" => {
                cfg.max_input_bytes = args.next().ok_or("missing max input")?.parse()?
            }
            "--max-streams" => {
                cfg.max_streams = args.next().ok_or("missing max streams")?.parse()?
            }
            "--jsonl" => {}
            "-h" | "--help" => {
                println!("Usage: http2-frame-auditor [--jsonl] [--max-frame N] [--max-input N] [--max-streams N] [FILE]");
                return Ok(());
            }
            _ if path.is_none() => path = Some(x),
            _ => return Err("unexpected argument".into()),
        }
    }
    let mut r: Box<dyn Read> = if let Some(p) = path {
        Box::new(File::open(p)?)
    } else {
        Box::new(io::stdin())
    };
    let mut d = Decoder::new(cfg.clone());
    let mut analyzer = Analyzer::new(cfg);
    let mut emitted = 0;
    let mut buf = [0; 8192];
    loop {
        let n = r.read(&mut buf)?;
        if n == 0 {
            break;
        }
        handle(d.feed(&buf[..n]), &mut analyzer, &mut emitted)
    }
    handle(d.finish(), &mut analyzer, &mut emitted);
    let s = analyzer.summary();
    println!(
        "{}",
        serde_json::json!({"version":1,"kind":"summary","frames":s.frames,"streams":s.streams,"findings":s.findings})
    );
    Ok(())
}
fn handle(events: Vec<Event>, a: &mut Analyzer, emitted: &mut usize) {
    for e in events {
        match e {
            Event::Frame(f) => {
                a.process(&f);
                println!(
                    "{}",
                    serde_json::json!({"version":1,"kind":"frame","offset":f.offset,"type":f.frame_type,"flags":f.flags,"stream_id":f.stream_id,"length":f.length})
                );
            }
            Event::Finding(f) => emit(&f),
        }
    }
    for f in &a.findings()[*emitted..] {
        emit(f)
    }
    *emitted = a.findings().len();
}
fn emit(f: &http2_frame_auditor::Finding) {
    println!(
        "{}",
        serde_json::json!({"version":1,"kind":"finding","code":f.code,"offset":f.offset,"stream_id":f.stream_id,"severity":"error","message":f.message})
    );
}
