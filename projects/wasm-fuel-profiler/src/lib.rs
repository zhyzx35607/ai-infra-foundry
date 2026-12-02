use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{BufRead, Read};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CostTable {
    pub version: String,
    pub instructions: BTreeMap<String, u64>,
    pub host_calls: BTreeMap<String, u64>,
}
impl Default for CostTable {
    fn default() -> Self {
        Self { version: "1".into(), instructions: BTreeMap::new(), host_calls: BTreeMap::new() }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TraceRecord {
    Enter { module: String, function: String },
    Exit,
    Instruction { op: String, #[serde(default = "one")] count: u64 },
    HostCall { name: String, #[serde(default = "one")] count: u64 },
}
fn one() -> u64 { 1 }

#[derive(Clone, Debug, Serialize)]
pub struct Diagnostic { pub line: u64, pub message: String }
#[derive(Clone, Debug, Serialize)]
pub struct FunctionSummary { pub module: String, pub function: String, pub fuel: u64, pub instructions: u64, pub host_fuel: u64 }
#[derive(Clone, Debug, Serialize)]
pub struct Summary {
    pub schema_version: u32,
    pub cost_table_version: String,
    pub fuel_total: u64,
    pub instruction_fuel: u64,
    pub host_call_fuel: u64,
    pub records: u64,
    pub rejected_records: u64,
    pub functions: Vec<FunctionSummary>,
    pub host_calls: BTreeMap<String, u64>,
    pub diagnostics: Vec<Diagnostic>,
}
#[derive(Clone, Debug)]
pub struct Limits { pub max_line_bytes: usize, pub max_records: u64, pub max_diagnostics: usize }
impl Default for Limits { fn default() -> Self { Self { max_line_bytes: 64 * 1024, max_records: 1_000_000, max_diagnostics: 100 } } }
#[derive(Debug)]
pub enum Error { Io(std::io::Error), Overflow, Limit(&'static str) }
impl std::fmt::Display for Error { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { match self { Self::Io(e) => write!(f,"{e}"), Self::Overflow => write!(f,"fuel arithmetic overflow"), Self::Limit(s) => write!(f,"trace {s} limit exceeded") } } }
impl std::error::Error for Error {}
impl From<std::io::Error> for Error { fn from(e: std::io::Error) -> Self { Self::Io(e) } }

#[derive(Default)]
struct Aggregate { fuel: u64, instructions: u64, host_fuel: u64 }
fn add(target: &mut u64, value: u64) -> Result<(), Error> { *target = target.checked_add(value).ok_or(Error::Overflow)?; Ok(()) }

pub fn profile<R: BufRead>(mut reader: R, table: &CostTable, limits: &Limits) -> Result<Summary, Error> {
    let mut result = Summary { schema_version: 1, cost_table_version: table.version.clone(), fuel_total: 0, instruction_fuel: 0, host_call_fuel: 0, records: 0, rejected_records: 0, functions: Vec::new(), host_calls: BTreeMap::new(), diagnostics: Vec::new() };
    let mut aggregates: BTreeMap<(String,String), Aggregate> = BTreeMap::new();
    let mut stack: Vec<(String,String)> = Vec::new();
    let mut line = Vec::new();
    let mut line_number = 0;
    loop {
        line.clear();
        let mut limited = (&mut reader).take((limits.max_line_bytes as u64).saturating_add(1));
        let bytes = limited.read_until(b'\n', &mut line)?;
        if bytes == 0 { break; }
        line_number += 1;
        if line.len() > limits.max_line_bytes {
            let mut discard = Vec::new();
            if !line.ends_with(b"\n") { let _ = limited.read_to_end(&mut discard)?; }
            diagnostic(&mut result, limits, line_number, "record exceeds maximum line size");
            continue;
        }
        if line.iter().all(u8::is_ascii_whitespace) { continue; }
        if result.records >= limits.max_records { return Err(Error::Limit("record count")); }
        let record = match serde_json::from_slice::<TraceRecord>(&line) {
            Ok(record) => record,
            Err(error) => { diagnostic(&mut result, limits, line_number, &error.to_string()); continue; }
        };
        result.records += 1;
        match record {
            TraceRecord::Enter { module, function } => stack.push((module,function)),
            TraceRecord::Exit => { if stack.pop().is_none() { diagnostic(&mut result,limits,line_number,"unmatched exit"); } },
            TraceRecord::Instruction { op, count } => {
                let Some(frame) = stack.last() else { diagnostic(&mut result,limits,line_number,"instruction outside function"); continue; };
                let Some(unit) = table.instructions.get(&op) else { diagnostic(&mut result,limits,line_number,"unknown instruction cost"); continue; };
                let cost = unit.checked_mul(count).ok_or(Error::Overflow)?;
                let aggregate = aggregates.entry(frame.clone()).or_default();
                add(&mut aggregate.fuel,cost)?; add(&mut aggregate.instructions,count)?; add(&mut result.instruction_fuel,cost)?;
            }
            TraceRecord::HostCall { name, count } => {
                let Some(frame) = stack.last() else { diagnostic(&mut result,limits,line_number,"host call outside function"); continue; };
                let Some(unit) = table.host_calls.get(&name) else { diagnostic(&mut result,limits,line_number,"unknown host-call cost"); continue; };
                let cost = unit.checked_mul(count).ok_or(Error::Overflow)?;
                let aggregate = aggregates.entry(frame.clone()).or_default();
                add(&mut aggregate.fuel,cost)?; add(&mut aggregate.host_fuel,cost)?; add(&mut result.host_call_fuel,cost)?;
                add(result.host_calls.entry(name).or_default(),count)?;
            }
        }
    }
    if !stack.is_empty() { diagnostic(&mut result,limits,line_number,"unterminated function frame"); }
    result.fuel_total = result.instruction_fuel.checked_add(result.host_call_fuel).ok_or(Error::Overflow)?;
    result.functions = aggregates.into_iter().map(|((module,function),a)| FunctionSummary { module,function,fuel:a.fuel,instructions:a.instructions,host_fuel:a.host_fuel }).collect();
    result.functions.sort_by(|a,b| b.fuel.cmp(&a.fuel).then_with(|| a.module.cmp(&b.module)).then_with(|| a.function.cmp(&b.function)));
    Ok(result)
}
fn diagnostic(result: &mut Summary, limits: &Limits, line: u64, message: &str) {
    result.rejected_records += 1;
    if result.diagnostics.len() < limits.max_diagnostics { result.diagnostics.push(Diagnostic { line, message: message.to_string() }); }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nested_attribution_and_overflow_are_deterministic() {
        let table = CostTable { version:"v2".into(), instructions:BTreeMap::from([("i32.add".into(),2)]), host_calls:BTreeMap::from([("read".into(),5)]) };
        let trace = b"{\"type\":\"enter\",\"module\":\"m\",\"function\":\"outer\"}\n{\"type\":\"instruction\",\"op\":\"i32.add\",\"count\":2}\n{\"type\":\"enter\",\"module\":\"m\",\"function\":\"inner\"}\n{\"type\":\"host_call\",\"name\":\"read\"}\n{\"type\":\"exit\"}\n{\"type\":\"exit\"}\n";
        let a=profile(&trace[..],&table,&Limits::default()).unwrap(); let b=profile(&trace[..],&table,&Limits::default()).unwrap();
        assert_eq!(serde_json::to_vec(&a).unwrap(),serde_json::to_vec(&b).unwrap());
        assert_eq!((a.fuel_total,a.instruction_fuel,a.host_call_fuel),(9,4,5));
        let overflow=b"{\"type\":\"enter\",\"module\":\"m\",\"function\":\"f\"}\n{\"type\":\"instruction\",\"op\":\"x\",\"count\":18446744073709551615}\n";
        let costs=CostTable{instructions:BTreeMap::from([("x".into(),2)]),..CostTable::default()};
        assert!(matches!(profile(&overflow[..],&costs,&Limits::default()),Err(Error::Overflow)));
    }
}
