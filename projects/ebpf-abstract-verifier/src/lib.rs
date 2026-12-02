use std::collections::{BTreeMap, VecDeque};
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
                        "cannot compare read-only frame pointer",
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
    fn exact(x: i64) -> Self {
        Self { lo: x, hi: x }
    }
    fn join(self, x: Self) -> Self {
        Self {
            lo: self.lo.min(x.lo),
            hi: self.hi.max(x.hi),
        }
    }
    fn add(self, x: i64) -> Self {
        match (self.lo.checked_add(x), self.hi.checked_add(x)) {
            (Some(lo), Some(hi)) => Self { lo, hi },
            _ => Self::UNKNOWN,
        }
    }
}
#[derive(Clone, PartialEq, Eq)]
struct State {
    regs: [Range; 11],
    reg_init: [bool; 11],
    initialized: [bool; 64],
    steps: u64,
}
impl State {
    fn initial() -> Self {
        let mut regs = [Range::UNKNOWN; 11];
        regs[0] = Range::exact(0);
        regs[10] = Range::exact(0);
        Self {
            regs,
            reg_init: [false; 11],
            initialized: [false; 64],
            steps: 0,
        }
    }
    fn merge(&mut self, x: &Self) {
        let prior_regs = self.reg_init;
        let prior_stack = self.initialized;
        for i in 0..10 {
            self.regs[i] = self.regs[i].join(x.regs[i]);
            self.reg_init[i] = prior_regs[i] && x.reg_init[i];
        }
        for i in 0..64 {
            self.initialized[i] = prior_stack[i] && x.initialized[i];
        }
        self.steps = self.steps.max(x.steps);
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
fn branch(cond: Cond, r: Range, v: i64) -> (bool, bool) {
    match cond {
        Cond::Eq => (r.lo <= v && v <= r.hi, r.lo != v || r.hi != v),
        Cond::Ne => (r.lo != v || r.hi != v, r.lo <= v && v <= r.hi),
        Cond::Gt | Cond::Sgt => (r.hi > v, r.lo <= v),
        Cond::Ge | Cond::Sge => (r.hi >= v, r.lo < v),
        Cond::Lt | Cond::Slt => (r.lo < v, r.hi >= v),
        Cond::Le | Cond::Sle => (r.lo <= v, r.hi > v),
    }
}
fn propagate(pc: usize, s: &State, states: &mut [Option<State>], q: &mut VecDeque<usize>) {
    if let Some(old) = &mut states[pc] {
        let prior = old.clone();
        old.merge(s);
        if *old != prior {
            q.push_back(pc);
        }
    } else {
        states[pc] = Some(s.clone());
        q.push_back(pc);
    }
}
fn verify_insns(insns: &[Instruction], limit: usize) -> Result<(usize, u64), VerifyError> {
    let n = insns.len();
    if n > limit {
        return Err(VerifyError::global(
            "instruction count exceeds configured state limit",
        ));
    }
    let mut graph = Vec::with_capacity(n);
    for pc in 0..n {
        graph.push(successors(insns, pc)?);
    }
    let mut reachable = vec![false; n];
    let mut walk = vec![0];
    while let Some(pc) = walk.pop() {
        if !reachable[pc] {
            reachable[pc] = true;
            walk.extend(graph[pc].iter().copied());
        }
    }
    if let Some(pc) = reachable.iter().position(|x| !*x) {
        return Err(VerifyError::at(pc, "unreachable instruction"));
    }
    let loops = validate_loops(insns)?;
    let mut states = vec![None; n];
    states[0] = Some(State::initial());
    let mut q = VecDeque::from([0]);
    let mut updates = 0usize;
    let mut explored = 0usize;
    let mut max_steps = 0;
    while let Some(pc) = q.pop_front() {
        updates += 1;
        if updates > limit {
            return Err(VerifyError::at(pc, "analysis state limit exceeded"));
        }
        let mut s = states[pc].clone().expect("queued state");
        explored += 1;
        s.steps = s.steps.saturating_add(1);
        max_steps = max_steps.max(s.steps);
        match insns[pc] {
            Instruction::MovImm { dst, imm } => {
                s.regs[dst as usize] = Range::exact(i64::from(imm));
                s.reg_init[dst as usize] = true;
            }
            Instruction::AddImm { dst, imm } => {
                if !s.reg_init[dst as usize] {
                    return Err(VerifyError::at(pc, format!("read from uninitialized register r{dst}")));
                }
                s.regs[dst as usize] = s.regs[dst as usize].add(i64::from(imm))
            }
            Instruction::SubImm { dst, imm } => {
                if !s.reg_init[dst as usize] {
                    return Err(VerifyError::at(pc, format!("read from uninitialized register r{dst}")));
                }
                s.regs[dst as usize] = s.regs[dst as usize].add(-i64::from(imm))
            }
            Instruction::LoadStack { dst, off } => {
                let slot = check_stack(pc, off)?;
                if !s.initialized[slot] {
                    return Err(VerifyError::at(
                        pc,
                        format!("load from uninitialized stack slot at offset {off}"),
                    ));
                }
                s.regs[dst as usize] = Range::UNKNOWN;
                s.reg_init[dst as usize] = true;
            }
            Instruction::StoreStack { src: _, off } => {
                let slot = check_stack(pc, off)?;
                s.initialized[slot] = true;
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
            if !s.reg_init[dst as usize] {
                return Err(VerifyError::at(pc, format!("read from uninitialized register r{dst}")));
            }
            let (take, fall) = branch(cond, s.regs[dst as usize], i64::from(imm));
            if let Some((_header, iterations)) = loops.get(&pc).copied() {
                if s.regs[dst as usize].hi <= 0 {
                    if fall {
                        propagate(pc + 1, &s, &mut states, &mut q);
                    }
                } else {
                    if s.regs[dst as usize].hi > iterations as i64 {
                        return Err(VerifyError::at(
                            pc,
                            "loop execution exceeds iteration bound",
                        ));
                    }
                    let mut exit = s.clone();
                    exit.regs[dst as usize] = Range {
                        lo: 0,
                        hi: s.regs[dst as usize].hi,
                    };
                    propagate(pc + 1, &exit, &mut states, &mut q);
                }
            } else {
                if take {
                    propagate(
                        (pc as i64 + 1 + i64::from(off)) as usize,
                        &s,
                        &mut states,
                        &mut q,
                    );
                }
                if fall {
                    propagate(pc + 1, &s, &mut states, &mut q);
                }
            }
        } else if let Instruction::Jump { off } = insns[pc] {
            let target = (pc as i64 + 1 + i64::from(off)) as usize;
            if target < pc && loops.values().any(|(header, _)| *header == target) {
                continue;
            }
            propagate(target, &s, &mut states, &mut q);
        } else {
            if matches!(insns[pc], Instruction::Exit) && !s.reg_init[0] {
                return Err(VerifyError::at(pc, "exit value r0 is uninitialized"));
            }
            for &to in &graph[pc] {
                propagate(to, &s, &mut states, &mut q);
            }
        }
    }
    Ok((explored, max_steps))
}
fn validate_loops(insns: &[Instruction]) -> Result<BTreeMap<usize, (usize, u64)>, VerifyError> {
    let mut loops = BTreeMap::new();
    for (pc, insn) in insns.iter().enumerate() {
        let Instruction::Branch {
            cond: Cond::Gt,
            dst,
            imm: 0,
            off,
        } = insn
        else {
            continue;
        };
        let target = (pc as i64 + 1 + i64::from(*off)) as usize;
        if target >= pc {
            continue;
        }
        if target == 0
            || !matches!(insns[target - 1], Instruction::MovImm { dst: d, .. } if d == *dst)
        {
            continue;
        }
        let init = match target.checked_sub(1).and_then(|i| insns.get(i)) {
            Some(Instruction::MovImm { dst: d, imm }) if d == dst && *imm >= 0 => *imm as u64,
            _ => {
                return Err(VerifyError::at(
                    pc,
                    "loop counter must be initialized before loop header",
                ))
            }
        };
        let decs = insns[target..pc]
            .iter()
            .filter(|i| matches!(i,Instruction::SubImm{dst:d,imm:1}if d==dst))
            .count();
        if decs != 1
            || insns[target..pc].iter().any(|i| {
                matches!(
                    i,
                    Instruction::Branch { .. } | Instruction::Jump { .. } | Instruction::Exit
                )
            })
        {
            return Err(VerifyError::at(
                pc,
                "loop must be straight-line with one decrement of its initialized counter",
            ));
        }
        if init > MAX_LOOP_ITERATIONS {
            return Err(VerifyError::at(
                pc,
                "loop iteration bound exceeds configured limit",
            ));
        }
        loops.insert(pc, (target, init));
    }
    Ok(loops)
}
pub fn verify_with_limit(bytes: &[u8], max_states: usize) -> Report {
    let result = decode(bytes).and_then(|i| verify_insns(&i, max_states));
    match result {
        Ok((count, steps)) => Report {
            accepted: true,
            instruction_count: bytes.len() / 8,
            explored_states: count,
            max_steps: steps,
            message: "all reachable paths terminate; register and stack accesses are safe".into(),
            pc: None,
            diagnostics: Vec::new(),
        },
        Err(e) => Report {
            accepted: false,
            instruction_count: bytes.len() / 8,
            explored_states: 0,
            max_steps: 0,
            message: e.reason.clone(),
            pc: e.pc,
            diagnostics: vec![Diagnostic { pc: e.pc, message: e.reason.clone() }],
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
    if items.len() > 1_000_000 {
        return Err(VerifyError::global("instruction count exceeds input bound"));
    }
    let mut bytes = Vec::with_capacity(items.len() * 8);
    for (pc, item) in items.iter().enumerate() {
        let obj = match item {
            Json::Object(m) => m,
            _ => return Err(VerifyError::at(pc, "instruction must be an object")),
        };
        let op = get_str(obj, "op", pc)?;
        let (code, regs, off, imm) = match op {
            "mov" => (0xb7, get_u8(obj, "dst", pc)?, 0, get_i32(obj, "imm", pc)?),
            "add" => (0x07, get_u8(obj, "dst", pc)?, 0, get_i32(obj, "imm", pc)?),
            "sub" => (0x17, get_u8(obj, "dst", pc)?, 0, get_i32(obj, "imm", pc)?),
            "load" => (
                0x79,
                get_u8(obj, "dst", pc)? | 0xa0,
                get_i16(obj, "off", pc)?,
                0,
            ),
            "store" => (
                0x7b,
                (get_u8(obj, "src", pc)? << 4) | 10,
                get_i16(obj, "off", pc)?,
                0,
            ),
            "ja" => (0x05, 0, get_i16(obj, "off", pc)?, 0),
            "exit" => (0x95, 0, 0, 0),
            "branch" => {
                let cond = get_str(obj, "cond", pc)?;
                let code = match cond {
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
                    get_u8(obj, "dst", pc)?,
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
fn get_str<'a>(o: &'a BTreeMap<String, Json>, k: &str, pc: usize) -> Result<&'a str, VerifyError> {
    match o.get(k) {
        Some(Json::String(s)) => Ok(s),
        _ => Err(VerifyError::at(pc, format!("{k} must be a string"))),
    }
}
fn get_num(o: &BTreeMap<String, Json>, k: &str, pc: usize) -> Result<i64, VerifyError> {
    match o.get(k) {
        Some(Json::Number(n)) => Ok(*n),
        _ => Err(VerifyError::at(pc, format!("{k} must be an integer"))),
    }
}
fn get_i32(o: &BTreeMap<String, Json>, k: &str, pc: usize) -> Result<i32, VerifyError> {
    i32::try_from(get_num(o, k, pc)?)
        .map_err(|_| VerifyError::at(pc, format!("{k} is outside i32 range")))
}
fn get_i16(o: &BTreeMap<String, Json>, k: &str, pc: usize) -> Result<i16, VerifyError> {
    i16::try_from(get_num(o, k, pc)?)
        .map_err(|_| VerifyError::at(pc, format!("{k} is outside i16 range")))
}
fn get_u8(o: &BTreeMap<String, Json>, k: &str, pc: usize) -> Result<u8, VerifyError> {
    u8::try_from(get_num(o, k, pc)?)
        .map_err(|_| VerifyError::at(pc, format!("{k} is outside u8 range")))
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
    b: &'a [u8],
    p: usize,
}
impl<'a> JsonParser<'a> {
    fn new(s: &'a str) -> Self {
        Self {
            b: s.as_bytes(),
            p: 0,
        }
    }
    fn ws(&mut self) {
        while self.b.get(self.p).is_some_and(u8::is_ascii_whitespace) {
            self.p += 1;
        }
    }
    fn parse(mut self) -> Result<Json, VerifyError> {
        let v = self.value()?;
        self.ws();
        if self.p != self.b.len() {
            return Err(VerifyError::global("trailing JSON data"));
        }
        Ok(v)
    }
    fn value(&mut self) -> Result<Json, VerifyError> {
        self.ws();
        match self.b.get(self.p) {
            Some(b'[') => self.array(),
            Some(b'{') => self.object(),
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
    fn literal(&mut self, s: &[u8]) -> Result<(), VerifyError> {
        if self.b.get(self.p..self.p + s.len()) == Some(s) {
            self.p += s.len();
            Ok(())
        } else {
            Err(VerifyError::global("invalid JSON literal"))
        }
    }
    fn array(&mut self) -> Result<Json, VerifyError> {
        self.p += 1;
        let mut a = Vec::new();
        self.ws();
        if self.b.get(self.p) == Some(&b']') {
            self.p += 1;
            return Ok(Json::Array(a));
        }
        loop {
            a.push(self.value()?);
            self.ws();
            match self.b.get(self.p) {
                Some(b',') => self.p += 1,
                Some(b']') => {
                    self.p += 1;
                    break;
                }
                _ => return Err(VerifyError::global("invalid JSON array")),
            }
        }
        Ok(Json::Array(a))
    }
    fn object(&mut self) -> Result<Json, VerifyError> {
        self.p += 1;
        let mut m = BTreeMap::new();
        self.ws();
        if self.b.get(self.p) == Some(&b'}') {
            self.p += 1;
            return Ok(Json::Object(m));
        }
        loop {
            self.ws();
            let k = self.string()?;
            self.ws();
            if self.b.get(self.p) != Some(&b':') {
                return Err(VerifyError::global("invalid JSON object"));
            }
            self.p += 1;
            let v = self.value()?;
            if m.insert(k, v).is_some() {
                return Err(VerifyError::global("duplicate JSON object key"));
            }
            self.ws();
            match self.b.get(self.p) {
                Some(b',') => self.p += 1,
                Some(b'}') => {
                    self.p += 1;
                    break;
                }
                _ => return Err(VerifyError::global("invalid JSON object")),
            }
        }
        Ok(Json::Object(m))
    }
    fn string(&mut self) -> Result<String, VerifyError> {
        if self.b.get(self.p) != Some(&b'"') {
            return Err(VerifyError::global("expected JSON string"));
        }
        self.p += 1;
        let start = self.p;
        while let Some(c) = self.b.get(self.p) {
            if *c == b'"' {
                let s = std::str::from_utf8(&self.b[start..self.p])
                    .map_err(|_| VerifyError::global("invalid UTF-8 string"))?;
                if s.contains('\\') {
                    return Err(VerifyError::global("escaped JSON strings are unsupported"));
                }
                self.p += 1;
                return Ok(s.to_string());
            }
            if *c == b'\\' || *c < 0x20 {
                return Err(VerifyError::global(
                    "escaped or control character in JSON string",
                ));
            }
            self.p += 1;
        }
        Err(VerifyError::global("unterminated JSON string"))
    }
    fn number(&mut self) -> Result<Json, VerifyError> {
        let start = self.p;
        if self.b.get(self.p) == Some(&b'-') {
            self.p += 1;
        }
        while self.b.get(self.p).is_some_and(u8::is_ascii_digit) {
            self.p += 1;
        }
        let s = std::str::from_utf8(&self.b[start..self.p]).unwrap_or("");
        let n = s
            .parse()
            .map_err(|_| VerifyError::global("JSON number must be a signed integer"))?;
        Ok(Json::Number(n))
    }
}
