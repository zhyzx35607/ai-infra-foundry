use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CacheControl {
    pub directives: BTreeMap<String, Option<String>>,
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

/// Parse one or more Cache-Control field values, respecting commas inside quoted strings.
pub fn parse_cache_control<'a>(values: impl IntoIterator<Item = &'a str>) -> CacheControl {
    let mut result = CacheControl::default();
    for value in values {
        for item in split_quoted(value, ',') {
            let item = item.trim();
            if item.is_empty() {
                continue;
            }
            let (name, value) = match item.split_once('=') {
                Some((name, value)) => (name.trim(), Some(unquote(value.trim()))),
                None => (item, None),
            };
            if valid_token(name) {
                result.directives.insert(name.to_ascii_lowercase(), value);
            }
        }
    }
    result
}

pub fn parse_delta_seconds(value: &str) -> Option<u64> {
    let value = value.trim();
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    value.parse().ok()
}

/// Parse the three HTTP-date forms defined by HTTP semantics into Unix seconds.
pub fn parse_http_date(value: &str) -> Option<i64> {
    let value = value.trim();
    if let Some(rest) = value.strip_prefix_weekday_comma() {
        // IMF-fixdate: Sun, 06 Nov 1994 08:49:37 GMT
        let parts: Vec<_> = rest.split_ascii_whitespace().collect();
        if parts.len() == 5 && parts[4].eq_ignore_ascii_case("GMT") {
            return date_time(parts[0], parts[1], parts[2], parts[3]);
        }
        // RFC 850: Sunday, 06-Nov-94 08:49:37 GMT
        if parts.len() == 3 && parts[2].eq_ignore_ascii_case("GMT") {
            let (day, month_year) = parts[0].split_once('-')?;
            let (month, year) = month_year.split_once('-')?;
            let short_year: i32 = year.parse().ok()?;
            let year = if short_year >= 70 {
                1900 + short_year
            } else {
                2000 + short_year
            };
            return date_time(day, month, &year.to_string(), parts[1]);
        }
    }
    // ANSI C asctime: Sun Nov  6 08:49:37 1994
    let parts: Vec<_> = value.split_ascii_whitespace().collect();
    if parts.len() == 5 {
        let day = parts[2];
        let month = parts[1];
        let year = parts[4];
        return date_time(day, month, year, parts[3]);
    }
    None
}

pub fn parse_etag(value: &str) -> Option<String> {
    let value = value.trim();
    let opaque = value
        .strip_prefix("W/")
        .or_else(|| value.strip_prefix("w/"))
        .unwrap_or(value);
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
    let mut parts = value.split(':');
    let hour = parts.next()?.parse().ok()?;
    let minute = parts.next()?.parse().ok()?;
    let second = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((hour, minute, second))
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

fn split_quoted(value: &str, delimiter: char) -> Vec<&str> {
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
    result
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

trait WeekdayComma {
    fn strip_prefix_weekday_comma(&self) -> Option<&str>;
}
impl WeekdayComma for str {
    fn strip_prefix_weekday_comma(&self) -> Option<&str> {
        let (_, rest) = self.split_once(',')?;
        Some(rest.trim())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_control_respects_quoted_commas_and_delta_syntax() {
        let parsed = parse_cache_control(["private=\"a,b\", max-age=12", "MAX-AGE=bad, no-cache"]);
        assert_eq!(
            parsed.directives.get("private").and_then(Option::as_deref),
            Some("a,b")
        );
        assert_eq!(parsed.seconds("max-age"), None);
        assert!(parsed.contains("no-cache"));
        assert_eq!(parse_delta_seconds(" 003 "), Some(3));
        assert_eq!(parse_delta_seconds("+3"), None);
    }
}
