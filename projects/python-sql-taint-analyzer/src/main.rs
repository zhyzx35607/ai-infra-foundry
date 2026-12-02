use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
struct Limits { file_bytes: usize, ast_depth: usize, steps: usize }

#[derive(Clone, Debug)]
struct Finding {
    id: String,
    file: String,
    line: usize,
    sink: String,
    severity: String,
    confidence: String,
    message: String,
    taint_path: Vec<String>,
}

#[derive(Clone, Debug, Default)]
struct Taint { path: Vec<String>, sanitized: bool, dynamic: bool }

#[derive(Clone, Debug)]
struct Function { params: Vec<String>, body: Vec<(usize, String)> }

fn identifier(word: &str) -> bool {
    !word.is_empty() && word.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && word.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
}

fn words(input: &str) -> Vec<String> {
    let mut result = Vec::new();
    let mut current = String::new();
    for c in input.chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            current.push(c);
        } else if !current.is_empty() {
            result.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() { result.push(current); }
    result
}

fn depth_check(source: &str, max_depth: usize) -> Result<(), String> {
    let mut depth = 0usize;
    let mut quote = None;
    let mut delimiter_stack = Vec::new();
    let mut escaped = false;
    let mut triple_quote = false;
    for (line_no, line) in source.lines().enumerate() {
        let mut chars: Vec<char> = line.chars().collect();
        let inside_triple_string = quote.is_some() && triple_quote;
        if inside_triple_string {
            if let Some(q) = quote {
                let mut position = 0;
                while position + 2 < chars.len() {
                    if chars[position] == q && chars[position + 1] == q && chars[position + 2] == q { break; }
                    position += 1;
                }
                if position + 2 == chars.len() && !(chars[position] == q && chars[position + 1] == q && chars[position + 2] == q) { continue; }
                chars.drain(0..position + 3);
                quote = None;
                triple_quote = false;
            }
        } else {
            let mut prefix_end = 0;
            while prefix_end < chars.len() && chars[prefix_end].is_ascii_alphabetic() { prefix_end += 1; }
            if prefix_end > 0 && prefix_end < chars.len() && (chars[prefix_end] == '\'' || chars[prefix_end] == '"') {
                chars.drain(0..prefix_end);
            }
        }
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            if let Some(q) = quote {
                if triple_quote && c == q && chars.get(i + 1) == Some(&q) && chars.get(i + 2) == Some(&q) {
                    quote = None; triple_quote = false; i += 2;
                }
                else if escaped { escaped = false; }
                else if c == '\\' { escaped = true; }
                else if c == q { quote = None; }
            } else if c == '#' { break; }
            else if (c == '\'' || c == '"') && chars.get(i + 1) == Some(&c) && chars.get(i + 2) == Some(&c) { quote = Some(c); triple_quote = true; i += 2; }
            else if c == '\'' || c == '"' { quote = Some(c); }
            else if "([{ ".contains(c) && c != ' ' { delimiter_stack.push(c); depth += 1; if depth > max_depth { return Err(format!("AST depth limit exceeded at line {}", line_no + 1)); } }
            else if ")] }".contains(c) && c != ' ' {
                let expected = match c { ')' => '(', ']' => '[', '}' => '{', _ => unreachable!() };
                if delimiter_stack.pop() != Some(expected) { return Err(format!("unbalanced Python delimiters at line {}", line_no + 1)); }
                depth -= 1;
            }
            i += 1;
        }
    }
    if quote.is_some() || depth != 0 { return Err("unbalanced Python delimiters or string literal".to_string()); }
    Ok(())
}

