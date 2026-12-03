use std::collections::{HashMap, HashSet};
use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Program {
    pub entry: String,
    pub inputs: Vec<String>,
    pub blocks: Vec<Block>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    pub label: String,
    pub instructions: Vec<Instruction>,
    pub terminator: Terminator,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Instruction {
    pub dst: String,
    pub expr: Expr,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Expr {
    Const(i32),
    Copy(Operand),
    Add(Operand, Operand),
    Sub(Operand, Operand),
    Mul(Operand, Operand),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Operand {
    Var(String),
    Imm(i32),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Terminator {
    Jump(String),
    Branch {
        cond: Operand,
        then_label: String,
        else_label: String,
    },
    Return(Operand),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseError {
    pub line: usize,
    pub message: String,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for ParseError {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidationError(pub String);

impl fmt::Display for ValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ValidationError {}

impl Operand {
    pub fn uses(&self) -> Vec<&str> {
        match self {
            Operand::Var(name) => vec![name],
            Operand::Imm(_) => Vec::new(),
        }
    }
}

impl Expr {
    pub fn uses(&self) -> Vec<&str> {
        match self {
            Expr::Const(_) => Vec::new(),
            Expr::Copy(value) => value.uses(),
            Expr::Add(left, right) | Expr::Sub(left, right) | Expr::Mul(left, right) => {
                let mut names = left.uses();
                names.extend(right.uses());
                names
            }
        }
    }
}

impl Instruction {
    pub fn uses(&self) -> Vec<&str> {
        self.expr.uses()
    }

    pub fn defs(&self) -> Vec<&str> {
        vec![&self.dst]
    }
}

impl Terminator {
    pub fn uses(&self) -> Vec<&str> {
        match self {
            Terminator::Jump(_) => Vec::new(),
            Terminator::Branch { cond, .. } => cond.uses(),
            Terminator::Return(value) => value.uses(),
        }
    }

    pub fn successors(&self) -> Vec<&str> {
        match self {
            Terminator::Jump(label) => vec![label],
            Terminator::Branch {
                then_label,
                else_label,
                ..
            } => vec![then_label, else_label],
            Terminator::Return(_) => Vec::new(),
        }
    }
}

impl Program {
    pub fn block_indices(&self) -> HashMap<&str, usize> {
        self.blocks
            .iter()
            .enumerate()
            .map(|(index, block)| (block.label.as_str(), index))
            .collect()
    }

    pub fn validate(&self) -> Result<(), ValidationError> {
        if self.blocks.is_empty() {
            return Err(ValidationError("program has no basic blocks".into()));
        }
        let mut labels = HashMap::new();
        for (index, block) in self.blocks.iter().enumerate() {
            if !valid_name(&block.label) {
                return Err(ValidationError(format!(
                    "invalid block label {:?}",
                    block.label
                )));
            }
            if labels.insert(block.label.as_str(), index).is_some() {
                return Err(ValidationError(format!(
                    "duplicate block label {}",
                    block.label
                )));
            }
            for instruction in &block.instructions {
                if !valid_name(&instruction.dst) {
                    return Err(ValidationError(format!(
                        "invalid destination variable {:?}",
                        instruction.dst
                    )));
                }
            }
        }
        if !labels.contains_key(self.entry.as_str()) {
            return Err(ValidationError(format!(
                "entry block {} does not exist",
                self.entry
            )));
        }

        let mut input_names = HashSet::new();
        for name in &self.inputs {
            if !valid_name(name) {
                return Err(ValidationError(format!("invalid input variable {name:?}")));
            }
            if !input_names.insert(name.as_str()) {
                return Err(ValidationError(format!("duplicate input variable {name}")));
            }
        }

        for block in &self.blocks {
            for target in block.terminator.successors() {
                if !labels.contains_key(target) {
                    return Err(ValidationError(format!(
                        "block {} branches to missing block {target}",
                        block.label
                    )));
                }
            }
        }

        self.validate_initialization(&labels, &input_names)
    }

    fn validate_initialization(
        &self,
        labels: &HashMap<&str, usize>,
        inputs: &HashSet<&str>,
    ) -> Result<(), ValidationError> {
        let mut all_vars = HashSet::new();
        for name in inputs {
            all_vars.insert((*name).to_string());
        }
        for block in &self.blocks {
            for instruction in &block.instructions {
                all_vars.insert(instruction.dst.clone());
                all_vars.extend(instruction.uses().into_iter().map(str::to_string));
            }
            all_vars.extend(block.terminator.uses().into_iter().map(str::to_string));
        }

        let entry = labels[self.entry.as_str()];
        let mut predecessors = vec![Vec::new(); self.blocks.len()];
        for (source, block) in self.blocks.iter().enumerate() {
            for target in block.terminator.successors() {
                predecessors[labels[target]].push(source);
            }
        }

        let universe = all_vars;
        let mut ins = vec![universe.clone(); self.blocks.len()];
        let mut outs = vec![universe.clone(); self.blocks.len()];
        for index in 0..self.blocks.len() {
            if index == entry {
                ins[index] = inputs.iter().map(|name| (*name).to_string()).collect();
            } else if predecessors[index].is_empty() {
                ins[index].clear();
            }
            outs[index] = transfer_defs(&self.blocks[index], &ins[index]);
        }

        loop {
            let mut changed = false;
            for index in 0..self.blocks.len() {
                let next_in = if index == entry {
                    inputs.iter().map(|name| (*name).to_string()).collect()
                } else if predecessors[index].is_empty() {
                    HashSet::new()
                } else {
                    let mut intersection = outs[predecessors[index][0]].clone();
                    for predecessor in &predecessors[index][1..] {
                        intersection.retain(|name| outs[*predecessor].contains(name));
                    }
                    intersection
                };
                let next_out = transfer_defs(&self.blocks[index], &next_in);
                if next_in != ins[index] || next_out != outs[index] {
                    ins[index] = next_in;
                    outs[index] = next_out;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }

        for (index, block) in self.blocks.iter().enumerate() {
            let mut initialized = ins[index].clone();
            for instruction in &block.instructions {
                check_uses(&instruction.uses(), &initialized, &block.label)?;
                initialized.insert(instruction.dst.clone());
            }
            check_uses(&block.terminator.uses(), &initialized, &block.label)?;
        }
        Ok(())
    }
}

fn transfer_defs(block: &Block, input: &HashSet<String>) -> HashSet<String> {
    let mut output = input.clone();
    output.extend(
        block
            .instructions
            .iter()
            .map(|instruction| instruction.dst.clone()),
    );
    output
}

fn check_uses(
    uses: &[&str],
    initialized: &HashSet<String>,
    block: &str,
) -> Result<(), ValidationError> {
    for name in uses {
        if !initialized.contains(*name) {
            return Err(ValidationError(format!(
                "block {block} reads {name} before it is definitely initialized"
            )));
        }
    }
    Ok(())
}

pub fn parse_program(source: &str) -> Result<Program, ParseError> {
    let mut entry = None;
    let mut inputs = Vec::new();
    let mut current_label: Option<String> = None;
    let mut current_instructions = Vec::new();
    let mut current_terminator: Option<Terminator> = None;
    let mut blocks = Vec::new();

    for (line_index, raw_line) in source.lines().enumerate() {
        let line_number = line_index + 1;
        let line = raw_line.split('#').next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        if let Some(label) = line.strip_suffix(':') {
            if let Some(previous) = current_label.take() {
                let terminator = current_terminator.take().ok_or_else(|| ParseError {
                    line: line_number,
                    message: format!("block {previous} has no terminator"),
                })?;
                blocks.push(Block {
                    label: previous,
                    instructions: std::mem::take(&mut current_instructions),
                    terminator,
                });
            }
            let label = label.trim();
            if !valid_name(label) {
                return Err(parse_error(line_number, "invalid block label"));
            }
            current_label = Some(label.to_string());
            continue;
        }

        if current_label.is_none() {
            if let Some(rest) = line.strip_prefix(".entry ") {
                if entry.is_some() || !valid_name(rest.trim()) {
                    return Err(parse_error(
                        line_number,
                        "invalid or repeated .entry directive",
                    ));
                }
                entry = Some(rest.trim().to_string());
                continue;
            }
            if let Some(rest) = line
                .strip_prefix(".inputs ")
                .or_else(|| line.strip_prefix(".input "))
            {
                for name in split_names(rest) {
                    if !valid_name(name) {
                        return Err(parse_error(line_number, "invalid input variable"));
                    }
                    inputs.push(name.to_string());
                }
                continue;
            }
            return Err(parse_error(
                line_number,
                "expected .entry/.inputs directive or block label",
            ));
        }

        if current_terminator.is_some() {
            return Err(parse_error(
                line_number,
                "instruction appears after block terminator",
            ));
        }
        if let Some((dst, rhs)) = line.split_once('=') {
            let dst = dst.trim();
            if !valid_name(dst) {
                return Err(parse_error(line_number, "invalid destination variable"));
            }
            let tokens = split_words(rhs);
            let expr = parse_expr(&tokens).map_err(|message| parse_error(line_number, &message))?;
            current_instructions.push(Instruction {
                dst: dst.to_string(),
                expr,
            });
        } else {
            let tokens = split_words(line);
            let term =
                parse_terminator(&tokens).map_err(|message| parse_error(line_number, &message))?;
            current_terminator = Some(term);
        }
    }

    if let Some(label) = current_label {
        let terminator = current_terminator.ok_or_else(|| ParseError {
            line: source.lines().count().max(1),
            message: format!("block {label} has no terminator"),
        })?;
        blocks.push(Block {
            label,
            instructions: current_instructions,
            terminator,
        });
    }
    if blocks.is_empty() {
        return Err(parse_error(1, "program has no blocks"));
    }
    let entry = entry.unwrap_or_else(|| blocks[0].label.clone());
    let program = Program {
        entry,
        inputs,
        blocks,
    };
    program
        .validate()
        .map_err(|error| parse_error(1, &error.0))?;
    Ok(program)
}

fn parse_expr(tokens: &[&str]) -> Result<Expr, String> {
    match tokens {
        ["const", value] => Ok(Expr::Const(parse_i32(value)?)),
        ["copy", value] => Ok(Expr::Copy(parse_operand(value)?)),
        ["add", left, right] => Ok(Expr::Add(parse_operand(left)?, parse_operand(right)?)),
        ["sub", left, right] => Ok(Expr::Sub(parse_operand(left)?, parse_operand(right)?)),
        ["mul", left, right] => Ok(Expr::Mul(parse_operand(left)?, parse_operand(right)?)),
        [value] => Ok(Expr::Const(parse_i32(value)?)),
        _ => Err(
            "expected const/copy/add/sub/mul expression with the right number of operands".into(),
        ),
    }
}

fn parse_terminator(tokens: &[&str]) -> Result<Terminator, String> {
    match tokens {
        ["jmp", target] if valid_name(target) => Ok(Terminator::Jump((*target).to_string())),
        ["br", cond, then_label, else_label]
            if valid_name(then_label) && valid_name(else_label) =>
        {
            Ok(Terminator::Branch {
                cond: parse_operand(cond)?,
                then_label: (*then_label).to_string(),
                else_label: (*else_label).to_string(),
            })
        }
        ["ret", value] => Ok(Terminator::Return(parse_operand(value)?)),
        _ => Err("expected `jmp label`, `br condition then else`, or `ret value`".into()),
    }
}

fn parse_operand(token: &str) -> Result<Operand, String> {
    if let Ok(value) = token.parse::<i32>() {
        Ok(Operand::Imm(value))
    } else if valid_name(token) {
        Ok(Operand::Var(token.to_string()))
    } else {
        Err(format!("invalid operand {token:?}"))
    }
}

fn parse_i32(token: &str) -> Result<i32, String> {
    token
        .parse::<i32>()
        .map_err(|_| format!("invalid 32-bit integer literal {token:?}"))
}

fn split_words(line: &str) -> Vec<&str> {
    line.split(|character: char| character == ',' || character.is_whitespace())
        .filter(|part| !part.is_empty())
        .collect()
}

fn split_names(line: &str) -> Vec<&str> {
    split_words(line)
}

fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(first) if first.is_ascii_alphabetic() || first == '_')
        && chars.all(|character| character.is_ascii_alphanumeric() || character == '_')
}

fn parse_error(line: usize, message: &str) -> ParseError {
    ParseError {
        line,
        message: message.to_string(),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExecutionOutcome {
    Returned(i32),
    FuelExhausted,
    InvalidProgram(String),
    MissingInput(String),
    UninitializedVariable(String),
    UninitializedRegister(usize),
    UninitializedSpill(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminationKind {
    Returned,
    FuelExhausted,
    Failed,
}

impl ExecutionOutcome {
    pub fn termination_kind(&self) -> TerminationKind {
        match self {
            ExecutionOutcome::Returned(_) => TerminationKind::Returned,
            ExecutionOutcome::FuelExhausted => TerminationKind::FuelExhausted,
            _ => TerminationKind::Failed,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TrafficCounters {
    pub register_reads: u64,
    pub register_writes: u64,
    pub spill_loads: u64,
    pub spill_stores: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecutionResult {
    pub outcome: ExecutionOutcome,
    pub fuel_used: u64,
    pub traffic: TrafficCounters,
}

pub fn execute(
    program: &Program,
    inputs: &HashMap<String, i32>,
    fuel_limit: u64,
) -> ExecutionResult {
    if let Err(error) = program.validate() {
        return result(ExecutionOutcome::InvalidProgram(error.0), 0);
    }
    let mut values = HashMap::new();
    for name in &program.inputs {
        match inputs.get(name) {
            Some(value) => {
                values.insert(name.as_str(), *value);
            }
            None => return result(ExecutionOutcome::MissingInput(name.clone()), 0),
        }
    }
    let indices = program.block_indices();
    let mut current = match indices.get(program.entry.as_str()) {
        Some(index) => *index,
        None => {
            return result(
                ExecutionOutcome::InvalidProgram("missing entry block".into()),
                0,
            )
        }
    };
    let mut fuel_used = 0;
    loop {
        let block = &program.blocks[current];
        for instruction in &block.instructions {
            if fuel_used >= fuel_limit {
                return result(ExecutionOutcome::FuelExhausted, fuel_used);
            }
            fuel_used += 1;
            let value = match eval_expr(&instruction.expr, &values) {
                Ok(value) => value,
                Err(name) => {
                    return result(ExecutionOutcome::UninitializedVariable(name), fuel_used)
                }
            };
            values.insert(instruction.dst.as_str(), value);
        }
        if fuel_used >= fuel_limit {
            return result(ExecutionOutcome::FuelExhausted, fuel_used);
        }
        fuel_used += 1;
        match &block.terminator {
            Terminator::Jump(target) => match indices.get(target.as_str()) {
                Some(index) => current = *index,
                None => {
                    return result(
                        ExecutionOutcome::InvalidProgram(format!("missing target block {target}")),
                        fuel_used,
                    )
                }
            },
            Terminator::Branch {
                cond,
                then_label,
                else_label,
            } => {
                let value = match eval_operand(cond, &values) {
                    Ok(value) => value,
                    Err(name) => {
                        return result(ExecutionOutcome::UninitializedVariable(name), fuel_used)
                    }
                };
                let target = if value != 0 { then_label } else { else_label };
                match indices.get(target.as_str()) {
                    Some(index) => current = *index,
                    None => {
                        return result(
                            ExecutionOutcome::InvalidProgram(format!(
                                "missing target block {target}"
                            )),
                            fuel_used,
                        )
                    }
                }
            }
            Terminator::Return(value) => match eval_operand(value, &values) {
                Ok(value) => return result(ExecutionOutcome::Returned(value), fuel_used),
                Err(name) => {
                    return result(ExecutionOutcome::UninitializedVariable(name), fuel_used)
                }
            },
        }
    }
}

fn eval_expr(expr: &Expr, values: &HashMap<&str, i32>) -> Result<i32, String> {
    match expr {
        Expr::Const(value) => Ok(*value),
        Expr::Copy(value) => eval_operand(value, values),
        Expr::Add(left, right) => {
            Ok(eval_operand(left, values)?.wrapping_add(eval_operand(right, values)?))
        }
        Expr::Sub(left, right) => {
            Ok(eval_operand(left, values)?.wrapping_sub(eval_operand(right, values)?))
        }
        Expr::Mul(left, right) => {
            Ok(eval_operand(left, values)?.wrapping_mul(eval_operand(right, values)?))
        }
    }
}

fn eval_operand(operand: &Operand, values: &HashMap<&str, i32>) -> Result<i32, String> {
    match operand {
        Operand::Imm(value) => Ok(*value),
        Operand::Var(name) => values
            .get(name.as_str())
            .copied()
            .ok_or_else(|| name.clone()),
    }
}

fn result(outcome: ExecutionOutcome, fuel_used: u64) -> ExecutionResult {
    ExecutionResult {
        outcome,
        fuel_used,
        traffic: TrafficCounters::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_executes_wrapping_arithmetic_and_branches() {
        let program = parse_program(
            ".entry start\n.inputs input\nstart:\nx = add input 1\nbr x yes no\nyes:\nret x\nno:\nret 9\n",
        )
        .expect("program should parse");
        let mut inputs = HashMap::new();
        inputs.insert("input".to_string(), i32::MAX);
        assert_eq!(
            execute(&program, &inputs, 20).outcome,
            ExecutionOutcome::Returned(i32::MIN)
        );
    }

    #[test]
    fn rejects_values_not_initialized_on_every_predecessor_path() {
        let error = parse_program(
            ".inputs flag\nentry:\nbr flag left right\nleft:\nx = const 1\njmp join\nright:\njmp join\njoin:\nret x\n",
        )
        .expect_err("right path leaves x undefined");
        assert!(error.message.contains("definitely initialized"));
    }

    #[test]
    fn fuel_counts_source_operations_and_terminators() {
        let program = parse_program("start:\nx = const 1\nret x\n").expect("parse");
        assert_eq!(
            execute(&program, &HashMap::new(), 1).outcome,
            ExecutionOutcome::FuelExhausted
        );
        assert_eq!(
            execute(&program, &HashMap::new(), 2).outcome,
            ExecutionOutcome::Returned(1)
        );
    }
}
