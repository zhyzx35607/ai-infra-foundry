use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Order { Relaxed, SeqCst }

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Instruction {
    Load { dst: String, addr: String, order: Order },
    Store { addr: String, value: i64, order: Order },
    Fence(Order),
    FetchAdd { addr: String, value: i64, dst: String, order: Order },
}

#[derive(Clone, Debug)]
pub struct Program { pub name: String, pub initial: BTreeMap<String, i64>, pub threads: Vec<Vec<Instruction>>, pub forbidden: Vec<BTreeMap<String, i64>> }

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Model { Tso, Sc }

#[derive(Clone, Debug)]
pub struct Limits { pub max_states: usize }
impl Default for Limits { fn default() -> Self { Self { max_states: 100_000 } } }

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Step { pub thread: usize, pub action: String }
#[derive(Clone, Debug)]
pub struct Outcome { pub registers: Vec<BTreeMap<String, i64>>, pub memory: BTreeMap<String, i64>, pub forbidden: bool, pub witness: Vec<Step> }
#[derive(Clone, Debug)]
pub struct Exploration { pub outcomes: Vec<Outcome>, pub states: usize }

#[derive(Debug)]
pub enum Error { Invalid(String), StateLimit(usize) }
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self { Self::Invalid(s) => write!(f, "{s}"), Self::StateLimit(n) => write!(f, "state limit exceeded ({n})") }
    }
}
impl std::error::Error for Error {}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
struct StateKey { pc: Vec<usize>, memory: Vec<(String, i64)>, buffers: Vec<Vec<(String, i64)>>, regs: Vec<Vec<(String, i64)>> }

#[derive(Clone, Debug)]
struct State { pc: Vec<usize>, memory: BTreeMap<String, i64>, buffers: Vec<Vec<(String, i64)>>, regs: Vec<BTreeMap<String, i64>>, trace: Vec<Step> }

impl State {
    fn key(&self) -> StateKey {
        StateKey {
            pc: self.pc.clone(), memory: self.memory.iter().map(|(a, v)| (a.clone(), *v)).collect(),
            buffers: self.buffers.clone(),
            regs: self.regs.iter().map(|r| r.iter().map(|(a, v)| (a.clone(), *v)).collect()).collect(),
        }
    }
}

pub fn explore(program: &Program, model: Model, limits: &Limits) -> Result<Exploration, Error> {
    if program.threads.is_empty() { return Err(Error::Invalid("program must contain at least one thread".into())); }
    if limits.max_states == 0 { return Err(Error::StateLimit(0)); }
    let mut memory = program.initial.clone();
    for thread in &program.threads {
        for instruction in thread {
            if let Some(address) = instruction_address(instruction) { memory.entry(address.to_owned()).or_insert(0); }
        }
    }
    let initial = State {
        pc: vec![0; program.threads.len()], memory,
        buffers: vec![Vec::new(); program.threads.len()], regs: vec![BTreeMap::new(); program.threads.len()], trace: Vec::new(),
    };
    let mut queue = VecDeque::from([initial]);
    let mut seen = BTreeSet::new();
    let mut finals = BTreeMap::<(Vec<Vec<(String, i64)>>, Vec<(String, i64)>), Outcome>::new();
    while let Some(state) = queue.pop_front() {
        if !seen.insert(state.key()) { continue; }
        if seen.len() > limits.max_states { return Err(Error::StateLimit(limits.max_states)); }
        let finished = state.pc.iter().enumerate().all(|(t, pc)| *pc == program.threads[t].len() && state.buffers[t].is_empty());
        if finished {
            let registers = state.regs.iter().map(|r| r.iter().map(|(a, v)| (a.clone(), *v)).collect()).collect::<Vec<Vec<(String, i64)>>>();
            let memory = state.memory.iter().map(|(a, v)| (a.clone(), *v)).collect::<Vec<_>>();
            let forbidden = program.forbidden.iter().any(|predicate| predicate.iter().all(|(key, value)| outcome_value(&state, key) == Some(*value)));
            finals.entry((registers, memory)).or_insert(Outcome { registers: state.regs, memory: state.memory, forbidden, witness: state.trace });
            continue;
        }
        for thread in 0..program.threads.len() {
            if !state.buffers[thread].is_empty() {
                let mut next = state.clone();
                let (address, value) = next.buffers[thread].remove(0);
                next.memory.insert(address.clone(), value);
                next.trace.push(Step { thread, action: format!("flush {address}={value}") });
                queue.push_back(next);
            }
            let pc = state.pc[thread];
            if pc >= program.threads[thread].len() { continue; }
            let instruction = &program.threads[thread][pc];
            if model == Model::Sc && !state.buffers[thread].is_empty() { continue; }
            if model == Model::Tso && tso_blocked(instruction, &state.buffers[thread]) { continue; }
            let mut next = state.clone();
            next.pc[thread] += 1;
            match instruction {
                Instruction::Load { dst, addr, .. } => {
                    let value = next.buffers[thread].iter().rev().find(|(a, _)| a == addr).map(|(_, v)| *v).unwrap_or_else(|| *next.memory.get(addr).unwrap_or(&0));
                    next.regs[thread].insert(dst.clone(), value);
                    next.trace.push(Step { thread, action: format!("load {dst}={addr} -> {value}") });
                }
                Instruction::Store { addr, value, order } => {
                    if model == Model::Sc || *order == Order::SeqCst { next.memory.insert(addr.clone(), *value); }
                    else { next.buffers[thread].push((addr.clone(), *value)); }
                    next.trace.push(Step { thread, action: format!("store {addr}={value}") });
                }
                Instruction::Fence(_) => next.trace.push(Step { thread, action: "fence".into() }),
                Instruction::FetchAdd { addr, value, dst, .. } => {
                    let old = *next.memory.get(addr).unwrap_or(&0);
                    let updated = old.checked_add(*value).ok_or_else(|| Error::Invalid("fetch_add integer overflow".into()))?;
                    next.memory.insert(addr.clone(), updated);
                    next.regs[thread].insert(dst.clone(), old);
                    next.trace.push(Step { thread, action: format!("fetch_add {addr} by {value} -> {old}") });
                }
            }
            queue.push_back(next);
        }
    }
    let outcomes = finals.into_values().collect();
    Ok(Exploration { outcomes, states: seen.len() })
}

