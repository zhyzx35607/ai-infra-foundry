use std::collections::BTreeMap;

use serde_json::{Map, Number, Value};

use crate::model::{Span, SpanStatus};

/// Resource limits applied before a span is admitted to the metrics engine.
#[derive(Clone, Debug)]
pub struct DecoderLimits {
    /// Maximum encoded size of one JSON document, in bytes.
    pub max_frame_bytes: usize,
    /// Maximum encoded size of an individual span attribute, including its key.
    pub max_attribute_bytes: usize,
    /// Maximum number of attributes retained on one span.
    pub max_attributes: usize,
}

impl Default for DecoderLimits {
    fn default() -> Self {
        Self {
            max_frame_bytes: 1_048_576,
            max_attribute_bytes: 8_192,
            max_attributes: 128,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecoderDiagnostic {
    pub line: Option<usize>,
    pub code: String,
    pub message: String,
}

impl DecoderDiagnostic {
    fn new(line: usize, code: &str, message: impl Into<String>) -> Self {
        Self {
            line: Some(line),
            code: code.to_owned(),
            message: message.into(),
        }
    }
}

/// Incrementally frames and decodes OTLP-JSON documents or one-span-per-line JSON.
///
/// Complete JSON objects are emitted as soon as their closing delimiter arrives, so
/// OTLP documents may span multiple calls to [`feed`](Self::feed). Each document is
/// bounded by `max_frame_bytes`, and each normalized span is bounded by the configured
/// attribute limits.
pub struct SpanDecoder {
    limits: DecoderLimits,
    buffer: Vec<u8>,
    current_line: usize,
    discarding_oversize_frame: bool,
    discarding_json: bool,
    discard_depth: usize,
    discard_in_string: bool,
    discard_escape: bool,
}

impl SpanDecoder {
    pub fn new(mut limits: DecoderLimits) -> Self {
        limits.max_frame_bytes = limits.max_frame_bytes.max(1);
        limits.max_attribute_bytes = limits.max_attribute_bytes.max(1);
        Self {
            limits,
            buffer: Vec::new(),
            current_line: 1,
            discarding_oversize_frame: false,
            discarding_json: false,
            discard_depth: 0,
            discard_in_string: false,
            discard_escape: false,
        }
    }

    /// Add a byte chunk and return every span or diagnostic completed by the chunk.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Result<Span, DecoderDiagnostic>> {
        let mut output = Vec::new();
        let mut offset = 0;

        while offset < bytes.len() {
            if self.discarding_oversize_frame {
                if self.discarding_json {
                    while offset < bytes.len() && self.discarding_oversize_frame {
                        let byte = bytes[offset];
                        offset += 1;
                        self.current_line += usize::from(byte == b'\n');
                        if self.consume_discarded_json_byte(byte) {
                            self.discarding_json = false;
                            self.discarding_oversize_frame = false;
                        }
                    }
                    if self.discarding_oversize_frame {
                        return output;
                    }
                } else {
                    if let Some(newline) = bytes[offset..].iter().position(|byte| *byte == b'\n') {
                        self.current_line += 1;
                        offset += newline + 1;
                        self.discarding_oversize_frame = false;
                    } else {
                        return output;
                    }
                }
                continue;
            }

            let available = self
                .limits
                .max_frame_bytes
                .saturating_sub(self.buffer.len());
            if available == 0 {
                output.push(Err(self.oversize_diagnostic()));
                self.begin_oversize_discard();
                continue;
            }

            let chunk_len = available.min(bytes.len() - offset);
            self.buffer
                .extend_from_slice(&bytes[offset..offset + chunk_len]);
            offset += chunk_len;
            output.extend(self.consume_complete_documents());

            if self.buffer.len() == self.limits.max_frame_bytes && offset < bytes.len() {
                output.push(Err(self.oversize_diagnostic()));
                self.begin_oversize_discard();
            }
        }

        output
    }

    /// Finish the stream, reporting a truncated final document if one remains.
    pub fn finish(&mut self) -> Vec<Result<Span, DecoderDiagnostic>> {
        let mut output = self.consume_complete_documents();
        self.consume_leading_whitespace();
        if !self.buffer.is_empty() {
            if self.buffer.len() == self.limits.max_frame_bytes {
                output.push(Err(self.oversize_diagnostic()));
                self.discard_buffer();
            } else {
                output.push(Err(DecoderDiagnostic::new(
                    self.current_line,
                    "incomplete_json",
                    "input ended before the JSON document was complete",
                )));
                self.buffer.clear();
            }
        }
        self.discarding_oversize_frame = false;
        self.discarding_json = false;
        output
    }

    fn oversize_diagnostic(&self) -> DecoderDiagnostic {
        DecoderDiagnostic::new(
            self.current_line,
            "frame_too_large",
            format!(
                "JSON document reached or exceeded the {} byte limit",
                self.limits.max_frame_bytes
            ),
        )
    }

    fn begin_oversize_discard(&mut self) {
        self.discarding_oversize_frame = true;
        self.discarding_json = false;
        self.discard_depth = 0;
        self.discard_in_string = false;
        self.discard_escape = false;

        let mut started = false;
        for index in 0..self.buffer.len() {
            let byte = self.buffer[index];
            if !started {
                if byte.is_ascii_whitespace() {
                    continue;
                }
                if !matches!(byte, b'{' | b'[') {
                    break;
                }
                started = true;
                self.discarding_json = true;
            }
            if self.consume_discarded_json_byte(byte) {
                self.discarding_json = false;
                self.discarding_oversize_frame = false;
                break;
            }
        }
        self.discard_buffer();
    }

    fn consume_discarded_json_byte(&mut self, byte: u8) -> bool {
        if self.discard_in_string {
            if self.discard_escape {
                self.discard_escape = false;
            } else if byte == b'\\' {
                self.discard_escape = true;
            } else if byte == b'"' {
                self.discard_in_string = false;
            }
            return false;
        }

        match byte {
            b'"' => self.discard_in_string = true,
            b'{' | b'[' => self.discard_depth += 1,
            b'}' | b']' => {
                self.discard_depth = self.discard_depth.saturating_sub(1);
                return self.discard_depth == 0;
            }
            _ => {}
        }
        false
    }

    fn consume_complete_documents(&mut self) -> Vec<Result<Span, DecoderDiagnostic>> {
        let mut output = Vec::new();
        loop {
            self.consume_leading_whitespace();
            if self.buffer.is_empty() {
                break;
            }

            let document_line = self.current_line;
            let first = self.buffer[0];
            if first != b'{' && first != b'[' {
                if let Some(newline) = self.buffer.iter().position(|byte| *byte == b'\n') {
                    self.consume_prefix(newline + 1);
                    output.push(Err(DecoderDiagnostic::new(
                        document_line,
                        "invalid_json",
                        "expected a JSON object or array at the start of the record",
                    )));
                    continue;
                }
                break;
            }

            let Some(document_end) = find_json_document_end(&self.buffer) else {
                break;
            };
            let document = self.buffer[..document_end].to_vec();
            self.consume_prefix(document_end);
            match serde_json::from_slice::<Value>(&document) {
                Ok(value) => output.extend(decode_document(value, document_line, &self.limits)),
                Err(error) => output.push(Err(DecoderDiagnostic::new(
                    document_line,
                    "invalid_json",
                    format!("invalid JSON document: {error}"),
                ))),
            }
        }
        output
    }

    fn consume_leading_whitespace(&mut self) {
        let count = self
            .buffer
            .iter()
            .take_while(|byte| byte.is_ascii_whitespace())
            .count();
        if count > 0 {
            self.consume_prefix(count);
        }
    }

    fn consume_prefix(&mut self, count: usize) {
        let newline_count = self.buffer[..count]
            .iter()
            .filter(|byte| **byte == b'\n')
            .count();
        self.buffer.drain(..count);
        self.current_line += newline_count;
    }

    fn discard_buffer(&mut self) {
        self.current_line += self.buffer.iter().filter(|byte| **byte == b'\n').count();
        self.buffer.clear();
    }
}

fn find_json_document_end(bytes: &[u8]) -> Option<usize> {
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;

    for (index, byte) in bytes.iter().copied().enumerate() {
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            continue;
        }

        match byte {
            b'"' => in_string = true,
            b'{' | b'[' => depth += 1,
            b'}' | b']' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(index + 1);
                }
            }
            _ => {}
        }
    }
    None
}

