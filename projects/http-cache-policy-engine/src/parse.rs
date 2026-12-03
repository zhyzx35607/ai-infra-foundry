use std::collections::BTreeMap;

/// Parser limits keep untrusted header values from consuming unbounded CPU or memory.
pub const MAX_HEADER_VALUE_BYTES: usize = 8_192;
pub const MAX_CACHE_CONTROL_FIELDS: usize = 64;
pub const MAX_CACHE_CONTROL_DIRECTIVES: usize = 64;
const MAX_DIAGNOSTICS: usize = 32;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Diagnostic {
    pub field: String,
    pub message: String,
}

fn diagnostic(field: &str, message: &str) -> Diagnostic {
    Diagnostic {
        field: field.to_owned(),
        message: message.to_owned(),
    }
}

fn push_diagnostic(list: &mut Vec<Diagnostic>, item: Diagnostic) {
    if list.len() < MAX_DIAGNOSTICS {
        list.push(item);
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CacheControl {
    pub directives: BTreeMap<String, Option<String>>,
    pub diagnostics: Vec<Diagnostic>,
}

impl CacheControl {
    pub fn contains(&self, name: &str) -> bool {
        self.directives.contains_key(&name.to_ascii_lowercase())
    }

    pub fn seconds(&self, name: &str) -> Option<u64> {
        self.directives
            .get(&name.to_ascii_lowercase())
            .and_then(|value| value.as_deref())
            .and_then(parse_delta_seconds)
    }
}

/// Parse one or more Cache-Control field values, respecting quoted commas.
/// Malformed values are ignored and reported; repeated directives use the first value.
pub fn parse_cache_control<'a>(values: impl IntoIterator<Item = &'a str>) -> CacheControl {
    let mut result = CacheControl::default();
    for (index, value) in values.into_iter().enumerate() {
        if index == MAX_CACHE_CONTROL_FIELDS {
            push_diagnostic(
                &mut result.diagnostics,
                diagnostic("cache-control", "field count exceeds parser limit"),
            );
            break;
        }
        if value.len() > MAX_HEADER_VALUE_BYTES {
            push_diagnostic(
                &mut result.diagnostics,
                diagnostic("cache-control", "field value exceeds parser limit"),
            );
            continue;
        }
        let (items, balanced) = split_quoted(value, ',');
        if !balanced {
            push_diagnostic(
                &mut result.diagnostics,
                diagnostic("cache-control", "unterminated quoted directive value"),
            );
            continue;
        }
        for item in items {
            let item = item.trim();
            if item.is_empty() {
                continue;
            }
            let (name, value) = match item.split_once('=') {
                Some((name, value)) => {
                    let value = value.trim();
                    if value.is_empty() {
                        push_diagnostic(
                            &mut result.diagnostics,
                            diagnostic("cache-control", "directive has an empty value"),
                        );
                        continue;
                    }
                    if value.starts_with('"') != value.ends_with('"') {
                        push_diagnostic(
                            &mut result.diagnostics,
                            diagnostic("cache-control", "directive has malformed quoted value"),
                        );
                        continue;
                    }
                    (name.trim(), Some(unquote(value)))
                }
                None => (item, None),
            };
            if !valid_token(name) {
                push_diagnostic(
                    &mut result.diagnostics,
                    diagnostic("cache-control", "directive name is not a valid token"),
                );
                continue;
            }
            let key = name.to_ascii_lowercase();
            let delta_seconds_valid = match (key.as_str(), value.as_deref()) {
                ("max-stale", None) => true,
                (
                    "max-age"
                    | "s-maxage"
                    | "min-fresh"
                    | "max-stale"
                    | "stale-if-error"
                    | "stale-while-revalidate",
                    Some(value),
                ) => parse_delta_seconds(value).is_some(),
                (
                    "max-age"
                    | "s-maxage"
                    | "min-fresh"
                    | "stale-if-error"
                    | "stale-while-revalidate",
                    None,
                ) => false,
                _ => true,
            };
            if !delta_seconds_valid {
                push_diagnostic(
                    &mut result.diagnostics,
                    diagnostic(
                        "cache-control",
                        "delta-seconds directive has an invalid value",
                    ),
                );
                continue;
            }
            if result.directives.contains_key(&key) {
                push_diagnostic(
                    &mut result.diagnostics,
                    diagnostic("cache-control", "duplicate directive ignored"),
                );
                continue;
            }
            if result.directives.len() == MAX_CACHE_CONTROL_DIRECTIVES {
                push_diagnostic(
                    &mut result.diagnostics,
                    diagnostic("cache-control", "directive count exceeds parser limit"),
                );
                break;
            }
            result.directives.insert(key, value);
        }
    }
    result
}

pub fn parse_delta_seconds(value: &str) -> Option<u64> {
    let value = value.trim();
    if value.is_empty() || value.len() > 20 || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    value.parse().ok()
}

/// Parse a bounded decimal metadata field, retaining a useful malformed-input diagnostic.
pub fn parse_age(value: &str) -> Result<u64, Diagnostic> {
    parse_delta_seconds(value).ok_or_else(|| diagnostic("age", "invalid delta-seconds value"))
}

/// Parse the three HTTP-date forms defined by HTTP semantics into Unix seconds.
pub fn parse_http_date(value: &str) -> Option<i64> {
    if value.len() > MAX_HEADER_VALUE_BYTES {
        return None;
    }
    let value = value.trim();
    if let Some((weekday, rest)) = value.split_once(',') {
        if rest.contains(',') {
            return None;
        }
        let rest = rest.trim();
        // IMF-fixdate: Sun, 06 Nov 1994 08:49:37 GMT
        let parts: Vec<_> = rest.split_ascii_whitespace().collect();
        if parts.len() == 5
            && is_short_weekday(weekday)
            && is_fixed_digits(parts[0], 2)
            && is_fixed_digits(parts[2], 4)
            && is_http_time(parts[3])
            && parts[4].eq_ignore_ascii_case("GMT")
        {
            return date_time(parts[0], parts[1], parts[2], parts[3]);
        }
        // RFC 850: Sunday, 06-Nov-94 08:49:37 GMT
        if parts.len() == 3 && is_full_weekday(weekday) && parts[2].eq_ignore_ascii_case("GMT") {
            let date_parts: Vec<_> = parts[0].split('-').collect();
            if date_parts.len() != 3
                || !is_fixed_digits(date_parts[0], 2)
                || date_parts[1].len() != 3
                || !is_fixed_digits(date_parts[2], 2)
                || !is_http_time(parts[1])
            {
                return None;
            }
            let [day, month, year] = date_parts.as_slice() else {
                return None;
            };
            let short_year: i32 = year.parse().ok()?;
            let year = if short_year >= 70 {
                1900 + short_year
            } else {
                2000 + short_year
            };
            return date_time(day, month, &year.to_string(), parts[1]);
        }
        return None;
    }
    // ANSI C asctime: Sun Nov  6 08:49:37 1994
    let parts: Vec<_> = value.split_ascii_whitespace().collect();
    if parts.len() == 5
        && is_short_weekday(parts[0])
        && (1..=2).contains(&parts[2].len())
        && parts[2].bytes().all(|byte| byte.is_ascii_digit())
        && is_http_time(parts[3])
        && is_fixed_digits(parts[4], 4)
    {
        return date_time(parts[2], parts[1], parts[4], parts[3]);
    }
    None
}

pub fn parse_http_date_field(field: &str, value: &str) -> Result<i64, Diagnostic> {
    parse_http_date(value).ok_or_else(|| diagnostic(field, "invalid HTTP-date value"))
}

pub fn parse_etag(value: &str) -> Option<String> {
    if value.len() > MAX_HEADER_VALUE_BYTES {
        return None;
    }
    let value = value.trim();
    let opaque = value.strip_prefix("W/").unwrap_or(value);
    if opaque.len() < 2 || !opaque.starts_with('"') || !opaque.ends_with('"') {
        return None;
    }
    let inner = &opaque[1..opaque.len() - 1];
    if inner
        .bytes()
        .any(|byte| byte == b'"' || byte < 0x21 || byte == 0x7f)
    {
        return None;
    }
    Some(value.to_owned())
}

pub fn parse_etag_field(value: &str) -> Result<String, Diagnostic> {
    parse_etag(value).ok_or_else(|| diagnostic("etag", "invalid entity-tag value"))
}

fn date_time(day: &str, month: &str, year: &str, time: &str) -> Option<i64> {
    let day: i32 = day.parse().ok()?;
    let month = month_number(month)?;
    let year: i32 = year.parse().ok()?;
    let (hour, minute, second) = parse_time(time)?;
    if hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let days = days_from_civil(year, month, day)?;
    Some(days * 86_400 + i64::from(hour * 3600 + minute * 60 + second))
}

fn parse_time(value: &str) -> Option<(u32, u32, u32)> {
    if !is_http_time(value) {
        return None;
    }
    let mut parts = value.split(':');
    let hour = parts.next()?.parse().ok()?;
    let minute = parts.next()?.parse().ok()?;
    let second = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((hour, minute, second))
}

fn is_fixed_digits(value: &str, length: usize) -> bool {
    value.len() == length && value.bytes().all(|byte| byte.is_ascii_digit())
}

fn is_http_time(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 8
        && bytes[0].is_ascii_digit()
        && bytes[1].is_ascii_digit()
        && bytes[2] == b':'
        && bytes[3].is_ascii_digit()
        && bytes[4].is_ascii_digit()
        && bytes[5] == b':'
        && bytes[6].is_ascii_digit()
        && bytes[7].is_ascii_digit()
}

fn is_short_weekday(value: &str) -> bool {
    ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"]
        .iter()
        .any(|weekday| value.eq_ignore_ascii_case(weekday))
}

fn is_full_weekday(value: &str) -> bool {
    [
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
        "Sunday",
    ]
    .iter()
    .any(|weekday| value.eq_ignore_ascii_case(weekday))
}

fn month_number(value: &str) -> Option<i32> {
    [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ]
    .iter()
    .position(|month| value.eq_ignore_ascii_case(month))
    .map(|index| index as i32 + 1)
}

fn days_from_civil(year: i32, month: i32, day: i32) -> Option<i64> {
    if !(1..=12).contains(&month) {
        return None;
    }
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let month_days = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    if day < 1 || day > month_days[(month - 1) as usize] {
        return None;
    }
    let year = i64::from(year) - i64::from(month <= 2);
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let adjusted_month = i64::from(month) + if month > 2 { -3 } else { 9 };
    let day_of_year = (153 * adjusted_month + 2) / 5 + i64::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    Some(era * 146_097 + day_of_era - 719_468)
}

fn split_quoted(value: &str, delimiter: char) -> (Vec<&str>, bool) {
    let mut result = Vec::new();
    let (mut start, mut quoted, mut escaped) = (0, false, false);
    for (index, character) in value.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match character {
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            character if character == delimiter && !quoted => {
                result.push(&value[start..index]);
                start = index + character.len_utf8();
            }
            _ => {}
        }
    }
    result.push(&value[start..]);
    (result, !quoted && !escaped)
}

