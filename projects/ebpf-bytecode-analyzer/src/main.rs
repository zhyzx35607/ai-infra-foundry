use ebpf_bytecode_analyzer::{
    parse_json_program, verify, verify_with_limit, DEFAULT_MAX_STATES, MAX_INPUT_BYTES,
};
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
                println!("{{\"accepted\":false,\"instruction_count\":0,\"explored_states\":0,\"max_steps\":0,\"pc\":{},\"message\":\"{}\"}}",e.pc.map_or("null".into(),|pc|pc.to_string()),escape(&e.reason));
                return ExitCode::from(1);
            }
        }
    };
    if bytes.len() > MAX_INPUT_BYTES {
        println!("{{\"accepted\":false,\"instruction_count\":0,\"explored_states\":0,\"max_steps\":0,\"pc\":null,\"message\":\"bytecode exceeds 8 MiB input bound\"}}");
        return ExitCode::from(1);
    }
    let r = if bytecode {
        verify(&bytes)
    } else {
        verify_with_limit(&bytes, max_states)
    };
    println!("{{\"accepted\":{},\"instruction_count\":{},\"explored_states\":{},\"max_steps\":{},\"pc\":{},\"message\":\"{}\"}}",r.accepted,r.instruction_count,r.explored_states,r.max_steps,r.pc.map_or("null".into(),|pc|pc.to_string()),escape(&r.message));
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
            _ => vec![c],
        })
        .collect()
}
