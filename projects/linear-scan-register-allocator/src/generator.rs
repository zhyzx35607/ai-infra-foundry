//! Deterministic, bounded three-address program generation for end-to-end checks.

use std::collections::HashMap;

use crate::ir::{Block, Expr, Instruction, Operand, Program, Terminator};

/// A generated program and the concrete values for all declared inputs.
#[derive(Clone, Debug)]
pub struct GeneratedProgram {
    pub program: Program,
    pub inputs: HashMap<String, i32>,
}

/// Generate valid programs from a fixed seed.
///
/// Each generated CFG has an entry block, a conditionally entered bounded loop,
/// and an exit block. The loop carries both a counter and an accumulator. A
/// family of values remains live from entry to exit, creating register pressure
/// even when the loop is skipped.
pub fn generate(seed: u64, count: usize) -> Vec<GeneratedProgram> {
    let mut rng = Rng::new(seed);
    (0..count)
        .map(|program_index| generate_one(program_index, &mut rng))
        .collect()
}

fn generate_one(program_index: usize, rng: &mut Rng) -> GeneratedProgram {
    let live_value_count = 6 + rng.below(15) as usize;
    let loop_count = 1 + rng.below(4) as i32;
    // Alternate the first branch outcome so both paths are exercised in every
    // reasonably sized batch. The loop's own back edge is always taken at
    // least once when the loop block is reached.
    let enter_loop = !program_index.is_multiple_of(5);

    let arg0 = boundary_or_small(rng, program_index, 0);
    let arg1 = boundary_or_small(rng, program_index, 1);
    let mut inputs = HashMap::new();
    inputs.insert("arg0".to_owned(), arg0);
    inputs.insert("arg1".to_owned(), arg1);

    let mut entry = Vec::with_capacity(live_value_count + 4);
    entry.push(Instruction {
        dst: "basis".to_owned(),
        expr: Expr::Add(var("arg0"), var("arg1")),
    });

    for index in 0..live_value_count {
        let offset = (rng.below(33) as i32) - 16;
        let expr = match index % 4 {
            0 => Expr::Add(var("basis"), imm(offset)),
            1 => Expr::Sub(var("basis"), imm(offset)),
            2 => Expr::Mul(var("basis"), imm((rng.below(7) as i32) - 3)),
            _ => Expr::Add(var("basis"), var("arg0")),
        };
        entry.push(Instruction {
            dst: value_name(index),
            expr,
        });
    }

    entry.extend([
        Instruction {
            dst: "acc".to_owned(),
            expr: Expr::Copy(var("basis")),
        },
        Instruction {
            dst: "remaining".to_owned(),
            expr: Expr::Const(loop_count),
        },
        Instruction {
            dst: "gate".to_owned(),
            expr: Expr::Const(if enter_loop { 1 } else { 0 }),
        },
    ]);

    let selected = rng.below(live_value_count as u32) as usize;
    let selected_next =
        (selected + 1 + rng.below((live_value_count - 1) as u32) as usize) % live_value_count;
    let loop_block = Block {
        label: "loop".to_owned(),
        instructions: vec![
            Instruction {
                dst: "product".to_owned(),
                expr: Expr::Mul(var(&value_name(selected)), var(&value_name(selected_next))),
            },
            Instruction {
                dst: "acc".to_owned(),
                expr: Expr::Add(var("acc"), var("product")),
            },
            Instruction {
                dst: "remaining".to_owned(),
                expr: Expr::Sub(var("remaining"), imm(1)),
            },
        ],
        terminator: Terminator::Branch {
            cond: var("remaining"),
            then_label: "loop".to_owned(),
            else_label: "exit".to_owned(),
        },
    };

    let mut exit_instructions = vec![Instruction {
        dst: "result".to_owned(),
        expr: Expr::Copy(var("acc")),
    }];
    for index in 0..live_value_count {
        let operation = match index % 3 {
            0 => Expr::Add(var("result"), var(&value_name(index))),
            1 => Expr::Sub(var("result"), var(&value_name(index))),
            _ => Expr::Mul(var("result"), var(&value_name(index))),
        };
        exit_instructions.push(Instruction {
            dst: "result".to_owned(),
            expr: operation,
        });
    }

    let program = Program {
        entry: "entry".to_owned(),
        inputs: vec!["arg0".to_owned(), "arg1".to_owned()],
        blocks: vec![
            Block {
                label: "entry".to_owned(),
                instructions: entry,
                terminator: Terminator::Branch {
                    cond: var("gate"),
                    then_label: "loop".to_owned(),
                    else_label: "exit".to_owned(),
                },
            },
            loop_block,
            Block {
                label: "exit".to_owned(),
                instructions: exit_instructions,
                terminator: Terminator::Return(var("result")),
            },
        ],
    };

    GeneratedProgram { program, inputs }
}

fn boundary_or_small(rng: &mut Rng, program_index: usize, lane: usize) -> i32 {
    const BOUNDARIES: [i32; 5] = [i32::MIN, i32::MAX, -1, 0, 1];
    if (program_index + lane).is_multiple_of(29) {
        BOUNDARIES[rng.below(BOUNDARIES.len() as u32) as usize]
    } else {
        (rng.below(513) as i32) - 256
    }
}

fn value_name(index: usize) -> String {
    format!("v{index}")
}

fn var(name: &str) -> Operand {
    Operand::Var(name.to_owned())
}

fn imm(value: i32) -> Operand {
    Operand::Imm(value)
}

/// Tiny xorshift64* generator keeps verification deterministic without a crate.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(if seed == 0 {
            0x9e37_79b9_7f4a_7c15
        } else {
            seed
        })
    }

    fn next(&mut self) -> u64 {
        let mut value = self.0;
        value ^= value >> 12;
        value ^= value << 25;
        value ^= value >> 27;
        self.0 = value;
        value.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, upper: u32) -> u32 {
        debug_assert!(upper > 0);
        (self.next() % u64::from(upper)) as u32
    }
}
