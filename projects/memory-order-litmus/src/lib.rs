use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Order {
    Relaxed,
    SeqCst,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Instruction {
    Load {
        dst: String,
        addr: String,
        order: Order,
    },
    Store {
        addr: String,
        value: i64,
        order: Order,
    },
    Fence(Order),
    FetchAdd {
        addr: String,
        value: i64,
        dst: String,
        order: Order,
    },
}

#[derive(Clone, Debug)]
pub struct Program {
    pub name: String,
    pub initial: BTreeMap<String, i64>,
    pub threads: Vec<Vec<Instruction>>,
    pub forbidden: Vec<BTreeMap<String, i64>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Model {
    Tso,
    Sc,
}

#[derive(Clone, Debug)]
pub struct Limits {
    pub max_states: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_states: 100_000,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Step {
    pub thread: usize,
    pub action: String,
}
#[derive(Clone, Debug)]
pub struct Outcome {
    pub registers: Vec<BTreeMap<String, i64>>,
    pub memory: BTreeMap<String, i64>,
    pub forbidden: bool,
    pub witness: Vec<Step>,
}
#[derive(Clone, Debug)]
pub struct Exploration {
    pub outcomes: Vec<Outcome>,
    pub states: usize,
}

#[derive(Debug)]
pub enum Error {
    Invalid(String),
    StateLimit(usize),
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(s) => write!(f, "{s}"),
            Self::StateLimit(n) => write!(f, "state limit exceeded ({n})"),
        }
    }
}
impl std::error::Error for Error {}

#[derive(Clone, Debug, Eq, PartialEq)]
struct State {
    pc: Vec<usize>,
    memory: BTreeMap<String, i64>,
    buffers: Vec<Vec<(String, i64)>>,
    regs: Vec<BTreeMap<String, i64>>,
    trace: Vec<Step>,
}

pub fn explore(program: &Program, model: Model, limits: &Limits) -> Result<Exploration, Error> {
    if program.threads.is_empty() {
        return Err(Error::Invalid(
            "program must contain at least one thread".into(),
        ));
    }
    let mut initial = State {
        pc: vec![0; program.threads.len()],
        memory: program.initial.clone(),
        buffers: vec![Vec::new(); program.threads.len()],
        regs: vec![BTreeMap::new(); program.threads.len()],
        trace: Vec::new(),
    };
    for thread in &program.threads {
        for ins in thread {
            let addr = match ins {
                Instruction::Load { addr, .. }
                | Instruction::Store { addr, .. }
                | Instruction::FetchAdd { addr, .. } => Some(addr),
                Instruction::Fence(_) => None,
            };
            if let Some(a) = addr {
                if !initial.memory.contains_key(a) {
                    initial.memory.insert(a.clone(), 0);
                }
            }
        }
    }
    let mut queue = VecDeque::from([initial]);
    let mut seen = BTreeSet::new();
    let mut finals = BTreeMap::<String, Outcome>::new();
    while let Some(state) = queue.pop_front() {
        let key = state_key(&state);
        if !seen.insert(key) {
            continue;
        }
        if seen.len() > limits.max_states {
            return Err(Error::StateLimit(limits.max_states));
        }
        let finished = state
            .pc
            .iter()
            .enumerate()
            .all(|(t, p)| *p == program.threads[t].len() && state.buffers[t].is_empty());
        if finished {
            let forbidden = program.forbidden.iter().any(|expected| {
                expected
                    .iter()
                    .all(|(key, value)| outcome_value(&state, key) == Some(*value))
            });
            let signature = format!("{:?}|{:?}", state.regs, state.memory);
            finals.entry(signature).or_insert(Outcome {
                registers: state.regs,
                memory: state.memory,
                forbidden,
                witness: state.trace,
            });
            continue;
        }
        for t in 0..program.threads.len() {
            if !state.buffers[t].is_empty() {
                let mut next = state.clone();
                let (a, v) = next.buffers[t].remove(0);
                next.memory.insert(a.clone(), v);
                next.trace.push(Step {
                    thread: t,
                    action: format!("flush {a}={v}"),
                });
                queue.push_back(next);
            }
            let pc = state.pc[t];
            if pc >= program.threads[t].len() {
                continue;
            }
            let ins = &program.threads[t][pc];
            if model == Model::Sc && !state.buffers[t].is_empty() {
                continue;
            }
            if model == Model::Sc && ins_order(ins) == Some(Order::Relaxed) { /* SC model still gives interleaving semantics. */
            }
            let mut next = state.clone();
            next.pc[t] += 1;
            match ins {
                Instruction::Load { dst, addr, .. } => {
                    let value = next.buffers[t]
                        .iter()
                        .rev()
                        .find(|(a, _)| a == addr)
                        .map(|(_, v)| *v)
                        .unwrap_or_else(|| *next.memory.get(addr).unwrap_or(&0));
                    next.regs[t].insert(dst.clone(), value);
                    next.trace.push(Step {
                        thread: t,
                        action: format!("load {dst}={addr} -> {value}"),
                    });
                }
                Instruction::Store { addr, value, order } => {
                    if model == Model::Sc || *order == Order::SeqCst {
                        next.memory.insert(addr.clone(), *value);
                    } else {
                        next.buffers[t].push((addr.clone(), *value));
                    }
                    next.trace.push(Step {
                        thread: t,
                        action: format!("store {addr}={value}"),
                    });
                }
                Instruction::Fence(_) => {
                    if !next.buffers[t].is_empty() {
                        continue;
                    }
                    next.trace.push(Step {
                        thread: t,
                        action: "fence".into(),
                    });
                }
                Instruction::FetchAdd {
                    addr, value, dst, ..
                } => {
                    if !next.buffers[t].is_empty() {
                        continue;
                    }
                    let old = *next.memory.get(addr).unwrap_or(&0);
                    next.memory.insert(addr.clone(), old + value);
                    next.regs[t].insert(dst.clone(), old);
                    next.trace.push(Step {
                        thread: t,
                        action: format!("fetch_add {addr} by {value} -> {old}"),
                    });
                }
            }
            queue.push_back(next);
        }
    }
    let mut outcomes: Vec<_> = finals.into_values().collect();
    outcomes.sort_by_key(|o| format!("{:?}|{:?}", o.registers, o.memory));
    Ok(Exploration {
        outcomes,
        states: seen.len(),
    })
}

fn ins_order(i: &Instruction) -> Option<Order> {
    match i {
        Instruction::Load { order, .. }
        | Instruction::Store { order, .. }
        | Instruction::Fence(order)
        | Instruction::FetchAdd { order, .. } => Some(*order),
    }
}
fn state_key(s: &State) -> String {
    format!(
        "{:?}|{:?}|{:?}|{:?}|{:?}",
        s.pc,
        s.memory,
        s.buffers,
        s.regs,
        s.trace
            .iter()
            .map(|x| (&x.thread, &x.action))
            .collect::<Vec<_>>()
    )
}

pub fn parse(source: &str) -> Result<Program, Error> {
    let mut name = "inline".to_string();
    let mut initial = BTreeMap::new();
    let mut threads: Vec<Vec<Instruction>> = Vec::new();
    let mut forbidden = Vec::new();
    let mut current = None;
    for (line_no, raw) in source.lines().enumerate() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let words: Vec<_> = line.split_whitespace().collect();
        let fail = || Error::Invalid(format!("line {}: invalid instruction", line_no + 1));
        match words.as_slice() {
            ["program", n] => name = (*n).into(),
            ["init", a, v] => {
                initial.insert((*a).into(), v.parse().map_err(|_| fail())?);
            }
            ["forbidden", parts @ ..] if !parts.is_empty() => {
                let mut expected = BTreeMap::new();
                for part in parts {
                    let (key, value) = part.split_once('=').ok_or_else(fail)?;
                    if key.is_empty()
                        || expected
                            .insert(key.into(), value.parse().map_err(|_| fail())?)
                            .is_some()
                    {
                        return Err(fail());
                    }
                }
                forbidden.push(expected);
            }
            ["thread"] => {
                threads.push(Vec::new());
                current = Some(threads.len() - 1);
            }
            ["load", dst, "=", addr, ord] => threads
                .get_mut(current.ok_or_else(fail)?)
                .ok_or_else(fail)?
                .push(Instruction::Load {
                    dst: (*dst).into(),
                    addr: (*addr).into(),
                    order: parse_order(ord).ok_or_else(fail)?,
                }),
            ["store", addr, "=", v, ord] => threads
                .get_mut(current.ok_or_else(fail)?)
                .ok_or_else(fail)?
                .push(Instruction::Store {
                    addr: (*addr).into(),
                    value: v.parse().map_err(|_| fail())?,
                    order: parse_order(ord).ok_or_else(fail)?,
                }),
            ["fence", ord] => threads
                .get_mut(current.ok_or_else(fail)?)
                .ok_or_else(fail)?
                .push(Instruction::Fence(parse_order(ord).ok_or_else(fail)?)),
            ["fetch_add", dst, "=", addr, "+", v, ord] => threads
                .get_mut(current.ok_or_else(fail)?)
                .ok_or_else(fail)?
                .push(Instruction::FetchAdd {
                    addr: (*addr).into(),
                    value: v.parse().map_err(|_| fail())?,
                    dst: (*dst).into(),
                    order: parse_order(ord).ok_or_else(fail)?,
                }),
            _ => return Err(fail()),
        }
    }
    if threads.is_empty() {
        return Err(Error::Invalid("program has no threads".into()));
    }
    Ok(Program {
        name,
        initial,
        threads,
        forbidden,
    })
}
fn parse_order(s: &str) -> Option<Order> {
    match s {
        "relaxed" => Some(Order::Relaxed),
        "sc" => Some(Order::SeqCst),
        _ => None,
    }
}

fn outcome_value(state: &State, key: &str) -> Option<i64> {
    if let Some((thread, register)) = key.strip_prefix('t').and_then(|s| s.split_once('.')) {
        state
            .regs
            .get(thread.parse::<usize>().ok()?)?
            .get(register)
            .copied()
    } else {
        state.memory.get(key).copied()
    }
}
pub fn report(program: &Program, model: Model, result: &Exploration) -> String {
    let mut out = format!(
        "program={} model={:?} states={} outcomes={} forbidden={}\n",
        program.name,
        model,
        result.states,
        result.outcomes.len(),
        result.outcomes.iter().filter(|o| o.forbidden).count()
    );
    for o in &result.outcomes {
        out.push_str(&format!(
            "outcome classification={} registers={:?} memory={:?}\n",
            if o.forbidden { "FORBIDDEN" } else { "allowed" },
            o.registers,
            o.memory
        ));
        for s in &o.witness {
            out.push_str(&format!("  t{} {}\n", s.thread, s.action));
        }
    }
    out
}