fn instruction_address(instruction: &Instruction) -> Option<&str> {
    match instruction { Instruction::Load { addr, .. } | Instruction::Store { addr, .. } | Instruction::FetchAdd { addr, .. } => Some(addr), Instruction::Fence(_) => None }
}

fn tso_blocked(instruction: &Instruction, buffer: &[(String, i64)]) -> bool {
    match instruction {
        Instruction::Fence(_) | Instruction::FetchAdd { .. } => !buffer.is_empty(),
        Instruction::Store { order: Order::SeqCst, .. } => !buffer.is_empty(),
        _ => false,
    }
}

fn outcome_value(state: &State, key: &str) -> Option<i64> {
    if let Some((thread, register)) = key.strip_prefix('t').and_then(|rest| rest.split_once('.')) {
        state.regs.get(thread.parse::<usize>().ok()?)?.get(register).copied()
    } else {
        state.memory.get(key).copied()
    }
}

pub fn parse(source: &str) -> Result<Program, Error> {
    let mut name = "inline".to_string();
    let mut initial = BTreeMap::new();
    let mut threads: Vec<Vec<Instruction>> = Vec::new();
    let mut forbidden = Vec::new();
    let mut current = None;
    for (line_no, raw) in source.lines().enumerate() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() { continue; }
        let words: Vec<_> = line.split_whitespace().collect();
        let fail = || Error::Invalid(format!("line {}: invalid instruction", line_no + 1));
        match words.as_slice() {
            ["program", n] => name = (*n).into(),
            ["init", addr, value] => { initial.insert((*addr).into(), value.parse().map_err(|_| fail())?); }
            ["forbidden", predicates @ ..] if !predicates.is_empty() => {
                let mut predicate = BTreeMap::new();
                for item in predicates {
                    let (key, value) = item.split_once('=').ok_or_else(fail)?;
                    if key.is_empty() || predicate.insert(key.to_owned(), value.parse().map_err(|_| fail())?).is_some() { return Err(fail()); }
                }
                forbidden.push(predicate);
            }
            ["thread"] => { threads.push(Vec::new()); current = Some(threads.len() - 1); }
            ["load", dst, "=", addr, order] => threads.get_mut(current.ok_or_else(fail)?).ok_or_else(fail)?.push(Instruction::Load { dst: (*dst).into(), addr: (*addr).into(), order: parse_order(order).ok_or_else(fail)? }),
            ["store", addr, "=", value, order] => threads.get_mut(current.ok_or_else(fail)?).ok_or_else(fail)?.push(Instruction::Store { addr: (*addr).into(), value: value.parse().map_err(|_| fail())?, order: parse_order(order).ok_or_else(fail)? }),
            ["fence", order] => threads.get_mut(current.ok_or_else(fail)?).ok_or_else(fail)?.push(Instruction::Fence(parse_order(order).ok_or_else(fail)?)),
            ["fetch_add", dst, "=", addr, "+", value, order] => threads.get_mut(current.ok_or_else(fail)?).ok_or_else(fail)?.push(Instruction::FetchAdd { dst: (*dst).into(), addr: (*addr).into(), value: value.parse().map_err(|_| fail())?, order: parse_order(order).ok_or_else(fail)? }),
            _ => return Err(fail()),
        }
    }
    if threads.is_empty() { return Err(Error::Invalid("program has no threads".into())); }
    Ok(Program { name, initial, threads, forbidden })
}

