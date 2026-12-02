use std::collections::{BTreeMap, VecDeque};
use std::fmt;

pub const INSN_SIZE: usize = 8;
pub const STACK_SIZE: i32 = 512;
pub const MAX_LOOP_ITERATIONS: u64 = 1_000_000;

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
#[derive(Debug, Clone)]
pub struct Report {
    pub accepted: bool,
    pub instruction_count: usize,
    pub explored_states: usize,
    pub max_steps: u64,
    pub message: String,
    pub pc: Option<usize>,
}

fn reg_ok(reg: u8, pc: usize) -> Result<(), VerifyError> {
    if reg > 10 {
        Err(VerifyError::at(pc, format!("invalid register r{reg}")))
    } else {
        Ok(())
    }
}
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
    let mut out = Vec::with_capacity(bytes.len() / INSN_SIZE);
    for (pc, b) in bytes.as_chunks::<INSN_SIZE>().0.iter().enumerate() {
        let code = b[0];
        let dst = b[1] & 0x0f;
        let src = b[1] >> 4;
        let off = i16::from_le_bytes([b[2], b[3]]);
        let imm = i32::from_le_bytes([b[4], b[5], b[6], b[7]]);
        let insn = match code {
            0xb7 if src == 0 && off == 0 => {
                reg_ok(dst, pc)?;
                Instruction::MovImm { dst, imm }
            }
            0x07 if src == 0 && off == 0 => {
                reg_ok(dst, pc)?;
                if dst == 10 {
                    return Err(VerifyError::at(pc, "r10 is read-only"));
                }
                Instruction::AddImm { dst, imm }
            }
            0x17 if src == 0 && off == 0 => {
                reg_ok(dst, pc)?;
                if dst == 10 {
                    return Err(VerifyError::at(pc, "r10 is read-only"));
                }
                Instruction::SubImm { dst, imm }
            }
            0x79 if src == 10 && imm == 0 => {
                reg_ok(dst, pc)?;
                Instruction::LoadStack { dst, off }
            }
            0x7b if dst == 10 && imm == 0 => {
                reg_ok(src, pc)?;
                Instruction::StoreStack { src, off }
            }
            0x05 if dst == 0 && src == 0 && imm == 0 => Instruction::Jump { off },
            0x15 | 0x55 | 0x25 | 0x35 | 0xa5 | 0xb5 | 0x65 | 0x75 | 0xc5 | 0xd5 if src == 0 => {
                reg_ok(dst, pc)?;
                if dst == 10 {
                    return Err(VerifyError::at(
                        pc,
                        "cannot compare read-only frame pointer in subset",
                    ));
                }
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Range {
    lo: i64,
    hi: i64,
}
impl Range {
    const UNKNOWN: Self = Self {
        lo: i64::MIN,
        hi: i64::MAX,
    };
    fn exact(v: i64) -> Self {
        Self { lo: v, hi: v }
    }
    fn join(self, o: Self) -> Self {
        Self {
            lo: self.lo.min(o.lo),
            hi: self.hi.max(o.hi),
        }
    }
    fn add(self, v: i64) -> Self {
        match (self.lo.checked_add(v), self.hi.checked_add(v)) {
            (Some(lo), Some(hi)) => Self { lo, hi },
            _ => Self::UNKNOWN,
        }
    }
    fn sub(self, v: i64) -> Self {
        self.add(-v)
    }
}
#[derive(Clone, PartialEq, Eq)]
struct State {
    regs: [Range; 11],
    stack: BTreeMap<i16, Range>,
    steps: u64,
}
impl State {
    fn initial() -> Self {
        let mut regs = [Range::UNKNOWN; 11];
        regs[0] = Range::exact(0);
        regs[10] = Range::exact(0);
        Self {
            regs,
            stack: BTreeMap::new(),
            steps: 0,
        }
    }
    fn merge(&mut self, o: &Self) {
        for i in 0..10 {
            self.regs[i] = self.regs[i].join(o.regs[i]);
        }
        self.stack.retain(|k, v| {
            if let Some(other) = o.stack.get(k) {
                *v = v.join(*other);
                true
            } else {
                false
            }
        });
        self.steps = self.steps.max(o.steps);
    }
}
fn successors(insns: &[Instruction], pc: usize) -> Result<Vec<usize>, VerifyError> {
    let next = pc + 1;
    let n = insns.len();
    let target = |off: i16| -> Result<usize, VerifyError> {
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
        Instruction::Branch { off, .. } => Ok(vec![next_if_valid(next, n, pc)?, target(off)?]),
        _ => Ok(vec![next_if_valid(next, n, pc)?]),
    }
}
fn next_if_valid(next: usize, n: usize, pc: usize) -> Result<usize, VerifyError> {
    if next >= n {
        Err(VerifyError::at(
            pc,
            "reachable path falls off end without EXIT",
        ))
    } else {
        Ok(next)
    }
}
fn branch_possible(cond: Cond, r: Range, v: i64) -> (bool, bool) {
    let (t, f) = match cond {
        Cond::Eq => (r.lo <= v && v <= r.hi, r.lo != v || r.hi != v),
        Cond::Ne => (r.lo != v || r.hi != v, r.lo <= v && v <= r.hi),
        Cond::Gt => (r.hi > v, r.lo <= v),
        Cond::Ge => (r.hi >= v, r.lo < v),
        Cond::Lt => (r.lo < v, r.hi >= v),
        Cond::Le => (r.lo <= v, r.hi > v),
        Cond::Sgt => (r.hi > v, r.lo <= v),
        Cond::Sge => (r.hi >= v, r.lo < v),
        Cond::Slt => (r.lo < v, r.hi >= v),
        Cond::Sle => (r.lo <= v, r.hi > v),
    };
    (t, f)
}
pub fn verify(bytes: &[u8]) -> Report {
    match decode(bytes).and_then(|insns| verify_instructions(&insns)) {
        Ok((states, steps)) => Report {
            accepted: true,
            instruction_count: states.0,
            explored_states: states.1,
            max_steps: steps,
            message: "all reachable paths terminate; register and stack accesses are safe".into(),
            pc: None,
        },
        Err(e) => Report {
            accepted: false,
            instruction_count: bytes.len() / 8,
            explored_states: 0,
            max_steps: 0,
            message: e.reason,
            pc: e.pc,
        },
    }
}
fn verify_instructions(insns: &[Instruction]) -> Result<((usize, usize), u64), VerifyError> {
    let n = insns.len();
    let mut graph = Vec::with_capacity(n);
    for pc in 0..n {
        graph.push(successors(insns, pc)?);
    }
    let mut reachable = vec![false; n];
    let mut walk = vec![0usize];
    while let Some(pc) = walk.pop() {
        if reachable[pc] {
            continue;
        }
        reachable[pc] = true;
        walk.extend(graph[pc].iter().copied());
    }
    if let Some(pc) = reachable.iter().position(|v| !*v) {
        return Err(VerifyError::at(pc, "unreachable instruction"));
    }
    for pc in 0..n {
        if graph[pc].iter().any(|to| *to <= pc) && reachable[pc] {
            validate_loop(insns, pc)?;
        }
    }
    let mut states: Vec<Option<State>> = vec![None; n];
    states[0] = Some(State::initial());
    let mut q = VecDeque::from([0usize]);
    let mut processed = vec![0u8; n];
    let mut max_steps = 0u64;
    let loop_headers: Vec<usize> = (0..n)
        .filter(|pc| graph[*pc].iter().any(|to| *to <= *pc))
        .map(|pc| {
            (pc as i64
                + 1
                + match insns[pc] {
                    Instruction::Branch { off, .. } => i64::from(off),
                    _ => 0,
                }) as usize
        })
        .collect();
    while let Some(pc) = q.pop_front() {
        processed[pc] = processed[pc].saturating_add(1);
        if processed[pc] > 64 {
            return Err(VerifyError::at(
                pc,
                "analysis did not converge within 64 state updates",
            ));
        }
        let mut s = states[pc].clone().expect("queued state");
        if loop_headers.contains(&pc) && processed[pc] > 1 {
            continue;
        }
        s.steps = s.steps.saturating_add(1);
        max_steps = max_steps.max(s.steps);
        if s.steps > MAX_LOOP_ITERATIONS {
            return Err(VerifyError::at(pc, "execution exceeds iteration bound"));
        }
        match insns[pc] {
            Instruction::MovImm { dst, imm } => s.regs[dst as usize] = Range::exact(i64::from(imm)),
            Instruction::AddImm { dst, imm } => {
                s.regs[dst as usize] = s.regs[dst as usize].add(i64::from(imm))
            }
            Instruction::SubImm { dst, imm } => {
                s.regs[dst as usize] = s.regs[dst as usize].sub(i64::from(imm))
            }
            Instruction::LoadStack { dst, off } => {
                check_stack(pc, off)?;
                s.regs[dst as usize] = *s.stack.get(&off).ok_or_else(|| {
                    VerifyError::at(
                        pc,
                        format!("load from uninitialized stack slot at offset {off}"),
                    )
                })?;
            }
            Instruction::StoreStack { src, off } => {
                check_stack(pc, off)?;
                s.stack.insert(off, s.regs[src as usize]);
            }
            _ => (),
        }
        if let Instruction::Branch {
            cond,
            dst,
            imm,
            off,
        } = insns[pc]
        {
            let (take, fall) = branch_possible(cond, s.regs[dst as usize], i64::from(imm));
            let t = (pc as i64 + 1 + i64::from(off)) as usize;
            if take {
                propagate(t, &s, &mut states, &mut q);
            }
            if fall {
                if pc + 1 >= n {
                    return Err(VerifyError::at(
                        pc,
                        "reachable path falls off end without EXIT",
                    ));
                }
                propagate(pc + 1, &s, &mut states, &mut q);
            }
        } else {
            for &to in &graph[pc] {
                propagate(to, &s, &mut states, &mut q);
            }
        }
    }
    Ok((
        (n, states.iter().filter(|s| s.is_some()).count()),
        max_steps,
    ))
}
fn propagate(pc: usize, s: &State, states: &mut [Option<State>], q: &mut VecDeque<usize>) {
    match &mut states[pc] {
        Some(old) => {
            let prior = old.clone();
            old.merge(s);
            if *old != prior {
                q.push_back(pc);
            }
        }
        None => {
            states[pc] = Some(s.clone());
            q.push_back(pc);
        }
    }
}
fn check_stack(pc: usize, off: i16) -> Result<(), VerifyError> {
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
    Ok(())
}
fn validate_loop(insns: &[Instruction], pc: usize) -> Result<(), VerifyError> {
    let Instruction::Branch {
        cond,
        dst,
        imm,
        off,
    } = insns[pc]
    else {
        return Err(VerifyError::at(
            pc,
            "backward edge is not a conditional bounded loop",
        ));
    };
    let target = (pc as i64 + 1 + i64::from(off)) as usize;
    if target > pc {
        return Ok(());
    }
    let init = match target.checked_sub(1).and_then(|i| insns.get(i)) {
        Some(Instruction::MovImm { dst: d, imm: v }) if *d == dst => i64::from(*v),
        _ => {
            return Err(VerifyError::at(
                pc,
                "bounded loop counter must be initialized immediately before loop header",
            ))
        }
    };
    let mut decrements = 0;
    for insn in &insns[target..pc] {
        if let Instruction::SubImm { dst: d, imm: v } = *insn {
            if d == dst && v > 0 {
                decrements += 1;
            }
        }
    }
    if insns[target..pc].iter().any(|i| matches!(i, Instruction::MovImm { dst: d, .. } | Instruction::AddImm { dst: d, .. } if *d == dst)) {
        return Err(VerifyError::at(pc, "loop counter may only be changed by its single decrement"));
    }
    if decrements != 1 {
        return Err(VerifyError::at(
            pc,
            "bounded loop must decrement its counter exactly once per iteration",
        ));
    }
    if insns[target..pc].iter().any(|i| {
        matches!(
            i,
            Instruction::Jump { .. } | Instruction::Branch { .. } | Instruction::Exit
        )
    }) {
        return Err(VerifyError::at(
            pc,
            "bounded loop body must be straight-line",
        ));
    }
    let max = match cond {
        Cond::Gt if imm == 0 && init >= 0 => init as u64,
        _ => return Err(VerifyError::at(pc, "loop branch must use JGT counter, 0")),
    };
    if max > MAX_LOOP_ITERATIONS {
        return Err(VerifyError::at(
            pc,
            "loop iteration bound exceeds configured limit",
        ));
    }
    Ok(())
}
