use ebpf_abstract_verifier::verify;
use std::{env, fs, process};
fn main() {
    let args = env::args().skip(1);
    let mut json = false;
    let mut hex = false;
    let mut path = None;
    for a in args {
        match a.as_str() {
            "--json" => json = true,
            "--hex" => hex = true,
            "-h" | "--help" => {
                println!("usage: ebpf-abstract-verifier [--json] [--hex] <file-or-hex>");
                return;
            }
            _ if path.is_none() => path = Some(a),
            _ => {
                eprintln!("unexpected argument: {a}");
                process::exit(2)
            }
        }
    }
    let Some(input) = path else {
        eprintln!("missing input");
        process::exit(2)
    };
    let bytes = if hex {
        let clean = input.split_whitespace().collect::<String>();
        if clean.len() % 2 != 0 {
            eprintln!("hex input must contain an even number of digits");
            process::exit(2)
        }
        (0..clean.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&clean[i..i + 2], 16))
            .collect::<Result<Vec<_>, _>>()
            .unwrap_or_else(|_| {
                eprintln!("invalid hex input");
                process::exit(2)
            })
    } else {
        fs::read(input).unwrap_or_else(|e| {
            eprintln!("read input: {e}");
            process::exit(2)
        })
    };
    let report = verify(&bytes);
    if json {
        println!("{{\"accepted\":{},\"instruction_count\":{},\"explored_states\":{},\"max_steps\":{},\"pc\":{},\"message\":\"{}\"}}",report.accepted,report.instruction_count,report.explored_states,report.max_steps,report.pc.map_or("null".into(),|v|v.to_string()),report.message.replace('"',"\\\""));
    } else {
        println!(
            "{}: {}",
            if report.accepted { "ACCEPT" } else { "REJECT" },
            report.message
        );
        if let Some(pc) = report.pc {
            println!("instruction: {pc}");
        }
    }
    if !report.accepted {
        process::exit(1)
    }
}
