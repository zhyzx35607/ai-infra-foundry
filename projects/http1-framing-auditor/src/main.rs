use http1_framing_auditor::{analyze_differential, synthetic_cases, Config, Parser};
use std::{
    env,
    fs::File,
    io::{self, Read},
    process,
};
fn main() {
    if let Err(e) = run() {
        eprintln!("http1-framing-auditor: {e}");
        process::exit(2)
    }
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let (mut c, mut path, mut fixtures) = (Config::default(), None, false);
    let mut a = env::args().skip(1);
    while let Some(x) = a.next() {
        match x.as_str() {
            "--max-input" => {
                c.max_input_bytes = a.next().ok_or("--max-input requires a value")?.parse()?
            }
            "--max-line" => {
                c.max_line_bytes = a.next().ok_or("--max-line requires a value")?.parse()?
            }
            "--max-header-bytes" => {
                c.max_header_bytes = a
                    .next()
                    .ok_or("--max-header-bytes requires a value")?
                    .parse()?
            }
            "--max-headers" => {
                c.max_headers = a.next().ok_or("--max-headers requires a value")?.parse()?
            }
            "--max-body" => {
                c.max_body_bytes = a.next().ok_or("--max-body requires a value")?.parse()?
            }
            "--max-findings" => {
                c.max_findings = a.next().ok_or("--max-findings requires a value")?.parse()?
            }
            "--synthetic" => fixtures = true,
            "--jsonl" => {}
            "-h" | "--help" => {
                println!("Usage: http1-framing-auditor [--jsonl] [--synthetic] [--max-input N] [--max-line N] [--max-header-bytes N] [--max-headers N] [--max-body N] [FILE]");
                return Ok(());
            }
            _ if path.is_none() => path = Some(x),
            _ => return Err("unexpected argument".into()),
        }
    }
    if fixtures {
        for (name, bytes) in synthetic_cases() {
            println!(
                "{}",
                serde_json::json!({"version":1,"kind":"synthetic","name":name,"input":String::from_utf8_lossy(bytes)})
            );
        }
    }
    let mut reader: Box<dyn Read> = if let Some(p) = path {
        Box::new(File::open(p)?)
    } else {
        Box::new(io::stdin())
    };
    let mut p = Parser::new(c);
    let mut b = [0u8; 4096];
    loop {
        let n = reader.read(&mut b)?;
        if n == 0 {
            break;
        }
        p.feed(&b[..n]);
    }
    let r = p.finish();
    for q in &r.requests {
        let (s, k, d) = analyze_differential(&q.headers, q.body.len());
        let ds=d.iter().map(|x|serde_json::json!({"code":x.code,"strict_boundary":x.strict_boundary,"compatibility_boundary":x.compatibility_boundary,"explanation":x.explanation})).collect::<Vec<_>>();
        println!(
            "{}",
            serde_json::json!({"version":1,"kind":"request","method":q.method,"target":q.target,"version_string":q.version,"body_bytes":q.body.len(),"trailer_count":q.trailers.len(),"strict_framing":format!("{:?}",s),"compatibility_framing":format!("{:?}",k),"differentials":ds})
        );
    }
    for f in &r.findings {
        println!(
            "{}",
            serde_json::json!({"version":1,"kind":"finding","code":f.code,"message":f.message})
        );
    }
    println!(
        "{}",
        serde_json::json!({"version":1,"kind":"summary","requests":r.requests.len(),"consumed_bytes":r.consumed,"findings":r.findings.len()})
    );
    Ok(())
}
