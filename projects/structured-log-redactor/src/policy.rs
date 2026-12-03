use hmac::{Hmac, Mac};
use serde::Serialize;
use serde_json::Value;
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

#[derive(Clone, Debug)]
pub enum ReplacementMode {
    Mask(String),
    Pseudonymize {
        key: Vec<u8>,
        prefix: String,
        hex_chars: usize,
    },
}

#[derive(Clone, Debug)]
pub struct FieldPathRule {
    pub name: String,
    pub path: String,
}

#[derive(Clone, Debug)]
pub struct PatternRule {
    pub name: String,
    pub needle: String,
}

#[derive(Clone, Debug)]
pub struct Policy {
    pub mode: ReplacementMode,
    pub field_paths: Vec<FieldPathRule>,
    pub patterns: Vec<PatternRule>,
    pub detect_common_fields: bool,
    pub detect_common_patterns: bool,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Finding {
    pub category: String,
    pub rule: String,
    pub path: String,
    pub count: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RedactionError {
    OutputLimit,
    InvalidPolicy(String),
}

impl std::fmt::Display for RedactionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::OutputLimit => formatter.write_str("redacted record exceeds output limit"),
            Self::InvalidPolicy(_) => formatter.write_str("invalid redaction policy"),
        }
    }
}

impl std::error::Error for RedactionError {}

#[derive(Clone, Debug)]
enum PathPart {
    Key(String),
    Array,
}

#[derive(Clone, Debug)]
struct MatchSpan {
    rule: String,
    start: usize,
    end: usize,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            mode: ReplacementMode::Mask("[REDACTED]".to_owned()),
            field_paths: Vec::new(),
            patterns: Vec::new(),
            detect_common_fields: true,
            detect_common_patterns: true,
        }
    }
}

impl Policy {
    pub fn validate(&self) -> Result<(), String> {
        if self.field_paths.len().saturating_add(self.patterns.len()) > 256 {
            return Err("policy contains too many rules".to_owned());
        }
        match &self.mode {
            ReplacementMode::Mask(mask) => {
                if mask.len() > 1024 {
                    return Err("replacement exceeds configured length limit".to_owned());
                }
            }
            ReplacementMode::Pseudonymize {
                key,
                hex_chars,
                prefix,
            } => {
                if key.len() < 16 || key.len() > 4096 {
                    return Err("pseudonymization key length is invalid".to_owned());
                }
                if !(1..=64).contains(hex_chars) {
                    return Err("pseudonymization hex length must be between 1 and 64".to_owned());
                }
                if prefix.len() > 256 {
                    return Err("pseudonym prefix exceeds configured length limit".to_owned());
            }
        }

        for rule in &self.field_paths {
            if rule.name.trim().is_empty()
                || rule.name.len() > 128
                || rule.path.len() > 512
                || parse_path(&rule.path).is_none()
            {
                return Err("invalid field-path rule".to_owned());
            }
        }
        if self
            .patterns
            .iter()
            .any(|rule| {
                rule.name.trim().is_empty()
                    || rule.name.len() > 128
                    || rule.needle.is_empty()
                    || rule.needle.len() > 256
            })
        {
            return Err("invalid value-pattern rule".to_owned());
        }
        Ok(())
    }

    /// Redacts values in place after verifying the serialized output fits the bound.
    pub fn redact_bounded(
        &self,
        value: &mut Value,
        max_output_bytes: usize,
    ) -> Result<Vec<Finding>, RedactionError> {
        self.validate().map_err(RedactionError::InvalidPolicy)?;
        let mut field_path = Vec::new();
        let estimated_size = measure_node(value, &mut field_path, None, self);
        if estimated_size > max_output_bytes {
            return Err(RedactionError::OutputLimit);
        }

        let mut findings = Vec::new();
        field_path.clear();
        redact_node(value, &mut field_path, "", None, self, &mut findings);
        Ok(findings)
    }

    /// Redacts within a conservative one-megabyte output bound.
    pub fn redact(&self, value: &mut Value) -> Result<Vec<Finding>, RedactionError> {
        self.redact_bounded(value, 1024 * 1024)
    }
}

fn measure_node(
    value: &Value,
    field_path: &mut Vec<PathPart>,
    field_name: Option<&str>,
    policy: &Policy,
) -> usize {
    if matching_path_rule(policy, field_path).is_some()
        || (policy.detect_common_fields && field_name.and_then(common_field_rule).is_some())
    {
        return replacement_json_size(&policy.mode);
    }

    match value {
        Value::String(text) => {
            let mut spans = custom_pattern_spans(text, &policy.patterns);
            if policy.detect_common_patterns {
                spans.extend(common_value_spans(text));
            }
            let spans = non_overlapping_spans(spans, text.len());
            if spans.is_empty() {
                json_string_size(text)
            } else {
                redacted_string_json_size(text, &spans, &policy.mode)
            }
        }
        Value::Array(items) => {
            let mut size = 2_usize;
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    size = size.saturating_add(1);
                }
                field_path.push(PathPart::Array);
                size = size.saturating_add(measure_node(item, field_path, None, policy));
                field_path.pop();
            }
            size
        }
        Value::Object(object) => {
            let mut size = 2_usize;
            for (index, (key, child)) in object.iter().enumerate() {
                if index > 0 {
                    size = size.saturating_add(1);
                }
                size = size.saturating_add(json_string_size(key)).saturating_add(1);
                field_path.push(PathPart::Key(key.clone()));
                size = size.saturating_add(measure_node(child, field_path, Some(key), policy));
                field_path.pop();
            }
            size
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {
            serde_json::to_vec(value).map_or(usize::MAX, |encoded| encoded.len())
        }
    }
}