fn decode_document(
    value: Value,
    line: usize,
    limits: &DecoderLimits,
) -> Vec<Result<Span, DecoderDiagnostic>> {
    match value {
        Value::Array(records) => records
            .into_iter()
            .map(|record| decode_normalized_span(&record, None, line, limits))
            .collect(),
        Value::Object(object) if object.contains_key("resourceSpans") => {
            decode_otlp_resource_spans(&object, line, limits)
        }
        Value::Object(object) if object.contains_key("spans") => {
            decode_span_wrapper(&object, line, limits)
        }
        Value::Object(object) => vec![decode_normalized_span(
            &Value::Object(object),
            None,
            line,
            limits,
        )],
        _ => vec![Err(DecoderDiagnostic::new(
            line,
            "invalid_document",
            "a span record must be a JSON object",
        ))],
    }
}

fn decode_span_wrapper(
    object: &Map<String, Value>,
    line: usize,
    limits: &DecoderLimits,
) -> Vec<Result<Span, DecoderDiagnostic>> {
    let service_name = string_field(object, &["serviceName", "service_name"]).map(str::to_owned);
    let Some(records) = object.get("spans").and_then(Value::as_array) else {
        return vec![Err(DecoderDiagnostic::new(
            line,
            "invalid_spans",
            "the spans field must be an array",
        ))];
    };
    records
        .iter()
        .map(|record| decode_normalized_span(record, service_name.as_deref(), line, limits))
        .collect()
}

