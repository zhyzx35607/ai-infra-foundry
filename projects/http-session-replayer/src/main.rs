use clap::{Parser, Subcommand};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{BufRead, BufReader},
    path::PathBuf,
    process::ExitCode,
};

const MAX_FILE: u64 = 64 * 1024 * 1024;
const MAX_LINE: usize = 2 * 1024 * 1024;
const MAX_RECORDS: usize = 100_000;
const MAX_BODY: usize = 1024 * 1024;

#[derive(Parser)]
#[command(
    name = "http-session-replayer",
    about = "Validate and replay sanitized HTTP sessions offline"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    Validate { session: PathBuf },
    Summary { session: PathBuf },
    Replay { session: PathBuf, requests: PathBuf },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Header {
    schema_version: u32,
    kind: String,
    canonicalization: Canonicalization,
    metadata: BTreeMap<String, String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Canonicalization {
    selected_headers: Vec<String>,
    sort_query: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    method: String,
    url: String,
    headers: BTreeMap<String, String>,
    body: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Response {
    status: u16,
    headers: BTreeMap<String, String>,
    body: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    id: String,
    request: Request,
    response: Response,
    elapsed_ms: u64,
    metadata: BTreeMap<String, String>,
}
#[derive(Debug, Serialize)]
struct Diagnostic {
    code: &'static str,
    field: &'static str,
}
#[derive(Debug, Serialize)]
struct ReplayItem {
    matched: bool,
    response: Option<Response>,
    diagnostic: Option<Diagnostic>,
}
#[derive(Debug, Serialize)]
struct Summary {
    schema_version: u32,
    records: usize,
    statuses: BTreeMap<String, usize>,
    total_elapsed_ms: u64,
}

fn load(path: &PathBuf) -> Result<(Header, Vec<Record>), String> {
    let f = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    let mut r = BufReader::new(f);
    let mut first = String::new();
    r.read_line(&mut first).map_err(|e| e.to_string())?;
    if first.len() > MAX_LINE {
        return Err("header line exceeds limit".into());
    }
    let h: Header =
        serde_json::from_str(&first).map_err(|_| "invalid session header".to_string())?;
    if h.schema_version != 1 || h.kind != "http-session" {
        return Err("unsupported session header".into());
    }
    if h.canonicalization.selected_headers.len() > 128 {
        return Err("too many selected headers".into());
    }
    let mut seen = BTreeSet::new();
    for n in &h.canonicalization.selected_headers {
        let l = n.to_ascii_lowercase();
        if !valid_header(&l) || !seen.insert(l) {
            return Err("invalid or duplicate selected header".into());
        }
    }
    if h.metadata.len() > 128 {
        return Err("too much header metadata".into());
    }
    let mut records = Vec::new();
    let mut ids = BTreeSet::new();
    let mut total = first.len() as u64;
    loop {
        let mut line = String::new();
        let n = r.read_line(&mut line).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > MAX_FILE {
            return Err("session exceeds file limit".into());
        }
        if line.len() > MAX_LINE {
            return Err("record line exceeds limit".into());
        }
        if line.trim().is_empty() {
            continue;
        }
        if records.len() >= MAX_RECORDS {
            return Err("too many records".into());
        }
        let rec: Record =
            serde_json::from_str(&line).map_err(|_| "invalid session record".to_string())?;
        validate_record(&rec)?;
        if !ids.insert(rec.id.clone()) {
            return Err("duplicate record id".into());
        }
        records.push(rec);
    }
    Ok((h, records))
}
fn valid_header(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}
fn validate_record(r: &Record) -> Result<(), String> {
    if r.id.is_empty() || r.id.len() > 256 {
        return Err("invalid record id".into());
    }
    if r.request.method.is_empty()
        || !r
            .request
            .method
            .bytes()
            .all(|b| b.is_ascii_alphabetic() || b == b'-')
    {
        return Err("invalid request method".into());
    }
    if r.request.body.len() > MAX_BODY || r.response.body.len() > MAX_BODY {
        return Err("body exceeds limit".into());
    }
    if !(100..=599).contains(&r.response.status) {
        return Err("invalid response status".into());
    }
    if r.elapsed_ms > 86_400_000 || r.metadata.len() > 128 {
        return Err("invalid timing or metadata".into());
    }
    normalize_url(&r.request.url, false)?;
    for (k, v) in r.request.headers.iter().chain(r.response.headers.iter()) {
        if !valid_header(k) || v.len() > 8192 || v.contains('\n') || v.contains('\r') {
            return Err("invalid header".into());
        }
    }
    Ok(())
}
fn normalize_url(input: &str, sort_query: bool) -> Result<String, String> {
    let (scheme, rest) = input.split_once("://").ok_or("invalid URL")?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err("invalid URL".into());
    }
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    if authority.is_empty() || authority.contains('@') {
        return Err("invalid URL".into());
    }
    let authority = authority.to_ascii_lowercase();
    let authority = if (scheme == "http" && authority.ends_with(":80"))
        || (scheme == "https" && authority.ends_with(":443"))
    {
        authority
            .rsplit_once(':')
            .map(|(a, _)| a)
            .unwrap_or(&authority)
            .to_string()
    } else {
        authority
    };
    let tail = &rest[end..];
    if tail.contains('#') {
        return Err("invalid URL".into());
    }
    let (path, query) = tail.split_once('?').unwrap_or((tail, ""));
    let path = if path.is_empty() { "/" } else { path };
    let mut stack = Vec::new();
    for seg in path.split('/') {
        match seg {
            "." => {}
            ".." => {
                stack.pop();
            }
            _ => stack.push(seg),
        }
    }
    let mut norm = stack.join("/");
    if !norm.starts_with('/') {
        norm.insert(0, '/');
    }
    if path.ends_with('/') && !norm.ends_with('/') {
        norm.push('/');
    }
    let q = if sort_query && !query.is_empty() {
        let mut p: Vec<_> = query.split('&').collect();
        p.sort_unstable();
        format!("?{}", p.join("&"))
    } else if query.is_empty() {
        String::new()
    } else {
        format!("?{query}")
    };
    Ok(format!("{scheme}://{authority}{norm}{q}"))
}
fn digest(s: &str) -> String {
    // FNV-1a is used as a stable content fingerprint, not a security primitive.
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}
fn key(req: &Request, h: &Header) -> Result<String, String> {
    let url = normalize_url(&req.url, h.canonicalization.sort_query)?;
    let mut parts = vec![req.method.to_ascii_uppercase(), url];
    for name in &h.canonicalization.selected_headers {
        let v = req
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.trim().to_ascii_lowercase())
            .unwrap_or_default();
        parts.push(format!("{}:{v}", name.to_ascii_lowercase()));
    }
    parts.push(digest(&req.body));
    Ok(parts.join("\n"))
}
fn redact(s: &str) -> String {
    let mut out = String::new();
    for line in s.lines() {
        let (k, _v) = line.split_once(':').unwrap_or(("", line));
        if matches!(
            k.trim().to_ascii_lowercase().as_str(),
            "authorization" | "cookie" | "set-cookie" | "proxy-authorization" | "x-api-key"
        ) {
            out.push_str(k);
            out.push_str(": [REDACTED]\n");
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}
fn run() -> Result<(), String> {
    let cli = Cli::parse();
    match cli.command {
        Command::Validate { session } => {
            let (h, r) = load(&session)?;
            println!(
                "{}",
                serde_json::json!({"valid":true,"schema_version":h.schema_version,"records":r.len()})
            );
        }
        Command::Summary { session } => {
            let (_, r) = load(&session)?;
            let mut statuses = BTreeMap::new();
            let mut time = 0u64;
            for x in &r {
                *statuses
                    .entry(x.response.status.to_string())
                    .or_insert(0usize) += 1;
                time = time.saturating_add(x.elapsed_ms);
            }
            println!(
                "{}",
                serde_json::to_string(&Summary {
                    schema_version: 1,
                    records: r.len(),
                    statuses,
                    total_elapsed_ms: time
                })
                .unwrap()
            );
        }
        Command::Replay { session, requests } => {
            let (h, records) = load(&session)?;
            let mut by_key: BTreeMap<String, Vec<&Record>> = BTreeMap::new();
            for r in &records {
                by_key.entry(key(&r.request, &h)?).or_default().push(r);
            }
            let f = File::open(requests).map_err(|e| e.to_string())?;
            let mut out = Vec::new();
            for line in BufReader::new(f).lines() {
                let l = line.map_err(|e| e.to_string())?;
                if l.len() > MAX_LINE {
                    return Err("request line exceeds limit".into());
                }
                if l.trim().is_empty() {
                    continue;
                }
                let req: Request = serde_json::from_str(&l).map_err(|e| e.to_string())?;
                if req.body.len() > MAX_BODY {
                    return Err("request body exceeds limit".into());
                }
                let k = key(&req, &h)?;
                let candidates = by_key.get(&k);
                let item = match candidates {
                    None => ReplayItem {
                        matched: false,
                        response: None,
                        diagnostic: Some(Diagnostic {
                            code: "no_match",
                            field: "canonical_request",
                        }),
                    },
                    Some(v) if v.len() != 1 => ReplayItem {
                        matched: false,
                        response: None,
                        diagnostic: Some(Diagnostic {
                            code: "ambiguous_match",
                            field: "canonical_request",
                        }),
                    },
                    Some(v) => ReplayItem {
                        matched: true,
                        response: Some(v[0].response.clone()),
                        diagnostic: None,
                    },
                };
                out.push(item);
            }
            println!("{}", serde_json::to_string(&out).unwrap());
        }
    }
    Ok(())
}
fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{}", redact(&e));
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn url_normalization() {
        assert_eq!(
            normalize_url("HTTP://Example.COM:80/a/../b?z=2&a=1", true).unwrap(),
            "http://example.com/b?a=1&z=2"
        );
    }
    #[test]
    fn secrets_are_redacted() {
        assert_eq!(
            redact("Authorization: Bearer secret\nordinary: visible\n"),
            "Authorization: [REDACTED]\nordinary: visible\n"
        );
    }
    #[test]
    fn body_limit_is_enforced() {
        let r = Record {
            id: "x".into(),
            request: Request {
                method: "GET".into(),
                url: "http://x/".into(),
                headers: BTreeMap::new(),
                body: "x".repeat(MAX_BODY + 1),
            },
            response: Response {
                status: 200,
                headers: BTreeMap::new(),
                body: String::new(),
            },
            elapsed_ms: 0,
            metadata: BTreeMap::new(),
        };
        assert!(validate_record(&r).unwrap_err().contains("body"));
    }
}