fn redact_node(
    value: &mut Value,
    field_path: &mut Vec<PathPart>,
    json_path: &str,
    field_name: Option<&str>,
    policy: &Policy,
    findings: &mut Vec<Finding>,
) {
    if let Some(rule) = matching_path_rule(policy, field_path) {
        *value = replacement(value, &policy.mode);
        add_finding(findings, "path", rule, json_path);
        return;
    }

    if let Some(rule) = field_name
        .and_then(common_field_rule)
        .filter(|_| policy.detect_common_fields)
    {
        *value = replacement(value, &policy.mode);
        add_finding(findings, "field", rule, json_path);
        return;
    }

    match value {
        Value::String(text) => {
            let mut spans = custom_pattern_spans(text, &policy.patterns);
            if policy.detect_common_patterns {
                spans.extend(common_value_spans(text));
            }
            let spans = non_overlapping_spans(spans, text.len());
            if !spans.is_empty() {
                *text = redact_spans(text, &spans, &policy.mode);
                for span in spans {
                    add_finding_count(findings, "pattern", &span.rule, json_path, 1);
                }
            }
        }
        Value::Array(items) => {
            for (index, item) in items.iter_mut().enumerate() {
                let child_path = append_array_index(json_path, index);
                field_path.push(PathPart::Array);
                redact_node(item, field_path, &child_path, None, policy, findings);
                field_path.pop();
            }
        }
        Value::Object(object) => {
            for (key, child) in object.iter_mut() {
                field_path.push(PathPart::Key(key.clone()));
                let child_json_path = append_pointer(json_path, key);
                redact_node(
                    child,
                    field_path,
                    &child_json_path,
                    Some(key),
                    policy,
                    findings,
                );
                field_path.pop();
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

fn parse_path(path: &str) -> Option<Vec<&str>> {
    if path.is_empty() {
        return None;
    }
    let parts: Vec<&str> = path.split('.').collect();
    if parts.iter().any(|part| part.is_empty()) {
        return None;
    }
    Some(parts)
}

fn matching_path_rule<'a>(policy: &'a Policy, actual_path: &[PathPart]) -> Option<&'a str> {
    policy.field_paths.iter().find_map(|rule| {
        let parts = parse_path(&rule.path)?;
        let matches = path_matches(&parts, actual_path);
        matches.then_some(rule.name.as_str())
    })
}

fn path_matches(expected: &[&str], actual: &[PathPart]) -> bool {
    if expected.is_empty() {
        return actual.is_empty() || actual.iter().all(|part| matches!(part, PathPart::Array));
    }
    let Some((first, rest)) = actual.split_first() else {
        return false;
    };
    match first {
        PathPart::Array => {
            (expected[0] == "*" && path_matches(&expected[1..], rest))
                || path_matches(expected, rest)
        }
        PathPart::Key(actual_key) => {
            (expected[0] == "*" || expected[0] == actual_key) && path_matches(&expected[1..], rest)
        }
    }
}

fn common_field_rule(key: &str) -> Option<&'static str> {
    let normalized: String = key
        .chars()
        .filter(|character| character.is_ascii_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();

    let suffix_rules = [
        ("password", "password"),
        ("passwd", "password"),
        ("pwd", "password"),
        ("secret", "secret"),
        ("token", "token"),
        ("apikey", "api_key"),
        ("privatekey", "private_key"),
        ("authorization", "authorization"),
        ("credential", "credential"),
        ("cookie", "cookie"),
        ("sessionid", "session_id"),
        ("email", "email"),
        ("phone", "phone"),
        ("telephone", "phone"),
        ("mobile", "phone"),
        ("socialsecuritynumber", "ssn"),
        ("ssn", "ssn"),
        ("dateofbirth", "date_of_birth"),
        ("birthdate", "date_of_birth"),
        ("dob", "date_of_birth"),
        ("postalcode", "postal_code"),
        ("zipcode", "postal_code"),
        ("address", "address"),
        ("firstname", "first_name"),
        ("lastname", "last_name"),
        ("givenname", "first_name"),
        ("familyname", "last_name"),
        ("fullname", "full_name"),
        ("username", "username"),
        ("userid", "user_id"),
        ("ipaddress", "ip_address"),
        ("clientip", "ip_address"),
        ("remoteip", "ip_address"),
        ("sourceip", "ip_address"),
        ("forwardedfor", "ip_address"),
        ("xforwardedfor", "ip_address"),
        ("creditcard", "payment_card"),
        ("paymentcard", "payment_card"),
        ("cardnumber", "payment_card"),
        ("cardnum", "payment_card"),
        ("cardverificationvalue", "payment_card"),
        ("securitycode", "payment_card"),
        ("cvv", "payment_card"),
        ("cvc", "payment_card"),
    ];

    let suffix_rule = suffix_rules
        .iter()
        .find(|(suffix, _)| normalized.ends_with(suffix))
        .map(|(_, rule)| *rule);
    suffix_rule.or_else(|| (normalized == "ip").then_some("ip_address"))
}

fn custom_pattern_spans(text: &str, rules: &[PatternRule]) -> Vec<MatchSpan> {
    let mut spans = Vec::new();
    for rule in rules.iter().filter(|rule| !rule.needle.is_empty()) {
        for (start, _) in text.match_indices(&rule.needle) {
            spans.push(MatchSpan {
                rule: rule.name.clone(),
                start,
                end: start + rule.needle.len(),
            });
        }
    }
    spans
}

fn common_value_spans(text: &str) -> Vec<MatchSpan> {
    let mut spans = Vec::new();
    spans.extend(private_key_spans(text));
    spans.extend(fixed_token_spans(text, "aws_access_key", 20, |candidate| {
        (candidate.starts_with("AKIA") || candidate.starts_with("ASIA"))
            && candidate[4..]
                .bytes()
                .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
    }));
    spans.extend(variable_token_spans(text, "github_token", |candidate| {
        let bytes = candidate.as_bytes();
        bytes.len() >= 24
            && bytes.len() <= 256
            && ["ghp_", "gho_", "ghu_", "ghs_", "ghr_"]
                .iter()
                .any(|prefix| candidate.starts_with(prefix))
            && bytes[4..].iter().all(u8::is_ascii_alphanumeric)
    }));
    spans.extend(fixed_token_spans(text, "google_api_key", 39, |candidate| {
        candidate.starts_with("AIza")
            && candidate[4..]
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    }));
    spans.extend(variable_token_spans(text, "openai_api_key", |candidate| {
        let lower = candidate.to_ascii_lowercase();
        (lower.starts_with("sk-") || lower.starts_with("sk_"))
            && candidate.len() >= 24
            && candidate
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    }));
    spans.extend(bearer_token_spans(text));
    spans.extend(jwt_spans(text));
    spans.extend(ssn_spans(text));
    spans.extend(email_spans(text));
    spans
}

fn private_key_spans(text: &str) -> Vec<MatchSpan> {
    let mut spans = Vec::new();
    let mut search_from = 0;
    while let Some(relative_start) = text[search_from..].find("-----BEGIN ") {
        let start = search_from + relative_start;
        let Some(header_end_relative) = text[start..].find("PRIVATE KEY-----") else {
            break;
        };
        let body_start = start + header_end_relative + "PRIVATE KEY-----".len();
        let Some(footer_relative) = text[body_start..].find("-----END ") else {
            break;
        };
        let footer_start = body_start + footer_relative;
        let Some(footer_end_relative) = text[footer_start..].find("-----") else {
            break;
        };
        let end = footer_start + footer_end_relative + "-----".len();
        spans.push(MatchSpan {
            rule: "private_key".to_owned(),
            start,
            end,
        });
        search_from = end;
    }
    spans
}

fn fixed_token_spans(
    text: &str,
    rule: &str,
    length: usize,
    matches: impl Fn(&str) -> bool,
) -> Vec<MatchSpan> {
    let bytes = text.as_bytes();
    let mut spans = Vec::new();
    if length > bytes.len() {
        return spans;
    }
    for start in 0..=bytes.len() - length {
        let end = start + length;
        let Some(candidate) = std::str::from_utf8(&bytes[start..end]).ok() else {
            continue;
        };
        let left_boundary = start == 0 || !bytes[start - 1].is_ascii_alphanumeric();
        let right_boundary = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if left_boundary && right_boundary && matches(candidate) {
            spans.push(MatchSpan {
                rule: rule.to_owned(),
                start,
                end,
            });
        }
    }
    spans
}

fn variable_token_spans(text: &str, rule: &str, matches: impl Fn(&str) -> bool) -> Vec<MatchSpan> {
    let mut spans = Vec::new();
    let mut search_from = 0;
    while search_from < text.len() {
        let Some(relative_start) = text[search_from..]
            .find(|character: char| character.is_ascii_alphanumeric() || character == '_')
        else {
            break;
        };
        let start = search_from + relative_start;
        let end = text[start..]
            .find(|character: char| !character.is_ascii_alphanumeric() && character != '_')
            .map_or(text.len(), |relative_end| start + relative_end);
        let candidate = &text[start..end];
        if matches(candidate) {
            spans.push(MatchSpan {
                rule: rule.to_owned(),
                start,
                end,
            });
        }
        search_from = end.max(start + 1);
    }
    spans
}

fn bearer_token_spans(text: &str) -> Vec<MatchSpan> {
    let lower = text.to_ascii_lowercase();
    let mut spans = Vec::new();
    for (start, _) in lower.match_indices("bearer ") {
        let token_start = start + "bearer ".len();
        let mut token_end = text[token_start..]
            .find(char::is_whitespace)
            .map_or(text.len(), |relative_end| token_start + relative_end);
        while token_end > token_start
            && matches!(text.as_bytes()[token_end - 1], b',' | b';' | b'"' | b'\'')
        {
            token_end -= 1;
        }
        let token = &text[token_start..token_end];
        if token.len() >= 12
            && token.bytes().all(|byte| {
                byte.is_ascii_alphanumeric()
                    || matches!(byte, b'.' | b'_' | b'~' | b'+' | b'/' | b'-' | b'=')
            })
        {
            spans.push(MatchSpan {
                rule: "bearer_token".to_owned(),
                start: token_start,
                end: token_end,
            });
        }
    }
    spans
}

fn jwt_spans(text: &str) -> Vec<MatchSpan> {
    let mut spans = Vec::new();
    for (start, _) in text.match_indices("eyJ") {
        if start > 0 && is_token_byte(text.as_bytes()[start - 1]) {
            continue;
        }
        let mut end = text[start..]
            .find(|character: char| {
                character.is_ascii_whitespace()
                    || matches!(character, '"' | '\'' | ',' | ';' | ')' | ']' | '}')
            })
            .map_or(text.len(), |relative_end| start + relative_end);
        while end > start && matches!(text.as_bytes()[end - 1], b'.' | b'!') {
            end -= 1;
        }
        let candidate = &text[start..end];
        let mut parts = candidate.split('.');
        let valid = match (parts.next(), parts.next(), parts.next(), parts.next()) {
            (Some(header), Some(payload), Some(signature), None) => {
                header.len() >= 8
                    && payload.len() >= 8
                    && signature.len() >= 8
                    && [header, payload, signature].iter().all(|part| {
                        part.bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
                    })
            }
            _ => false,
        };
        if valid {
            spans.push(MatchSpan {
                rule: "jwt".to_owned(),
                start,
                end,
            });
        }
    }
    spans
}

fn ssn_spans(text: &str) -> Vec<MatchSpan> {
    let bytes = text.as_bytes();
    let mut spans = Vec::new();
    for start in 0..bytes.len().saturating_sub(10) {
        let candidate = &bytes[start..start + 11];
        let valid = candidate[0..3].iter().all(u8::is_ascii_digit)
            && candidate[3] == b'-'
            && candidate[4..6].iter().all(u8::is_ascii_digit)
            && candidate[6] == b'-'
            && candidate[7..11].iter().all(u8::is_ascii_digit)
            && candidate[0] != b'0'
            && candidate[0] <= b'8'
            && candidate[0..3] != *b"666"
            && candidate[4..6] != *b"00"
            && candidate[7..11] != *b"0000"
            && (start == 0 || !bytes[start - 1].is_ascii_digit())
            && (start + 11 == bytes.len() || !bytes[start + 11].is_ascii_digit());
        if valid {
            spans.push(MatchSpan {
                rule: "ssn".to_owned(),
                start,
                end: start + 11,
            });
        }
    }
    spans
}

fn email_spans(text: &str) -> Vec<MatchSpan> {
    let mut spans = Vec::new();
    for (at_index, _) in text.match_indices('@') {
        let left = &text[..at_index];
        let start = left
            .rfind(|character: char| !is_email_local_byte(character))
            .map_or(0, |index| index + 1);
        let local = &text[start..at_index];
        let right = &text[at_index + 1..];
        let mut domain_end = right
            .find(|character: char| {
                !(character.is_ascii_alphanumeric() || matches!(character, '.' | '-'))
            })
            .unwrap_or(right.len());
        while domain_end > 0 && right.as_bytes()[domain_end - 1] == b'.' {
            domain_end -= 1;
        }
        let domain = &right[..domain_end];
        if valid_email_local(local) && valid_email_domain(domain) {
            spans.push(MatchSpan {
                rule: "email".to_owned(),
                start,
                end: at_index + 1 + domain_end,
            });
        }
    }
    spans
}

fn is_email_local_byte(character: char) -> bool {
    character.is_ascii_alphanumeric()
        || matches!(
            character,
            '.' | '!'
                | '#'
                | '$'
                | '%'
                | '&'
                | '\''
                | '*'
                | '+'
                | '/'
                | '='
                | '?'
                | '^'
                | '_'
                | '`'
                | '{'
                | '|'
                | '}'
                | '~'
                | '-'
        )
}

fn valid_email_local(local: &str) -> bool {
    !local.is_empty()
        && local.len() <= 64
        && !local.starts_with('.')
        && !local.ends_with('.')
        && !local.contains("..")
        && local.chars().all(is_email_local_byte)
}

fn valid_email_domain(domain: &str) -> bool {
    if domain.is_empty() || domain.len() > 253 || !domain.contains('.') {
        return false;
    }
    let labels: Vec<&str> = domain.split('.').collect();
    labels.len() >= 2
        && labels.iter().all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label.starts_with(|character: char| character.is_ascii_alphanumeric())
                && label.ends_with(|character: char| character.is_ascii_alphanumeric())
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
        && labels.last().is_some_and(|label| {
            label.len() >= 2 && label.bytes().all(|byte| byte.is_ascii_alphabetic())
        })
}

fn is_token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')
}

fn non_overlapping_spans(mut spans: Vec<MatchSpan>, text_length: usize) -> Vec<MatchSpan> {
    spans.retain(|span| span.start < span.end && span.end <= text_length);
    spans.sort_by(|left, right| {
        left.start
            .cmp(&right.start)
            .then_with(|| right.end.cmp(&left.end))
    });
    let mut selected = Vec::with_capacity(spans.len());
    let mut covered_until = 0;
    for span in spans {
        if span.start >= covered_until {
            covered_until = span.end;
            selected.push(span);
        }
    }
    selected
}

fn redact_spans(text: &str, spans: &[MatchSpan], mode: &ReplacementMode) -> String {
    let mut redacted = String::with_capacity(text.len());
    let mut copied_until = 0;
    for span in spans {
        redacted.push_str(&text[copied_until..span.start]);
        redacted.push_str(&replacement_text(&text[span.start..span.end], mode));
        copied_until = span.end;
    }
    redacted.push_str(&text[copied_until..]);
    redacted
}

fn redacted_string_json_size(text: &str, spans: &[MatchSpan], mode: &ReplacementMode) -> usize {
    let mut size = 2_usize;
    let mut copied_until = 0;
    for span in spans {
        size = size
            .saturating_add(json_string_content_size(&text[copied_until..span.start]))
            .saturating_add(replacement_content_size(mode));
        copied_until = span.end;
    }
    size.saturating_add(json_string_content_size(&text[copied_until..]))
}

fn replacement_json_size(mode: &ReplacementMode) -> usize {
    match mode {
        ReplacementMode::Mask(mask) => json_string_size(mask),
        ReplacementMode::Pseudonymize {
            prefix, hex_chars, ..
        } => 2_usize
            .saturating_add(json_string_content_size(prefix))
            .saturating_add((*hex_chars).clamp(1, 64)),
    }
}

fn replacement_content_size(mode: &ReplacementMode) -> usize {
    match mode {
        ReplacementMode::Mask(mask) => json_string_content_size(mask),
        ReplacementMode::Pseudonymize {
            prefix, hex_chars, ..
        } => json_string_content_size(prefix).saturating_add((*hex_chars).clamp(1, 64)),
    }
}

fn json_string_size(text: &str) -> usize {
    2_usize.saturating_add(json_string_content_size(text))
}

fn json_string_content_size(text: &str) -> usize {
    text.chars().fold(0_usize, |size, character| {
        let escaped_size = match character {
            '"' | '\\' | '\u{08}' | '\u{0c}' | '\n' | '\r' | '\t' => 2,
            character if character <= '\u{1f}' => 6,
            character => character.len_utf8(),
        };
        size.saturating_add(escaped_size)
    })
}

fn replacement(value: &Value, mode: &ReplacementMode) -> Value {
    let text = match mode {
        ReplacementMode::Mask(mask) => mask.clone(),
        ReplacementMode::Pseudonymize {
            key,
            prefix,
            hex_chars,
        } => {
            let bytes = match value {
                Value::String(text) => text.as_bytes().to_vec(),
                _ => serde_json::to_vec(value).unwrap_or_default(),
            };
            pseudonymize(&bytes, key, prefix, *hex_chars)
        }
    };
    Value::String(text)
}

fn replacement_text(text: &str, mode: &ReplacementMode) -> String {
    match mode {
        ReplacementMode::Mask(mask) => mask.clone(),
        ReplacementMode::Pseudonymize {
            key,
            prefix,
            hex_chars,
        } => pseudonymize(text.as_bytes(), key, prefix, *hex_chars),
    }
}

fn pseudonymize(input: &[u8], key: &[u8], prefix: &str, hex_chars: usize) -> String {
    let digest = hmac_sha256(key, input);
    let mut hexadecimal = String::with_capacity(64);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for byte in digest {
        hexadecimal.push(HEX[(byte >> 4) as usize] as char);
        hexadecimal.push(HEX[(byte & 0x0f) as usize] as char);
    }
    let length = hex_chars.clamp(1, 64);
    format!("{prefix}{}", &hexadecimal[..length])
}

fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    let mut mac = <HmacSha256 as Mac>::new_from_slice(key)
        .expect("HMAC-SHA256 accepts keys of every length");
    mac.update(message);
    let bytes = mac.finalize().into_bytes();
    let mut digest = [0_u8; 32];
    digest.copy_from_slice(&bytes);
    digest
}

