pub mod diff;
pub mod parser;

use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Normalization {
    #[default]
    Exact,
    Lowercase,
    StripAddresses,
}

impl Normalization {
    pub fn apply(self, frame: &str) -> String {
        match self {
            Self::Exact => frame.to_owned(),
            Self::Lowercase => frame.to_lowercase(),
            Self::StripAddresses => strip_addresses(frame),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Node {
    pub frame: String,
    pub inclusive: f64,
    pub exclusive: f64,
    pub children: Vec<Node>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Tree {
    pub time: Option<String>,
    pub thread: Option<String>,
    pub inclusive: f64,
    pub roots: Vec<Node>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Profile {
    pub samples: usize,
    pub total_weight: f64,
    pub trees: Vec<Tree>,
}

#[derive(Default)]
struct MutableNode {
    inclusive: f64,
    exclusive: f64,
    children: BTreeMap<String, MutableNode>,
}

pub fn aggregate(samples: &[parser::Sample], normalization: Normalization) -> Profile {
    let mut ordered = samples.iter().collect::<Vec<_>>();
    ordered.sort_by(|left, right| {
        (
            &left.time,
            &left.thread,
            &left.frames,
            left.weight.to_bits(),
        )
            .cmp(&(
                &right.time,
                &right.thread,
                &right.frames,
                right.weight.to_bits(),
            ))
    });
    let mut groups = BTreeMap::<(Option<String>, Option<String>), MutableNode>::new();
    let mut total_weight = 0.0;
    for sample in &ordered {
        let root = groups
            .entry((sample.time.clone(), sample.thread.clone()))
            .or_default();
        root.inclusive += sample.weight;
        let mut cursor = root;
        for frame in &sample.frames {
            let name = normalization.apply(frame);
            cursor = cursor.children.entry(name).or_default();
            cursor.inclusive += sample.weight;
        }
        cursor.exclusive += sample.weight;
        total_weight += sample.weight;
    }
    let trees = groups
        .into_iter()
        .map(|((time, thread), root)| Tree {
            time,
            thread,
            inclusive: root.inclusive,
            roots: root
                .children
                .into_iter()
                .map(|(frame, node)| freeze_node(frame, node))
                .collect(),
        })
        .collect();
    Profile {
        samples: samples.len(),
        total_weight,
        trees,
    }
}

pub fn folded(samples: &[parser::Sample], normalization: Normalization) -> String {
    let mut stacks = BTreeMap::<(Option<String>, Option<String>, Vec<String>), f64>::new();
    let mut ordered = samples.iter().collect::<Vec<_>>();
    ordered.sort_by(|left, right| {
        (
            &left.time,
            &left.thread,
            &left.frames,
            left.weight.to_bits(),
        )
            .cmp(&(
                &right.time,
                &right.thread,
                &right.frames,
                right.weight.to_bits(),
            ))
    });
    for sample in ordered {
        let frames = sample
            .frames
            .iter()
            .map(|frame| normalization.apply(frame))
            .collect();
        *stacks
            .entry((sample.time.clone(), sample.thread.clone(), frames))
            .or_default() += sample.weight;
    }
    stacks
        .into_iter()
        .map(|((time, thread, frames), weight)| {
            let mut fields = Vec::new();
            if let Some(time) = time {
                fields.push(format!("time={}", escape_frame(&time)));
            }
            if let Some(thread) = thread {
                fields.push(format!("thread={}", escape_frame(&thread)));
            }
            fields.extend(frames.iter().map(|frame| escape_frame(frame)));
            format!("{} {}", fields.join(";"), format_weight(weight))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn freeze_node(frame: String, node: MutableNode) -> Node {
    Node {
        frame,
        inclusive: node.inclusive,
        exclusive: node.exclusive,
        children: node
            .children
            .into_iter()
            .map(|(name, child)| freeze_node(name, child))
            .collect(),
    }
}

fn format_weight(weight: f64) -> String {
    weight.to_string()
}

fn escape_frame(frame: &str) -> String {
    let mut escaped = String::with_capacity(frame.len());
    for character in frame.chars() {
        if character == ';' || character == '\\' {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

fn strip_addresses(frame: &str) -> String {
    let bytes = frame.as_bytes();
    let mut output = String::with_capacity(frame.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'0'
            && index + 2 < bytes.len()
            && matches!(bytes[index + 1], b'x' | b'X')
            && bytes[index + 2].is_ascii_hexdigit()
        {
            index += 2;
            while index < bytes.len() && bytes[index].is_ascii_hexdigit() {
                index += 1;
            }
            output.push_str("<addr>");
        } else {
            let character = frame[index..]
                .chars()
                .next()
                .expect("valid character boundary");
            output.push(character);
            index += character.len_utf8();
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::{aggregate, folded, Normalization};
    use crate::parser::Sample;

    #[test]
    fn computes_inclusive_exclusive_and_keeps_dimensions() {
        let samples = vec![
            Sample {
                frames: vec!["root".into(), "leaf".into()],
                weight: 3.0,
                time: Some("t1".into()),
                thread: Some("a".into()),
            },
            Sample {
                frames: vec!["root".into(), "other".into()],
                weight: 2.0,
                time: Some("t1".into()),
                thread: Some("a".into()),
            },
            Sample {
                frames: vec!["root".into()],
                weight: 5.0,
                time: Some("t2".into()),
                thread: Some("b".into()),
            },
        ];
        let profile = aggregate(&samples, Normalization::Exact);
        assert_eq!(profile.samples, 3);
        assert_eq!(profile.total_weight, 10.0);
        assert_eq!(profile.trees.len(), 2);
        assert_eq!(profile.trees[0].roots[0].inclusive, 5.0);
        assert_eq!(profile.trees[0].roots[0].exclusive, 0.0);
        assert_eq!(profile.trees[1].roots[0].exclusive, 5.0);
    }

    #[test]
    fn normalization_and_folded_output_are_stable() {
        let samples = vec![Sample {
            frames: vec!["A 0xabc".into()],
            weight: 1.5,
            time: None,
            thread: None,
        }];
        assert_eq!(
            Normalization::StripAddresses.apply(&samples[0].frames[0]),
            "A <addr>"
        );
        assert_eq!(folded(&samples, Normalization::Exact), "A 0xabc 1.5");
    }
}
