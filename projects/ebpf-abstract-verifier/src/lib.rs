use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fmt;

pub const INSN_SIZE: usize = 8;
pub const STACK_SIZE: i32 = 512;
pub const DEFAULT_MAX_STATES: usize = 1_000_000;
const MAX_LOOP_ITERATIONS: u64 = 1_000_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyError {
    pub pc: Option<usize>,
    pub reason: String,
}

impl VerifyError {
    fn at(pc: usize, reason: impl Into<String>) -> Self {
        Self {
            pc: Some(pc),
            reason: reason.into(),
        }
    }

    fn global(reason: impl Into<String>) -> Self {
        Self {
            pc: None,
            reason: reason.into(),
        }
    }
}

impl fmt::Display for VerifyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.pc {
            Some(pc) => write!(f, "instruction {pc}: {}", self.reason),
            None => f.write_str(&self.reason),
        }
    }
}

impl std::error::Error for VerifyError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cond {
    Eq,
    Ne,
    Gt,
    Ge,
    Lt,
    Le,
    Sgt,
    Sge,
    Slt,
    Sle,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Instruction {
    MovImm {
        dst: u8,
        imm: i32,
    },
    AddImm {
        dst: u8,
        imm: i32,
    },
    SubImm {
        dst: u8,
        imm: i32,
    },
    LoadStack {
        dst: u8,
        off: i16,
    },
    StoreStack {
        src: u8,
        off: i16,
    },
    Jump {
        off: i16,
    },
    Branch {
        cond: Cond,
        dst: u8,
        imm: i32,
        off: i16,
    },
    Exit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub pc: Option<usize>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub accepted: bool,
    pub instruction_count: usize,
    pub explored_states: usize,
    pub max_steps: u64,
    pub message: String,
    pub pc: Option<usize>,
    pub diagnostics: Vec<Diagnostic>,
}

fn report_error(
    instruction_count: usize,
    error: VerifyError,
    explored_states: usize,
    max_steps: u64,
) -> Report {
    Report {
        accepted: false,
        instruction_count,
        explored_states,
        max_steps,
        message: error.reason.clone(),
        pc: error.pc,
        diagnostics: vec![Diagnostic {
            pc: error.pc,
            message: error.reason,
        }],
    }
}

fn reg_ok(reg: u8, pc: usize) -> Result<(), VerifyError> {
    if reg > 10 {
        Err(VerifyError::at(pc, format!("invalid register r{reg}")))
    } else {
        Ok(())
    }
}

/// Decode the supported 8-byte eBPF subset. Unsupported or malformed encodings fail closed.
pub fn decode(bytes: &[u8]) -> Result<Vec<Instruction>, VerifyError> {
    if bytes.is_empty() {
        return Err(VerifyError::global("program is empty"));
    }
    if !bytes.len().is_multiple_of(INSN_SIZE) {
        return Err(VerifyError::global(format!(
            "byte length {} is not a multiple of 8",
            bytes.len()
        )));
    }
    if bytes.len() / INSN_SIZE > DEFAULT_MAX_STATES {
        return Err(VerifyError::global(
            "instruction count exceeds decoder bound",
        ));
    }

    let mut out = Vec::with_capacity(bytes.len() / INSN_SIZE);
    for (pc, b) in bytes.as_chunks::<INSN_SIZE>().0.iter().enumerate() {
        let code = b[0];
        let dst = b[1] & 15;
        let src = b[1] >> 4;
        let off = i16::from_le_bytes([b[2], b[3]]);
        let imm = i32::from_le_bytes([b[4], b[5], b[6], b[7]]);
        let insn = match code {
            0xb7 if src == 0 && off == 0 => {
                reg_ok(dst, pc)?;
                if dst == 10 {
                    return Err(VerifyError::at(pc, "r10 is read-only"));
                }
                Instruction::MovImm { dst, imm }
            }
            0x07 | 0x17 if src == 0 && off == 0 => {
                reg_ok(dst, pc)?;
                if dst == 10 {
                    return Err(VerifyError::at(pc, "r10 is read-only"));
                }
                if code == 0x07 {
                    Instruction::AddImm { dst, imm }
                } else {
                    Instruction::SubImm { dst, imm }
                }
            }
            0x79 if src == 10 && imm == 0 => {
                reg_ok(dst, pc)?;
                if dst == 10 {
                    return Err(VerifyError::at(pc, "r10 is read-only"));
                }
                Instruction::LoadStack { dst, off }
            }
            0x7b if dst == 10 && imm == 0 => {
                reg_ok(src, pc)?;
                Instruction::StoreStack { src, off }
            }
            0x05 if dst == 0 && src == 0 && imm == 0 => Instruction::Jump { off },
            0x15 | 0x55 | 0x25 | 0x35 | 0xa5 | 0xb5 | 0x65 | 0x75 | 0xc5 | 0xd5 if src == 0 => {
                reg_ok(dst, pc)?;
                let cond = match code {
                    0x15 => Cond::Eq,
                    0x55 => Cond::Ne,
                    0x25 => Cond::Gt,
                    0x35 => Cond::Ge,
                    0xa5 => Cond::Lt,
                    0xb5 => Cond::Le,
                    0x65 => Cond::Sgt,
                    0x75 => Cond::Sge,
                    0xc5 => Cond::Slt,
                    _ => Cond::Sle,
                };
                Instruction::Branch {
                    cond,
                    dst,
                    imm,
                    off,
                }
            }
            0x95 if dst == 0 && src == 0 && off == 0 && imm == 0 => Instruction::Exit,
            _ => {
                return Err(VerifyError::at(
                    pc,
                    format!("unsupported or malformed opcode 0x{code:02x}"),
                ))
            }
        };
        out.push(insn);
    }
    Ok(out)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Range {
    lo: i64,
    hi: i64,
}

impl Range {
    const UNKNOWN: Self = Self {
        lo: i64::MIN,
        hi: i64::MAX,
    };

    fn exact(value: i64) -> Self {
        Self {
            lo: value,
            hi: value,
        }
    }

    fn add(self, value: i64) -> Self {
        match (self.lo.checked_add(value), self.hi.checked_add(value)) {
            (Some(lo), Some(hi)) => Self { lo, hi },
            _ => Self::UNKNOWN,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct State {
    regs: [Range; 11],
    reg_init: [bool; 11],
    initialized: [bool; 64],
}

impl State {
    fn initial() -> Self {
        let mut reg_init = [false; 11];
        reg_init[10] = true;
        Self {
            regs: [Range::UNKNOWN; 11],
            reg_init,
            initialized: [false; 64],
        }
    }
}

fn successors(insns: &[Instruction], pc: usize) -> Result<Vec<usize>, VerifyError> {
    let n = insns.len();
    let next = pc + 1;
    let target = |off: i16| {
        let t = next as i64 + i64::from(off);
        if t < 0 || t >= n as i64 {
            Err(VerifyError::at(
                pc,
                format!("jump target {t} is outside program"),
            ))
        } else {
            Ok(t as usize)
        }
    };
    match insns[pc] {
        Instruction::Exit => Ok(vec![]),
        Instruction::Jump { off } => Ok(vec![target(off)?]),
        Instruction::Branch { off, .. } => {
            if next >= n {
                return Err(VerifyError::at(
                    pc,
                    "reachable path falls off end without EXIT",
                ));
            }
            Ok(vec![next, target(off)?])
        }
        _ => {
            if next >= n {
                Err(VerifyError::at(
                    pc,
                    "reachable path falls off end without EXIT",
                ))
            } else {
                Ok(vec![next])
            }
        }
    }
}

fn check_stack(pc: usize, off: i16) -> Result<usize, VerifyError> {
    let start = i32::from(off);
    if start % 8 != 0 {
        return Err(VerifyError::at(
            pc,
            format!("stack offset {start} is not 8-byte aligned"),
        ));
    }
    if start < -STACK_SIZE || start + 8 > 0 {
        return Err(VerifyError::at(
            pc,
            format!(
                "8-byte stack access [{start}, {}) is outside [-512, 0)",
                start + 8
            ),
        ));
    }
    Ok(((-start - 8) / 8) as usize)
}

fn unsigned_segments(range: Range) -> Vec<(u64, u64)> {
    if range.lo >= 0 || range.hi < 0 {
        vec![(range.lo as u64, range.hi as u64)]
    } else {
        vec![(0, range.hi as u64), (range.lo as u64, u64::MAX)]
    }
}

fn compare_possibilities(cond: Cond, range: Range, imm: i64) -> (bool, bool) {
    if matches!(cond, Cond::Gt | Cond::Ge | Cond::Lt | Cond::Le) {
        let constant = imm as u64;
        let segments = unsigned_segments(range);
        let (mut can_take, mut can_fall) = (false, false);
        for (lo, hi) in segments {
            let (take, fall) = match cond {
                Cond::Gt => (hi > constant, lo <= constant),
                Cond::Ge => (hi >= constant, lo < constant),
                Cond::Lt => (lo < constant, hi >= constant),
                Cond::Le => (lo <= constant, hi > constant),
                _ => unreachable!(),
            };
            can_take |= take;
            can_fall |= fall;
        }
        return (can_take, can_fall);
    }

    match cond {
        Cond::Eq => (
            range.lo <= imm && imm <= range.hi,
            range.lo != range.hi || range.lo != imm,
        ),
        Cond::Ne => (
            range.lo != range.hi || range.lo != imm,
            range.lo <= imm && imm <= range.hi,
        ),
        Cond::Sgt => (range.hi > imm, range.lo <= imm),
        Cond::Sge => (range.hi >= imm, range.lo < imm),
        Cond::Slt => (range.lo < imm, range.hi >= imm),
        Cond::Sle => (range.lo <= imm, range.hi > imm),
        Cond::Gt | Cond::Ge | Cond::Lt | Cond::Le => unreachable!(),
    }
}

fn signed_cond(cond: Cond) -> Option<Cond> {
    match cond {
        Cond::Eq | Cond::Ne => Some(cond),
        Cond::Sgt => Some(Cond::Sgt),
        Cond::Sge => Some(Cond::Sge),
        Cond::Slt => Some(Cond::Slt),
        Cond::Sle => Some(Cond::Sle),
        Cond::Gt | Cond::Ge | Cond::Lt | Cond::Le => None,
    }
}

fn refine_signed(mut state: State, reg: usize, cond: Cond, imm: i64, take: bool) -> Option<State> {
    let range = state.regs[reg];
    let refined = match (cond, take) {
        (Cond::Eq, true) | (Cond::Ne, false) => {
            (range.lo <= imm && imm <= range.hi).then(|| Range::exact(imm))
        }
        (Cond::Eq, false) | (Cond::Ne, true) => {
            if imm < range.lo || imm > range.hi || range.lo == range.hi {
                Some(range)
            } else if imm == range.lo {
                imm.checked_add(1).map(|lo| Range { lo, hi: range.hi })
            } else if imm == range.hi {
                imm.checked_sub(1).map(|hi| Range { lo: range.lo, hi })
            } else {
                Some(range)
            }
        }
        (Cond::Sgt, true) => imm.checked_add(1).map(|lo| Range {
            lo: range.lo.max(lo),
            hi: range.hi,
        }),
        (Cond::Sgt, false) => Some(Range {
            lo: range.lo,
            hi: range.hi.min(imm),
        }),
        (Cond::Sge, true) => Some(Range {
            lo: range.lo.max(imm),
            hi: range.hi,
        }),
        (Cond::Sge, false) => imm.checked_sub(1).map(|hi| Range {
            lo: range.lo,
            hi: range.hi.min(hi),
        }),
        (Cond::Slt, true) => imm.checked_sub(1).map(|hi| Range {
            lo: range.lo,
            hi: range.hi.min(hi),
        }),
        (Cond::Slt, false) => Some(Range {
            lo: range.lo.max(imm),
            hi: range.hi,
        }),
        (Cond::Sle, true) => Some(Range {
            lo: range.lo,
            hi: range.hi.min(imm),
        }),
        (Cond::Sle, false) => imm.checked_add(1).map(|lo| Range {
            lo: range.lo.max(lo),
            hi: range.hi,
        }),
        _ => Some(range),
    }?;
    if refined.lo > refined.hi {
        None
    } else {
        state.regs[reg] = refined;
        Some(state)
    }
}

fn refine_branch(state: State, reg: usize, cond: Cond, imm: i64, take: bool) -> Option<State> {
    let Some(cond) = signed_cond(cond) else {
        return Some(state);
    };
    refine_signed(state, reg, cond, imm, take)
}

type LoopLatches = BTreeMap<usize, usize>;

fn validate_loops(insns: &[Instruction], graph: &[Vec<usize>]) -> Result<LoopLatches, VerifyError> {
    let mut predecessors = vec![Vec::new(); insns.len()];
    for (from, edges) in graph.iter().enumerate() {
        for &to in edges {
            predecessors[to].push(from);
        }
    }

    let mut loops = BTreeMap::new();
    for (pc, edges) in graph.iter().enumerate() {
        for &target in edges.iter().filter(|&&to| to <= pc) {
            let Some(Instruction::Branch {
                cond: Cond::Gt,
                dst,
                imm: 0,
                off,
            }) = insns.get(pc)
            else {
                return Err(VerifyError::at(
                    pc,
                    format!("unbounded or unsupported backward edge to instruction {target}"),
                ));
            };
            if target == pc || *off >= 0 || target == 0 {
                return Err(VerifyError::at(
                    pc,
                    "bounded loop must use a backward JGT counter branch",
                ));
            }
            let init_pc = target - 1;
            let init = match insns.get(init_pc) {
                Some(Instruction::MovImm { dst: init_dst, imm }) if init_dst == dst && *imm > 0 => {
                    *imm as u64
                }
                _ => {
                    return Err(VerifyError::at(
                        pc,
                        "loop counter must be initialized to a positive constant immediately before its header",
                    ));
                }
            };
            if init > MAX_LOOP_ITERATIONS {
                return Err(VerifyError::at(
                    pc,
                    "loop iteration bound exceeds configured limit",
                ));
            }

            let incoming = &predecessors[target];
            if !incoming.contains(&init_pc)
                || incoming.iter().any(|&from| from != init_pc && from != pc)
            {
                return Err(VerifyError::at(
                    pc,
                    "loop header has an entry that bypasses counter initialization",
                ));
            }

            let mut decrements = 0;
            for body_insn in &insns[target..pc] {
                if matches!(
                    body_insn,
                    Instruction::Branch { .. } | Instruction::Jump { .. } | Instruction::Exit
                ) {
                    return Err(VerifyError::at(
                        pc,
                        "bounded loop body must be straight-line control flow",
                    ));
                }
                match body_insn {
                    Instruction::MovImm { dst: written, .. }
                    | Instruction::AddImm { dst: written, .. }
                    | Instruction::LoadStack { dst: written, .. }
                        if written == dst =>
                    {
                        return Err(VerifyError::at(
                            pc,
                            "loop counter may only be updated by one decrement",
                        ));
                    }
                    Instruction::SubImm {
                        dst: written,
                        imm: 1,
                    } if written == dst => decrements += 1,
                    Instruction::SubImm { dst: written, .. } if written == dst => {
                        return Err(VerifyError::at(
                            pc,
                            "loop counter may only be updated by one decrement",
                        ));
                    }
                    _ => {}
                }
            }
            if decrements != 1 {
                return Err(VerifyError::at(
                    pc,
                    "bounded loop must decrement its initialized counter exactly once",
                ));
            }
            if loops.insert(pc, target).is_some() {
                return Err(VerifyError::at(
                    pc,
                    "multiple bounded-loop back edges are unsupported",
                ));
            }
        }
    }
    Ok(loops)
}

#[derive(Debug)]
struct AnalysisFailure {
    error: VerifyError,
    explored_states: usize,
    max_steps: u64,
}

impl AnalysisFailure {
    fn static_error(error: VerifyError) -> Self {
        Self {
            error,
            explored_states: 0,
            max_steps: 0,
        }
    }
}

fn enqueue(
    pc: usize,
    state: State,
    steps: u64,
    best_depth: &mut HashMap<(usize, State), u64>,
    queue: &mut VecDeque<(usize, State, u64)>,
) {
    let key = (pc, state.clone());
    match best_depth.get_mut(&key) {
        Some(previous) if *previous >= steps => {}
        Some(previous) => {
            *previous = steps;
            queue.push_back((pc, state, steps));
        }
        None => {
            best_depth.insert(key, steps);
            queue.push_back((pc, state, steps));
        }
    }
}

fn verify_insns(insns: &[Instruction], limit: usize) -> Result<(usize, u64), AnalysisFailure> {
    let n = insns.len();
    if limit == 0 {
        return Err(AnalysisFailure::static_error(VerifyError::global(
            "state limit must be greater than zero",
        )));
    }

    let mut graph = Vec::with_capacity(n);
    for pc in 0..n {
        graph.push(successors(insns, pc).map_err(AnalysisFailure::static_error)?);
    }

    let mut reachable = vec![false; n];
    let mut walk = vec![0];
    while let Some(pc) = walk.pop() {
        if !reachable[pc] {
            reachable[pc] = true;
            walk.extend(graph[pc].iter().copied());
        }
    }
    if let Some(pc) = reachable.iter().position(|reachable| !reachable) {
        return Err(AnalysisFailure::static_error(VerifyError::at(
            pc,
            "unreachable instruction",
        )));
    }

    let loop_latches = validate_loops(insns, &graph).map_err(AnalysisFailure::static_error)?;
    let mut best_depth = HashMap::new();
    let mut queue = VecDeque::new();
    enqueue(0, State::initial(), 0, &mut best_depth, &mut queue);
    let mut explored = 0;
    let mut max_steps = 0;

    while let Some((pc, mut state, steps)) = queue.pop_front() {
        if best_depth.get(&(pc, state.clone())) != Some(&steps) {
            continue;
        }
        if explored >= limit {
            return Err(AnalysisFailure {
                error: VerifyError::at(pc, "analysis state limit exceeded"),
                explored_states: explored,
                max_steps,
            });
        }
        explored += 1;
        let next_steps = steps.saturating_add(1);
        max_steps = max_steps.max(next_steps);

        match insns[pc] {
            Instruction::MovImm { dst, imm } => {
                state.regs[dst as usize] = Range::exact(i64::from(imm));
                state.reg_init[dst as usize] = true;
            }
            Instruction::AddImm { dst, imm } => {
                if !state.reg_init[dst as usize] {
                    return Err(AnalysisFailure {
                        error: VerifyError::at(
                            pc,
                            format!("read from uninitialized register r{dst}"),
                        ),
                        explored_states: explored,
                        max_steps,
                    });
                }
                state.regs[dst as usize] = state.regs[dst as usize].add(i64::from(imm));
            }
            Instruction::SubImm { dst, imm } => {
                if !state.reg_init[dst as usize] {
                    return Err(AnalysisFailure {
                        error: VerifyError::at(
                            pc,
                            format!("read from uninitialized register r{dst}"),
                        ),
                        explored_states: explored,
                        max_steps,
                    });
                }
                state.regs[dst as usize] = state.regs[dst as usize].add(-i64::from(imm));
            }
            Instruction::LoadStack { dst, off } => {
                let slot = check_stack(pc, off).map_err(|error| AnalysisFailure {
                    error,
                    explored_states: explored,
                    max_steps,
                })?;
                if !state.initialized[slot] {
                    return Err(AnalysisFailure {
                        error: VerifyError::at(
                            pc,
                            format!("load from uninitialized stack slot at offset {off}"),
                        ),
                        explored_states: explored,
                        max_steps,
                    });
                }
                state.regs[dst as usize] = Range::UNKNOWN;
                state.reg_init[dst as usize] = true;
            }
            Instruction::StoreStack { src, off } => {
                if !state.reg_init[src as usize] {
                    return Err(AnalysisFailure {
                        error: VerifyError::at(
                            pc,
                            format!("read from uninitialized register r{src}"),
                        ),
                        explored_states: explored,
                        max_steps,
                    });
                }
                let slot = check_stack(pc, off).map_err(|error| AnalysisFailure {
                    error,
                    explored_states: explored,
                    max_steps,
                })?;
                state.initialized[slot] = true;
            }
            Instruction::Branch { .. } | Instruction::Jump { .. } | Instruction::Exit => {}
        }

        if let Instruction::Branch {
            cond,
            dst,
            imm,
            off,
        } = insns[pc]
        {
            if !state.reg_init[dst as usize] {
                return Err(AnalysisFailure {
                    error: VerifyError::at(pc, format!("read from uninitialized register r{dst}")),
                    explored_states: explored,
                    max_steps,
                });
            }
            let imm = i64::from(imm);
            let (can_take, can_fall) = compare_possibilities(cond, state.regs[dst as usize], imm);
            let branch_target = (pc as i64 + 1 + i64::from(off)) as usize;
            if can_fall {
                if let Some(fall_state) =
                    refine_branch(state.clone(), dst as usize, cond, imm, false)
                {
                    enqueue(pc + 1, fall_state, next_steps, &mut best_depth, &mut queue);
                }
            }
            if can_take {
                if loop_latches
                    .get(&pc)
                    .is_some_and(|&header| header != branch_target)
                {
                    return Err(AnalysisFailure {
                        error: VerifyError::at(pc, "invalid bounded-loop back edge"),
                        explored_states: explored,
                        max_steps,
                    });
                }
                if let Some(take_state) = refine_branch(state, dst as usize, cond, imm, true) {
                    enqueue(
                        branch_target,
                        take_state,
                        next_steps,
                        &mut best_depth,
                        &mut queue,
                    );
                }
            }
        } else if let Instruction::Jump { off } = insns[pc] {
            let target = (pc as i64 + 1 + i64::from(off)) as usize;
            enqueue(target, state, next_steps, &mut best_depth, &mut queue);
        } else if matches!(insns[pc], Instruction::Exit) {
            if !state.reg_init[0] {
                return Err(AnalysisFailure {
                    error: VerifyError::at(pc, "exit value r0 is uninitialized"),
                    explored_states: explored,
                    max_steps,
                });
            }
        } else {
            for &to in &graph[pc] {
                enqueue(to, state.clone(), next_steps, &mut best_depth, &mut queue);
            }
        }
    }
    Ok((explored, max_steps))
}

pub fn verify_with_limit(bytes: &[u8], max_states: usize) -> Report {
    let instruction_count = bytes.len() / INSN_SIZE;
    if max_states == 0 {
        return report_error(
            instruction_count,
            VerifyError::global("state limit must be greater than zero"),
            0,
            0,
        );
    }
    if instruction_count > max_states {
        return report_error(
            instruction_count,
            VerifyError::global("instruction count exceeds configured state limit"),
            0,
            0,
        );
    }
    match decode(bytes) {
        Err(error) => report_error(instruction_count, error, 0, 0),
        Ok(insns) => match verify_insns(&insns, max_states) {
            Ok((explored_states, max_steps)) => Report {
                accepted: true,
                instruction_count,
                explored_states,
                max_steps,
                message: "all reachable paths terminate; register and stack accesses are safe"
                    .into(),
                pc: None,
                diagnostics: Vec::new(),
            },
            Err(failure) => report_error(
                instruction_count,
                failure.error,
                failure.explored_states,
                failure.max_steps,
            ),
        },
    }
}

pub fn verify(bytes: &[u8]) -> Report {
    verify_with_limit(bytes, DEFAULT_MAX_STATES)
}

/// Decode an explicitly encoded JSON instruction array. Each instruction is an object with `op` and
/// operands: `mov/add/sub {dst,imm}`, `load {dst,off}`, `store {src,off}`, `ja {off}`,
/// `branch {cond,dst,imm,off}`, or `exit`.
pub fn parse_json_program(input: &str) -> Result<Vec<u8>, VerifyError> {
    let value = JsonParser::new(input).parse()?;
    let items = match value {
        Json::Array(v) => v,
        _ => return Err(VerifyError::global("JSON program must be an array")),
    };
    if items.is_empty() {
        return Err(VerifyError::global("program is empty"));
    }
    if items.len() > DEFAULT_MAX_STATES {
        return Err(VerifyError::global("instruction count exceeds input bound"));
    }

    let mut bytes = Vec::with_capacity(items.len() * INSN_SIZE);
    for (pc, item) in items.iter().enumerate() {
        let obj = match item {
            Json::Object(map) => map,
            _ => return Err(VerifyError::at(pc, "instruction must be an object")),
        };
        let op = get_str(obj, "op", pc)?;
        let (code, regs, off, imm) = match op {
            "mov" => (0xb7, get_reg(obj, "dst", pc)?, 0, get_i32(obj, "imm", pc)?),
            "add" => (0x07, get_reg(obj, "dst", pc)?, 0, get_i32(obj, "imm", pc)?),
            "sub" => (0x17, get_reg(obj, "dst", pc)?, 0, get_i32(obj, "imm", pc)?),
            "load" => (
                0x79,
                get_reg(obj, "dst", pc)? | 0xa0,
                get_i16(obj, "off", pc)?,
                0,
            ),
            "store" => (
                0x7b,
                (get_reg(obj, "src", pc)? << 4) | 10,
                get_i16(obj, "off", pc)?,
                0,
            ),
            "ja" => (0x05, 0, get_i16(obj, "off", pc)?, 0),
            "exit" => (0x95, 0, 0, 0),
            "branch" => {
                let condition = get_str(obj, "cond", pc)?;
                let code = match condition {
                    "eq" => 0x15,
                    "ne" => 0x55,
                    "gt" => 0x25,
                    "ge" => 0x35,
                    "lt" => 0xa5,
                    "le" => 0xb5,
                    "sgt" => 0x65,
                    "sge" => 0x75,
                    "slt" => 0xc5,
                    "sle" => 0xd5,
                    _ => return Err(VerifyError::at(pc, "unknown branch condition")),
                };
                (
                    code,
                    get_reg(obj, "dst", pc)?,
                    get_i16(obj, "off", pc)?,
                    get_i32(obj, "imm", pc)?,
                )
            }
            _ => return Err(VerifyError::at(pc, format!("unsupported operation {op}"))),
        };
        bytes.push(code);
        bytes.push(regs);
        bytes.extend(off.to_le_bytes());
        bytes.extend(imm.to_le_bytes());
    }
    Ok(bytes)
}

fn get_str<'a>(
    object: &'a BTreeMap<String, Json>,
    key: &str,
    pc: usize,
) -> Result<&'a str, VerifyError> {
    match object.get(key) {
        Some(Json::String(value)) => Ok(value),
        _ => Err(VerifyError::at(pc, format!("{key} must be a string"))),
    }
}

fn get_num(object: &BTreeMap<String, Json>, key: &str, pc: usize) -> Result<i64, VerifyError> {
    match object.get(key) {
        Some(Json::Number(number)) => Ok(*number),
        _ => Err(VerifyError::at(pc, format!("{key} must be an integer"))),
    }
}

fn get_i32(object: &BTreeMap<String, Json>, key: &str, pc: usize) -> Result<i32, VerifyError> {
    i32::try_from(get_num(object, key, pc)?)
        .map_err(|_| VerifyError::at(pc, format!("{key} is outside i32 range")))
}

fn get_i16(object: &BTreeMap<String, Json>, key: &str, pc: usize) -> Result<i16, VerifyError> {
    i16::try_from(get_num(object, key, pc)?)
        .map_err(|_| VerifyError::at(pc, format!("{key} is outside i16 range")))
}

fn get_reg(object: &BTreeMap<String, Json>, key: &str, pc: usize) -> Result<u8, VerifyError> {
    let reg = u8::try_from(get_num(object, key, pc)?)
        .map_err(|_| VerifyError::at(pc, format!("{key} is outside register range 0..=10")))?;
    if reg > 10 {
        return Err(VerifyError::at(
            pc,
            format!("{key} is outside register range 0..=10"),
        ));
    }
    Ok(reg)
}

#[derive(Debug)]
enum Json {
    Array(Vec<Json>),
    Object(BTreeMap<String, Json>),
    String(String),
    Number(i64),
    Other,
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl<'a> JsonParser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            position: 0,
        }
    }

    fn whitespace(&mut self) {
        while self
            .bytes
            .get(self.position)
            .is_some_and(u8::is_ascii_whitespace)
        {
            self.position += 1;
        }
    }

    fn parse(mut self) -> Result<Json, VerifyError> {
        if self.bytes.len() > DEFAULT_MAX_STATES * 64 {
            return Err(VerifyError::global("JSON input exceeds byte limit"));
        }
        let value = self.value(0)?;
        self.whitespace();
        if self.position != self.bytes.len() {
            return Err(VerifyError::global("trailing JSON data"));
        }
        Ok(value)
    }

    fn value(&mut self, depth: usize) -> Result<Json, VerifyError> {
        if depth > 64 {
            return Err(VerifyError::global("JSON nesting exceeds depth limit"));
        }
        self.whitespace();
        match self.bytes.get(self.position) {
            Some(b'[') => self.array(depth + 1),
            Some(b'{') => self.object(depth + 1),
            Some(b'"') => self.string().map(Json::String),
            Some(b'-' | b'0'..=b'9') => self.number(),
            Some(b't') => {
                self.literal(b"true")?;
                Ok(Json::Other)
            }
            Some(b'f') => {
                self.literal(b"false")?;
                Ok(Json::Other)
            }
            Some(b'n') => {
                self.literal(b"null")?;
                Ok(Json::Other)
            }
            _ => Err(VerifyError::global("invalid JSON value")),
        }
    }

    fn literal(&mut self, value: &[u8]) -> Result<(), VerifyError> {
        if self.bytes.get(self.position..self.position + value.len()) == Some(value) {
            self.position += value.len();
            Ok(())
        } else {
            Err(VerifyError::global("invalid JSON literal"))
        }
    }

    fn array(&mut self, depth: usize) -> Result<Json, VerifyError> {
        self.position += 1;
        let mut values = Vec::new();
        self.whitespace();
        if self.bytes.get(self.position) == Some(&b']') {
            self.position += 1;
            return Ok(Json::Array(values));
        }
        loop {
            if values.len() >= DEFAULT_MAX_STATES {
                return Err(VerifyError::global("instruction count exceeds input bound"));
            }
            values.push(self.value(depth)?);
            self.whitespace();
            match self.bytes.get(self.position) {
                Some(b',') => self.position += 1,
                Some(b']') => {
                    self.position += 1;
                    break;
                }
                _ => return Err(VerifyError::global("invalid JSON array")),
            }
        }
        Ok(Json::Array(values))
    }

    fn object(&mut self, depth: usize) -> Result<Json, VerifyError> {
        self.position += 1;
        let mut values = BTreeMap::new();
        self.whitespace();
        if self.bytes.get(self.position) == Some(&b'}') {
            self.position += 1;
            return Ok(Json::Object(values));
        }
        loop {
            self.whitespace();
            let key = self.string()?;
            self.whitespace();
            if self.bytes.get(self.position) != Some(&b':') {
                return Err(VerifyError::global("invalid JSON object"));
            }
            self.position += 1;
            let value = self.value(depth)?;
            if values.insert(key, value).is_some() {
                return Err(VerifyError::global("duplicate JSON object key"));
            }
            self.whitespace();
            match self.bytes.get(self.position) {
                Some(b',') => self.position += 1,
                Some(b'}') => {
                    self.position += 1;
                    break;
                }
                _ => return Err(VerifyError::global("invalid JSON object")),
            }
        }
        Ok(Json::Object(values))
    }

    fn string(&mut self) -> Result<String, VerifyError> {
        if self.bytes.get(self.position) != Some(&b'"') {
            return Err(VerifyError::global("expected JSON string"));
        }
        self.position += 1;
        let start = self.position;
        while let Some(byte) = self.bytes.get(self.position) {
            if *byte == b'"' {
                let value = std::str::from_utf8(&self.bytes[start..self.position])
                    .map_err(|_| VerifyError::global("invalid UTF-8 string"))?;
                if value.contains('\\') {
                    return Err(VerifyError::global("escaped JSON strings are unsupported"));
                }
                self.position += 1;
                return Ok(value.to_string());
            }
            if *byte == b'\\' || *byte < 0x20 {
                return Err(VerifyError::global(
                    "escaped or control character in JSON string",
                ));
            }
            self.position += 1;
        }
        Err(VerifyError::global("unterminated JSON string"))
    }

    fn number(&mut self) -> Result<Json, VerifyError> {
        let start = self.position;
        if self.bytes.get(self.position) == Some(&b'-') {
            self.position += 1;
        }
        while self
            .bytes
            .get(self.position)
            .is_some_and(u8::is_ascii_digit)
        {
            self.position += 1;
        }
        let value = std::str::from_utf8(&self.bytes[start..self.position]).unwrap_or("");
        let number = value
            .parse()
            .map_err(|_| VerifyError::global("JSON number must be a signed integer"))?;
        Ok(Json::Number(number))
    }
}