fn unquote(value: &str) -> String {
    if value.len() >= 2 && value.starts_with('"') && value.ends_with('"') {
        value[1..value.len() - 1].to_owned()
    } else {
        value.to_owned()
    }
}

fn valid_token(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_cache_control_reports_bad_values_and_keeps_first_duplicate() {
        let oversized = "x".repeat(MAX_HEADER_VALUE_BYTES + 1);
        let parsed = parse_cache_control([
            "private=\"a,b\", max-age=12, MAX-AGE=30",
            "broken=\"unfinished",
            oversized.as_str(),
        ]);
        assert_eq!(
            parsed.directives.get("private").and_then(Option::as_deref),
            Some("a,b")
        );
        assert_eq!(parsed.seconds("max-age"), Some(12));
        assert!(parsed.diagnostics.len() >= 3);
        assert_eq!(parse_delta_seconds("18446744073709551616"), None);

        let noisy = parse_cache_control(std::iter::repeat("bad=\"unterminated"));
        assert_eq!(noisy.diagnostics.len(), MAX_DIAGNOSTICS);
        let many_fields = parse_cache_control(std::iter::repeat(""));
        assert_eq!(many_fields.diagnostics.len(), 1);
        assert!(many_fields.diagnostics[0].message.contains("limit"));
    }

    #[test]
    fn max_stale_accepts_bare_form_but_rejects_malformed_value() {
        let parsed = parse_cache_control(["max-stale"]);
        assert_eq!(parsed.directives.get("max-stale"), Some(&None));
        assert_eq!(parsed.seconds("max-stale"), None);

        let valued = parse_cache_control(["max-stale=12"]);
        assert_eq!(valued.seconds("max-stale"), Some(12));
        let invalid = parse_cache_control(["max-stale=bad"]);
        assert!(invalid
            .diagnostics
            .iter()
            .any(|item| item.message.contains("invalid value")));

        let extensions = parse_cache_control(["stale-if-error=2, stale-while-revalidate=3"]);
        assert_eq!(extensions.seconds("stale-if-error"), Some(2));
        assert_eq!(extensions.seconds("stale-while-revalidate"), Some(3));
        let malformed_extensions =
            parse_cache_control(["stale-if-error=nope, stale-while-revalidate"]);
        assert_eq!(malformed_extensions.diagnostics.len(), 2);
    }

    #[test]
    fn metadata_parsers_accept_valid_values_and_diagnose_malformed_values() {
        assert_eq!(parse_age("003"), Ok(3));
        assert_eq!(parse_age("-1").unwrap_err().field, "age");
        assert!(parse_http_date_field("date", "Thu, 01 Jan 1970 00:00:00 GMT").is_ok());
        assert!(parse_http_date_field("expires", "not a date").is_err());
        assert!(parse_http_date("Sun, 6 Nov 1994 08:49:37 GMT").is_none());
        assert!(parse_http_date("Funday, 06 Nov 1994 08:49:37 GMT").is_none());
        assert!(parse_http_date("Sun, 06 Nov 1994 8:49:37 GMT").is_none());
        assert!(parse_http_date("Sunday, 06-Nov-94 08:49:37 GMT").is_some());
        assert!(parse_http_date("Sun Nov  6 08:49:37 1994").is_some());
        assert_eq!(parse_etag_field("W/\"v1\"").unwrap(), "W/\"v1\"");
        assert!(parse_etag_field("w/\"v1\"").is_err());
        assert!(parse_etag_field("not-an-etag").is_err());
    }
}
