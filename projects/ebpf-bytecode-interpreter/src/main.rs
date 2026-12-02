use ebpf_bytecode_interpreter::{analyze, parse, Insn, Op, MAX_STEPS};
use serde::Deserialize;
use std::{error::Error, fs};

#[derive(Deserialize)]
#[serde(untagged)]
enum Input {
    Bytes {
        bytes: Vec<u8>,
        #[serde(default)]
        step_limit: Option<usize>,
    },
    Instructions {
        instructions: Vec<Instruction>,
        #[serde(default)]
        step_limit: Option<usize>,
    },
}
#[derive(Deserialize)]
struct Instruction {
    op: String,
    #[serde(default)]
    dst: u8,
    #[serde(default)]
    src: u8,
    #[serde(default)]
    off: i16,
    #[serde(default)]
    imm: i32,
}
fn decode(input: Input) -> Result<(Vec<Insn>, usize), Box<dyn Error>> {
    match input {
        Input::Bytes { bytes, step_limit } => Ok((
            parse(&bytes)?,
            step_limit.unwrap_or(MAX_STEPS).min(MAX_STEPS),
        )),
        Input::Instructions {
            instructions,
            step_limit,
        } => {
            if instructions.len() > ebpf_bytecode_interpreter::MAX_INSTRUCTIONS {
                return Err("instruction count exceeds parser limit".into());
            }
            let program = instructions
                .into_iter()
                .map(|i| {
                    let op = match i.op.as_str() {
                        "mov_imm" => Op::MovImm,
                        "mov_reg" => Op::MovReg,
                        "add_imm" => Op::AddImm,
                        "add_reg" => Op::AddReg,
                        "load" => Op::Load,
                        "store" => Op::Store,
                        "jeq_imm" => Op::JumpEqImm,
                        "jump" => Op::Jump,
                        "call" => Op::Call,
                        "exit" => Op::Exit,
                        _ => Op::Unsupported(0xff),
                    };
                    Insn {
                        op,
                        dst: i.dst,
                        src: i.src,
                        off: i.off,
                        imm: i.imm,
                        width: if i.imm > 0 && i.imm <= 8 {
                            i.imm as u8
                        } else {
                            8
                        },
                    }
                })
                .collect();
            Ok((program, step_limit.unwrap_or(MAX_STEPS).min(MAX_STEPS)))
        }
    }
}
fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() != 2 || args[0] != "--input" {
        return Err("usage: ebpf-bytecode-interpreter --input FILE".into());
    }
    let input: Input = serde_json::from_slice(&fs::read(&args[1])?)?;
    let (program, limit) = decode(input)?;
    println!("{}", serde_json::to_string(&analyze(&program, limit))?);
    Ok(())
}
