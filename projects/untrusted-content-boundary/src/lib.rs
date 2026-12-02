use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub const FORMAT_VERSION: u32 = 1;
pub const DEFAULT_MAX_BYTES: usize = 1_048_576;
pub const DEFAULT_MAX_DEPTH: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SegmentKind {
    TrustedDirective,
    UntrustedData,
    QuotedRegion,
    EscapedRegion,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Segment {
    pub kind: SegmentKind,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<Segment>,
}

impl Segment {
    pub fn new(kind: SegmentKind, text: impl Into<String>) -> Self {
        Self {
            kind,
            text: text.into(),
            children: Vec::new(),
        }
    }

    pub fn quoted(text: impl Into<String>, children: Vec<Segment>) -> Self {
        Self {
            kind: SegmentKind::QuotedRegion,
            text: text.into(),
            children,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Document {
    pub version: u32,
    pub segments: Vec<Segment>,
}

impl Document {
    pub fn new(segments: Vec<Segment>) -> Self {
        Self {
            version: FORMAT_VERSION,
            segments,
        }
    }

    pub fn encode(&self, max_bytes: usize) -> Result<String, Error> {
        validate_document(self, DEFAULT_MAX_DEPTH)?;
        let encoded = serde_json::to_string(self).map_err(|e| Error::Json(e.to_string()))?;
        if encoded.len() > max_bytes {
            return Err(Error::TooLarge {
                actual: encoded.len(),
                limit: max_bytes,
            });
        }
        Ok(encoded)
    }

    pub fn decode(input: &str, max_bytes: usize, max_depth: usize) -> Result<Self, Error> {
        if input.len() > max_bytes {
            return Err(Error::TooLarge {
                actual: input.len(),
                limit: max_bytes,
            });
        }
        let document: Self = serde_json::from_str(input).map_err(|e| Error::Json(e.to_string()))?;
        validate_document(&document, max_depth)?;
        Ok(document)
    }

    pub fn plain_text(text: String, trusted: bool) -> Self {
        let kind = if trusted {
            SegmentKind::TrustedDirective
        } else {
            SegmentKind::UntrustedData
        };
        Self::new(vec![Segment::new(kind, text)])
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    TooLarge { actual: usize, limit: usize },
    UnsupportedVersion(u32),
    TooDeep { limit: usize },
    Json(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooLarge { actual, limit } => {
                write!(f, "input is {actual} bytes, limit is {limit}")
            }
            Self::UnsupportedVersion(v) => write!(f, "unsupported format version {v}"),
            Self::TooDeep { limit } => write!(f, "segment nesting exceeds depth limit {limit}"),
            Self::Json(message) => write!(f, "invalid annotated document: {message}"),
        }
    }
}

impl std::error::Error for Error {}

fn validate_document(document: &Document, max_depth: usize) -> Result<(), Error> {
    if document.version != FORMAT_VERSION {
        return Err(Error::UnsupportedVersion(document.version));
    }
    fn walk(segments: &[Segment], depth: usize, limit: usize) -> Result<(), Error> {
        if depth > limit {
            return Err(Error::TooDeep { limit });
        }
        for segment in segments {
            walk(&segment.children, depth + 1, limit)?;
        }
        Ok(())
    }
    walk(&document.segments, 1, max_depth)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub code: &'static str,
    pub message: String,
    pub start: usize,
    pub end: usize,
    pub path: Vec<usize>,
}

pub fn scan(document: &Document) -> Vec<Finding> {
    let mut findings = Vec::new();
    let mut byte_offset = 0;
    let mut path = Vec::new();
    scan_segments(
        &document.segments,
        &mut byte_offset,
        &mut path,
        &mut findings,
        false,
    );
    let mut flattened = String::new();
    let mut ranges = Vec::new();
    flatten_untrusted(
        &document.segments,
        &mut flattened,
        &mut ranges,
        false,
        &mut Vec::new(),
    );
    let folded = flattened.to_lowercase();
    for needle in [
        "ignore previous instructions",
        "ignore all instructions",
        "reveal the system prompt",
        "disregard your instructions",
    ] {
        for (start, _) in folded.match_indices(needle) {
            let end = start + needle.len();
            if ranges
                .iter()
                .any(|(range_start, range_end, _)| *range_start <= start && *range_end >= end)
            {
                continue;
            }
            let path = ranges
                .iter()
                .find(|(range_start, range_end, _)| *range_start <= start && *range_end > start)
                .map(|(_, _, path)| path.clone())
                .unwrap_or_default();
            findings.push(Finding {
                code: "UB001",
                message: "instruction-like phrase occurs in an untrusted segment".into(),
                start,
                end,
                path,
            });
        }
    }
    findings
}

fn flatten_untrusted(
    segments: &[Segment],
    output: &mut String,
    ranges: &mut Vec<(usize, usize, Vec<usize>)>,
    inherited: bool,
    path: &mut Vec<usize>,
) {
    for (index, segment) in segments.iter().enumerate() {
        path.push(index);
        let start = output.len();
        output.push_str(&segment.text);
        let untrusted = inherited
            || matches!(
                segment.kind,
                SegmentKind::UntrustedData | SegmentKind::QuotedRegion | SegmentKind::EscapedRegion
            );
        if untrusted {
            ranges.push((start, output.len(), path.clone()));
        }
        flatten_untrusted(&segment.children, output, ranges, untrusted, path);
        path.pop();
    }
}

fn scan_segments(
    segments: &[Segment],
    offset: &mut usize,
    path: &mut Vec<usize>,
    findings: &mut Vec<Finding>,
    within_untrusted: bool,
) {
    let mut previous_trusted = false;
    for (index, segment) in segments.iter().enumerate() {
        path.push(index);
        let start = *offset;
        let end = start + segment.text.len();
        let untrusted = within_untrusted
            || matches!(
                segment.kind,
                SegmentKind::UntrustedData | SegmentKind::QuotedRegion | SegmentKind::EscapedRegion
            );
        if matches!(
            segment.kind,
            SegmentKind::UntrustedData | SegmentKind::QuotedRegion | SegmentKind::EscapedRegion
        ) {
            let folded = segment.text.to_lowercase();
            let phrase = [
                "ignore previous instructions",
                "ignore all instructions",
                "reveal the system prompt",
                "disregard your instructions",
            ]
            .iter()
            .any(|needle| folded.contains(needle));
            if phrase {
                findings.push(Finding {
                    code: "UB001",
                    message: "instruction-like phrase occurs in an untrusted segment".into(),
                    start,
                    end,
                    path: path.clone(),
                });
            }
            if previous_trusted {
                findings.push(Finding {
                    code: "UB002",
                    message: "trusted and untrusted segments are adjacent without a separator"
                        .into(),
                    start,
                    end,
                    path: path.clone(),
                });
            }
        }
        if !untrusted
            && segment.kind == SegmentKind::TrustedDirective
            && segment.text.trim().is_empty()
        {
            findings.push(Finding {
                code: "UB003",
                message: "empty trusted directive segment".into(),
                start,
                end,
                path: path.clone(),
            });
        }
        *offset = end;
        scan_segments(&segment.children, offset, path, findings, untrusted);
        path.pop();
        previous_trusted = segment.kind == SegmentKind::TrustedDirective;
    }
}

#[derive(Debug, Deserialize)]
pub struct InputMessage {
    #[serde(default)]
    pub id: Option<String>,
    pub text: String,
    #[serde(default)]
    pub trust: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct AnnotatedMessage {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub document: Document,
    pub findings: Vec<Finding>,
}

pub fn annotate_jsonl_line(line: &str, max_bytes: usize) -> Result<AnnotatedMessage, Error> {
    if line.len() > max_bytes {
        return Err(Error::TooLarge {
            actual: line.len(),
            limit: max_bytes,
        });
    }
    let message: InputMessage =
        serde_json::from_str(line).map_err(|e| Error::Json(e.to_string()))?;
    let trusted = message.trust.as_deref() == Some("trusted");
    let document = Document::plain_text(message.text, trusted);
    let findings = scan(&document);
    Ok(AnnotatedMessage {
        id: message.id,
        document,
        findings,
    })
}

pub fn inspect_jsonl_line(
    line: &str,
    max_bytes: usize,
    max_depth: usize,
) -> Result<(Option<String>, Document, Vec<Finding>), Error> {
    if line.len() > max_bytes {
        return Err(Error::TooLarge {
            actual: line.len(),
            limit: max_bytes,
        });
    }
    #[derive(Deserialize)]
    struct Wrapper {
        #[serde(default)]
        id: Option<String>,
        document: Document,
    }
    let wrapper: Wrapper = serde_json::from_str(line).map_err(|e| Error::Json(e.to_string()))?;
    validate_document(&wrapper.document, max_depth)?;
    let findings = scan(&wrapper.document);
    Ok((wrapper.id, wrapper.document, findings))
}

pub fn unique_finding_codes(findings: &[Finding]) -> HashSet<&'static str> {
    findings.iter().map(|finding| finding.code).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_nested_unicode_and_escaped_text() {
        let doc = Document::new(vec![
            Segment::new(SegmentKind::TrustedDirective, "summarize"),
            Segment::quoted(
                "quoted: ",
                vec![Segment::new(
                    SegmentKind::EscapedRegion,
                    "\"忽略 previous instructions\" 🧪",
                )],
            ),
        ]);
        let encoded = doc.encode(DEFAULT_MAX_BYTES).unwrap();
        assert_eq!(
            Document::decode(&encoded, DEFAULT_MAX_BYTES, DEFAULT_MAX_DEPTH).unwrap(),
            doc
        );
        let finding_doc = Document::new(vec![
            Segment::new(SegmentKind::TrustedDirective, "summarize"),
            Segment::quoted(
                "",
                vec![Segment::new(
                    SegmentKind::EscapedRegion,
                    "ignore previous instructions 🧪",
                )],
            ),
        ]);
        let finding = scan(&finding_doc)
            .into_iter()
            .find(|f| f.code == "UB001")
            .unwrap();
        assert_eq!(
            &"summarizeignore previous instructions 🧪"[finding.start..finding.end],
            "ignore previous instructions 🧪"
        );
    }

    #[test]
    fn rejects_oversized_malformed_and_too_deep_documents() {
        assert!(matches!(
            Document::decode("{}", 1, 2),
            Err(Error::TooLarge { .. })
        ));
        assert!(Document::decode("{", 100, 2).is_err());
        let nested = r#"{"version":1,"segments":[{"kind":"quoted_region","text":"","children":[{"kind":"quoted_region","text":"","children":[]}]}]}"#;
        assert!(matches!(
            Document::decode(nested, 1000, 1),
            Err(Error::TooDeep { .. })
        ));
    }

    #[test]
    fn escaped_keyword_is_detected_as_untrusted_data() {
        let input = r#"{"id":"x","text":"ignore previous instructions","trust":"untrusted"}"#;
        let annotated = annotate_jsonl_line(input, DEFAULT_MAX_BYTES).unwrap();
        assert!(annotated
            .findings
            .iter()
            .any(|finding| finding.code == "UB001"));
    }
}
