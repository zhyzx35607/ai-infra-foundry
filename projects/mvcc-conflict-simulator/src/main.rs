use mvcc_conflict_simulator::{
    CommitOrder, ConflictPolicy, Operation, Predicate, Schedule, SeededGenerator, Transaction,
};
use std::collections::BTreeMap;
use std::io::{self, BufRead};

fn quote(value: &str) -> String {
    let mut output = String::from("\"");
    for character in value.chars() {
        match character {
            '"' => output.push_str("\\\""),
            '\\' => output.push_str("\\\\"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            character if character.is_control() => {
                output.push_str(&format!("\\u{:04x}", character as u32))
            }
            character => output.push(character),
        }
    }
    output.push('"');
    output
}

fn summary_line(
    schedule: &Schedule,
    initial: BTreeMap<String, i64>,
) -> Result<String, Box<dyn std::error::Error>> {
    let result = schedule.execute(initial)?;
    let statuses = result
        .statuses
        .iter()
        .map(|(id, status)| {
            let value = match status {
                mvcc_conflict_simulator::TxStatus::Committed { timestamp } => {
                    format!("{{\"status\":\"committed\",\"timestamp\":{timestamp}}}")
                }
                mvcc_conflict_simulator::TxStatus::Aborted { reason } => {
                    format!("{{\"status\":\"aborted\",\"reason\":{}}}", quote(reason))
                }
            };
            format!("{}:{value}", quote(id))
        })
        .collect::<Vec<_>>()
        .join(",");
    let anomalies = result.anomalies.iter().map(|anomaly| {
        let kind = match anomaly.kind {
            mvcc_conflict_simulator::AnomalyKind::WriteWrite => "write_write",
            mvcc_conflict_simulator::AnomalyKind::WriteSkew => "write_skew",
        };
        let txs = anomaly.transactions.iter().map(|id| quote(id)).collect::<Vec<_>>().join(",");
        let evidence = anomaly.evidence.iter().map(|item| quote(item)).collect::<Vec<_>>().join(",");
        let predicates = anomaly.predicates.iter().map(|item| format!(
            "{{\"transaction\":{},\"predicate\":{},\"observed\":{}}}",
            quote(&item.transaction), quote(&format!("{:?}", item.predicate)), item.observed
        )).collect::<Vec<_>>().join(",");
        format!("{{\"kind\":{},\"transactions\":[{txs}],\"predicates\":[{predicates}],\"evidence\":[{evidence}]}}", quote(kind))
    }).collect::<Vec<_>>().join(",");
    Ok(format!(
        "{{\"type\":\"summary\",\"statuses\":{{{statuses}}},\"anomalies\":[{anomalies}]}}"
    ))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--seed") {
        let seed = args
            .get(2)
            .ok_or("--seed requires a number")?
            .parse::<u64>()?;
        let count = args.get(3).map_or(Ok(4), |value| value.parse::<usize>())?;
        let mut generator = SeededGenerator::new(seed);
        let schedule = generator.schedule(count, 4, 3);
        for transaction in schedule.transactions {
            for operation in transaction.operations {
                let record = match operation {
                    Operation::Read { key } => format!("{{\"tx\":{},\"op\":\"read\",\"key\":{}}}", quote(&transaction.id), quote(&key)),
                    Operation::Write { key, value } => format!("{{\"tx\":{},\"op\":\"write\",\"key\":{},\"value\":{value}}}", quote(&transaction.id), quote(&key)),
                    Operation::Assert { predicate } => match predicate {
                        Predicate::Equals { key, value } => format!("{{\"tx\":{},\"op\":\"assert_eq\",\"key\":{},\"value\":{value}}}", quote(&transaction.id), quote(&key)),
                        Predicate::AtLeast { key, value } => format!("{{\"tx\":{},\"op\":\"assert_at_least\",\"key\":{},\"value\":{value}}}", quote(&transaction.id), quote(&key)),
                        Predicate::SumAtMost { keys, value } => format!("{{\"tx\":{},\"op\":\"assert_sum_at_most\",\"keys\":[{}],\"value\":{value}}}", quote(&transaction.id), keys.iter().map(|key| quote(key)).collect::<Vec<_>>().join(",")),
                    },
                };
                println!("{record}");
            }
        }
        return Ok(());
    }

    let stdin = io::stdin();
    let mut transactions = BTreeMap::<String, Vec<Operation>>::new();
    let mut order = Vec::<String>::new();
    for (line_number, line) in stdin.lock().lines().enumerate() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let record = JsonParser::new(&line)
            .parse()
            .map_err(|error| format!("line {}: {error}", line_number + 1))?;
        let object = record
            .object()
            .ok_or_else(|| format!("line {} must contain a JSON object", line_number + 1))?;
        let tx = object
            .get("tx")
            .and_then(Json::string)
            .ok_or_else(|| format!("line {} missing string tx", line_number + 1))?
            .to_owned();
        let op = object
            .get("op")
            .and_then(Json::string)
            .ok_or_else(|| format!("line {} missing string op", line_number + 1))?;
        if !transactions.contains_key(&tx) {
            order.push(tx.clone());
        }
        let operation = match op {
            "read" => Operation::Read {
                key: required_string(object, "key", line_number)?,
            },
            "write" => Operation::Write {
                key: required_string(object, "key", line_number)?,
                value: required_i64(object, "value", line_number)?,
            },
            "assert_eq" => Operation::Assert {
                predicate: Predicate::Equals {
                    key: required_string(object, "key", line_number)?,
                    value: required_i64(object, "value", line_number)?,
                },
            },
            "assert_at_least" => Operation::Assert {
                predicate: Predicate::AtLeast {
                    key: required_string(object, "key", line_number)?,
                    value: required_i64(object, "value", line_number)?,
                },
            },
            "assert_sum_at_most" => {
                let keys = object
                    .get("keys")
                    .and_then(Json::array)
                    .ok_or_else(|| format!("line {} missing string array keys", line_number + 1))?
                    .iter()
                    .map(|value| {
                        value.string().map(str::to_owned).ok_or_else(|| {
                            format!("line {} keys must contain strings", line_number + 1)
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                Operation::Assert {
                    predicate: Predicate::SumAtMost {
                        keys,
                        value: required_i64(object, "value", line_number)?,
                    },
                }
            }
            _ => return Err(format!("line {} has unsupported op {op}", line_number + 1).into()),
        };
        transactions.entry(tx).or_default().push(operation);
    }
    let schedule = Schedule {
        transactions: order
            .into_iter()
            .map(|id| Transaction {
                operations: transactions.remove(&id).unwrap_or_default(),
                id,
            })
            .collect(),
        commit_order: CommitOrder::Schedule,
        conflict_policy: ConflictPolicy::AbortLaterWriter,
    };
    println!("{}", summary_line(&schedule, BTreeMap::new())?);
    Ok(())
}

fn required_string(
    object: &BTreeMap<String, Json>,
    field: &str,
    line: usize,
) -> Result<String, String> {
    object
        .get(field)
        .and_then(Json::string)
        .map(str::to_owned)
        .ok_or_else(|| format!("line {} missing string {field}", line + 1))
}
fn required_i64(object: &BTreeMap<String, Json>, field: &str, line: usize) -> Result<i64, String> {
    object
        .get(field)
        .and_then(Json::integer)
        .ok_or_else(|| format!("line {} missing integer {field}", line + 1))
}

#[derive(Debug)]
enum Json {
    Object(BTreeMap<String, Json>),
    Array(Vec<Json>),
    String(String),
    Integer(i64),
    Other,
}
impl Json {
    fn object(&self) -> Option<&BTreeMap<String, Json>> {
        if let Self::Object(value) = self {
            Some(value)
        } else {
            None
        }
    }
    fn array(&self) -> Option<&[Json]> {
        if let Self::Array(value) = self {
            Some(value)
        } else {
            None
        }
    }
    fn string(&self) -> Option<&str> {
        if let Self::String(value) = self {
            Some(value)
        } else {
            None
        }
    }
    fn integer(&self) -> Option<i64> {
        if let Self::Integer(value) = self {
            Some(*value)
        } else {
            None
        }
    }
}
struct JsonParser<'a> {
    input: &'a [u8],
    position: usize,
}
impl<'a> JsonParser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            input: input.as_bytes(),
            position: 0,
        }
    }
    fn parse(mut self) -> Result<Json, String> {
        let value = self.value()?;
        self.space();
        if self.position != self.input.len() {
            return Err("trailing JSON data".into());
        }
        Ok(value)
    }
    fn value(&mut self) -> Result<Json, String> {
        self.space();
        match self.peek() {
            Some(b'{') => self.object(),
            Some(b'[') => self.array(),
            Some(b'"') => self.string().map(Json::String),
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
            Some(b'-' | b'0'..=b'9') => self.integer(),
            _ => Err("invalid JSON value".into()),
        }
    }
    fn object(&mut self) -> Result<Json, String> {
        self.take(b'{')?;
        self.space();
        let mut values = BTreeMap::new();
        if self.peek() == Some(b'}') {
            self.position += 1;
            return Ok(Json::Object(values));
        }
        loop {
            self.space();
            let key = self.string()?;
            self.space();
            self.take(b':')?;
            if values.insert(key, self.value()?).is_some() {
                return Err("duplicate object key".into());
            }
            self.space();
            if self.peek() == Some(b'}') {
                self.position += 1;
                break;
            }
            self.take(b',')?;
        }
        Ok(Json::Object(values))
    }
    fn array(&mut self) -> Result<Json, String> {
        self.take(b'[')?;
        self.space();
        let mut values = Vec::new();
        if self.peek() == Some(b']') {
            self.position += 1;
            return Ok(Json::Array(values));
        }
        loop {
            values.push(self.value()?);
            self.space();
            if self.peek() == Some(b']') {
                self.position += 1;
                break;
            }
            self.take(b',')?;
        }
        Ok(Json::Array(values))
    }
    fn string(&mut self) -> Result<String, String> {
        self.take(b'"')?;
        let mut value = String::new();
        while let Some(byte) = self.peek() {
            self.position += 1;
            match byte {
                b'"' => return Ok(value),
                b'\\' => {
                    let escape = self.peek().ok_or("incomplete string escape")?;
                    self.position += 1;
                    match escape {
                        b'"' => value.push('"'),
                        b'\\' => value.push('\\'),
                        b'/' => value.push('/'),
                        b'b' => value.push('\u{8}'),
                        b'f' => value.push('\u{c}'),
                        b'n' => value.push('\n'),
                        b'r' => value.push('\r'),
                        b't' => value.push('\t'),
                        b'u' => self.unicode_escape(&mut value)?,
                        _ => return Err("invalid string escape".into()),
                    }
                }
                0..=31 => return Err("control character in string".into()),
                byte if byte.is_ascii() => value.push(byte as char),
                _ => {
                    self.position -= 1;
                    let remainder = std::str::from_utf8(&self.input[self.position..])
                        .map_err(|_| "invalid UTF-8")?;
                    let character = remainder.chars().next().ok_or("invalid UTF-8")?;
                    value.push(character);
                    self.position += character.len_utf8();
                }
            }
        }
        Err("unterminated string".into())
    }
    fn unicode_escape(&mut self, output: &mut String) -> Result<(), String> {
        let first = self.hex_quad()?;
        let scalar = if (0xd800..=0xdbff).contains(&first) {
            self.take(b'\\')?;
            self.take(b'u')?;
            let second = self.hex_quad()?;
            if !(0xdc00..=0xdfff).contains(&second) {
                return Err("invalid low surrogate".into());
            }
            0x10000 + (((first - 0xd800) as u32) << 10) + (second - 0xdc00) as u32
        } else if (0xdc00..=0xdfff).contains(&first) {
            return Err("unexpected low surrogate".into());
        } else {
            first as u32
        };
        output.push(char::from_u32(scalar).ok_or("invalid Unicode scalar")?);
        Ok(())
    }
    fn hex_quad(&mut self) -> Result<u16, String> {
        let bytes = self
            .input
            .get(self.position..self.position + 4)
            .ok_or("incomplete Unicode escape")?;
        let text = std::str::from_utf8(bytes).map_err(|_| "invalid Unicode escape")?;
        let value = u16::from_str_radix(text, 16).map_err(|_| "invalid Unicode escape")?;
        self.position += 4;
        Ok(value)
    }
    fn integer(&mut self) -> Result<Json, String> {
        let start = self.position;
        if self.peek() == Some(b'-') {
            self.position += 1;
        }
        while self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
            self.position += 1;
        }
        if matches!(self.peek(), Some(b'.' | b'e' | b'E')) {
            return Err("only integer JSON numbers are supported".into());
        }
        let text =
            std::str::from_utf8(&self.input[start..self.position]).map_err(|_| "invalid number")?;
        Ok(Json::Integer(
            text.parse().map_err(|_| "integer out of range")?,
        ))
    }
    fn literal(&mut self, literal: &[u8]) -> Result<(), String> {
        if self.input.get(self.position..self.position + literal.len()) == Some(literal) {
            self.position += literal.len();
            Ok(())
        } else {
            Err("invalid JSON literal".into())
        }
    }
    fn take(&mut self, byte: u8) -> Result<(), String> {
        if self.peek() == Some(byte) {
            self.position += 1;
            Ok(())
        } else {
            Err(format!("expected {}", byte as char))
        }
    }
    fn peek(&self) -> Option<u8> {
        self.input.get(self.position).copied()
    }
    fn space(&mut self) {
        while self.peek().is_some_and(|byte| byte.is_ascii_whitespace()) {
            self.position += 1;
        }
    }
}
