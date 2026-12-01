use http2_flow_analyzer::{analyze, Limits};
use std::{
    env, fs,
    io::{self, Read},
};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut path = None;
    let mut limits = Limits::default();
    let args: Vec<String> = env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--max-frame-size" => {
                i += 1;
                limits.max_frame_size = args.get(i).ok_or("missing frame size")?.parse()?
            }
            "--max-header-block-size" => {
                i += 1;
                limits.max_header_block_size =
                    args.get(i).ok_or("missing header block size")?.parse()?
            }
            "--max-capture-size" => {
                i += 1;
                limits.max_capture_size = args.get(i).ok_or("missing capture size")?.parse()?
            }
            s if s.starts_with('-') => return Err(format!("unknown option {s}").into()),
            s => {
                if path.replace(s.to_string()).is_some() {
                    return Err("expected one capture path".into());
                }
            }
        }
        i += 1;
    }
    let bytes = if let Some(p) = path {
        fs::read(p)?
    } else {
        let mut b = Vec::new();
        io::stdin()
            .take((limits.max_capture_size as u64).saturating_add(1))
            .read_to_end(&mut b)?;
        b
    };
    let report = analyze(&bytes, limits)?;
    for f in report.frames {
        println!(
            "{}",
            serde_json::json!({"record":"frame","offset":f.offset,"length":f.length,"type":f.frame_type,"flags":f.flags,"stream_id":f.stream_id})
        );
    }
    for finding in report.findings {
        println!("{}", serde_json::to_string(&finding)?);
    }
    Ok(())
}
