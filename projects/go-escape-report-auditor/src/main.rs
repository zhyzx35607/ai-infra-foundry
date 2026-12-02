use go_escape_report_auditor::{compare, parse};
use std::{env, fs, process};
fn main() {
    if let Err(e) = run() {
        eprintln!("go-escape-auditor: {e}");
        process::exit(2)
    }
}
fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let mut json = false;
    let mut files = Vec::new();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--json" => json = true,
            "--baseline" => files.push(args.next().ok_or("--baseline needs a file")?),
            "--current" => files.push(args.next().ok_or("--current needs a file")?),
            "-h" | "--help" => {
                println!("Usage: go-escape-report-auditor [--json] [--baseline FILE --current FILE] FILE");
                return Ok(());
            }
            _ => files.push(a),
        }
    }
    if files.is_empty() || files.len() > 2 {
        return Err("provide one report, or baseline and current reports".into());
    }
    let read = |p: &str| {
        fs::read_to_string(p)
            .map(|s| parse(&s))
            .map_err(|e| format!("{p}: {e}"))
    };
    if files.len() == 1 {
        let r = read(&files[0])?;
        if json {
            println!("{}", serde_json::to_string_pretty(&r).unwrap())
        } else {
            for e in r.escapes {
                println!(
                    "{}:{}:{} {}: {} [{}]",
                    e.file, e.line, e.column, e.function, e.expression, e.reason
                )
            }
            for d in r.diagnostics {
                eprintln!("line {}: {}", d.line, d.message)
            }
        }
    } else {
        let a = read(&files[0])?;
        let b = read(&files[1])?;
        let changes = compare(&a, &b);
        if json {
            println!("{}", serde_json::to_string_pretty(&changes).unwrap())
        } else {
            for c in changes {
                let e = c.after.as_ref().or(c.before.as_ref()).unwrap();
                println!(
                    "{:?} {}:{}:{} {}: {}",
                    c.kind, e.file, e.line, e.column, e.function, e.expression
                )
            }
        }
    }
    Ok(())
}
