use crate::parser::{CharSet, Expr};
use crate::{DfaEstimate, NfaEstimate};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

const MAX_NFA_STATES: usize = 50_000;
const MAX_PARTITION_BOUNDARIES: usize = 200_000;
const MAX_SYMBOL_PARTITION_WORK: usize = 5_000_000;
const MAX_DFA_WORK: usize = 20_000_000;

#[derive(Default)]
struct State {
    epsilon: Vec<usize>,
}

struct LabeledEdge {
    from: usize,
    to: usize,
    ranges: Vec<(u32, u32)>,
}

struct Nfa {
    states: Vec<State>,
    edges: Vec<LabeledEdge>,
    start: usize,
    transitions: usize,
}

#[derive(Clone, Copy)]
struct Fragment {
    start: usize,
    end: usize,
}

struct Builder {
    nfa: Nfa,
}

impl Builder {
    fn new() -> Self {
        Self {
            nfa: Nfa {
                states: Vec::new(),
                edges: Vec::new(),
                start: 0,
                transitions: 0,
            },
        }
    }

    fn state(&mut self) -> Result<usize, String> {
        if self.nfa.states.len() >= MAX_NFA_STATES {
            return Err(format!(
                "Thompson NFA construction exceeded the limit of {MAX_NFA_STATES} states"
            ));
        }
        let id = self.nfa.states.len();
        self.nfa.states.push(State::default());
        Ok(id)
    }

    fn epsilon(&mut self, from: usize, to: usize) {
        self.nfa.states[from].epsilon.push(to);
        self.nfa.transitions += 1;
    }

    fn labeled(&mut self, from: usize, to: usize, set: &CharSet) {
        self.nfa.edges.push(LabeledEdge {
            from,
            to,
            ranges: set.ranges.clone(),
        });
        self.nfa.transitions += 1;
    }

    fn empty(&mut self) -> Result<Fragment, String> {
        let start = self.state()?;
        let end = self.state()?;
        self.epsilon(start, end);
        Ok(Fragment { start, end })
    }

    fn optional(&mut self, expression: &Expr) -> Result<Fragment, String> {
        let start = self.state()?;
        let end = self.state()?;
        let inner = self.compile(expression)?;
        self.epsilon(start, inner.start);
        self.epsilon(start, end);
        self.epsilon(inner.end, end);
        Ok(Fragment { start, end })
    }

    fn star(&mut self, expression: &Expr) -> Result<Fragment, String> {
        let start = self.state()?;
        let end = self.state()?;
        let inner = self.compile(expression)?;
        self.epsilon(start, inner.start);
        self.epsilon(start, end);
        self.epsilon(inner.end, inner.start);
        self.epsilon(inner.end, end);
        Ok(Fragment { start, end })
    }

    fn concatenate(&mut self, fragments: Vec<Fragment>) -> Result<Fragment, String> {
        let mut fragments = fragments.into_iter();
        let Some(mut combined) = fragments.next() else {
            return self.empty();
        };
        for fragment in fragments {
            self.epsilon(combined.end, fragment.start);
            combined.end = fragment.end;
        }
        Ok(combined)
    }

    fn compile(&mut self, expression: &Expr) -> Result<Fragment, String> {
        match expression {
            Expr::Empty => self.empty(),
            Expr::Set(set) => {
                let start = self.state()?;
                let end = self.state()?;
                self.labeled(start, end, set);
                Ok(Fragment { start, end })
            }
            Expr::Concat(parts) => {
                let mut fragments = Vec::with_capacity(parts.len());
                for part in parts {
                    fragments.push(self.compile(part)?);
                }
                self.concatenate(fragments)
            }
            Expr::Alt(alternatives) => {
                let start = self.state()?;
                let end = self.state()?;
                for alternative in alternatives {
                    let fragment = self.compile(alternative)?;
                    self.epsilon(start, fragment.start);
                    self.epsilon(fragment.end, end);
                }
                Ok(Fragment { start, end })
            }
            Expr::Repeat(expression, minimum, maximum) => {
                let mut fragments = Vec::new();
                for _ in 0..*minimum {
                    fragments.push(self.compile(expression)?);
                }
                if let Some(maximum) = maximum {
                    for _ in *minimum..*maximum {
                        fragments.push(self.optional(expression)?);
                    }
                } else {
                    fragments.push(self.star(expression)?);
                }
                self.concatenate(fragments)
            }
        }
    }

    fn build(mut self, expression: &Expr) -> Result<Nfa, String> {
        let fragment = self.compile(expression)?;
        self.nfa.start = fragment.start;
        Ok(self.nfa)
    }
}

#[derive(Default)]
struct SymbolEvent {
    add: Vec<usize>,
    remove: Vec<usize>,
}

