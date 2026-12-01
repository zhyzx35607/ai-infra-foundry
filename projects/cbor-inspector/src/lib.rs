use serde::Serialize;
use std::io::{self, Read};

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_bytes: usize,
    pub max_depth: usize,
    pub max_collection_len: usize,
    pub max_items: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_bytes: 1 << 20,
            max_depth: 64,
            max_collection_len: 100_000,
            max_items: 200_000,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Value {
    Unsigned {
        value: u64,
        width: u8,
        span: Span,
    },
    Negative {
        encoded: u64,
        width: u8,
        span: Span,
    },
    Bytes {
        value: Vec<u8>,
        span: Span,
    },
    Text {
        value: String,
        span: Span,
    },
    Array {
        values: Vec<Value>,
        span: Span,
    },
    Map {
        entries: Vec<(Value, Value)>,
        span: Span,
    },
    Tag {
        tag: u64,
        width: u8,
        value: Box<Value>,
        span: Span,
    },
    Bool {
        value: bool,
        span: Span,
    },
    Null {
        span: Span,
    },
    Undefined {
        span: Span,
    },
    Simple {
        value: u8,
        span: Span,
    },
    Float {
        value: f64,
        width: u8,
        span: Span,
    },
}
impl Value {
    pub fn span(&self) -> &Span {
        match self {
            Self::Unsigned { span, .. }
            | Self::Negative { span, .. }
            | Self::Bytes { span, .. }
            | Self::Text { span, .. }
            | Self::Array { span, .. }
            | Self::Map { span, .. }
            | Self::Tag { span, .. }
            | Self::Bool { span, .. }
            | Self::Null { span }
            | Self::Undefined { span }
            | Self::Simple { span, .. }
            | Self::Float { span, .. } => span,
        }
    }
}
#[derive(Debug, Clone, Serialize)]
pub struct Diagnostic {
    pub kind: String,
    pub offset: usize,
    pub message: String,
}
#[derive(Debug, Clone, Serialize)]
pub struct Inspection {
    pub value: Value,
    pub bytes_read: usize,
    pub items: usize,
    pub max_depth: usize,
    pub diagnostics: Vec<Diagnostic>,
}
#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    Truncated { offset: usize },
    Limit { kind: &'static str, offset: usize },
    Invalid { offset: usize, message: String },
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::Truncated { offset } => write!(f, "truncated CBOR at byte {offset}"),
            Self::Limit { kind, offset } => write!(f, "{kind} limit exceeded at byte {offset}"),
            Self::Invalid { offset, message } => {
                write!(f, "invalid CBOR at byte {offset}: {message}")
            }
        }
    }
}
impl std::error::Error for Error {}
impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

