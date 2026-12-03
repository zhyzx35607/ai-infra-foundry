use crate::model::{Diagnostic, Span, SpanLink};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::io::{self, BufRead};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub max_line_bytes: usize,
    pub max_records: usize,
    pub max_spans: usize,
    pub max_total_links: usize,
    pub max_total_attribute_bytes: usize,
    pub max_links_per_span: usize,
    pub max_attributes_per_link: usize,
    pub max_attribute_bytes: usize,
    pub max_diagnostics: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_line_bytes: 1_048_576,
            max_records: 100_000,
            max_spans: 100_000,
            max_total_links: 500_000,
            max_total_attribute_bytes: 16_777_216,
            max_links_per_span: 10_000,
            max_attributes_per_link: 256,
            max_attribute_bytes: 65_536,
            max_diagnostics: 10_000,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct IngestResult {
    pub spans: Vec<Span>,
    pub diagnostics: Vec<Diagnostic>,
}

struct RecordError {
    path: String,
    message: String,
}

/// Reads one OTLP-style span object per JSONL record.
///
/// The line reader retains at most `limits.max_line_bytes` bytes for any record,
/// even when the input contains a much longer line. Invalid records are
/// diagnosed and skipped; accepted spans retain their input order.
pub fn read_jsonl<R: BufRead>(mut reader: R, limits: Limits) -> io::Result<IngestResult> {
    let mut spans = Vec::with_capacity(limits.max_spans.min(4096));
    let mut diagnostics = Vec::new();
    let mut line_number = 0usize;
    let mut total_links = 0usize;
    let mut total_attribute_bytes = 0usize;
    let mut span_limit_reported = false;
    let mut diagnostic_limit_reported = false;

    loop {
        if line_number >= limits.max_records {
            if !reader.fill_buf()?.is_empty() {
                let next_line = line_number.saturating_add(1);
                push_record_limit_diagnostic(
                    &mut diagnostics,
                    limits.max_diagnostics,
                    diagnostic(
                        "record_limit_exceeded",
                        format!("JSONL record count exceeds {} limit", limits.max_records),
                        format!("lines[{next_line}]"),
                        None,
                        None,
                    ),
                );
            }
            break;
        }
        let Some((mut line, overlong)) = read_bounded_line(&mut reader, limits.max_line_bytes)?
        else {
            break;
        };
        line_number = line_number.saturating_add(1);
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        if overlong {
            push_diagnostic(
                &mut diagnostics,
                limits.max_diagnostics,
                &mut diagnostic_limit_reported,
                diagnostic(
                    "line_too_long",
                    format!("record exceeds {} byte limit", limits.max_line_bytes),
                    format!("lines[{line_number}]"),
                    None,
                    None,
                ),
            );
            continue;
        }

        if spans.len() >= limits.max_spans {
            if !span_limit_reported {
                push_diagnostic(
                    &mut diagnostics,
                    limits.max_diagnostics,
                    &mut diagnostic_limit_reported,
                    diagnostic(
                        "span_limit_exceeded",
                        format!("accepted span count exceeds {} limit", limits.max_spans),
                        format!("lines[{line_number}]"),
                        None,
                        None,
                    ),
                );
                span_limit_reported = true;
            }
            continue;
        }

        let value: Value = match serde_json::from_slice(&line) {
            Ok(value) => value,
            Err(error) => {
                push_diagnostic(
                    &mut diagnostics,
                    limits.max_diagnostics,
                    &mut diagnostic_limit_reported,
                    diagnostic(
                        "invalid_json",
                        format!("invalid JSON record: {error}"),
                        format!("lines[{line_number}]"),
                        None,
                        None,
                    ),
                );
                continue;
            }
        };

        let index = spans.len();
        match parse_span(&value, index, line_number, limits) {
            Ok((span, attribute_bytes)) => {
                if total_links.saturating_add(span.links.len()) > limits.max_total_links {
                    push_diagnostic(
                        &mut diagnostics,
                        limits.max_diagnostics,
                        &mut diagnostic_limit_reported,
                        diagnostic(
                            "link_limit_exceeded",
                            format!("total link count exceeds {} limit", limits.max_total_links),
                            format!("spans[{index}].links"),
                            Some(span.trace_id),
                            Some(span.span_id),
                        ),
                    );
                    continue;
                }
                if total_attribute_bytes.saturating_add(attribute_bytes)
                    > limits.max_total_attribute_bytes
                {
                    push_diagnostic(
                        &mut diagnostics,
                        limits.max_diagnostics,
                        &mut diagnostic_limit_reported,
                        diagnostic(
                            "attribute_limit_exceeded",
                            format!(
                                "total link attribute bytes exceed {} limit",
                                limits.max_total_attribute_bytes
                            ),
                            format!("spans[{index}].links"),
                            Some(span.trace_id),
                            Some(span.span_id),
                        ),
                    );
                    continue;
                }
                total_links += span.links.len();
                total_attribute_bytes += attribute_bytes;
                spans.push(span);
            }
            Err(error) => push_diagnostic(
                &mut diagnostics,
                limits.max_diagnostics,
                &mut diagnostic_limit_reported,
                diagnostic("invalid_span", error.message, error.path, None, None),
            ),
        }
    }

    Ok(IngestResult { spans, diagnostics })
}

fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    max_bytes: usize,
) -> io::Result<Option<(Vec<u8>, bool)>> {
    let mut line = Vec::with_capacity(max_bytes.min(8192));
    let mut overlong = false;
    let mut read_any = false;

    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return if read_any {
                Ok(Some((line, overlong)))
            } else {
                Ok(None)
            };
        }

        let newline = available.iter().position(|byte| *byte == b'\n');
        let consumed = newline.map_or(available.len(), |position| position + 1);
        let content_len = newline.unwrap_or(available.len());
        let remaining = max_bytes.saturating_sub(line.len());
        let retained = content_len.min(remaining);
        line.extend_from_slice(&available[..retained]);
        if content_len > retained {
            overlong = true;
        }
        read_any = true;
        reader.consume(consumed);

        if newline.is_some() {
            return Ok(Some((line, overlong)));
        }
    }
}

fn parse_span(
    value: &Value,
    index: usize,
    line: usize,
    limits: Limits,
) -> Result<(Span, usize), RecordError> {
    let object = value.as_object().ok_or_else(|| RecordError {
        path: format!("lines[{line}]"),
        message: "span record must be a JSON object".into(),
    })?;
    let trace_id = required_id(object, &["traceId", "trace_id"], 32, "traceId", line)?;
    let span_id = required_id(object, &["spanId", "span_id"], 16, "spanId", line)?;
    let parent_span_id = optional_parent_id(object, line)?;
    let links_value = get(object, &["links"]);
    let links_array = match links_value {
        None | Some(Value::Null) => &[][..],
        Some(Value::Array(links)) => links.as_slice(),
        Some(_) => {
            return Err(RecordError {
                path: format!("lines[{line}].links"),
                message: "links must be an array".into(),
            });
        }
    };
    if links_array.len() > limits.max_links_per_span {
        return Err(RecordError {
            path: format!("lines[{line}].links"),
            message: format!(
                "span link count {} exceeds {} limit",
                links_array.len(),
                limits.max_links_per_span
            ),
        });
    }

    let mut links = Vec::with_capacity(links_array.len());
    let mut attribute_bytes = 0usize;
    for (link_index, link_value) in links_array.iter().enumerate() {
        let link_path = format!("lines[{line}].links[{link_index}]");
        let (link, link_attribute_bytes) = parse_link(link_value, &link_path, limits)?;
        attribute_bytes = attribute_bytes.saturating_add(link_attribute_bytes);
        links.push(link);
    }

    Ok((
        Span {
            trace_id,
            span_id,
            parent_span_id,
            links,
            index,
            line,
        },
        attribute_bytes,
    ))
}

