use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const MAX_HEADER_BYTES: usize = 16 * 1024;
pub const MAX_DIRECTIVES: usize = 128;

pub type Headers = BTreeMap<String, Vec<String>>;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Request {
    #[serde(default)]
    pub headers: Headers,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Response {
    pub status: u16,
    #[serde(default)]
    pub headers: Headers,
    pub request_time: Option<DateTime<Utc>>,
    pub response_time: Option<DateTime<Utc>>,
    pub stored_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub request_headers: Headers,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Directives {
    pub values: BTreeMap<String, String>,
    pub flags: Vec<String>,
    pub valid: bool,
}

pub fn parse_cache_control(lines: &[String]) -> Directives {
    let mut out = Directives {
        valid: true,
        ..Directives::default()
    };
    let mut bytes = 0usize;
    let mut count = 0usize;
    for line in lines {
        bytes = bytes.saturating_add(line.len());
        if bytes > MAX_HEADER_BYTES {
            out.valid = false;
            return out;
        }
        for part in line.split(',') {
            count += 1;
            if count > MAX_DIRECTIVES {
                out.valid = false;
                return out;
            }
            let (name, value) = match part.trim().split_once('=') {
                Some((n, v)) => (
                    n.trim().to_ascii_lowercase(),
                    Some(v.trim().trim_matches('"').to_string()),
                ),
                None => (part.trim().to_ascii_lowercase(), None),
            };
            if name.is_empty()
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            {
                continue;
            }
            if let Some(v) = value {
                out.values.insert(name, v);
            } else if !out.flags.contains(&name) {
                out.flags.push(name);
            }
        }
    }
    out
}

impl Directives {
    fn has(&self, name: &str) -> bool {
        self.flags.iter().any(|x| x == name) || self.values.contains_key(name)
    }
    fn number(&self, name: &str) -> Option<u64> {
        self.values.get(name)?.parse().ok()
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Disposition {
    Reuse,
    Revalidate,
    Fetch,
}

#[derive(Clone, Debug, Serialize)]
pub struct Decision {
    pub disposition: Disposition,
    pub reason: String,
    pub age_seconds: u64,
    pub freshness_lifetime_seconds: u64,
    pub validation_required: bool,
    pub validator: Option<String>,
    pub diagnostics: Vec<String>,
}

fn values<'a>(h: &'a Headers, name: &str) -> &'a [String] {
    h.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_slice())
        .unwrap_or(&[])
}
fn first<'a>(h: &'a Headers, name: &str) -> Option<&'a str> {
    values(h, name).first().map(String::as_str)
}
fn parse_date(h: &Headers, name: &str) -> Option<DateTime<Utc>> {
    let raw = first(h, name)?;
    if raw.len() > 128 {
        return None;
    }
    DateTime::parse_from_rfc2822(raw)
        .ok()
        .map(|d| d.with_timezone(&Utc))
}
fn age(resp: &Response, now: DateTime<Utc>) -> u64 {
    let response_time = resp.response_time.or(resp.stored_at).unwrap_or(now);
    let date_age = parse_date(&resp.headers, "Date")
        .map(|d| (response_time - d).num_seconds().max(0) as u64)
        .unwrap_or(0);
    let header_age = first(&resp.headers, "Age")
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0);
    let apparent_age = date_age.max(header_age);
    let corrected = apparent_age.saturating_add(
        resp.response_time
            .zip(resp.request_time)
            .map(|(r, q)| (r - q).num_seconds().max(0) as u64)
            .unwrap_or(0),
    );
    corrected.saturating_add(
        resp.stored_at
            .map(|t| (now - t).num_seconds().max(0) as u64)
            .unwrap_or(0),
    )
}
fn validator(h: &Headers) -> Option<String> {
    if let Some(tag) = first(h, "ETag").filter(|x| valid_entity_tag(x)) {
        Some(format!("If-None-Match: {tag}"))
    } else {
        first(h, "Last-Modified").map(|x| format!("If-Modified-Since: {x}"))
    }
}
pub fn valid_entity_tag(tag: &str) -> bool {
    let t = tag.strip_prefix("W/").unwrap_or(tag);
    t.len() >= 2
        && t.starts_with('"')
        && t.ends_with('"')
        && t[1..t.len() - 1]
            .bytes()
            .all(|b| b == 0x21 || (0x23..=0x7e).contains(&b) || b >= 0x80)
}
fn cacheable_status(status: u16) -> bool {
    matches!(
        status,
        200 | 203 | 204 | 300 | 301 | 308 | 404 | 405 | 410 | 414 | 501
    )
}
fn vary_matches(resp: &Response, req: &Request) -> bool {
    let Some(vary) = first(&resp.headers, "Vary") else {
        return true;
    };
    for field in vary.split(',').map(str::trim) {
        if field == "*" || field.is_empty() || field.len() > 256 {
            return false;
        }
        let stored = values(&resp.request_headers, field)
            .iter()
            .map(|s| s.trim())
            .collect::<Vec<_>>();
        let current = values(&req.headers, field)
            .iter()
            .map(|s| s.trim())
            .collect::<Vec<_>>();
        if stored != current {
            return false;
        }
    }
    true
}