fn expression_taint(expr: &str, env: &BTreeMap<String, Taint>, line: usize) -> Option<Taint> {
    let lower = expr.to_ascii_lowercase();
    if lower.contains("request.") || lower.contains("input(") || lower.contains("sys.argv")
        || lower.contains("environ[") || lower.contains("get_argument(") {
        return Some(Taint { path: vec![format!("source@{}", line)], sanitized: false, dynamic: false });
    }
    let is_sanitizer = ["int(", "float(", "bool(", "escape_sql(", "sql_identifier("]
        .iter().any(|s| lower.contains(s));
    let mut found: Option<Taint> = None;
    for name in words(expr) {
        if let Some(value) = env.get(&name) {
            if let Some(current) = &mut found {
                for part in &value.path { if !current.path.contains(part) { current.path.push(part.clone()); } }
                current.sanitized &= value.sanitized;
                current.dynamic |= value.dynamic;
            } else { found = Some(value.clone()); }
        }
    }
    if let Some(mut taint) = found {
        if is_sanitizer { taint.sanitized = true; }
        if query_is_dynamic(expr) || expr.contains('[') || expr.contains('{') { taint.dynamic = true; }
        Some(taint)
    } else { None }
}

fn query_is_dynamic(expr: &str) -> bool {
    let lower = expr.to_ascii_lowercase();
    lower.contains("f'") || lower.contains("f\"") || lower.contains("%s") || lower.contains("% ")
        || lower.contains("format(") || expr.contains('+') || expr.contains("{")
}

fn split_call_arguments(call: &str) -> Vec<&str> {
    let mut arguments = Vec::new();
    let mut depth = 0usize;
    let mut quote = None;
    let mut escaped = false;
    let mut start = 0;
    for (index, character) in call.char_indices() {
        if let Some(delimiter) = quote {
            if escaped { escaped = false; }
            else if character == '\\' { escaped = true; }
            else if character == delimiter { quote = None; }
        } else if character == '\'' || character == '"' {
            quote = Some(character);
        } else if "([{ ".contains(character) && character != ' ' {
            depth += 1;
        } else if ")] }".contains(character) && character != ' ' {
            depth = depth.saturating_sub(1);
        } else if character == ',' && depth == 0 {
            arguments.push(call[start..index].trim());
            start = index + character.len_utf8();
        }
    }
    if start < call.len() || !call.trim().is_empty() {
        arguments.push(call[start..].trim());
    }
    arguments
}

fn parse_functions(lines: &[&str]) -> BTreeMap<String, Function> {
    let mut functions = BTreeMap::new();
    let mut i = 0;
    while i < lines.len() {
        let trimmed = lines[i].trim();
        if let Some(rest) = trimmed.strip_prefix("def ") {
            if let Some(open) = rest.find('(') {
                let name = rest[..open].trim().to_string();
                if let Some(close) = rest[open + 1..].find(')') {
                    let params = rest[open + 1..open + 1 + close].split(',').filter_map(|p| {
                        let part = p.trim().split('=').next().unwrap_or("").trim();
                        let ident = part.split(':').next().unwrap_or("").trim();
                        if identifier(ident) { Some(ident.to_string()) } else { None }
                    }).collect();
                    let indent = lines[i].chars().take_while(|c| c.is_whitespace()).count();
                    let start = i;
                    i += 1;
                    let mut body = Vec::new();
                    while i < lines.len() {
                        let current_indent = lines[i].chars().take_while(|c| c.is_whitespace()).count();
                        if !lines[i].trim().is_empty() && current_indent <= indent { break; }
                        body.push((i + 1, lines[i].trim().to_string()));
                        i += 1;
                    }
                    let _ = start;
                    functions.insert(name, Function { params, body });
                    continue;
                }
            }
        }
        i += 1;
    }
    functions
}