fn decode_otlp_resource_spans(
    root: &Map<String, Value>,
    line: usize,
    limits: &DecoderLimits,
) -> Vec<Result<Span, DecoderDiagnostic>> {
    let Some(resource_spans) = root.get("resourceSpans").and_then(Value::as_array) else {
        return vec![Err(DecoderDiagnostic::new(
            line,
            "invalid_resource_spans",
            "resourceSpans must be an array",
        ))];
    };

    let mut output = Vec::new();
    for resource_span in resource_spans {
        let Some(resource_span) = resource_span.as_object() else {
            output.push(Err(DecoderDiagnostic::new(
                line,
                "invalid_resource_span",
                "each resourceSpans entry must be an object",
            )));
            continue;
        };
        let service_name = resource_span
            .get("resource")
            .and_then(Value::as_object)
            .and_then(|resource| resource.get("attributes"))
            .and_then(|attributes| find_otlp_attribute(attributes, "service.name"))
            .and_then(value_as_string);

        let scopes = resource_span
            .get("scopeSpans")
            .or_else(|| resource_span.get("instrumentationLibrarySpans"));
        let Some(scopes) = scopes.and_then(Value::as_array) else {
            output.push(Err(DecoderDiagnostic::new(
                line,
                "invalid_scope_spans",
                "scopeSpans must be an array",
            )));
            continue;
        };
        for scope in scopes {
            let Some(spans) = scope
                .as_object()
                .and_then(|scope| scope.get("spans"))
                .and_then(Value::as_array)
            else {
                output.push(Err(DecoderDiagnostic::new(
                    line,
                    "invalid_scope_spans",
                    "each scopeSpans entry must contain a spans array",
                )));
                continue;
            };
            for span in spans {
                output.push(decode_normalized_span(
                    span,
                    service_name.as_deref(),
                    line,
                    limits,
                ));
            }
        }
    }
    if output.is_empty() {
        output.push(Err(DecoderDiagnostic::new(
            line,
            "empty_resource_spans",
            "the OTLP document contains no resource spans",
        )));
    }
    output
}