pub fn evaluate(req: &Request, resp: &Response, now: DateTime<Utc>, shared: bool) -> Decision {
    let mut d = Decision {
        disposition: Disposition::Fetch,
        reason: "uncacheable".into(),
        age_seconds: 0,
        freshness_lifetime_seconds: 0,
        validation_required: false,
        validator: None,
        diagnostics: Vec::new(),
    };
    if resp.status < 200 || resp.status == 206 || resp.status >= 500 || resp.status == 304 {
        d.diagnostics.push("status is not cacheable".into());
        return d;
    }
    let rd = parse_cache_control(values(&req.headers, "Cache-Control"));
    let sd = parse_cache_control(values(&resp.headers, "Cache-Control"));
    if !rd.valid || !sd.valid {
        d.diagnostics
            .push("Cache-Control exceeded bounded parser limits".into());
        return d;
    }
    if rd.has("no-store") || sd.has("no-store") {
        d.reason = "no-store".into();
        return d;
    }
    if !values(&req.headers, "Authorization").is_empty()
        && shared
        && !sd.has("public")
        && !sd.values.contains_key("s-maxage")
        && !sd.has("must-revalidate")
    {
        d.reason = "authorization".into();
        d.diagnostics.push("shared cache cannot reuse an authorization-bearing request without an explicit shared-cache permission".into());
        return d;
    }
    if sd.has("private") && shared {
        d.reason = "private".into();
        return d;
    }
    if !cacheable_status(resp.status)
        && !sd.has("public")
        && !sd.values.contains_key("max-age")
        && !sd.values.contains_key("s-maxage")
        && first(&resp.headers, "Expires").is_none()
    {
        return d;
    }
    if !vary_matches(resp, req) {
        d.reason = "vary-mismatch".into();
        return d;
    }
    let lifetime = if shared {
        sd.number("s-maxage").or_else(|| sd.number("max-age"))
    } else {
        sd.number("max-age")
    }
    .or_else(|| {
        parse_date(&resp.headers, "Expires").map(|e| {
            (e - parse_date(&resp.headers, "Date").unwrap_or(now))
                .num_seconds()
                .max(0) as u64
        })
    })
    .unwrap_or(0);
    let age = age(resp, now);
    d.age_seconds = age;
    d.freshness_lifetime_seconds = lifetime;
    if rd.has("no-cache") || sd.has("no-cache") {
        d.reason = if rd.has("no-cache") {
            "request-no-cache"
        } else {
            "no-cache"
        }
        .into();
        d.validator = validator(&resp.headers);
        d.disposition = if d.validator.is_some() {
            Disposition::Revalidate
        } else {
            Disposition::Fetch
        };
        d.validation_required = true;
        return d;
    }
    let min_fresh = rd.number("min-fresh").unwrap_or(0);
    if age.saturating_add(min_fresh) < lifetime {
        d.disposition = Disposition::Reuse;
        d.reason = "fresh".into();
        return d;
    }
    let stale = age.saturating_sub(lifetime);
    let max_stale = rd.number("max-stale");
    if (rd.has("max-stale") || max_stale.is_some())
        && !sd.has("must-revalidate")
        && !(shared && sd.has("proxy-revalidate"))
        && max_stale.map(|m| stale <= m).unwrap_or(true)
    {
        d.disposition = Disposition::Reuse;
        d.reason = "max-stale".into();
        return d;
    }
    if sd.has("must-revalidate") || (shared && sd.has("proxy-revalidate")) {
        d.reason = "must-revalidate".into();
        d.validation_required = true;
        return d;
    }
    d.validator = validator(&resp.headers);
    d.validation_required = true;
    if d.validator.is_some() {
        d.disposition = Disposition::Revalidate;
        d.reason = "stale".into();
    } else {
        d.reason = "stale".into();
    }
    d
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct KeyConfig {
    pub vary: Vec<String>,
    pub include_authorization: bool,
}
pub fn cache_key(method: &str, uri: &str, headers: &Headers, config: &KeyConfig) -> String {
    let mut fields = config.vary.clone();
    if config.include_authorization
        && !fields
            .iter()
            .any(|x| x.eq_ignore_ascii_case("authorization"))
    {
        fields.push("authorization".into());
    }
    fields.sort_by_key(|x| x.to_ascii_lowercase());
    fields.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    // Length-prefix every component so header contents cannot collide with delimiters.
    let mut key = String::new();
    push_key_component(&mut key, &method.trim().to_ascii_uppercase());
    push_key_component(&mut key, uri);
    for f in fields {
        push_key_component(&mut key, &f.to_ascii_lowercase());
        let normalized_values = values(headers, &f)
            .iter()
            .map(|value| value.trim())
            .collect::<Vec<_>>();
        push_key_component(&mut key, &normalized_values.join("\0"));
    }
    key
}

fn push_key_component(key: &mut String, component: &str) {
    use std::fmt::Write;
    let _ = write!(key, "{}:", component.len());
    key.push_str(component);
}

#[derive(Clone, Debug, Deserialize)]
pub struct JsonlInput {
    pub request: Option<Request>,
    pub response: Response,
    pub now: DateTime<Utc>,
    #[serde(default)]
    pub shared: bool,
}

pub fn merge_304(stored: &mut Response, not_modified: &Response) {
    for (name, vals) in &not_modified.headers {
        if !name.eq_ignore_ascii_case("content-length")
            && !name.eq_ignore_ascii_case("content-encoding")
            && !name.eq_ignore_ascii_case("content-range")
        {
            stored.headers.insert(name.clone(), vals.clone());
        }
    }
    if not_modified.response_time.is_some() {
        stored.response_time = not_modified.response_time;
    }
    if not_modified.request_time.is_some() {
        stored.request_time = not_modified.request_time;
    }
    if not_modified.stored_at.is_some() {
        stored.stored_at = not_modified.stored_at;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn date(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }
    fn response(cc: &str, age: Option<&str>) -> Response {
        let mut h = BTreeMap::new();
        h.insert("Cache-Control".into(), vec![cc.into()]);
        if let Some(a) = age {
            h.insert("Age".into(), vec![a.into()]);
        }
        Response {
            status: 200,
            headers: h,
            request_time: None,
            response_time: Some(date("2026-01-01T00:00:00Z")),
            stored_at: Some(date("2026-01-01T00:00:00Z")),
            request_headers: BTreeMap::new(),
        }
    }
    #[test]
    fn freshness_boundary_and_validators() {
        let mut r = response("max-age=10", None);
        r.headers.insert("ETag".into(), vec!["\"v1\"".into()]);
        assert_eq!(
            evaluate(&Request::default(), &r, date("2026-01-01T00:00:09Z"), false).disposition,
            Disposition::Reuse
        );
        let d = evaluate(&Request::default(), &r, date("2026-01-01T00:00:10Z"), false);
        assert_eq!(d.disposition, Disposition::Revalidate);
        assert_eq!(d.validator.as_deref(), Some("If-None-Match: \"v1\""));
    }
    #[test]
    fn age_vary_auth_and_304_merge() {
        assert_eq!(
            evaluate(
                &Request::default(),
                &response("max-age=10", Some("12")),
                date("2026-01-01T00:00:00Z"),
                false
            )
            .age_seconds,
            12
        );
        let mut r = response("max-age=60", None);
        r.headers
            .insert("Vary".into(), vec!["Accept-Language".into()]);
        r.request_headers
            .insert("Accept-Language".into(), vec!["en".into()]);
        let mut q = Request::default();
        q.headers
            .insert("Accept-Language".into(), vec!["fr".into()]);
        assert_eq!(
            evaluate(&q, &r, date("2026-01-01T00:00:01Z"), false).reason,
            "vary-mismatch"
        );
        q.headers
            .insert("Authorization".into(), vec!["Bearer secret".into()]);
        assert_eq!(
            evaluate(
                &q,
                &response("max-age=60", None),
                date("2026-01-01T00:00:01Z"),
                true
            )
            .reason,
            "authorization"
        );
        let mut n = response("max-age=5", None);
        n.headers.insert("Content-Length".into(), vec!["8".into()]);
        merge_304(&mut r, &n);
        assert!(!r.headers.contains_key("Content-Length"));
    }

    #[test]
    fn request_directives_and_cache_key_dimensions() {
        let response = response("max-age=60", None);
        let now = date("2026-01-01T00:00:01Z");
        let mut request = Request::default();
        request
            .headers
            .insert("Cache-Control".into(), vec!["no-cache".into()]);
        assert_eq!(
            evaluate(&request, &response, now, false).disposition,
            Disposition::Fetch
        );
        request
            .headers
            .insert("Cache-Control".into(), vec!["max-stale=5".into()]);
        assert_eq!(
            evaluate(&request, &response, date("2026-01-01T00:01:02Z"), false).reason,
            "max-stale"
        );

        let mut headers = Headers::new();
        headers.insert("Accept-Language".into(), vec!["en".into()]);
        let config = KeyConfig {
            vary: vec!["accept-language".into()],
            include_authorization: true,
        };
        let first_key = cache_key("get", "https://example.test/", &headers, &config);
        headers.insert("Authorization".into(), vec!["Bearer one".into()]);
        let one_key = cache_key("get", "https://example.test/", &headers, &config);
        headers.insert("Authorization".into(), vec!["Bearer two".into()]);
        assert_ne!(
            one_key,
            cache_key("get", "https://example.test/", &headers, &config)
        );
        assert_ne!(first_key, one_key);
    }

    #[test]
    fn shared_directive_precedence_and_304_refresh() {
        let now = date("2026-01-01T00:00:10Z");
        let mut r = response("max-age=20, s-maxage=5", None);
        assert_eq!(evaluate(&Request::default(), &r, now, true).freshness_lifetime_seconds, 5);
        r.headers.insert("Cache-Control".into(), vec!["max-age=20, s-maxage=5".into()]);
        r.headers.insert("ETag".into(), vec!["\"v1\"".into()]);
        let before = evaluate(&Request::default(), &r, date("2026-01-01T00:00:06Z"), true);
        assert_eq!(before.disposition, Disposition::Revalidate);

        let update = Response {
            status: 304,
            headers: BTreeMap::from([
                ("Cache-Control".into(), vec!["max-age=60".into()]),
                ("ETag".into(), vec!["\"v2\"".into()]),
            ]),
            request_time: None,
            response_time: Some(date("2026-01-01T00:00:07Z")),
            stored_at: Some(date("2026-01-01T00:00:07Z")),
            request_headers: BTreeMap::new(),
        };
        merge_304(&mut r, &update);
        assert_eq!(r.status, 200);
        assert_eq!(first(&r.headers, "ETag"), Some("\"v2\""));
        assert_eq!(evaluate(&Request::default(), &r, date("2026-01-01T00:00:08Z"), true).disposition, Disposition::Reuse);
    }
}
