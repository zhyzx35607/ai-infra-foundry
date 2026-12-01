use sql_migration_auditor::{analyze, Dialect};
use std::{env, fs, process};

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        process::exit(2);
    }
}

fn run() -> Result<(), String> {
    let mut dialect = Dialect::Postgres;
    let mut threshold = "high".to_string();
    let mut table_rows = 1_000_000u64;
    let mut json = false;
    let mut paths = Vec::new();
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--dialect" => dialect = match args.next().as_deref() { Some("postgres") => Dialect::Postgres, Some("mysql") => Dialect::Mysql, _ => return Err("--dialect must be postgres or mysql".into()) },
            "--fail-on" => { threshold = args.next().ok_or("--fail-on needs a severity")?; if !["info", "medium", "high", "critical"].contains(&threshold.as_str()) { return Err("--fail-on must be info, medium, high, or critical".into()); } },
            "--table-rows" => table_rows = args.next().ok_or("--table-rows needs a row count")?.parse().map_err(|_| "--table-rows must be a non-negative integer")?,
            "--json" => json = true,
            value if value.starts_with('-') => return Err(format!("unknown option {value}\nusage: sql-migration-auditor [--dialect postgres|mysql] [--fail-on info|medium|high|critical] [--json] FILE...")),
            _ => paths.push(arg),
        }
    }
    if paths.is_empty() {
        return Err("usage: sql-migration-auditor [--dialect postgres|mysql] [--fail-on info|medium|high|critical] [--json] FILE...".into());
    }
    let mut diagnostics = Vec::new();
    for path in paths {
        let source = fs::read_to_string(&path).map_err(|e| format!("{path}: {e}"))?;
        diagnostics.extend(analyze(&source, &path, dialect, table_rows));
    }
    let output = to_json(&diagnostics);
    let exceeded = diagnostics
        .iter()
        .any(|d| severity(d.severity) >= severity(&threshold));
    if json {
        println!("{output}");
    } else {
        for d in &diagnostics {
            println!(
                "{}:{}:{}: {} {} — {}",
                d.file,
                d.line,
                d.column,
                d.severity.to_uppercase(),
                d.code,
                d.message
            );
        }
        println!(
            "{} diagnostic(s); fail threshold: {}",
            diagnostics.len(),
            threshold
        );
    }
    if exceeded {
        process::exit(1);
    }
    Ok(())
}

fn severity(value: &str) -> u8 {
    match value {
        "info" => 1,
        "medium" => 2,
        "high" => 3,
        "critical" => 4,
        _ => 0,
    }
}

fn to_json(diagnostics: &[sql_migration_auditor::Diagnostic]) -> String {
    let mut output = String::from("[\n");
    for (index, d) in diagnostics.iter().enumerate() {
        if index > 0 {
            output.push_str(",\n");
        }
        output.push_str("  {\n");
        let fields = [
            ("code", d.code.to_string()),
            ("severity", d.severity.to_string()),
            ("lock_impact", d.lock_impact.to_string()),
            ("table_rewrite", d.table_rewrite.to_string()),
            ("reversibility", d.reversibility.to_string()),
            ("file", d.file.clone()),
            ("line", d.line.to_string()),
            ("column", d.column.to_string()),
            ("statement", d.statement.clone()),
            ("message", d.message.clone()),
            ("rationale", d.rationale.clone()),
        ];
        for (key, value) in &fields {
            output.push_str(&format!(
                "    {}: {} ,\n",
                json_string(key),
                if *key == "line" || *key == "column" {
                    value.clone()
                } else {
                    json_string(value)
                }
            ));
        }
        output.push_str("    \"assumptions\": [");
        for (assumption_index, assumption) in d.assumptions.iter().enumerate() {
            if assumption_index > 0 {
                output.push_str(", ");
            }
            output.push_str(&json_string(assumption));
        }
        output.push_str("]\n  }");
    }
    output.push_str("\n]\n");
    output
}

fn json_string(value: &str) -> String {
    let mut encoded = String::from("\"");
    for character in value.chars() {
        match character {
            '"' => encoded.push_str("\\\""),
            '\\' => encoded.push_str("\\\\"),
            '\n' => encoded.push_str("\\n"),
            '\r' => encoded.push_str("\\r"),
            '\t' => encoded.push_str("\\t"),
            c if c.is_control() => encoded.push_str(&format!("\\u{:04x}", c as u32)),
            c => encoded.push(c),
        }
    }
    encoded.push('"');
    encoded
}
