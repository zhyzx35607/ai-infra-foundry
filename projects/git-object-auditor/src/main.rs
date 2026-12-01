use git_object_auditor::{parse_index, parse_pack, resolve, Diagnostic};
use serde::Serialize;
use std::{env, fs, path::PathBuf, process};
#[derive(Serialize)]
struct Report {
    pack: String,
    indexed: usize,
    verified: usize,
    unreachable: Vec<String>,
    diagnostics: Vec<Diagnostic>,
}
fn run() -> Result<Report, Diagnostic> {
    let mut args = env::args_os().skip(1);
    let idx = PathBuf::from(args.next().ok_or_else(|| Diagnostic {
        code: "USAGE",
        message: "usage: git-object-auditor PACK.idx PACK.pack [REACHABLE-OIDS]".into(),
        offset: None,
        oid: None,
    })?);
    let pack_file = PathBuf::from(args.next().ok_or_else(|| Diagnostic {
        code: "USAGE",
        message: "usage: git-object-auditor PACK.idx PACK.pack [REACHABLE-OIDS]".into(),
        offset: None,
        oid: None,
    })?);
    let reachable = args
        .next()
        .map(|p| {
            fs::read_to_string(p)
                .unwrap_or_default()
                .lines()
                .map(str::to_owned)
                .collect::<std::collections::HashSet<_>>()
        })
        .unwrap_or_default();
    let idx = fs::read(&idx).map_err(|e| Diagnostic {
        code: "IO",
        message: e.to_string(),
        offset: None,
        oid: None,
    })?;
    let bytes = fs::read(&pack_file).map_err(|e| Diagnostic {
        code: "IO",
        message: e.to_string(),
        offset: None,
        oid: None,
    })?;
    let entries = parse_index(&idx)?;
    let parsed = parse_pack(&bytes)?;
    let mut ds = Vec::new();
    let offsets: std::collections::HashSet<_> = parsed.objects.iter().map(|o| o.offset).collect();
    for e in &entries {
        if !offsets.contains(&e.offset) {
            ds.push(Diagnostic {
                code: "INDEX_PACK_MISMATCH",
                message: "index offset does not identify a parsed pack object".into(),
                offset: Some(e.offset),
                oid: Some(git_object_auditor::oid_hex(&e.oid)),
            });
        }
    }
    let (verified, mut errors) = resolve(&parsed.objects, &entries);
    ds.append(&mut errors);
    let unreachable = verified
        .iter()
        .map(|(oid, _)| oid.clone())
        .filter(|id| !reachable.is_empty() && !reachable.contains(id))
        .collect();
    Ok(Report {
        pack: pack_file.display().to_string(),
        indexed: entries.len(),
        verified: verified.len(),
        unreachable,
        diagnostics: ds,
    })
}
fn main() {
    match run() {
        Ok(r) => {
            println!("{}", serde_json::to_string(&r).unwrap());
            if !r.diagnostics.is_empty() {
                process::exit(2)
            }
        }
        Err(e) => {
            println!("{}", serde_json::to_string(&e).unwrap());
            process::exit(2)
        }
    }
}