fn append_pointer(parent: &str, segment: &str) -> String {
    let segment = if safe_diagnostic_segment(segment) {
        segment
    } else {
        "*"
    };
    let escaped = segment.replace('~', "~0").replace('/', "~1");
    format!("{parent}/{escaped}")
}

fn append_array_index(parent: &str, index: usize) -> String {
    format!("{parent}/{index}")
}

fn safe_diagnostic_segment(segment: &str) -> bool {
    let allowed = !segment.is_empty()
        && segment.len() <= 64
        && segment
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'));
    let all_digits = segment.bytes().all(|byte| byte.is_ascii_digit());
    let numeric_identifier = all_digits && segment.len() >= 7;
    allowed && !numeric_identifier && common_value_spans(segment).is_empty()
}

fn add_finding(findings: &mut Vec<Finding>, category: &str, rule: &str, path: &str) {
    add_finding_count(findings, category, rule, path, 1);
}

fn add_finding_count(
    findings: &mut Vec<Finding>,
    category: &str,
    rule: &str,
    path: &str,
    count: u64,
) {
    if let Some(finding) = findings.iter_mut().find(|finding| {
        finding.category == category && finding.rule == rule && finding.path == path
    }) {
        finding.count += count;
    } else {
        findings.push(Finding {
            category: category.to_owned(),
            rule: rule.to_owned(),
            path: if path.is_empty() {
                "$".to_owned()
            } else {
                path.to_owned()
            },
            count,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{hmac_sha256, FieldPathRule, Policy, RedactionError, ReplacementMode};
    use serde_json::json;

    #[test]
    fn hmac_sha256_matches_rfc_4231_test_case_one() {
        let key = [0x0b; 20];
        let digest = hmac_sha256(&key, b"Hi There");
        let actual: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
        assert_eq!(
            actual,
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
    }

    #[test]
    fn wildcard_path_matches_array_items_and_finding_paths_are_sanitized() {
        let mut value = json!({
            "users": [{"email": "person@example.test"}],
            "contact": {"customer@example.test": "contact person@example.test"},
            "note": "the token is only @ here"
        });
        let policy = Policy {
            mode: ReplacementMode::Mask("[MASK]".to_owned()),
            field_paths: vec![FieldPathRule {
                name: "user_email".to_owned(),
                path: "users.*.email".to_owned(),
            }],
            ..Policy::default()
        };
        let findings = policy.redact_bounded(&mut value, 1024).unwrap();
        assert_eq!(value["users"][0]["email"], "[MASK]");
        assert_eq!(value["note"], "the token is only @ here");
        assert!(findings
            .iter()
            .any(|finding| finding.rule == "user_email" && finding.path == "/users/0/email"));
        assert!(!findings
            .iter()
            .any(|finding| finding.path.contains("customer@example.test")));
        assert!(findings
            .iter()
            .any(|finding| finding.path == "/contact/*" && finding.rule == "email"));
    }

    #[test]
    fn literal_patterns_redact_each_span_and_keep_surrounding_context() {
        let mut value = json!({"message": "credential=one-token and credential=two-token"});
        let policy = Policy {
            patterns: vec![super::PatternRule {
                name: "credential".to_owned(),
                needle: "token".to_owned(),
            }],
            ..Policy::default()
        };
        let findings = policy.redact_bounded(&mut value, 1024).unwrap();
        assert_eq!(
            value["message"],
            "credential=one-[REDACTED] and credential=two-[REDACTED]"
        );
        assert_eq!(findings[0].count, 2);
    }

    #[test]
    fn output_limit_rejects_growth_before_mutating_the_record() {
        let mut value = json!({"password": "hidden"});
        let original = value.clone();
        let policy = Policy {
            mode: ReplacementMode::Mask("x".repeat(4096)),
            ..Policy::default()
        };
        assert_eq!(
            policy.redact_bounded(&mut value, 128),
            Err(RedactionError::OutputLimit)
        );
        assert_eq!(value, original);
    }
}