fn decode_normalized_span(
    value: &Value,
    inherited_service_name: Option<&str>,
    line: usize,
    limits: &DecoderLimits,
) -> Result<Span, DecoderDiagnostic> {
    let Some(object) = value.as_object() else {
        return Err(DecoderDiagnostic::new(
            line,
            "invalid_span",
            "each span record must be an object",
        ));
    };

    let trace_id = required_string(object, &["traceId", "trace_id"], "trace_id", line)?;
    let span_id = required_string(object, &["spanId", "span_id"], "span_id", line)?;
    let name = required_string(object, &["name"], "name", line)?;
    let start_time = timestamp_field(
        object,
        &[
            "startTimeUnixNano",
            "start_time_unix_nano",
            "startTime",
            "start_time",
        ],
        "start_time",
        line,
    )?;
    let end_time = timestamp_field(
        object,
        &[
            "endTimeUnixNano",
            "end_time_unix_nano",
            "endTime",
            "end_time",
        ],
        "end_time",
        line,
    )?;
    if end_time < start_time {
        return Err(DecoderDiagnostic::new(
            line,
            "negative_duration",
            "span end time precedes its start time",
        ));
    }
    for (field, value) in [
        ("trace_id", trace_id.as_str()),
        ("span_id", span_id.as_str()),
        ("name", name.as_str()),
    ] {
        if value.len() > limits.max_attribute_bytes {
            return Err(DecoderDiagnostic::new(
                line,
                "field_too_large",
                format!("span {field} exceeds the configured text byte limit"),
            ));
        }
    }

    let mut attributes = BTreeMap::new();
    if let Some(raw_attributes) = object.get("attributes") {
        decode_attributes(raw_attributes, &mut attributes, limits, line)?;
    }

    let service_name = string_field(object, &["serviceName", "service_name"])
        .or_else(|| attributes.get("service.name").and_then(value_as_str))
        .or(inherited_service_name)
        .unwrap_or("unknown_service")
        .to_owned();
    if service_name.len() > limits.max_attribute_bytes {
        return Err(DecoderDiagnostic::new(
            line,
            "attribute_too_large",
            "service.name exceeds the configured attribute byte limit",
        ));
    }

    let status = parse_status(object.get("status"), line)?;
    let parent_span_id = string_field(object, &["parentSpanId", "parent_span_id"])
        .filter(|parent| !parent.is_empty())
        .map(str::to_owned);
    if parent_span_id
        .as_ref()
        .is_some_and(|parent| parent.len() > limits.max_attribute_bytes)
    {
        return Err(DecoderDiagnostic::new(
            line,
            "field_too_large",
            "span parent_span_id exceeds the configured text byte limit",
        ));
    }

    Ok(Span {
        trace_id,
        span_id,
        parent_span_id,
        service_name,
        name,
        start_time_unix_nano: start_time,
        end_time_unix_nano: end_time,
        status,
        attributes,
    })
}

fn decode_attributes(
    raw: &Value,
    output: &mut BTreeMap<String, Value>,
    limits: &DecoderLimits,
    line: usize,
) -> Result<(), DecoderDiagnostic> {
    match raw {
        Value::Object(object) => {
            for (key, value) in object {
                insert_attribute(key, decode_any_value(value), output, limits, line)?;
            }
        }
        Value::Array(entries) => {
            for entry in entries {
                let Some(entry) = entry.as_object() else {
                    return Err(DecoderDiagnostic::new(
                        line,
                        "invalid_attribute",
                        "OTLP attributes must contain key/value objects",
                    ));
                };
                let Some(key) = entry.get("key").and_then(Value::as_str) else {
                    return Err(DecoderDiagnostic::new(
                        line,
                        "invalid_attribute",
                        "an OTLP attribute is missing its string key",
                    ));
                };
                let Some(value) = entry.get("value") else {
                    return Err(DecoderDiagnostic::new(
                        line,
                        "invalid_attribute",
                        "an attribute is missing its value",
                    ));
                };
                insert_attribute(key, decode_any_value(value), output, limits, line)?;
            }
        }
        Value::Null => {}
        _ => {
            return Err(DecoderDiagnostic::new(
                line,
                "invalid_attributes",
                "attributes must be an object or an OTLP key/value array",
            ));
        }
    }
    Ok(())
}

fn insert_attribute(
    key: &str,
    value: Value,
    output: &mut BTreeMap<String, Value>,
    limits: &DecoderLimits,
    line: usize,
) -> Result<(), DecoderDiagnostic> {
    let value_size = serde_json::to_vec(&value).map_or(usize::MAX, |encoded| encoded.len());
    if key.len().saturating_add(value_size) > limits.max_attribute_bytes {
        return Err(DecoderDiagnostic::new(
            line,
            "attribute_too_large",
            "an attribute exceeds the configured byte limit",
        ));
    }
    if output.len() >= limits.max_attributes && !output.contains_key(key) {
        return Err(DecoderDiagnostic::new(
            line,
            "too_many_attributes",
            format!(
                "span has more than the configured {} attributes",
                limits.max_attributes
            ),
        ));
    }
    if output.insert(key.to_owned(), value).is_some() {
        return Err(DecoderDiagnostic::new(
            line,
            "duplicate_attribute",
            "span contains a duplicate attribute key",
        ));
    }
    Ok(())
}