fn analyze_text(file: &str, source: &str, limits: &Limits, configured_sinks: &[String]) -> Result<Vec<Finding>, String> {
    if source.len() > limits.file_bytes { return Err(format!("file-size limit exceeded ({} > {})", source.len(), limits.file_bytes)); }
    depth_check(source, limits.ast_depth)?;
    let lines: Vec<&str> = source.lines().collect();
    let functions = parse_functions(&lines);
    let mut env: BTreeMap<String, Taint> = BTreeMap::new();
    let mut findings = Vec::new();
    let mut steps = 0usize;
    for (idx, line) in lines.iter().enumerate() {
        steps += 1;
        if steps > limits.steps { return Err(format!("analysis-step limit exceeded ({})", limits.steps)); }
        let line_no = idx + 1;
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("def ") { continue; }
        if let Some((left, right)) = trimmed.split_once('=') {
            let name = left.trim();
            let name = name.trim_start_matches("self.");
            if identifier(name) {
            if let Some(mut taint) = expression_taint(right, &env, line_no) {
                taint.dynamic |= query_is_dynamic(right);
                    taint.path.push(format!("{}@{}", name, line_no));
                    env.insert(name.to_string(), taint);
                } else { env.remove(name); }
            }
        }
        for (name, function) in &functions {
            let marker = format!("{}(", name);
            if let Some(call_start) = trimmed.find(&marker) {
                let open = call_start + marker.len();
                if let Some(close_rel) = trimmed[open..].find(')') {
                    let args: Vec<&str> = trimmed[open..open + close_rel].split(',').map(str::trim).collect();
                    let mut local = BTreeMap::new();
                    for (param, arg) in function.params.iter().zip(args) {
                        if let Some(value) = expression_taint(arg, &env, line_no) { local.insert(param.clone(), value); }
                    }
                    for (body_line, statement) in &function.body {
                        steps += 1;
                        if steps > limits.steps { return Err(format!("analysis-step limit exceeded ({})", limits.steps)); }
                        let Some((left, right)) = statement.split_once('=') else { continue; };
                        let var = left.trim();
                        if identifier(var) {
                            if let Some(mut value) = expression_taint(right, &local, *body_line) {
                                    value.dynamic |= query_is_dynamic(right);
                                    value.path.push(format!("{}@{}", var, body_line));
                                local.insert(var.to_string(), value);
                            }
                        }
                    }
                    if let Some((left, _)) = trimmed.split_once('=') {
                        let target = left.trim();
                        if identifier(target) {
                            if let Some((_, ret)) = function.body.iter().rev().find(|(_, stmt)| stmt.starts_with("return ")) {
                                if let Some(mut value) = expression_taint(ret.trim_start_matches("return "), &local, line_no) {
                                    value.path.push(format!("{}()@{}", name, line_no));
                                    env.insert(target.to_string(), value);
                                }
                            }
                        }
                    }
                }
            }
        }
        let lower = trimmed.to_ascii_lowercase();
        let is_execute = lower.contains(".execute(") || lower.contains(".executemany(") || lower.contains("executescript(")
            || configured_sinks.iter().any(|sink| trimmed.contains(&format!("{}(", sink)));
        if is_execute {
            let sink = if lower.contains("executemany(") { "executemany" }
                else if lower.contains("executescript(") { "executescript" }
                else if configured_sinks.iter().any(|s| trimmed.contains(&format!("{}(", s))) { "configured" }
                else { "execute" };
            let call_open = trimmed.find('(').unwrap_or(trimmed.len());
            let args = trimmed[call_open.saturating_add(1)..].trim().strip_suffix(')').unwrap_or("").trim();
            let arguments = split_call_arguments(args);
            let first_arg = arguments.first().copied().unwrap_or("");
            let bound = arguments.get(1).is_some_and(|rest| {
                let value = rest.trim_start_matches("params=").trim();
                value.starts_with('(') || value.starts_with('[') || value.starts_with('{')
            });
            let mut sink_value = expression_taint(first_arg, &env, line_no);
            if sink_value.is_none() && !bound {
                if let Some(parameter) = arguments.get(1) {
                    sink_value = expression_taint(parameter, &env, line_no);
                }
            }
            if sink_value.is_none() {
                for (name, function) in &functions {
                    if first_arg.contains(&format!("{}(", name)) {
                        let open = first_arg.find('(').unwrap_or(first_arg.len()) + 1;
                        let close = first_arg[open..].find(')').map(|i| open + i).unwrap_or(first_arg.len());
                        let args: Vec<&str> = first_arg[open..close].split(',').map(str::trim).collect();
                        let mut local = BTreeMap::new();
                        for (param, arg) in function.params.iter().zip(args) {
                            if let Some(value) = expression_taint(arg, &env, line_no) { local.insert(param.clone(), value); }
                        }
                        for (body_line, statement) in &function.body {
                            steps += 1;
                            if steps > limits.steps { return Err(format!("analysis-step limit exceeded ({})", limits.steps)); }
                            if let Some((left, right)) = statement.split_once('=') {
                                let var = left.trim();
                                if identifier(var) {
                                    if let Some(mut value) = expression_taint(right, &local, *body_line) {
                                        value.dynamic |= query_is_dynamic(right);
                                        value.path.push(format!("{}@{}", var, body_line));
                                        local.insert(var.to_string(), value);
                                    }
                                }
                            }
                        }
                        if let Some((_, ret)) = function.body.iter().rev().find(|(_, stmt)| stmt.starts_with("return ")) {
                            sink_value = expression_taint(ret.trim_start_matches("return "), &local, line_no);
                            if let Some(value) = &mut sink_value { value.path.push(format!("{}()@{}", name, line_no)); }
                        }
                        break;
                    }
                }
            }
            if let Some(mut taint) = sink_value {
                taint.path.push(format!("{}@{}", sink, line_no));
                if !bound && !taint.sanitized {
                    let severity = "high".to_string();
                    let fingerprint = format!("{}:{}:{}:{}", file, line_no, sink, taint.path.join("->"));
                    let id = format!("sqltaint-{}", hex(&sha256(fingerprint.as_bytes())[..10]));
                    findings.push(Finding { id, file: file.to_string(), line: line_no, sink: sink.to_string(), severity,
                        confidence: "high".to_string(), message: "Untrusted data reaches SQL text without parameter binding".to_string(), taint_path: taint.path });
                }
            }
        }
    }
    Ok(findings)
}

