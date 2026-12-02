mod instruction;

use instruction::{decode, Instruction, Operation};
use serde::Serialize;
use std::{collections::VecDeque, env, fs, process};

#[derive(Serialize)]
struct Finding {
    kind: String,
    instruction: usize,
    message: String,
}
#[derive(Serialize)]
struct Report {
    instruction_count: usize,
    reachable: Vec<usize>,
    unreachable: Vec<usize>,
    findings: Vec<Finding>,
    termination: String,
    max_steps: Option<usize>,
}

fn analyze(code: &[Instruction]) -> Report {
    let n = code.len();
    let mut edges = vec![Vec::<usize>::new(); n];
    let mut findings = Vec::new();
    let mut malformed = false;
    for (pc, ins) in code.iter().enumerate() {
        let mut add = |target: isize, kind: &str| {
            if target < 0 || target >= n as isize {
                malformed = true;
                findings.push(Finding {
                    kind: kind.into(),
                    instruction: pc,
                    message: format!("control-flow target {target} is outside 0..{n}"),
                });
            } else {
                edges[pc].push(target as usize);
            }
        };
        match ins.operation {
            Operation::Exit => (),
            Operation::Jump { offset } => add(pc as isize + 1 + offset as isize, "invalid_target"),
            Operation::Branch { offset, .. } => {
                add(pc as isize + 1 + offset as isize, "invalid_target");
                if pc + 1 >= n {
                    malformed = true;
                    findings.push(Finding {
                        kind: "fallthrough_out_of_bounds".into(),
                        instruction: pc,
                        message: "conditional branch falls beyond the instruction stream".into(),
                    });
                } else {
                    edges[pc].push(pc + 1);
                }
            }
        }
    }
    let mut seen = vec![false; n];
    let mut q = VecDeque::from([0usize]);
    while let Some(pc) = q.pop_front() {
        if seen[pc] {
            continue;
        }
        seen[pc] = true;
        q.extend(edges[pc].iter().copied());
    }
    for (pc, reachable) in seen.iter().enumerate() {
        if !reachable {
            findings.push(Finding {
                kind: "unreachable_instruction".into(),
                instruction: pc,
                message: "instruction is not reachable from entry point 0".into(),
            });
        }
    }
    let reachable: Vec<_> = (0..n).filter(|i| seen[*i]).collect();
    let unreachable: Vec<_> = (0..n).filter(|i| !seen[*i]).collect();
    let cyc = has_cycle(&edges, &seen);
    let has_exit = reachable
        .iter()
        .any(|pc| matches!(code[*pc].operation, Operation::Exit));
    let (termination, max_steps) = if malformed || (cyc && has_exit) {
        ("unknown", None)
    } else if cyc {
        ("non_terminating", None)
    } else if has_exit {
        ("bounded", Some(longest_path(&edges, &seen)))
    } else {
        ("unknown", None)
    };
    Report {
        instruction_count: n,
        reachable,
        unreachable,
        findings,
        termination: termination.into(),
        max_steps,
    }
}

fn has_cycle(edges: &[Vec<usize>], seen: &[bool]) -> bool {
    fn visit(v: usize, edges: &[Vec<usize>], seen: &[bool], color: &mut [u8]) -> bool {
        color[v] = 1;
        for &w in &edges[v] {
            if !seen[w] {
                continue;
            }
            if color[w] == 1 || (color[w] == 0 && visit(w, edges, seen, color)) {
                return true;
            }
        }
        color[v] = 2;
        false
    }
    let mut color = vec![0; edges.len()];
    seen.iter()
        .enumerate()
        .any(|(v, yes)| *yes && color[v] == 0 && visit(v, edges, seen, &mut color))
}

fn longest_path(edges: &[Vec<usize>], seen: &[bool]) -> usize {
    fn depth(v: usize, edges: &[Vec<usize>], seen: &[bool], memo: &mut [Option<usize>]) -> usize {
        if let Some(d) = memo[v] {
            return d;
        }
        let d = 1 + edges[v]
            .iter()
            .filter(|w| seen[**w])
            .map(|w| depth(*w, edges, seen, memo))
            .max()
            .unwrap_or(0);
        memo[v] = Some(d);
        d
    }
    depth(0, edges, seen, &mut vec![None; edges.len()])
}