struct Decoder<R> {
    reader: R,
    offset: usize,
    limits: Limits,
    items: usize,
    deepest: usize,
    diagnostics: Vec<Diagnostic>,
}
impl<R: Read> Decoder<R> {
    fn byte(&mut self) -> Result<u8, Error> {
        if self.offset >= self.limits.max_bytes {
            return Err(Error::Limit {
                kind: "byte",
                offset: self.offset,
            });
        }
        let mut b = [0];
        if self.reader.read(&mut b)? == 0 {
            return Err(Error::Truncated {
                offset: self.offset,
            });
        }
        self.offset += 1;
        Ok(b[0])
    }
    fn bytes(&mut self, n: usize) -> Result<Vec<u8>, Error> {
        if n > self.limits.max_bytes.saturating_sub(self.offset) {
            return Err(Error::Limit {
                kind: "byte",
                offset: self.offset,
            });
        }
        let mut b = vec![0; n];
        let mut got = 0;
        while got < n {
            let k = self.reader.read(&mut b[got..])?;
            if k == 0 {
                return Err(Error::Truncated {
                    offset: self.offset + got,
                });
            }
            got += k;
        }
        self.offset += n;
        Ok(b)
    }
    fn arg(&mut self, ai: u8, start: usize) -> Result<(u64, u8), Error> {
        match ai {
            0..=23 => Ok((ai as u64, 0)),
            24 => Ok((self.byte()? as u64, 1)),
            25 => Ok((
                u16::from_be_bytes(self.bytes(2)?.try_into().unwrap()) as u64,
                2,
            )),
            26 => Ok((
                u32::from_be_bytes(self.bytes(4)?.try_into().unwrap()) as u64,
                4,
            )),
            27 => Ok((u64::from_be_bytes(self.bytes(8)?.try_into().unwrap()), 8)),
            _ => Err(Error::Invalid {
                offset: start,
                message: "indefinite-length items are unsupported".into(),
            }),
        }
    }
    fn value(&mut self, depth: usize) -> Result<Value, Error> {
        if depth > self.limits.max_depth {
            return Err(Error::Limit {
                kind: "nesting depth",
                offset: self.offset,
            });
        }
        self.deepest = self.deepest.max(depth);
        self.items += 1;
        if self.items > self.limits.max_items {
            return Err(Error::Limit {
                kind: "item",
                offset: self.offset,
            });
        }
        let start = self.offset;
        let initial = self.byte()?;
        let major = initial >> 5;
        let ai = initial & 31;
        if major == 7 {
            return match ai {
                20 | 21 => Ok(Value::Bool {
                    value: ai == 21,
                    span: Span {
                        start,
                        end: self.offset,
                    },
                }),
                22 => Ok(Value::Null {
                    span: Span {
                        start,
                        end: self.offset,
                    },
                }),
                23 => Ok(Value::Undefined {
                    span: Span {
                        start,
                        end: self.offset,
                    },
                }),
                25 => {
                    let raw = self.bytes(2)?;
                    let h = u16::from_be_bytes(raw.try_into().unwrap());
                    let f = f16(h);
                    Ok(Value::Float {
                        value: f,
                        width: 16,
                        span: Span {
                            start,
                            end: self.offset,
                        },
                    })
                }
                26 => {
                    let f = f32::from_bits(u32::from_be_bytes(self.bytes(4)?.try_into().unwrap()))
                        as f64;
                    let span = Span {
                        start,
                        end: self.offset,
                    };
                    if f16(f64_to_half(f)) == f {
                        self.diagnostics.push(Diagnostic {
                            kind: "non_preferred_float".into(),
                            offset: start,
                            message: "float is exactly representable in a shorter width".into(),
                        });
                    }
                    Ok(Value::Float {
                        value: f,
                        width: 32,
                        span,
                    })
                }
                27 => {
                    let f = f64::from_bits(u64::from_be_bytes(self.bytes(8)?.try_into().unwrap()));
                    let span = Span {
                        start,
                        end: self.offset,
                    };
                    if f.is_finite() && f16(f64_to_half(f)) == f {
                        self.diagnostics.push(Diagnostic {
                            kind: "non_preferred_float".into(),
                            offset: start,
                            message: "float is exactly representable in a shorter width".into(),
                        });
                    }
                    Ok(Value::Float {
                        value: f,
                        width: 64,
                        span,
                    })
                }
                0..=19 => Ok(Value::Simple {
                    value: ai,
                    span: Span {
                        start,
                        end: self.offset,
                    },
                }),
                _ => Err(Error::Invalid {
                    offset: start,
                    message: "unsupported simple value".into(),
                }),
            };
        }
        let (n, w) = self.arg(ai, start)?;
        if w > 0
            && n < match w {
                1 => 24,
                2 => 256,
                4 => 65536,
                _ => u32::MAX as u64 + 1,
            }
        {
            self.diagnostics.push(Diagnostic {
                kind: "non_preferred_integer".into(),
                offset: start,
                message: "argument uses a wider-than-necessary encoding".into(),
            });
        }
        let endspan = |end| Span { start, end };
        match major {
            0 => Ok(Value::Unsigned {
                value: n,
                width: w,
                span: endspan(self.offset),
            }),
            1 => Ok(Value::Negative {
                encoded: n,
                width: w,
                span: endspan(self.offset),
            }),
            2 | 3 => {
                let len = usize::try_from(n).map_err(|_| Error::Limit {
                    kind: "collection length",
                    offset: start,
                })?;
                if len > self.limits.max_collection_len {
                    return Err(Error::Limit {
                        kind: "collection length",
                        offset: start,
                    });
                }
                let data = self.bytes(len)?;
                if major == 2 {
                    Ok(Value::Bytes {
                        value: data,
                        span: endspan(self.offset),
                    })
                } else {
                    let s = String::from_utf8(data).map_err(|_| Error::Invalid {
                        offset: start,
                        message: "text string is not valid UTF-8".into(),
                    })?;
                    Ok(Value::Text {
                        value: s,
                        span: endspan(self.offset),
                    })
                }
            }
            4 | 5 => {
                let count = usize::try_from(n).map_err(|_| Error::Limit {
                    kind: "collection length",
                    offset: start,
                })?;
                if count > self.limits.max_collection_len {
                    return Err(Error::Limit {
                        kind: "collection length",
                        offset: start,
                    });
                }
                let actual = if major == 5 {
                    count.checked_mul(2).ok_or(Error::Limit {
                        kind: "item",
                        offset: start,
                    })?
                } else {
                    count
                };
                let mut children = Vec::with_capacity(
                    actual.min(self.limits.max_items.saturating_sub(self.items)),
                );
                for _ in 0..actual {
                    children.push(self.value(depth + 1)?)
                }
                if major == 4 {
                    Ok(Value::Array {
                        values: children,
                        span: endspan(self.offset),
                    })
                } else {
                    let mut entries = Vec::with_capacity(count);
                    let mut it = children.into_iter();
                    for _ in 0..count {
                        entries.push((it.next().unwrap(), it.next().unwrap()))
                    }
                    for pair in entries.windows(2) {
                        let a = &pair[0].0;
                        let b = &pair[1].0;
                        let ab = canonical_key(a);
                        let bb = canonical_key(b);
                        if ab >= bb {
                            self.diagnostics.push(Diagnostic {
                                kind: if ab == bb {
                                    "duplicate_map_key"
                                } else {
                                    "map_key_order"
                                }
                                .into(),
                                offset: b.span().start,
                                message: if ab == bb {
                                    "duplicate encoded map key"
                                } else {
                                    "map keys are not in deterministic order"
                                }
                                .into(),
                            });
                        }
                    }
                    Ok(Value::Map {
                        entries,
                        span: endspan(self.offset),
                    })
                }
            }
            6 => Ok(Value::Tag {
                tag: n,
                width: w,
                value: Box::new(self.value(depth + 1)?),
                span: endspan(self.offset),
            }),
            _ => unreachable!(),
        }
    }
}
fn put_arg(out: &mut Vec<u8>, major: u8, n: u64) {
    if n < 24 {
        out.push((major << 5) | n as u8)
    } else if n <= u8::MAX as u64 {
        out.extend([(major << 5) | 24, n as u8])
    } else if n <= u16::MAX as u64 {
        out.push((major << 5) | 25);
        out.extend((n as u16).to_be_bytes())
    } else if n <= u32::MAX as u64 {
        out.push((major << 5) | 26);
        out.extend((n as u32).to_be_bytes())
    } else {
        out.push((major << 5) | 27);
        out.extend(n.to_be_bytes())
    }
}
fn canonical_key(v: &Value) -> Vec<u8> {
    let mut out = Vec::new();
    encode(v, &mut out);
    out
}
fn encode(v: &Value, o: &mut Vec<u8>) {
    match v {
        Value::Unsigned { value, .. } => put_arg(o, 0, *value),
        Value::Negative { encoded, .. } => put_arg(o, 1, *encoded),
        Value::Bytes { value, .. } => {
            put_arg(o, 2, value.len() as u64);
            o.extend(value)
        }
        Value::Text { value, .. } => {
            put_arg(o, 3, value.len() as u64);
            o.extend(value.as_bytes())
        }
        Value::Array { values, .. } => {
            put_arg(o, 4, values.len() as u64);
            for x in values {
                encode(x, o)
            }
        }
        Value::Map { entries, .. } => {
            let mut e: Vec<_> = entries.iter().map(|(k, v)| (canonical_key(k), v)).collect();
            e.sort_by(|a, b| a.0.len().cmp(&b.0.len()).then(a.0.cmp(&b.0)));
            put_arg(o, 5, e.len() as u64);
            for (k, v) in e {
                o.extend(k);
                encode(v, o)
            }
        }
        Value::Tag { tag, value, .. } => {
            put_arg(o, 6, *tag);
            encode(value, o)
        }
        Value::Bool { value, .. } => o.push(if *value { 0xf5 } else { 0xf4 }),
        Value::Null { .. } => o.push(0xf6),
        Value::Undefined { .. } => o.push(0xf7),
        Value::Simple { value, .. } => {
            if *value < 24 {
                o.push(0xe0 | *value)
            } else {
                o.extend([0xf8, *value])
            }
        }
        Value::Float { value, width, .. } => {
            if *width == 16 {
                o.push(0xf9);
                o.extend(f64_to_half(*value).to_be_bytes())
            } else if *width == 32 {
                o.push(0xfa);
                o.extend((*value as f32).to_bits().to_be_bytes())
            } else {
                o.push(0xfb);
                o.extend(value.to_bits().to_be_bytes())
            }
        }
    }
}
fn f64_to_half(v: f64) -> u16 {
    let f = v as f32;
    let bits = f.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xff) as i32 - 127 + 15;
    let frac = bits & 0x7fffff;
    if exp <= 0 {
        if exp < -10 {
            return sign;
        }
        let m = (frac | 0x800000) >> (1 - exp);
        return sign | ((m + 0x1000) >> 13) as u16;
    }
    if exp >= 31 {
        return sign | 0x7c00 | if frac == 0 { 0 } else { 0x0200 };
    }
    sign | ((exp as u16) << 10) | ((frac + 0x1000) >> 13) as u16
}
fn f16(h: u16) -> f64 {
    let sign = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let e = (h >> 10) & 31;
    let f = h & 1023;
    if e == 0 {
        sign * (f as f64) * 2f64.powi(-24)
    } else if e == 31 {
        if f == 0 {
            sign * f64::INFINITY
        } else {
            f64::NAN
        }
    } else {
        sign * (1.0 + f as f64 / 1024.0) * 2f64.powi(e as i32 - 15)
    }
}
pub fn inspect<R: Read>(reader: R, limits: Limits) -> Result<Inspection, Error> {
    let mut d = Decoder {
        reader,
        offset: 0,
        limits,
        items: 0,
        deepest: 0,
        diagnostics: Vec::new(),
    };
    let value = d.value(0)?;
    Ok(Inspection {
        value,
        bytes_read: d.offset,
        items: d.items,
        max_depth: d.deepest,
        diagnostics: d.diagnostics,
    })
}
