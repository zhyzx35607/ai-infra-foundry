use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Debug, Clone)]
pub struct Limits {
    pub max_bytes: usize,
    pub max_stack: usize,
    pub max_memo: usize,
    pub max_ops: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_bytes: 16 * 1024 * 1024,
            max_stack: 100_000,
            max_memo: 100_000,
            max_ops: 1_000_000,
        }
    }
}
#[derive(Debug, Clone, Serialize)]
pub struct Finding {
    pub offset: usize,
    pub opcode: String,
    pub severity: String,
    pub category: String,
    pub message: String,
}
#[derive(Debug, Clone, Serialize)]
pub struct Diagnostic {
    pub offset: usize,
    pub kind: String,
    pub message: String,
}
#[derive(Debug, Serialize)]
pub struct Report {
    pub protocol: Option<u8>,
    pub opcodes: usize,
    pub findings: Vec<Finding>,
    pub diagnostics: Vec<Diagnostic>,
}
#[derive(Debug, Clone)]
enum V {
    Atom,
    Text(String),
    Global,
    Mark,
}
fn finding(v: &mut Vec<Finding>, off: usize, op: &str, sev: &str, cat: &str, msg: &str) {
    v.push(Finding {
        offset: off,
        opcode: op.into(),
        severity: sev.into(),
        category: cat.into(),
        message: msg.into(),
    });
}
fn diag(v: &mut Vec<Diagnostic>, off: usize, kind: &str, msg: &str) {
    v.push(Diagnostic {
        offset: off,
        kind: kind.into(),
        message: msg.into(),
    });
}
fn line(b: &[u8], p: &mut usize) -> Result<Vec<u8>, String> {
    let start = *p;
    while *p < b.len() && b[*p] != b'\n' {
        *p += 1;
    }
    if *p == b.len() {
        return Err("unterminated newline argument".into());
    }
    let x = b[start..*p].to_vec();
    *p += 1;
    Ok(x)
}
fn take<'a>(b: &'a [u8], p: &mut usize, n: usize) -> Result<&'a [u8], String> {
    let end = p.checked_add(n).ok_or("length overflow")?;
    if end > b.len() {
        return Err("truncated opcode argument".into());
    }
    let x = &b[*p..end];
    *p = end;
    Ok(x)
}
fn u32le(b: &[u8], p: &mut usize) -> Result<usize, String> {
    let x = take(b, p, 4)?;
    Ok(u32::from_le_bytes(x.try_into().unwrap()) as usize)
}
fn u64le(b: &[u8], p: &mut usize) -> Result<usize, String> {
    let x = take(b, p, 8)?;
    usize::try_from(u64::from_le_bytes(x.try_into().unwrap()))
        .map_err(|_| "length does not fit platform".into())
}
fn pop(stack: &mut Vec<V>) -> Result<V, String> {
    stack.pop().ok_or_else(|| "stack underflow".into())
}
fn popn(stack: &mut Vec<V>, n: usize) -> Result<(), String> {
    if stack.len() < n {
        return Err("stack underflow".into());
    }
    stack.truncate(stack.len() - n);
    Ok(())
}
pub fn audit(data: &[u8], limits: &Limits) -> Report {
    let mut report = Report {
        protocol: None,
        opcodes: 0,
        findings: vec![],
        diagnostics: vec![],
    };
    if data.len() > limits.max_bytes {
        diag(
            &mut report.diagnostics,
            0,
            "limit_exceeded",
            "input exceeds byte limit",
        );
        return report;
    }
    let mut p = 0usize;
    let mut stack: Vec<V> = vec![];
    let mut memo: BTreeMap<usize, V> = BTreeMap::new();
    let mut next_memo = 0usize;
    let mut proto = 0u8;
    let mut stopped = false;
    while p < data.len() {
        let off = p;
        let op = data[p];
        p += 1;
        report.opcodes += 1;
        if report.opcodes > limits.max_ops {
            diag(
                &mut report.diagnostics,
                off,
                "limit_exceeded",
                "opcode limit exceeded",
            );
            break;
        }
        let name = match op {
            b'.' => "STOP",
            b'(' => "MARK",
            b'0' => "POP",
            b'1' => "POP_MARK",
            b'2' => "DUP",
            b'N' => "NONE",
            b'\x88' => "NEWTRUE",
            b'\x89' => "NEWFALSE",
            b'K' => "BININT1",
            b'M' => "BININT2",
            b'J' => "BININT",
            b'I' => "INT",
            b'L' => "LONG",
            b'X' => "BINUNICODE",
            b'\x8c' => "SHORT_BINUNICODE",
            b'\x8d' => "BINUNICODE8",
            b'V' => "UNICODE",
            b'S' => "STRING",
            b'B' => "BINBYTES",
            b'C' => "SHORT_BINBYTES",
            b'\x8e' => "BINBYTES8",
            b'c' => "GLOBAL",
            b'\x93' => "STACK_GLOBAL",
            b'R' => "REDUCE",
            b'b' => "BUILD",
            b'P' => "PERSID",
            b'Q' => "BINPERSID",
            b'\x82' => "EXT1",
            b'\x83' => "EXT2",
            b'\x84' => "EXT4",
            b'q' => "BINPUT",
            b'r' => "LONG_BINPUT",
            b'p' => "PUT",
            b'h' => "BINGET",
            b'j' => "LONG_BINGET",
            b'g' => "GET",
            b'\x94' => "MEMOIZE",
            b'}' => "EMPTY_DICT",
            b']' => "EMPTY_LIST",
            b')' => "EMPTY_TUPLE",
            b't' => "TUPLE",
            b'\x85' => "TUPLE1",
            b'\x86' => "TUPLE2",
            b'\x87' => "TUPLE3",
            b'l' => "LIST",
            b'd' => "DICT",
            b's' => "SETITEM",
            b'u' => "SETITEMS",
            b'a' => "APPEND",
            b'e' => "APPENDS",
            b'\x90' => "BYTEARRAY8",
            b'\x80' => "PROTO",
            b'\x95' => "FRAME",
            _ => "UNKNOWN",
        };
        let result: Result<(), String> = (|| {
            match op {
                b'.' => {
                    if stack.len() != 1 || matches!(stack.last(), Some(V::Mark)) {
                        diag(
                            &mut report.diagnostics,
                            off,
                            "malformed_stream",
                            "STOP requires exactly one result on the stack",
                        );
                    }
                    stopped = true;
                }
                b'\x80' => {
                    proto = *take(data, &mut p, 1)?.first().unwrap();
                    report.protocol = Some(proto);
                    if proto > 5 {
                        diag(
                            &mut report.diagnostics,
                            off,
                            "unsupported_protocol",
                            "protocol version above 5 is unsupported",
                        )
                    }
                }
                b'\x95' => {
                    let n = u64le(data, &mut p)?;
                    if n > limits.max_bytes {
                        diag(
                            &mut report.diagnostics,
                            off,
                            "limit_exceeded",
                            "FRAME exceeds byte limit",
                        )
                    }
                    let _ = n;
                }
                b'(' => stack.push(V::Mark),
                b'0' => {
                    pop(&mut stack)?;
                }
                b'1' => {
                    if let Some(i) = stack.iter().rposition(|x| matches!(x, V::Mark)) {
                        stack.truncate(i)
                    } else {
                        return Err("MARK not found".into());
                    }
                }
                b'2' => {
                    let x = stack.last().cloned().ok_or("stack underflow")?;
                    stack.push(x)
                }
                b'N' | b'\x88' | b'\x89' | b'K' | b'M' | b'J' | b'I' | b'L' => {
                    match op {
                        b'K' => {
                            take(data, &mut p, 1)?;
                        }
                        b'M' => {
                            take(data, &mut p, 2)?;
                        }
                        b'J' => {
                            take(data, &mut p, 4)?;
                        }
                        b'I' | b'L' => {
                            line(data, &mut p)?;
                        }
                        _ => {}
                    }
                    stack.push(V::Atom)
                }
                b'X' | b'\x8c' | b'\x8d' | b'B' | b'C' | b'\x8e' => {
                    let n = match op {
                        b'X' | b'B' => u32le(data, &mut p)?,
                        b'\x8d' | b'\x8e' => u64le(data, &mut p)?,
                        _ => take(data, &mut p, 1)?[0] as usize,
                    };
                    let raw = take(data, &mut p, n)?;
                    let val = if matches!(op, b'X' | b'\x8c' | b'\x8d') {
                        V::Text(String::from_utf8_lossy(raw).into_owned())
                    } else {
                        V::Atom
                    };
                    stack.push(val)
                }
                b'V' | b'S' => {
                    let x = line(data, &mut p)?;
                    stack.push(if op == b'V' {
                        V::Text(String::from_utf8_lossy(&x).into_owned())
                    } else {
                        V::Atom
                    })
                }
                b'c' => {
                    let m = String::from_utf8_lossy(&line(data, &mut p)?).into_owned();
                    let n = String::from_utf8_lossy(&line(data, &mut p)?).into_owned();
                    let g = format!("{m}.{n}");
                    finding(
                        &mut report.findings,
                        off,
                        name,
                        "high",
                        "global_reference",
                        &format!("pickle resolves global {g}"),
                    );
                    stack.push(V::Global)
                }
                b'\x93' => {
                    let n = pop(&mut stack)?;
                    let m = pop(&mut stack)?;
                    let g = match (m, n) {
                        (V::Text(a), V::Text(b)) => format!("{a}.{b}"),
                        _ => "<dynamic>".into(),
                    };
                    finding(
                        &mut report.findings,
                        off,
                        name,
                        "high",
                        "global_reference",
                        &format!("STACK_GLOBAL resolves {g}"),
                    );
                    stack.push(V::Global)
                }
                b'R' => {
                    pop(&mut stack)?;
                    pop(&mut stack)?;
                    finding(
                        &mut report.findings,
                        off,
                        name,
                        "high",
                        "reduce",
                        "REDUCE invokes a callable during unpickling",
                    );
                    stack.push(V::Atom)
                }
                b'b' => {
                    pop(&mut stack)?;
                    pop(&mut stack)?;
                    finding(
                        &mut report.findings,
                        off,
                        name,
                        "medium",
                        "build",
                        "BUILD applies state during unpickling",
                    )
                }
                b'P' => {
                    let x = String::from_utf8_lossy(&line(data, &mut p)?).into_owned();
                    finding(
                        &mut report.findings,
                        off,
                        name,
                        "high",
                        "persistent_id",
                        &format!("persistent reference {x}"),
                    );
                    stack.push(V::Atom)
                }
                b'Q' => {
                    pop(&mut stack)?;
                    finding(
                        &mut report.findings,
                        off,
                        name,
                        "high",
                        "persistent_id",
                        "BINPERSID requests persistent reference resolution",
                    );
                    stack.push(V::Atom)
                }
                b'\x82' | b'\x83' | b'\x84' => {
                    let n = match op {
                        b'\x82' => take(data, &mut p, 1)?[0] as u32,
                        b'\x83' => {
                            u16::from_le_bytes(take(data, &mut p, 2)?.try_into().unwrap()) as u32
                        }
                        _ => u32::from_le_bytes(take(data, &mut p, 4)?.try_into().unwrap()),
                    };
                    finding(
                        &mut report.findings,
                        off,
                        name,
                        "high",
                        "extension",
                        &format!("extension registry code {n} may resolve an object"),
                    );
                    stack.push(V::Atom)
                }
                b'q' | b'r' | b'p' => {
                    let i = match op {
                        b'q' => take(data, &mut p, 1)?[0] as usize,
                        b'r' => u32le(data, &mut p)?,
                        _ => String::from_utf8_lossy(&line(data, &mut p)?)
                            .parse::<usize>()
                            .map_err(|_| "invalid memo index")?,
                    };
                    let v = stack.last().cloned().ok_or("stack underflow")?;
                    memo.insert(i, v);
                    if memo.len() > limits.max_memo {
                        return Err("memo limit exceeded".into());
                    }
                }
                b'\x94' => {
                    let v = stack.last().cloned().ok_or("stack underflow")?;
                    memo.insert(next_memo, v);
                    next_memo += 1;
                    if memo.len() > limits.max_memo {
                        return Err("memo limit exceeded".into());
                    }
                }
                b'h' | b'j' | b'g' => {
                    let i = match op {
                        b'h' => take(data, &mut p, 1)?[0] as usize,
                        b'j' => u32le(data, &mut p)?,
                        _ => String::from_utf8_lossy(&line(data, &mut p)?)
                            .parse::<usize>()
                            .map_err(|_| "invalid memo index")?,
                    };
                    stack.push(
                        memo.get(&i)
                            .cloned()
                            .ok_or("memo reference to undefined index")?,
                    )
                }
                b'}' | b']' | b')' => stack.push(V::Atom),
                b't' | b'l' | b'd' => {
                    let i = stack
                        .iter()
                        .rposition(|x| matches!(x, V::Mark))
                        .ok_or("MARK not found")?;
                    stack.truncate(i);
                    stack.push(V::Atom)
                }
                b'\x85' => {
                    popn(&mut stack, 1)?;
                    stack.push(V::Atom)
                }
                b'\x86' => {
                    popn(&mut stack, 2)?;
                    stack.push(V::Atom)
                }
                b'\x87' => {
                    popn(&mut stack, 3)?;
                    stack.push(V::Atom)
                }
                b'a' => {
                    pop(&mut stack)?;
                    if !stack.is_empty() {
                        finding(
                            &mut report.findings,
                            off,
                            name,
                            "low",
                            "stack_mutation",
                            "APPEND mutates a stack object",
                        )
                    }
                }
                b'e' => {
                    let i = stack
                        .iter()
                        .rposition(|x| matches!(x, V::Mark))
                        .ok_or("MARK not found")?;
                    stack.truncate(i);
                }
                b's' => popn(&mut stack, 2)?,
                b'u' => {
                    let i = stack
                        .iter()
                        .rposition(|x| matches!(x, V::Mark))
                        .ok_or("MARK not found")?;
                    stack.truncate(i);
                }
                _ => {
                    diag(
                        &mut report.diagnostics,
                        off,
                        "unsupported_opcode",
                        &format!("unsupported opcode 0x{op:02x}"),
                    );
                    return Err("unsupported opcode".into());
                }
            }
            if stack.len() > limits.max_stack {
                return Err("stack limit exceeded".into());
            }
            Ok(())
        })();
        if let Err(e) = result {
            if !report
                .diagnostics
                .iter()
                .any(|d| d.offset == off && d.kind == "unsupported_opcode")
            {
                diag(
                    &mut report.diagnostics,
                    off,
                    if e.starts_with("truncated") || e.starts_with("unterminated") {
                        "truncated_stream"
                    } else if e.contains("limit") {
                        "limit_exceeded"
                    } else {
                        "malformed_stream"
                    },
                    &e,
                )
            }
            break;
        }
        if stopped {
            break;
        }
    }
    if !stopped && report.diagnostics.is_empty() {
        diag(
            &mut report.diagnostics,
            p,
            "truncated_stream",
            "stream ended without STOP opcode",
        )
    }
    report.findings.sort_by_key(|f| f.offset);
    report.diagnostics.sort_by_key(|d| d.offset);
    report
}