fn parse_link(value: &Value, path: &str, limits: Limits) -> Result<(SpanLink, usize), RecordError> {
    let object = value.as_object().ok_or_else(|| RecordError {
        path: path.into(),
        message: "span link must be a JSON object".into(),
    })?;
    let nested_context = get(object, &["spanContext", "span_context"]);
    let (context, context_path) = match nested_context.and_then(Value::as_object) {
        Some(context) => {
            let name = if object.contains_key("spanContext") {
                "spanContext"
            } else {
                "span_context"
            };
            (context, format!("{path}.{name}"))
        }
        None => (object, path.to_owned()),
    };
    let trace_id = required_id_from(
        context,
        &["traceId", "trace_id"],
        32,
        "traceId",
        &context_path,
    )?;
    let span_id = required_id_from(context, &["spanId", "span_id"], 16, "spanId", &context_path)?;
    let attributes_value = get(object, &["attributes"]);
    let attributes = match attributes_value {
        None | Some(Value::Null) => BTreeMap::new(),
        Some(Value::Object(attributes)) => attributes
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
        Some(Value::Array(attributes)) => {
            if attributes.len() > limits.max_attributes_per_link {
                return Err(RecordError {
                    path: format!("{path}.attributes"),
                    message: format!(
                        "attribute count {} exceeds {} limit",
                        attributes.len(),
                        limits.max_attributes_per_link
                    ),
                });
            }
            let mut normalized = BTreeMap::new();
            for (attribute_index, attribute) in attributes.iter().enumerate() {
                let attribute_path = format!("{path}.attributes[{attribute_index}]");
                let attribute_object = attribute.as_object().ok_or_else(|| RecordError {
                    path: attribute_path.clone(),
                    message: "attribute must be an object".into(),
                })?;
                let key = attribute_object
                    .get("key")
                    .and_then(Value::as_str)
                    .filter(|key| !key.is_empty())
                    .ok_or_else(|| RecordError {
                        path: format!("{attribute_path}.key"),
                        message: "attribute key must be a nonempty string".into(),
                    })?;
                let value = attribute_object.get("value").ok_or_else(|| RecordError {
                    path: format!("{attribute_path}.value"),
                    message: "attribute value is required".into(),
                })?;
                if normalized.insert(key.to_owned(), value.clone()).is_some() {
                    return Err(RecordError {
                        path: format!("{attribute_path}.key"),
                        message: "duplicate attribute key".into(),
                    });
                }
            }
            normalized
        }
        Some(_) => {
            return Err(RecordError {
                path: format!("{path}.attributes"),
                message: "link attributes must be an object or array".into(),
            });
        }
    };
    if attributes.len() > limits.max_attributes_per_link {
        return Err(RecordError {
            path: format!("{path}.attributes"),
            message: format!(
                "attribute count {} exceeds {} limit",
                attributes.len(),
                limits.max_attributes_per_link
            ),
        });
    }
    if attributes.keys().any(|key| key.is_empty()) {
        return Err(RecordError {
            path: format!("{path}.attributes"),
            message: "attribute keys must be nonempty strings".into(),
        });
    }
    let attribute_bytes = serde_json::to_vec(&attributes)
        .map_err(|error| RecordError {
            path: format!("{path}.attributes"),
            message: format!("attributes cannot be serialized: {error}"),
        })?
        .len();
    if attribute_bytes > limits.max_attribute_bytes {
        return Err(RecordError {
            path: format!("{path}.attributes"),
            message: format!(
                "attribute bytes {attribute_bytes} exceeds {} limit",
                limits.max_attribute_bytes
            ),
        });
    }

    Ok((
        SpanLink {
            trace_id,
            span_id,
            attributes,
        },
        attribute_bytes,
    ))
}

fn required_id(
    object: &Map<String, Value>,
    names: &[&str],
    width: usize,
    field: &str,
    line: usize,
) -> Result<String, RecordError> {
    required_id_from(object, names, width, field, &format!("lines[{line}]"))
}

fn required_id_from(
    object: &Map<String, Value>,
    names: &[&str],
    width: usize,
    field: &str,
    base_path: &str,
) -> Result<String, RecordError> {
    let path = format!(
        "{base_path}.{}",
        names
            .iter()
            .find(|name| object.contains_key(**name))
            .copied()
            .unwrap_or(field)
    );
    let value = get(object, names).ok_or_else(|| RecordError {
        path: path.clone(),
        message: format!("missing required {field}"),
    })?;
    let value = value.as_str().ok_or_else(|| RecordError {
        path: path.clone(),
        message: format!("{field} must be a hexadecimal string"),
    })?;
    if !valid_id(value, width) {
        return Err(RecordError {
            path,
            message: format!("{field} must be {width} nonzero hexadecimal characters"),
        });
    }
    Ok(value.to_ascii_lowercase())
}

fn optional_parent_id(
    object: &Map<String, Value>,
    line: usize,
) -> Result<Option<String>, RecordError> {
    let Some(value) = get(object, &["parentSpanId", "parent_span_id"]) else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    let field_name = if object.contains_key("parentSpanId") {
        "parentSpanId"
    } else {
        "parent_span_id"
    };
    let path = format!("lines[{line}].{field_name}");
    let value = value.as_str().ok_or_else(|| RecordError {
        path: path.clone(),
        message: "parentSpanId must be a hexadecimal string".into(),
    })?;
    if value.is_empty() || (value.len() == 16 && value.bytes().all(|byte| byte == b'0')) {
        return Ok(None);
    }
    if !valid_id(value, 16) {
        return Err(RecordError {
            path,
            message: "parentSpanId must be 16 nonzero hexadecimal characters".into(),
        });
    }
    Ok(Some(value.to_ascii_lowercase()))
}

