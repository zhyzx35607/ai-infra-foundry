use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Segment {
    Literal { text: String },
    Variable { name: String },
    Conditional { name: String, body: Vec<Segment> },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Template {
    pub segments: Vec<Segment>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Context {
    pub values: BTreeMap<String, String>,
    pub conditions: BTreeMap<String, bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fingerprint {
    pub tokenizer: String,
    pub normalization: String,
    pub digest: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Inspection {
    pub rendered: String,
    pub segments: Vec<SegmentReport>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SegmentReport {
    pub index: usize,
    pub kind: String,
    pub rendered_bytes: usize,
    pub fingerprint: Fingerprint,
}

impl Template {
    pub fn parse(input: &str) -> Result<Self, String> {
        let mut p = Parser { input, pos: 0 };
        let segments = p.parse_until(false)?;
        if p.pos != input.len() {
            return Err("unexpected closing directive".into());
        }
        Ok(Self { segments })
    }

    pub fn render(&self, ctx: &Context) -> Result<String, String> {
        render_segments(&self.segments, ctx)
    }

    pub fn inspect(
        &self,
        ctx: &Context,
        tokenizer: &str,
        normalization: &str,
    ) -> Result<Inspection, String> {
        let rendered = self.render(ctx)?;
        let mut reports = Vec::new();
        for (index, segment) in self.segments.iter().enumerate() {
            let part = render_segments(std::slice::from_ref(segment), ctx)?;
            reports.push(SegmentReport {
                index,
                kind: segment_kind(segment).into(),
                rendered_bytes: part.len(),
                fingerprint: fingerprint(&part, tokenizer, normalization),
            });
        }
        Ok(Inspection {
            rendered,
            segments: reports,
        })
    }
}

fn segment_kind(s: &Segment) -> &'static str {
    match s {
        Segment::Literal { .. } => "literal",
        Segment::Variable { .. } => "variable",
        Segment::Conditional { .. } => "conditional",
    }
}

fn render_segments(segments: &[Segment], ctx: &Context) -> Result<String, String> {
    let mut out = String::new();
    for s in segments {
        match s {
            Segment::Literal { text } => out.push_str(text),
            Segment::Variable { name } => out.push_str(
                ctx.values
                    .get(name)
                    .ok_or_else(|| format!("missing variable: {name}"))?,
            ),
            Segment::Conditional { name, body } => {
                if *ctx
                    .conditions
                    .get(name)
                    .ok_or_else(|| format!("missing condition: {name}"))?
                {
                    out.push_str(&render_segments(body, ctx)?);
                }
            }
        }
    }
    Ok(out)
}

struct Parser<'a> {
    input: &'a str,
    pos: usize,
}
impl Parser<'_> {
    fn parse_until(&mut self, nested: bool) -> Result<Vec<Segment>, String> {
        let mut out = Vec::new();
        let mut literal = String::new();
        while self.pos < self.input.len() {
            if self.input[self.pos..].starts_with("{{") {
                if !literal.is_empty() {
                    out.push(Segment::Literal {
                        text: std::mem::take(&mut literal),
                    });
                }
                let end = self.input[self.pos + 2..]
                    .find("}}")
                    .ok_or("unterminated directive")?
                    + self.pos
                    + 2;
                let tag = self.input[self.pos + 2..end].trim();
                self.pos = end + 2;
                if tag == "/if" {
                    if nested {
                        return Ok(out);
                    }
                    return Err("unexpected {{/if}}".into());
                }
                if let Some(name) = tag.strip_prefix("#if ") {
                    let name = valid_name(name.trim())?;
                    let body = self.parse_until(true)?;
                    if !self.input[..self.pos].ends_with("{{/if}}") {
                        return Err("conditional missing {{/if}}".into());
                    }
                    out.push(Segment::Conditional { name, body });
                } else {
                    out.push(Segment::Variable {
                        name: valid_name(tag)?,
                    });
                }
            } else {
                let ch = self.input[self.pos..]
                    .chars()
                    .next()
                    .ok_or("invalid character boundary")?;
                literal.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        if nested {
            return Err("conditional missing {{/if}}".into());
        }
        if !literal.is_empty() {
            out.push(Segment::Literal { text: literal });
        }
        Ok(out)
    }
}
fn valid_name(s: &str) -> Result<String, String> {
    if !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.')
    {
        Ok(s.into())
    } else {
        Err(format!("invalid name: {s}"))
    }
}

pub fn fingerprint(text: &str, tokenizer: &str, normalization: &str) -> Fingerprint {
    let normalized = match normalization {
        "identity" => text.to_owned(),
        "trim" => text.trim().to_owned(),
        "ascii_lowercase" => text.to_ascii_lowercase(),
        _ => text.to_owned(),
    };
    let mut hash = Sha256::new();
    for part in [
        tokenizer.as_bytes(),
        normalization.as_bytes(),
        normalized.as_bytes(),
    ] {
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part);
    }
    Fingerprint {
        tokenizer: tokenizer.into(),
        normalization: normalization.into(),
        digest: format!("{:x}", hash.finalize()),
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkloadReport {
    pub prompt_count: usize,
    pub common_prefix_segments: usize,
    pub common_prefix_bytes: usize,
    pub invalidation_boundaries: Vec<usize>,
    pub distinct_prefixes: Vec<String>,
}

pub fn analyze(
    templates: &[Template],
    contexts: &[Context],
    tokenizer: &str,
    normalization: &str,
) -> Result<WorkloadReport, String> {
    if templates.len() != contexts.len() {
        return Err("templates and contexts must have equal lengths".into());
    }
    let inspections: Vec<_> = templates
        .iter()
        .zip(contexts)
        .map(|(t, c)| t.inspect(c, tokenizer, normalization))
        .collect::<Result<_, _>>()?;
    if inspections.is_empty() {
        return Ok(WorkloadReport {
            prompt_count: 0,
            common_prefix_segments: 0,
            common_prefix_bytes: 0,
            invalidation_boundaries: Vec::new(),
            distinct_prefixes: Vec::new(),
        });
    }
    let first = &inspections[0];
    let mut common = first.segments.len();
    for item in inspections.iter().skip(1) {
        common = common.min(item.segments.len());
        for i in 0..common {
            if first.segments[i].fingerprint.digest != item.segments[i].fingerprint.digest {
                common = i;
                break;
            }
        }
    }
    let common_bytes = first
        .segments
        .iter()
        .take(common)
        .map(|s| s.rendered_bytes)
        .sum();
    let mut boundaries = BTreeSet::new();
    let mut prefixes = BTreeSet::new();
    for item in &inspections {
        let boundary = (0..first.segments.len().min(item.segments.len()))
            .find(|&i| first.segments[i].fingerprint.digest != item.segments[i].fingerprint.digest)
            .unwrap_or(first.segments.len().min(item.segments.len()));
        boundaries.insert(boundary);
        prefixes.insert(
            item.segments
                .iter()
                .take(boundary)
                .map(|s| s.fingerprint.digest.as_str())
                .collect::<Vec<_>>()
                .join(":"),
        );
    }
    Ok(WorkloadReport {
        prompt_count: inspections.len(),
        common_prefix_segments: common,
        common_prefix_bytes: common_bytes,
        invalidation_boundaries: boundaries.into_iter().collect(),
        distinct_prefixes: prefixes.into_iter().collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_render_and_bounded_conditionals() {
        let t = Template::parse("Hello, {{name}}!{{#if detail}}\n{{detail}}{{/if}}.").unwrap();
        let c = Context {
            values: BTreeMap::from([
                ("name".into(), "A {{ literal }}".into()),
                ("detail".into(), "exact\ntext".into()),
            ]),
            conditions: BTreeMap::from([("detail".into(), true)]),
        };
        assert_eq!(
            t.render(&c).unwrap(),
            "Hello, A {{ literal }}!\nexact\ntext."
        );
        let mut off = c.clone();
        off.conditions.insert("detail".into(), false);
        assert_eq!(t.render(&off).unwrap(), "Hello, A {{ literal }}!.");
    }
    #[test]
    fn tokenizer_identity_and_boundary_invalidation() {
        assert_ne!(
            fingerprint("same", "tok-a", "identity").digest,
            fingerprint("same", "tok-b", "identity").digest
        );
        let a = Template::parse("system fixed {{x}} end").unwrap();
        let b = Template::parse("system fixed {{x}} changed").unwrap();
        let contexts = vec![
            Context {
                values: BTreeMap::from([("x".into(), "one".into())]),
                ..Context::default()
            },
            Context {
                values: BTreeMap::from([("x".into(), "one".into())]),
                ..Context::default()
            },
        ];
        let report = analyze(&[a.clone(), b], &contexts, "tok", "identity").unwrap();
        assert_eq!(report.common_prefix_segments, 2);
        assert_eq!(report.invalidation_boundaries, vec![2, 3]);
    }
}