fn decode_any_value(value: &Value) -> Value {
    let Some(object) = value.as_object() else {
        return value.clone();
    };

    if let Some(value) = object.get("stringValue") {
        return value.clone();
    }
    if let Some(value) = object.get("boolValue") {
        return value.clone();
    }
    if let Some(value) = object.get("intValue") {
        return numeric_any_value(value);
    }
    if let Some(value) = object.get("doubleValue") {
        return numeric_any_value(value);
    }
    if let Some(value) = object.get("bytesValue") {
        return value.clone();
    }
    if let Some(values) = object.get("arrayValue").and_then(Value::as_object) {
        if let Some(values) = values.get("values").and_then(Value::as_array) {
            return Value::Array(values.iter().map(decode_any_value).collect());
        }
    }
    if let Some(kvlist) = object.get("kvlistValue").and_then(Value::as_object) {
        if let Some(entries) = kvlist.get("values").and_then(Value::as_array) {
            let mut values = Map::new();
            for entry in entries {
                if let Some(entry) = entry.as_object() {
                    if let Some(key) = entry.get("key").and_then(Value::as_str) {
                        if let Some(value) = entry.get("value") {
                            values.insert(key.to_owned(), decode_any_value(value));
                        }
                    }
                }
            }
            return Value::Object(values);
        }
    }
    value.clone()
}

fn numeric_any_value(value: &Value) -> Value {
    match value {
        Value::String(text) => text
            .parse::<i64>()
            .map(Number::from)
            .map(Value::Number)
            .unwrap_or_else(|_| value.clone()),
        _ => value.clone(),
    }
}

fn find_otlp_attribute<'a>(attributes: &'a Value, key: &str) -> Option<&'a Value> {
    if let Some(object) = attributes.as_object() {
        return object.get(key);
    }
    attributes.as_array()?.iter().find_map(|entry| {
        let entry = entry.as_object()?;
        (entry.get("key")?.as_str()? == key)
            .then(|| entry.get("value"))
            .flatten()
    })
}

fn value_as_string(value: &Value) -> Option<String> {
    let decoded = decode_any_value(value);
    decoded.as_str().map(str::to_owned)
}

fn value_as_str(value: &Value) -> Option<&str> {
    value.as_str()
}

fn required_string(
    object: &Map<String, Value>,
    names: &[&str],
    field: &str,
    line: usize,
) -> Result<String, DecoderDiagnostic> {
    string_field(object, names)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| {
            DecoderDiagnostic::new(
                line,
                "missing_field",
                format!("span is missing a non-empty {field}"),
            )
        })
}

fn string_field<'a>(object: &'a Map<String, Value>, names: &[&str]) -> Option<&'a str> {
    names
        .iter()
        .find_map(|name| object.get(*name).and_then(Value::as_str))
}

fn timestamp_field(
    object: &Map<String, Value>,
    names: &[&str],
    field: &str,
    line: usize,
) -> Result<u64, DecoderDiagnostic> {
    let raw = names.iter().find_map(|name| object.get(*name));
    raw.and_then(parse_timestamp).ok_or_else(|| {
        DecoderDiagnostic::new(
            line,
            "invalid_timestamp",
            format!("span has a missing or invalid {field} timestamp"),
        )
    })
}

fn parse_timestamp(value: &Value) -> Option<u64> {
    match value {
        Value::String(text) => {
            if text.bytes().all(|byte| byte.is_ascii_digit()) && !text.is_empty() {
                text.parse::<u64>().ok()
            } else {
                parse_rfc3339_nanos(text)
            }
        }
        Value::Number(number) => number.as_u64(),
        _ => None,
    }
}