fn hex(bytes: &[u8]) -> String { bytes.iter().map(|b| format!("{b:02x}")).collect() }

fn sha256(input: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98,0x71374491,0xb5c0fbcf,0xe9b5dba5,0x3956c25b,0x59f111f1,0x923f82a4,0xab1c5ed5,
        0xd807aa98,0x12835b01,0x243185be,0x550c7dc3,0x72be5d74,0x80deb1fe,0x9bdc06a7,0xc19bf174,
        0xe49b69c1,0xefbe4786,0x0fc19dc6,0x240ca1cc,0x2de92c6f,0x4a7484aa,0x5cb0a9dc,0x76f988da,
        0x983e5152,0xa831c66d,0xb00327c8,0xbf597fc7,0xc6e00bf3,0xd5a79147,0x06ca6351,0x14292967,
        0x27b70a85,0x2e1b2138,0x4d2c6dfc,0x53380d13,0x650a7354,0x766a0abb,0x81c2c92e,0x92722c85,
        0xa2bfe8a1,0xa81a664b,0xc24b8b70,0xc76c51a3,0xd192e819,0xd6990624,0xf40e3585,0x106aa070,
        0x19a4c116,0x1e376c08,0x2748774c,0x34b0bcb5,0x391c0cb3,0x4ed8aa4a,0x5b9cca4f,0x682e6ff3,
        0x748f82ee,0x78a5636f,0x84c87814,0x8cc70208,0x90befffa,0xa4506ceb,0xbef9a3f7,0xc67178f2,
    ];
    let mut data = input.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    data.push(0x80);
    while data.len() % 64 != 56 { data.push(0); }
    data.extend_from_slice(&bit_len.to_be_bytes());
    let mut h = [0x6a09e667u32,0xbb67ae85,0x3c6ef372,0xa54ff53a,0x510e527f,0x9b05688c,0x1f83d9ab,0x5be0cd19];
    for chunk in data.chunks(64) {
        let mut w = [0u32; 64];
        for (i, part) in chunk.chunks(4).enumerate() { w[i] = u32::from_be_bytes(part.try_into().expect("four bytes")); }
        for i in 16..64 {
            let s0 = w[i-15].rotate_right(7) ^ w[i-15].rotate_right(18) ^ (w[i-15] >> 3);
            let s1 = w[i-2].rotate_right(17) ^ w[i-2].rotate_right(19) ^ (w[i-2] >> 10);
            w[i] = w[i-16].wrapping_add(s0).wrapping_add(w[i-7]).wrapping_add(s1);
        }
        let mut v = h;
        for i in 0..64 {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
            let t1 = v[7].wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            let t2 = s0.wrapping_add(maj);
            v = [t1.wrapping_add(t2),v[0],v[1],v[2],v[3].wrapping_add(t1),v[4],v[5],v[6]];
        }
        for i in 0..8 { h[i] = h[i].wrapping_add(v[i]); }
    }
    let mut output = [0u8; 32];
    for (i, value) in h.iter().enumerate() { output[i*4..i*4+4].copy_from_slice(&value.to_be_bytes()); }
    output
}

