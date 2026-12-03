use ebpf_abstract_verifier::{parse_json_program, verify_with_limit, DEFAULT_MAX_STATES};
use std::{env, fs, process::ExitCode};

fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    let mut max_states = DEFAULT_MAX_STATES;
    let mut bytecode = false;
    let mut path = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--max-states" => {
                let Some(value) = args.next() else {
                    eprintln!("--max-states requires a value");
                    return ExitCode::from(2);
                };
                max_states = match value.parse::<usize>() {
                    Ok(n) if n > 0 => n,
                    _ => {
                        eprintln!("invalid --max-states");
                        return ExitCode::from(2);
                    }
                }
            }
            "--bytecode" => bytecode = true,
            "-h" | "--help" => {
                println!("usage: ebpf-abstract-verifier [--max-states N] [--bytecode] <input>");
                return ExitCode::SUCCESS;
            }
            _ if path.is_none() => path = Some(arg),
            _ => {
                eprintln!("unexpected argument: {arg}");
                return ExitCode::from(2);
            }
        }
    }
    let Some(path) = path else {
        eprintln!("missing JSON program path");
        return ExitCode::from(2);
    };
    let bytes = if bytecode {
        match fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) => {
                eprintln!("read input: {e}");
                return ExitCode::from(2);
            }
        }
    } else {
        let input = match fs::read_to_string(path) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("read input: {e}");
                return ExitCode::from(2);
            }
        };
        match parse_json_program(&input) {
            Ok(bytes) => bytes,
            Err(e) => {
                let pc = e.pc.map_or("null".into(), |pc| pc.to_string());
                let message = escape(&e.reason);
                println!("{{\"accepted\":false,\"instruction_count\":0,\"explored_states\":0,\"max_steps\":0,\"pc\":{pc},\"message\":\"{message}\",\"diagnostics\":[{{\"pc\":{pc},\"message\":\"{message}\"}}]}}");
                return ExitCode::from(1);
            }
        }
    };
    let r = verify_with_limit(&bytes, max_states);
    let diagnostics = r
        .diagnostics
        .iter()
        .map(|d| {
            format!(
                "{{\"pc\":{},\"message\":\"{}\"}}",
                d.pc.map_or("null".into(), |pc| pc.to_string()),
                escape(&d.message)
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    println!("{{\"accepted\":{},\"instruction_count\":{},\"explored_states\":{},\"max_steps\":{},\"pc\":{},\"message\":\"{}\",\"diagnostics\":[{}]}}",r.accepted,r.instruction_count,r.explored_states,r.max_steps,r.pc.map_or("null".into(),|pc|pc.to_string()),escape(&r.message),diagnostics);
    if r.accepted {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}
fn escape(s: &str) -> String {
    s.chars()
        .flat_map(|c| match c {
            '"' => "\\\"".chars().collect::<Vec<_>>(),
            '\\' => "\\\\".chars().collect(),
            '\n' => "\\n".chars().collect(),
            '\r' => "\\r".chars().collect(),
            '\t' => "\\t".chars().collect(),
            c if c < ' ' => format!("\\u{:04x}", c as u32).chars().collect(),
            _ => vec![c],
        })
        .collect()
}