fn parse_order(value: &str) -> Option<Order> { match value { "relaxed" => Some(Order::Relaxed), "sc" => Some(Order::SeqCst), _ => None } }

pub fn report(program: &Program, model: Model, result: &Exploration) -> String {
    let model_name = match model { Model::Tso => "tso", Model::Sc => "sc" };
    let forbidden_count = result.outcomes.iter().filter(|outcome| outcome.forbidden).count();
    let mut output = format!("program={} model={} states={} outcomes={} forbidden={}\n", program.name, model_name, result.states, result.outcomes.len(), forbidden_count);
    for outcome in &result.outcomes {
        output.push_str(&format!("outcome classification={} registers={:?} memory={:?}\n", if outcome.forbidden { "FORBIDDEN" } else { "allowed" }, outcome.registers, outcome.memory));
        for step in &outcome.witness { output.push_str(&format!("  t{} {}\n", step.thread, step.action)); }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_fixture(name: &str) -> Program {
        parse(&std::fs::read_to_string(format!("fixtures/{name}.litmus")).unwrap()).unwrap()
    }

    fn register_pairs(outcome: &Outcome) -> (i64, i64) {
        (*outcome.registers[0].values().next().unwrap(), *outcome.registers[1].values().next().unwrap())
    }

    #[test]
    fn store_buffering_distinguishes_tso_from_sc_with_witnesses() {
        let program = read_fixture("store-buffering");
        let tso = explore(&program, Model::Tso, &Limits::default()).unwrap();
        let sc = explore(&program, Model::Sc, &Limits::default()).unwrap();
        let tso_set: BTreeSet<_> = tso.outcomes.iter().map(register_pairs).collect();
        let sc_set: BTreeSet<_> = sc.outcomes.iter().map(register_pairs).collect();
        assert_eq!(tso_set, BTreeSet::from([(0, 0), (0, 1), (1, 0), (1, 1)]));
        assert_eq!(sc_set, BTreeSet::from([(0, 1), (1, 0), (1, 1)]));
        assert!(tso.outcomes.iter().all(|outcome| !outcome.witness.is_empty()));
    }

    #[test]
    fn message_passing_fence_prevents_stale_data_in_both_models() {
        let program = read_fixture("message-passing");
        let tso = explore(&program, Model::Tso, &Limits::default()).unwrap();
        let sc = explore(&program, Model::Sc, &Limits::default()).unwrap();
        let has_stale = |result: &Exploration| result.outcomes.iter().any(|outcome| outcome.registers[1] == BTreeMap::from([("rdata".into(), 0), ("rflag".into(), 1)]));
        assert!(!has_stale(&tso));
        assert!(!has_stale(&sc));
        assert!(tso.outcomes.iter().all(|outcome| !outcome.witness.is_empty()));
    }

    #[test]
    fn equivalent_states_are_pruned_and_limit_is_enforced() {
        let program = parse("thread\nstore x = 1 relaxed\n").unwrap();
        let result = explore(&program, Model::Tso, &Limits::default()).unwrap();
        assert!(result.states < 8);
        assert!(matches!(explore(&program, Model::Tso, &Limits { max_states: 1 }), Err(Error::StateLimit(1))));
    }
}