fn parse_rfc3339_nanos(text: &str) -> Option<u64> {
    let bytes = text.as_bytes();
    if bytes.len() < 20 || bytes.get(4) != Some(&b'-') || bytes.get(7) != Some(&b'-') {
        return None;
    }
    if !matches!(bytes.get(10), Some(b'T' | b't'))
        || bytes.get(13) != Some(&b':')
        || bytes.get(16) != Some(&b':')
    {
        return None;
    }

    let year = parse_fixed_digits(bytes, 0, 4)? as i64;
    let month = parse_fixed_digits(bytes, 5, 2)?;
    let day = parse_fixed_digits(bytes, 8, 2)?;
    let hour = parse_fixed_digits(bytes, 11, 2)? as i64;
    let minute = parse_fixed_digits(bytes, 14, 2)? as i64;
    let second = parse_fixed_digits(bytes, 17, 2)? as i64;
    if !(1..=12).contains(&month) || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let days_in_month = match month {
        2 if is_leap_year(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if day == 0 || day > days_in_month {
        return None;
    }

    let mut index = 19;
    let mut fractional_nanos = 0u32;
    if bytes.get(index) == Some(&b'.') {
        index += 1;
        let fraction_start = index;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            if index - fraction_start < 9 {
                fractional_nanos = fractional_nanos * 10 + u32::from(bytes[index] - b'0');
            }
            index += 1;
        }
        if index == fraction_start {
            return None;
        }
        for _ in 0..(9usize.saturating_sub(index - fraction_start).min(9)) {
            fractional_nanos *= 10;
        }
    }

    let offset_seconds = match bytes.get(index).copied()? {
        b'Z' | b'z' if index + 1 == bytes.len() => 0i64,
        sign @ (b'+' | b'-') if index + 6 == bytes.len() && bytes[index + 3] == b':' => {
            let offset_hour = parse_fixed_digits(bytes, index + 1, 2)? as i64;
            let offset_minute = parse_fixed_digits(bytes, index + 4, 2)? as i64;
            if offset_hour > 23 || offset_minute > 59 {
                return None;
            }
            let magnitude = offset_hour * 3_600 + offset_minute * 60;
            if sign == b'+' {
                magnitude
            } else {
                -magnitude
            }
        }
        _ => return None,
    };

    let days_since_epoch = days_from_civil(year, month, day);
    let local_seconds = days_since_epoch * 86_400 + hour * 3_600 + minute * 60 + second;
    let utc_seconds = local_seconds - offset_seconds;
    let nanos = i128::from(utc_seconds) * 1_000_000_000 + i128::from(fractional_nanos);
    u64::try_from(nanos).ok()
}

fn parse_fixed_digits(bytes: &[u8], start: usize, length: usize) -> Option<u32> {
    let slice = bytes.get(start..start + length)?;
    if !slice.iter().all(u8::is_ascii_digit) {
        return None;
    }
    slice.iter().try_fold(0u32, |value, digit| {
        value.checked_mul(10)?.checked_add(u32::from(*digit - b'0'))
    })
}

fn is_leap_year(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let adjusted_year = year - i64::from(month <= 2);
    let era = adjusted_year.div_euclid(400);
    let year_of_era = adjusted_year - era * 400;
    let shifted_month = i64::from(month) + if month > 2 { -3 } else { 9 };
    let day_of_year = (153 * shifted_month + 2) / 5 + i64::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn parse_status(value: Option<&Value>, line: usize) -> Result<SpanStatus, DecoderDiagnostic> {
    let Some(value) = value else {
        return Ok(SpanStatus::Unset);
    };
    let code = match value {
        Value::String(status) => status.to_ascii_lowercase(),
        Value::Number(number) => number.to_string(),
        Value::Object(object) => object
            .get("code")
            .or_else(|| object.get("statusCode"))
            .and_then(|code| match code {
                Value::String(status) => Some(status.to_ascii_lowercase()),
                Value::Number(number) => Some(number.to_string()),
                _ => None,
            })
            .unwrap_or_else(|| "unset".to_owned()),
        _ => {
            return Err(DecoderDiagnostic::new(
                line,
                "invalid_status",
                "span status must be a string, number, or OTLP status object",
            ));
        }
    };
    match code.as_str() {
        "" | "unset" | "status_code_unset" | "0" => Ok(SpanStatus::Unset),
        "ok" | "status_code_ok" | "1" => Ok(SpanStatus::Ok),
        "error" | "status_code_error" | "2" => Ok(SpanStatus::Error),
        _ => Err(DecoderDiagnostic::new(
            line,
            "invalid_status",
            format!("unsupported span status code {code:?}"),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::{DecoderLimits, SpanDecoder};
    use crate::model::SpanStatus;

    fn decoder() -> SpanDecoder {
        SpanDecoder::new(DecoderLimits::default())
    }

    #[test]
    fn decodes_split_jsonl_and_normalizes_rfc3339_timestamps() {
        let mut decoder = decoder();
        let first = br#"{"traceId":"trace-a","spanId":"span-a","name":"GET /items","serviceName":"catalog","startTime":"2024-01-01T00:00:00.125Z","endTime":"1704067201125000000","status":"ERROR","attributes":{"http.route":"/items"}}"#;
        assert!(decoder.feed(&first[..31]).is_empty());
        let mut output = decoder.feed(&first[31..]);
        output.extend(decoder.feed(b"\n"));
        assert_eq!(output.len(), 1);
        let span = output.remove(0).unwrap();
        assert_eq!(span.start_time_unix_nano, 1_704_067_200_125_000_000);
        assert_eq!(span.end_time_unix_nano, 1_704_067_201_125_000_000);
        assert_eq!(span.status, SpanStatus::Error);
        assert_eq!(span.attributes["http.route"], "/items");
    }

    #[test]
    fn decodes_otlp_resource_and_attributes() {
        let mut decoder = decoder();
        let input = br#"{"resourceSpans":[{"resource":{"attributes":[{"key":"service.name","value":{"stringValue":"checkout"}}]},"scopeSpans":[{"spans":[{"traceId":"t","spanId":"s","name":"POST /pay","startTimeUnixNano":"10","endTimeUnixNano":"25","status":{"code":2},"attributes":[{"key":"http.route","value":{"stringValue":"/pay"}}]}]}]}]}"#;
        let output = decoder.feed(input);
        let span = output.into_iter().next().unwrap().unwrap();
        assert_eq!(span.service_name, "checkout");
        assert_eq!(span.status, SpanStatus::Error);
        assert_eq!(span.start_time_unix_nano, 10);
        assert_eq!(span.attributes["http.route"], "/pay");
    }

    #[test]
    fn reports_frame_overflow_attribute_limits_and_invalid_duration() {
        let mut limited_decoder = SpanDecoder::new(DecoderLimits {
            max_frame_bytes: 16,
            max_attribute_bytes: 3,
            max_attributes: 1,
        });
        let oversized = limited_decoder.feed(b"{\"this frame is too long\n{}");
        assert_eq!(oversized[0].as_ref().unwrap_err().code, "frame_too_large");

        let mut limited_decoder = SpanDecoder::new(DecoderLimits {
            max_frame_bytes: 1_024,
            max_attribute_bytes: 3,
            max_attributes: 1,
        });
        let oversized_attribute = limited_decoder.feed(
            br#"{"traceId":"t","spanId":"s","name":"x","startTimeUnixNano":"1","endTimeUnixNano":"2","attributes":{"ab":"c"}}"#,
        );
        assert_eq!(
            oversized_attribute[0].as_ref().unwrap_err().code,
            "attribute_too_large"
        );

        let oversized_name = limited_decoder.feed(
            br#"{"traceId":"t","spanId":"s","name":"long","startTimeUnixNano":"1","endTimeUnixNano":"2"}"#,
        );
        assert_eq!(
            oversized_name[0].as_ref().unwrap_err().code,
            "field_too_large"
        );

        let mut decoder = decoder();
        let bad = decoder.feed(br#"{"traceId":"t","spanId":"s","name":"x","startTimeUnixNano":"20","endTimeUnixNano":"10"}"#);
        assert_eq!(bad[0].as_ref().unwrap_err().code, "negative_duration");
    }

    #[test]
    fn skips_an_oversized_multiline_document_without_losing_the_next_record() {
        let mut decoder = SpanDecoder::new(DecoderLimits {
            max_frame_bytes: 128,
            ..DecoderLimits::default()
        });
        let input = format!(
            "{{\n  \"large\": \"{}\",\n  \"nested\": [{{\"value\": 1}}]\n}}\n{{\"traceId\":\"t\",\"spanId\":\"s\",\"name\":\"x\",\"startTimeUnixNano\":\"1\",\"endTimeUnixNano\":\"2\"}}\n",
            "x".repeat(200)
        );

        let output = decoder.feed(input.as_bytes());
        assert_eq!(output.len(), 2);
        assert_eq!(output[0].as_ref().unwrap_err().code, "frame_too_large");
        assert_eq!(output[1].as_ref().unwrap().span_id, "s");
    }
}