fn json_string(value: &str) -> String {
    let mut output = String::from("\"");
    for ch in value.chars() {
        match ch { '"' => output.push_str("\\\""), '\\' => output.push_str("\\\\"), '\n' => output.push_str("\\n"), '\r' => output.push_str("\\r"), '\t' => output.push_str("\\t"), c if c.is_control() => output.push_str(&format!("\\u{:04x}", c as u32)), c => output.push(c) }
    }
    output.push('"'); output
}

fn findings_json(findings: &[Finding]) -> String {
    let entries: Vec<String> = findings.iter().map(|f| {
        let path = f.taint_path.iter().map(|s| json_string(s)).collect::<Vec<_>>().join(", ");
        format!("  {{\n    \"id\": {},\n    \"file\": {},\n    \"line\": {},\n    \"sink\": {},\n    \"severity\": {},\n    \"confidence\": {},\n    \"message\": {},\n    \"taint_path\": [{}]\n  }}", json_string(&f.id), json_string(&f.file), f.line, json_string(&f.sink), json_string(&f.severity), json_string(&f.confidence), json_string(&f.message), path)
    }).collect();
    format!("[\n{}\n]", entries.join(",\n"))
}

#[derive(Debug)]
struct Options { paths: Vec<PathBuf>, limits: Limits, format: String, sinks: Vec<String> }

fn parse_args() -> Result<Options, String> {
    let mut options = Options { paths: Vec::new(), limits: Limits { file_bytes: 1_000_000, ast_depth: 128, steps: 100_000 }, format: "text".to_string(), sinks: Vec::new() };
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--json" => options.format = "json".to_string(),
            "--format" => options.format = args.next().ok_or("--format requires text or json")?,
            "--max-bytes" => options.limits.file_bytes = args.next().ok_or("--max-bytes requires a value")?.parse().map_err(|_| "invalid --max-bytes")?,
            "--max-depth" => options.limits.ast_depth = args.next().ok_or("--max-depth requires a value")?.parse().map_err(|_| "invalid --max-depth")?,
            "--max-steps" => options.limits.steps = args.next().ok_or("--max-steps requires a value")?.parse().map_err(|_| "invalid --max-steps")?,
            "--sink" => options.sinks.push(args.next().ok_or("--sink requires a function name")?),
            "--help" | "-h" => return Err("usage: python-sql-taint-analyzer [--json] [--max-bytes N] [--max-depth N] [--max-steps N] [--sink NAME] FILE...".to_string()),
            _ if arg.starts_with('-') => return Err(format!("unknown option: {arg}")),
            _ => options.paths.push(PathBuf::from(arg)),
        }
    }
    if options.paths.is_empty() { return Err("at least one Python source path is required".to_string()); }
    if options.format != "text" && options.format != "json" { return Err("format must be text or json".to_string()); }
    Ok(options)
}

fn analyze_path(path: &Path, options: &Options) -> Result<Vec<Finding>, String> {
    let metadata = fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if metadata.len() as usize > options.limits.file_bytes { return Err(format!("{}: file-size limit exceeded", path.display())); }
    let source = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    analyze_text(&path.display().to_string(), &source, &options.limits, &options.sinks)
}