fn parse_text(s: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    for (line_no, line) in s.lines().enumerate() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let p: Vec<_> = line.split_whitespace().collect();
        let mut b = [0u8; 8];
        let parse_i16 = |x: &str| {
            x.parse::<i16>()
                .map_err(|_| format!("line {}: invalid offset", line_no + 1))
        };
        let parse_i32 = |x: &str| {
            x.parse::<i32>()
                .map_err(|_| format!("line {}: invalid immediate", line_no + 1))
        };
        match p.as_slice() {
            ["exit"] => b[0] = 0x95,
            ["ja", off] => {
                b[0] = 0x05;
                b[2..4].copy_from_slice(&parse_i16(off)?.to_le_bytes());
            }
            [op, reg, imm, off] if ["jeq", "jne", "jgt"].contains(op) => {
                let r = reg
                    .strip_prefix('r')
                    .ok_or_else(|| format!("line {}: expected r0-r10", line_no + 1))?
                    .parse::<u8>()
                    .map_err(|_| format!("line {}: invalid register", line_no + 1))?;
                if r > 10 {
                    return Err(format!("line {}: register outside r0-r10", line_no + 1));
                }
                b[0] = match *op {
                    "jeq" => 0x15,
                    "jne" => 0x55,
                    _ => 0x25,
                };
                b[1] = r;
                b[2..4].copy_from_slice(&parse_i16(off)?.to_le_bytes());
                b[4..8].copy_from_slice(&parse_i32(imm)?.to_le_bytes());
            }
            _ => {
                return Err(format!(
                    "line {}: expected exit, ja OFFSET, or jeq|jne|jgt REGISTER IMMEDIATE OFFSET",
                    line_no + 1
                ))
            }
        }
        out.extend_from_slice(&b);
    }
    Ok(out)
}

fn main() {
    let mut args = env::args().skip(1);
    let Some(path) = args.next() else {
        eprintln!("usage: ebpf-control-flow-analyzer <fixture.txt|program.bin> [--binary]");
        process::exit(2)
    };
    let binary = args.any(|a| a == "--binary");
    let result = fs::read(&path)
        .map_err(|e| e.to_string())
        .and_then(|b| {
            if binary {
                Ok(b)
            } else {
                parse_text(std::str::from_utf8(&b).map_err(|e| e.to_string())?)
            }
        })
        .and_then(|b| decode(&b).map_err(|e| e.to_string()));
    match result {
        Ok(code) => {
            let report = analyze(&code);
            println!("{}", serde_json::to_string(&report).unwrap());
        }
        Err(e) => {
            eprintln!("{e}");
            process::exit(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixtures_report_expected_control_flow_and_locations() {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/");
        let valid = parse_text(&fs::read_to_string(format!("{root}valid.txt")).unwrap()).unwrap();
        let valid = analyze(&decode(&valid).unwrap());
        assert_eq!(valid.termination, "bounded");
        assert_eq!(valid.max_steps, Some(3));

        let invalid =
            parse_text(&fs::read_to_string(format!("{root}invalid-jump.txt")).unwrap()).unwrap();
        let invalid = analyze(&decode(&invalid).unwrap());
        assert_eq!(invalid.findings[0].kind, "invalid_target");
        assert_eq!(invalid.findings[0].instruction, 0);

        let unreachable =
            parse_text(&fs::read_to_string(format!("{root}unreachable.txt")).unwrap()).unwrap();
        let unreachable = analyze(&decode(&unreachable).unwrap());
        assert_eq!(unreachable.unreachable, vec![2]);

        let cycle = parse_text(&fs::read_to_string(format!("{root}cycle.txt")).unwrap()).unwrap();
        let cycle = analyze(&decode(&cycle).unwrap());
        assert_eq!(cycle.termination, "unknown");
    }
}