fn symbolic_alphabet(edges: &[LabeledEdge]) -> Result<Vec<Vec<usize>>, String> {
    let mut events = BTreeMap::<u32, SymbolEvent>::new();
    let mut boundary_count = 0usize;
    for (edge_id, edge) in edges.iter().enumerate() {
        for &(start, end) in &edge.ranges {
            boundary_count = boundary_count.saturating_add(2);
            if boundary_count > MAX_PARTITION_BOUNDARIES {
                return Err(format!(
                    "character partitioning exceeded the boundary limit of {MAX_PARTITION_BOUNDARIES}"
                ));
            }
            events.entry(start).or_default().add.push(edge_id);
            events
                .entry(end.saturating_add(1))
                .or_default()
                .remove
                .push(edge_id);
        }
    }
    for boundary in [0, 0xD800, 0xE000, 0x110000] {
        events.entry(boundary).or_default();
    }

    let boundaries: Vec<(u32, SymbolEvent)> = events.into_iter().collect();
    let mut active = BTreeSet::new();
    let mut signatures = BTreeSet::<Vec<usize>>::new();
    let mut work = 0usize;
    for index in 0..boundaries.len().saturating_sub(1) {
        let (start, event) = &boundaries[index];
        for edge_id in &event.remove {
            active.remove(edge_id);
        }
        for edge_id in &event.add {
            active.insert(*edge_id);
        }
        let end = boundaries[index + 1].0;
        let has_scalar = *start < end && (*start < 0xD800 || *start >= 0xE000);
        if !has_scalar {
            continue;
        }
        work = work.saturating_add(active.len());
        if work > MAX_SYMBOL_PARTITION_WORK {
            return Err(format!(
                "character partitioning exceeded the work limit of {MAX_SYMBOL_PARTITION_WORK}"
            ));
        }
        signatures.insert(active.iter().copied().collect());
    }
    Ok(signatures.into_iter().collect())
}

fn next_generation(marks: &mut [usize], generation: &mut usize) -> usize {
    if *generation == usize::MAX {
        marks.fill(0);
        *generation = 1;
    } else {
        *generation += 1;
    }
    *generation
}

fn epsilon_closure(
    seeds: &[usize],
    nfa: &Nfa,
    marks: &mut [usize],
    generation: &mut usize,
    work: &mut usize,
) -> Result<Vec<usize>, ()> {
    let current = next_generation(marks, generation);
    let mut stack = Vec::new();
    let mut closure = Vec::new();
    for &seed in seeds {
        if marks[seed] != current {
            marks[seed] = current;
            stack.push(seed);
            closure.push(seed);
        }
    }
    while let Some(state) = stack.pop() {
        for &destination in &nfa.states[state].epsilon {
            *work = work.saturating_add(1);
            if *work > MAX_DFA_WORK {
                return Err(());
            }
            if marks[destination] != current {
                marks[destination] = current;
                stack.push(destination);
                closure.push(destination);
            }
        }
    }
    closure.sort_unstable();
    Ok(closure)
}

fn dfa_estimate(nfa: &Nfa, state_cap: usize) -> Result<DfaEstimate, String> {
    let alphabet = symbolic_alphabet(&nfa.edges)?;
    let mut closure_marks = vec![0; nfa.states.len()];
    let mut closure_generation = 0;
    let mut work_steps = 0usize;
    let start = epsilon_closure(
        &[nfa.start],
        nfa,
        &mut closure_marks,
        &mut closure_generation,
        &mut work_steps,
    )
    .map_err(|()| format!("subset expansion exceeded the work limit of {MAX_DFA_WORK}"))?;

    let mut subsets = vec![start.clone()];
    let mut indices = HashMap::from([(start, 0usize)]);
    let mut pending = VecDeque::from([0usize]);
    let mut membership_marks = vec![0; nfa.states.len()];
    let mut membership_generation = 0;
    let mut destination_marks = vec![0; nfa.states.len()];
    let mut destination_generation = 0;

    while let Some(subset_index) = pending.pop_front() {
        let subset = &subsets[subset_index];
        if subset.is_empty() {
            continue;
        }
        let membership = next_generation(&mut membership_marks, &mut membership_generation);
        for &state in subset {
            membership_marks[state] = membership;
        }

        for signature in &alphabet {
            let destination_generation =
                next_generation(&mut destination_marks, &mut destination_generation);
            let mut seeds = Vec::new();
            for &edge_id in signature {
                work_steps = work_steps.saturating_add(1);
                if work_steps > MAX_DFA_WORK {
                    return Ok(DfaEstimate::work_limited(
                        subsets.len(),
                        state_cap,
                        alphabet.len(),
                        work_steps,
                    ));
                }
                let edge = &nfa.edges[edge_id];
                if membership_marks[edge.from] == membership
                    && destination_marks[edge.to] != destination_generation
                {
                    destination_marks[edge.to] = destination_generation;
                    seeds.push(edge.to);
                }
            }

            let destination = match epsilon_closure(
                &seeds,
                nfa,
                &mut closure_marks,
                &mut closure_generation,
                &mut work_steps,
            ) {
                Ok(destination) => destination,
                Err(()) => {
                    return Ok(DfaEstimate::work_limited(
                        subsets.len(),
                        state_cap,
                        alphabet.len(),
                        work_steps,
                    ))
                }
            };
            if indices.contains_key(&destination) {
                continue;
            }
            if subsets.len() == state_cap {
                return Ok(DfaEstimate::cap_limited(
                    subsets.len(),
                    state_cap,
                    alphabet.len(),
                    work_steps,
                ));
            }
            let new_index = subsets.len();
            indices.insert(destination.clone(), new_index);
            subsets.push(destination);
            pending.push_back(new_index);
        }
    }

    Ok(DfaEstimate::complete(
        subsets.len(),
        state_cap,
        alphabet.len(),
        work_steps,
    ))
}

pub(crate) fn analyze(
    expression: &Expr,
    state_cap: usize,
) -> Result<(NfaEstimate, Result<DfaEstimate, String>), String> {
    let nfa = Builder::new().build(expression)?;
    let nfa_estimate = NfaEstimate {
        states: nfa.states.len(),
        transitions: nfa.transitions,
    };
    Ok((nfa_estimate, dfa_estimate(&nfa, state_cap)))
}