fn main() {
    let options = match parse_args() { Ok(v) => v, Err(e) => { eprintln!("{e}"); std::process::exit(2); } };
    let mut findings = Vec::new();
    for path in &options.paths {
        match analyze_path(path, &options) { Ok(mut values) => findings.append(&mut values), Err(e) => { eprintln!("{e}"); std::process::exit(2); } }
    }
    findings.sort_by(|a, b| (&a.file, a.line, &a.sink, &a.id).cmp(&(&b.file, b.line, &b.sink, &b.id)));
    if options.format == "json" { println!("{}", findings_json(&findings)); }
    else if findings.is_empty() { println!("No SQL injection findings."); }
    else { for finding in findings { println!("{}:{}: {} SQL injection ({}, confidence {})\n  {}\n  path: {}", finding.file, finding.line, finding.severity, finding.sink, finding.confidence, finding.message, finding.taint_path.join(" -> ")); } }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn flags_dynamic_query_and_accepts_binding() {
        let src = "name = request.args['name']\nquery = f\"SELECT * FROM users WHERE name='{name}'\"\ncursor.execute(query)\ncursor.execute('SELECT * FROM users WHERE name=?', (name,))\n";
        let findings = analyze_text("fixture.py", src, &Limits { file_bytes: 10000, ast_depth: 32, steps: 100 }, &[]).unwrap();
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].line, 3);
        assert_eq!(findings[0].severity, "high");
    }
    #[test]
    fn rejects_excessive_file_and_depth() {
        let limits = Limits { file_bytes: 3, ast_depth: 2, steps: 10 };
        assert!(analyze_text("x.py", "abcdef", &limits, &[]).unwrap_err().contains("file-size"));
        let limits = Limits { file_bytes: 100, ast_depth: 1, steps: 10 };
        assert!(analyze_text("x.py", "x = (((1)))", &limits, &[]).unwrap_err().contains("depth"));
        let limits = Limits { file_bytes: 100, ast_depth: 4, steps: 10 };
        assert!(analyze_text("x.py", "x = ([1]\ny = (((((2)))))", &limits, &[]).unwrap_err().contains("depth"));
    }

    #[test]
    fn preserves_taint_through_helper_return() {
        let src = "def build(value):\n    return f\"SELECT * FROM t WHERE x='{value}'\"\nraw = input()\nquery = build(raw)\ncursor.execute(query)\n";
        let findings = analyze_text("helper.py", src, &Limits { file_bytes: 10000, ast_depth: 32, steps: 100 }, &[]).unwrap();
        assert_eq!(findings.len(), 1);
        assert!(findings[0].taint_path.iter().any(|part| part.starts_with("build()@")));
    }

    #[test]
    fn follows_assignments_concat_containers_and_parameters() {
        let src = "def build(value):\n    saved = [value]\n    return 'SELECT * FROM t WHERE x=' + saved[0]\nraw = input()\nquery = build(raw)\ncursor.execute(query)\n";
        let findings = analyze_text("flow.py", src, &Limits { file_bytes: 10000, ast_depth: 32, steps: 100 }, &[]).unwrap();
        assert_eq!(findings.len(), 1);
        assert!(findings[0].taint_path.iter().any(|part| part.starts_with("build()@")));
    }

    #[test]
    fn parameter_binding_needs_a_parameter_collection() {
        let src = "raw = input()\ncursor.execute('SELECT * FROM t WHERE x=?', (raw,))\ncursor.execute('SELECT * FROM t WHERE x=?', raw)\n";
        let findings = analyze_text("binding.py", src, &Limits { file_bytes: 10000, ast_depth: 32, steps: 100 }, &[]).unwrap();
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].line, 3);
    }

    #[test]
    fn traces_taint_after_nested_execute_argument_commas() {
        let src = "raw = input()\ncursor.execute(\"SELECT * FROM {} WHERE name='{}'\".format('users', raw))\n";
        let findings = analyze_text("nested.py", src, &Limits { file_bytes: 10000, ast_depth: 32, steps: 100 }, &[]).unwrap();
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].line, 2);
        assert!(findings[0].taint_path.iter().any(|part| part.starts_with("source@1")));
    }
}
