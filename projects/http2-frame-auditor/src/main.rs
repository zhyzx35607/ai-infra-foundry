use http2_frame_auditor::{
    decoder::{Config, Decoder, Event},
    generator::Scenario,
    validation::Validator,
};
use std::{
    env, fs,
    io::{self, Read},
    process,
};

fn main() {
    if let Err(e) = run() {
        eprintln!("http2-frame-auditor: {e}");
        process::exit(2);
    }
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut path = None;
    let mut hex = false;
    let mut generate = None;
    let mut max_frame = 16_384usize;
    let mut max_input = 16 * 1024 * 1024u64;
    let mut max_diags = 100usize;
    let mut args = env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--hex" => hex = true,
            "--generate" => generate = Some(args.next().ok_or("--generate needs a case")?),
            "--max-frame" => max_frame = args.next().ok_or("--max-frame needs a value")?.parse()?,
            "--max-input" => max_input = args.next().ok_or("--max-input needs a value")?.parse()?,
            "--max-diagnostics" => {
                max_diags = args
                    .next()
                    .ok_or("--max-diagnostics needs a value")?
                    .parse()?
            }
            "-h" | "--help" => {
                println!("Usage: http2-frame-auditor [--hex] [--max-frame N] [--max-input N] [--max-diagnostics N] [FILE]\n       http2-frame-auditor --generate valid|truncated|oversized|sequence");
                return Ok(());
            }
            _ if path.is_none() => path = Some(a),
            _ => return Err("unexpected argument".into()),
        }
    }
    let raw = if let Some(case) = generate {
        http2_frame_auditor::generator::generate(
            Scenario::parse(&case).ok_or("unknown generator scenario")?,
        )
    } else {
        let reader: Box<dyn Read> = if let Some(p) = path {
            Box::new(fs::File::open(p)?)
        } else {
            Box::new(io::stdin())
        };
        let raw_cap = if hex {
            max_input.saturating_mul(2).saturating_add(1)
        } else {
            max_input.saturating_add(1)
        };
        let mut b = Vec::new();
        reader.take(raw_cap).read_to_end(&mut b)?;
        b
    };
    let bytes = if hex { decode_hex(&raw)? } else { raw };
    let mut decoder = Decoder::new(Config {
        max_frame_size: max_frame,
        max_input_bytes: max_input,
        max_diagnostics: max_diags,
    });
    let mut validator = Validator::default();
    let mut frames = 0usize;
    let mut diags = 0usize;
    for event in decoder.feed(&bytes).into_iter().chain(decoder.finish()) {
        match event {
            Event::Frame(f) => {
                frames += 1;
                if f.reserved_stream_bit && diags < max_diags {
                    emit(
                        serde_json::json!({"kind":"diagnostic","offset":f.offset,"code":"RESERVED_STREAM_BIT","message":"reserved stream identifier bit is set"}),
                    );
                    diags += 1;
                }
                for d in validator.validate(&f) {
                    if diags >= max_diags {
                        break;
                    }
                    emit(
                        serde_json::json!({"kind":"diagnostic","offset":d.offset,"code":d.code,"message":d.message}),
                    );
                    diags += 1;
                }
                emit(
                    serde_json::json!({"kind":"frame","offset":f.offset,"length":f.length,"type":f.frame_type,"flags":f.flags,"stream_id":f.stream_id}),
                );
            }
            Event::Diagnostic(d) => {
                if diags < max_diags {
                    emit(
                        serde_json::json!({"kind":"diagnostic","offset":d.offset,"code":d.code,"message":d.message}),
                    );
                    diags += 1;
                }
            }
        }
    }
    emit(serde_json::json!({"kind":"summary","frames":frames,"diagnostics":diags}));
    Ok(())
}
fn emit(v: serde_json::Value) {
    println!("{}", v);
}
fn decode_hex(input: &[u8]) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let s = std::str::from_utf8(input)?;
    let chars: Vec<_> = s
        .chars()
        .filter(|c| !c.is_whitespace() && *c != ':')
        .collect();
    if chars.len() % 2 != 0 {
        return Err("hex input has an odd number of digits".into());
    }
    let mut out = Vec::with_capacity(chars.len() / 2);
    let (pairs, _) = chars.as_slice().as_chunks::<2>();
    for pair in pairs {
        out.push(u8::from_str_radix(&format!("{}{}", pair[0], pair[1]), 16)?);
    }
    Ok(out)
}
