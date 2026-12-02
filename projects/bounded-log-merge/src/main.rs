use bounded_log_merge::{merge, Config, LatePolicy};
use std::io::{self, BufReader};
fn main() {
    if let Err(e) = run() {
        eprintln!("bounded-log-merge: {e}");
        std::process::exit(2)
    }
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut c = Config::default();
    let mut paths = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--max-record-bytes" => c.max_record_bytes = parse(&mut args, &a)?,
            "--max-inputs" => c.max_inputs = parse(&mut args, &a)?,
            "--max-buffer-bytes" => c.max_buffer_bytes = parse(&mut args, &a)?,
            "--watermark" => {
                c.watermark = Some(args.next().ok_or("--watermark needs a value")?.parse()?)
            }
            "--late-policy" => {
                c.late_policy = match args.next().as_deref() {
                    Some("reject") => LatePolicy::Reject,
                    Some("side-output") => LatePolicy::SideOutput,
                    Some("accept") => LatePolicy::Accept,
                    _ => return Err("late policy must be reject, side-output, or accept".into()),
                }
            }
            "-h" | "--help" => {
                println!("Usage: bounded-log-merge [--max-record-bytes N] [--max-inputs N] [--max-buffer-bytes N] [--watermark TIMESTAMP] [--late-policy reject|side-output|accept] [--side-output FILE] INPUT...");
                return Ok(());
            }
            "--side-output" => {
                let p = args.next().ok_or("--side-output needs a path")?;
                SIDE.with(|x| *x.borrow_mut() = Some(p));
            }
            _ if a.starts_with('-') => return Err(format!("unknown option {a}").into()),
            _ => paths.push(a),
        }
    }
    if paths.is_empty() {
        return Err("provide at least one input file".into());
    }
    let readers = paths
        .iter()
        .map(|p| std::fs::File::open(p).map(BufReader::new))
        .collect::<Result<Vec<_>, _>>()?;
    let stats = SIDE
        .with(|cell| {
            let path = cell.borrow().clone();
            let mut side: Box<dyn io::Write> = match path {
                Some(p) => Box::new(std::fs::File::create(p)?),
                None => Box::new(io::sink()),
            };
            merge(readers, &mut io::stdout().lock(), &mut side, &c)
        })
        .map_err(|e| e)?;
    serde_json::to_writer(io::stderr().lock(), &stats)?;
    eprintln!();
    Ok(())
}
thread_local! {static SIDE:std::cell::RefCell<Option<String>>=const{std::cell::RefCell::new(None)};}
fn parse(
    a: &mut impl Iterator<Item = String>,
    o: &str,
) -> Result<usize, Box<dyn std::error::Error>> {
    Ok(a.next().ok_or(format!("{o} needs a value"))?.parse()?)
}
