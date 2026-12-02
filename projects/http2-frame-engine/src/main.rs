use http2_frame_engine::{AuditConfig, Auditor, Config, Decoder, Event};
use std::{
    env,
    fs::File,
    io::{self, Read},
    process,
};

fn main() {
    if let Err(code) = run() {
        eprintln!("http2-frame-engine: {code}");
        process::exit(2);
    }
}

fn run() -> Result<(), &'static str> {
    let mut config = Config::default();
    let mut path = None;
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--max-frame" => config.max_frame_size = number(args.next().ok_or("missing_value")?)?,
            "--max-buffer" => {
                config.max_buffer_bytes = number(args.next().ok_or("missing_value")?)?
            }
            "--max-input" => {
                config.max_input_bytes = number(args.next().ok_or("missing_value")?)? as u64
            }
            "--max-errors" => config.max_errors = number(args.next().ok_or("missing_value")?)?,
            "-h" | "--help" => {
                println!("Usage: http2-frame-engine [--max-frame N] [--max-buffer N] [--max-input N] [--max-errors N] [FILE]");
                return Ok(());
            }
            _ if path.is_none() => path = Some(arg),
            _ => return Err("unexpected_argument"),
        }
    }
    let mut reader: Box<dyn Read> = if let Some(path) = path {
        Box::new(File::open(path).map_err(|_| "input_error")?)
    } else {
        Box::new(io::stdin())
    };
    let mut decoder = Decoder::new(config.clone());
    let mut auditor = Auditor::new(AuditConfig {
        max_frame_size: config.max_frame_size.min(u32::MAX as usize) as u32,
    });
    let mut buffer = [0u8; 8192];
    loop {
        let n = reader.read(&mut buffer).map_err(|_| "input_error")?;
        if n == 0 {
            break;
        }
        emit_events(decoder.feed(&buffer[..n]), &mut auditor);
    }
    emit_events(decoder.finish(), &mut auditor);
    Ok(())
}

fn number(value: String) -> Result<usize, &'static str> {
    value.parse().map_err(|_| "invalid_number")
}

fn emit_events(events: Vec<Event>, auditor: &mut Auditor) {
    for event in events {
        match event {
            Event::Error(error) => println!(
                "{}",
                serde_json::json!({"version":1,"kind":"error","code":error.code,"offset":error.offset,"stream_id":error.stream_id})
            ),
            Event::Frame(frame) => {
                println!(
                    "{}",
                    serde_json::json!({"version":1,"kind":"frame","offset":frame.offset,"type":frame.frame_type,"flags":frame.flags,"stream_id":frame.stream_id,"length":frame.length,"reserved_stream_bit":frame.reserved_stream_bit})
                );
                for error in auditor.process(&frame) {
                    println!(
                        "{}",
                        serde_json::json!({"version":1,"kind":"error","code":error.code,"offset":error.offset,"stream_id":error.stream_id})
                    );
                }
            }
        }
    }
}