fn get<'a>(object: &'a Map<String, Value>, names: &[&str]) -> Option<&'a Value> {
    names.iter().find_map(|name| object.get(*name))
}

fn valid_id(value: &str, width: usize) -> bool {
    value.len() == width
        && value.bytes().all(|byte| byte.is_ascii_hexdigit())
        && value.bytes().any(|byte| byte != b'0')
}

fn diagnostic(
    code: &str,
    message: String,
    evidence_path: String,
    trace_id: Option<String>,
    span_id: Option<String>,
) -> Diagnostic {
    Diagnostic {
        code: code.into(),
        message,
        evidence_path,
        trace_id,
        span_id,
    }
}

fn push_diagnostic(
    diagnostics: &mut Vec<Diagnostic>,
    limit: usize,
    limit_reported: &mut bool,
    diagnostic: Diagnostic,
) {
    if diagnostics.len() < limit {
        diagnostics.push(diagnostic);
    } else if !*limit_reported {
        if let Some(last) = diagnostics.last_mut() {
            *last = Diagnostic {
                code: "diagnostic_limit_reached".into(),
                message: "additional ingestion diagnostics were omitted".into(),
                evidence_path: "lines[*]".into(),
                trace_id: None,
                span_id: None,
            };
        }
        *limit_reported = true;
    }
}

fn push_record_limit_diagnostic(
    diagnostics: &mut Vec<Diagnostic>,
    limit: usize,
    diagnostic: Diagnostic,
) {
    if diagnostics.len() < limit {
        diagnostics.push(diagnostic);
    } else if let Some(last) = diagnostics.last_mut() {
        *last = diagnostic;
    } else {
        diagnostics.push(diagnostic);
    }
}

#[cfg(test)]
mod tests {
    use super::{read_jsonl, Limits};
    use std::io::Cursor;

    #[test]
    fn normalizes_ids_and_otlp_link_attributes() {
        let input = concat!(
            r#"{"traceId":"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA","spanId":"BBBBBBBBBBBBBBBB","parentSpanId":"0000000000000000","links":[{"traceId":"CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC","spanId":"DDDDDDDDDDDDDDDD","attributes":[{"key":"sampled","value":{"boolValue":true}},{"key":"attempt","value":{"intValue":"3"}}]}]}"#,
            "\n"
        );
        let result = read_jsonl(Cursor::new(input), Limits::default()).expect("read JSONL");

        assert!(result.diagnostics.is_empty());
        assert_eq!(result.spans.len(), 1);
        let span = &result.spans[0];
        assert_eq!(span.trace_id, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
        assert_eq!(span.parent_span_id, None);
        assert_eq!(span.links[0].trace_id, "cccccccccccccccccccccccccccccccc");
        assert_eq!(span.links[0].attributes.len(), 2);
        assert_eq!(span.links[0].attributes["sampled"]["boolValue"], true);
    }

    #[test]
    fn rejects_malformed_and_overlong_records_with_physical_paths() {
        let input = concat!(
            "{\"traceId\":\"11111111111111111111111111111111\",\"spanId\":\"bad\"}\n",
            "{\"padding\":\"this record is longer than the configured line byte bound\"}\n"
        );
        let limits = Limits {
            max_line_bytes: 64,
            ..Limits::default()
        };
        let result = read_jsonl(Cursor::new(input), limits).expect("read JSONL");

        assert!(result.spans.is_empty());
        assert_eq!(result.diagnostics.len(), 2);
        assert_eq!(result.diagnostics[0].evidence_path, "lines[1].spanId");
        assert_eq!(result.diagnostics[1].code, "line_too_long");
        assert_eq!(result.diagnostics[1].evidence_path, "lines[2]");
    }

    #[test]
    fn caps_all_records_and_reports_the_first_unread_line() {
        let input = concat!(
            r#"{"traceId":"11111111111111111111111111111111","spanId":"0000000000000001"}"#,
            "\n",
            r#"{"traceId":"11111111111111111111111111111111","spanId":"0000000000000002"}"#,
            "\n"
        );
        let limits = Limits {
            max_records: 1,
            ..Limits::default()
        };
        let result = read_jsonl(Cursor::new(input), limits).expect("read JSONL");

        assert_eq!(result.spans.len(), 1);
        assert_eq!(result.diagnostics.len(), 1);
        assert_eq!(result.diagnostics[0].code, "record_limit_exceeded");
        assert_eq!(result.diagnostics[0].evidence_path, "lines[2]");
    }
}
