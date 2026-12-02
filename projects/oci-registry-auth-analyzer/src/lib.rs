//! Offline parser and least-privilege analyzer for OCI registry challenges.

use std::collections::{BTreeMap, BTreeSet};

pub const MAX_HEADER_BYTES: usize = 16 * 1024;
pub const MAX_CHALLENGES: usize = 32;
pub const MAX_PARAMETERS: usize = 64;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Challenge {
    pub scheme: String,
    pub parameters: BTreeMap<String, Vec<String>>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParseError {
    pub code: &'static str,
    pub message: String,
}

/// Parse a bounded WWW-Authenticate field. Repeated parameters are retained in order.
pub fn parse_header(input: &str) -> Result<Vec<Challenge>, ParseError> {
    if input.len() > MAX_HEADER_BYTES {
        return Err(err(
            "header_too_large",
            "header exceeds configured byte limit",
        ));
    }
    let bytes = input.as_bytes();
    let mut pos = 0;
    let mut challenges = Vec::new();
    while pos < bytes.len() {
        skip_separators(bytes, &mut pos);
        if pos == bytes.len() {
            break;
        }
        if challenges.len() == MAX_CHALLENGES {
            return Err(err("too_many_challenges", "challenge count exceeds limit"));
        }
        let scheme = token(bytes, &mut pos)
            .ok_or_else(|| err("malformed_challenge", "expected authentication scheme"))?;
        let mut params = BTreeMap::new();
        loop {
            skip_spaces(bytes, &mut pos);
            if pos == bytes.len() {
                break;
            }
            if bytes[pos] == b',' {
                pos += 1;
                skip_spaces(bytes, &mut pos);
                let start = pos;
                let Some(name) = token(bytes, &mut pos) else {
                    return Err(err("malformed_parameter", "expected parameter name"));
                };
                skip_spaces(bytes, &mut pos);
                if pos >= bytes.len() || bytes[pos] != b'=' {
                    pos = start;
                    break;
                }
                pos += 1;
                skip_spaces(bytes, &mut pos);
                let value = parse_value(bytes, &mut pos)?;
                if params.values().map(Vec::len).sum::<usize>() >= MAX_PARAMETERS {
                    return Err(err("too_many_parameters", "parameter count exceeds limit"));
                }
                params
                    .entry(name.to_ascii_lowercase())
                    .or_insert_with(Vec::new)
                    .push(value);
                continue;
            }
            let Some(name) = token(bytes, &mut pos) else {
                return Err(err(
                    "malformed_parameter",
                    "expected parameter or challenge separator",
                ));
            };
            skip_spaces(bytes, &mut pos);
            if pos >= bytes.len() || bytes[pos] != b'=' {
                return Err(err(
                    "malformed_parameter",
                    "expected '=' after parameter name",
                ));
            }
            pos += 1;
            skip_spaces(bytes, &mut pos);
            let value = parse_value(bytes, &mut pos)?;
            if params.values().map(Vec::len).sum::<usize>() >= MAX_PARAMETERS {
                return Err(err("too_many_parameters", "parameter count exceeds limit"));
            }
            params
                .entry(name.to_ascii_lowercase())
                .or_insert_with(Vec::new)
                .push(value);
        }
        challenges.push(Challenge {
            scheme,
            parameters: params,
        });
        // At this point the next comma begins a new challenge whose first token is not a key=value pair.
    }
    Ok(challenges)
}

fn err(code: &'static str, message: impl Into<String>) -> ParseError {
    ParseError {
        code,
        message: message.into(),
    }
}
fn skip_spaces(b: &[u8], p: &mut usize) {
    while *p < b.len() && (b[*p] == b' ' || b[*p] == b'\t') {
        *p += 1;
    }
}
fn skip_separators(b: &[u8], p: &mut usize) {
    while *p < b.len() && (b[*p] == b',' || b[*p] == b' ' || b[*p] == b'\t') {
        *p += 1;
    }
}
fn is_token(c: u8) -> bool {
    c.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&c)
}
fn token(b: &[u8], p: &mut usize) -> Option<String> {
    let start = *p;
    while *p < b.len() && is_token(b[*p]) {
        *p += 1;
    }
    if *p == start {
        None
    } else {
        Some(String::from_utf8_lossy(&b[start..*p]).into_owned())
    }
}
fn parse_value(b: &[u8], p: &mut usize) -> Result<String, ParseError> {
    if *p >= b.len() {
        return Err(err("malformed_parameter", "missing parameter value"));
    }
    if b[*p] != b'"' {
        return token(b, p).ok_or_else(|| err("malformed_parameter", "invalid token value"));
    }
    *p += 1;
    let mut out = Vec::new();
    while *p < b.len() {
        match b[*p] {
            b'"' => {
                *p += 1;
                return Ok(String::from_utf8_lossy(&out).into_owned());
            }
            b'\\' => {
                *p += 1;
                if *p >= b.len() || b[*p] < 0x20 {
                    return Err(err("malformed_quote", "invalid quoted escape"));
                }
                out.push(b[*p]);
                *p += 1;
            }
            c if c < 0x20 && c != b'\t' => {
                return Err(err("malformed_quote", "control byte in quoted value"))
            }
            c => {
                out.push(c);
                *p += 1;
            }
        }
    }
    Err(err("malformed_quote", "unterminated quoted value"))
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Scope {
    pub repository: String,
    pub actions: BTreeSet<String>,
}

pub fn parse_scope(value: &str) -> Result<Scope, ParseError> {
    let mut parts = value.splitn(3, ':');
    if parts.next() != Some("repository") {
        return Err(err("malformed_scope", "scope type must be repository"));
    }
    let repo = parts.next().unwrap_or("");
    let action_text = parts.next().unwrap_or("");
    if repo.is_empty()
        || repo.starts_with('/')
        || repo.ends_with('/')
        || repo
            .split('/')
            .any(|p| p.is_empty() || p == "." || p == "..")
        || !repo
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-/".contains(&c))
    {
        return Err(err("malformed_scope", "invalid repository name"));
    }
    let mut actions = BTreeSet::new();
    for action in action_text.split(',') {
        match action {
            "pull" => {
                actions.insert("pull".to_owned());
            }
            "push" => {
                actions.insert("push".to_owned());
                actions.insert("pull".to_owned());
            }
            "delete" => {
                actions.insert("delete".to_owned());
            }
            _ => {
                return Err(err(
                    "malformed_scope",
                    format!("unsupported repository action '{action}'"),
                ))
            }
        }
    }
    if actions.is_empty() {
        return Err(err("malformed_scope", "scope has no actions"));
    }
    Ok(Scope {
        repository: repo.to_owned(),
        actions,
    })
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Finding {
    pub code: String,
    pub step: usize,
    pub detail: String,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StepReport {
    pub step: usize,
    pub scheme: String,
    pub service: Option<String>,
    pub scopes: Vec<Scope>,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FlowReport {
    pub steps: Vec<StepReport>,
    pub findings: Vec<Finding>,
}

/// Analyze an ordered sequence of WWW-Authenticate fields from an offline fixture.
pub fn analyze_flow(headers: &[String]) -> FlowReport {
    let mut report = FlowReport {
        steps: Vec::new(),
        findings: Vec::new(),
    };
    let mut requested = BTreeMap::<String, BTreeSet<String>>::new();
    for (i, header) in headers.iter().enumerate() {
        let step = i + 1;
        let challenges = match parse_header(header) {
            Ok(c) => c,
            Err(e) => {
                report.findings.push(Finding {
                    code: e.code.into(),
                    step,
                    detail: e.message,
                });
                continue;
            }
        };
        if challenges.is_empty() {
            report.findings.push(Finding {
                code: "empty_challenge".into(),
                step,
                detail: "header contains no challenges".into(),
            });
            continue;
        }
        for challenge in challenges {
            let service = single(&challenge, "service", step, &mut report.findings);
            let mut scopes = Vec::new();
            for raw in challenge.parameters.get("scope").into_iter().flatten() {
                match parse_scope(raw) {
                    Ok(scope) => {
                        let prior = requested.entry(scope.repository.clone()).or_default();
                        let extra: Vec<_> = scope.actions.difference(prior).cloned().collect();
                        if !extra.is_empty() && !prior.is_empty() {
                            report.findings.push(Finding {
                                code: "overbroad_grant".into(),
                                step,
                                detail: format!(
                                    "{} requests actions beyond prior request: {}",
                                    scope.repository,
                                    extra.join(",")
                                ),
                            });
                        }
                        prior.extend(scope.actions.iter().cloned());
                        scopes.push(scope);
                    }
                    Err(e) => report.findings.push(Finding {
                        code: e.code.into(),
                        step,
                        detail: format!("{}: {}", raw, e.message),
                    }),
                }
            }
            if !challenge.scheme.eq_ignore_ascii_case("bearer")
                && !challenge.scheme.eq_ignore_ascii_case("basic")
            {
                report.findings.push(Finding {
                    code: "unsupported_scheme".into(),
                    step,
                    detail: challenge.scheme.clone(),
                });
            }
            if challenge.scheme.eq_ignore_ascii_case("bearer") {
                if service.as_deref().unwrap_or("").is_empty() {
                    report.findings.push(Finding {
                        code: "missing_service".into(),
                        step,
                        detail: "bearer challenge contains no service".into(),
                    });
                }
                if scopes.is_empty() {
                    report.findings.push(Finding {
                        code: "missing_scope".into(),
                        step,
                        detail: "bearer challenge contains no valid repository scope".into(),
                    });
                }
            }
            report.steps.push(StepReport {
                step,
                scheme: challenge.scheme,
                service,
                scopes,
            });
        }
    }
    report
}

fn single(
    challenge: &Challenge,
    key: &str,
    step: usize,
    findings: &mut Vec<Finding>,
) -> Option<String> {
    let values = challenge.parameters.get(key)?;
    if values.len() > 1 {
        findings.push(Finding {
            code: "repeated_parameter".into(),
            step,
            detail: format!("parameter '{key}' occurs {} times", values.len()),
        });
    }
    values.first().cloned()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_quoted_repeated_parameters_and_normalizes_permissions() {
        let c=parse_header(r#"Bearer realm="https://auth.example/token",service="registry",scope="repository:team/app:push",scope="repository:team/app:pull", Basic realm="login""#).unwrap();
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].parameters["scope"].len(), 2);
        let s = parse_scope("repository:team/app:push,pull").unwrap();
        assert_eq!(
            s.actions.into_iter().collect::<Vec<_>>(),
            vec!["pull", "push"]
        );
    }
    #[test]
    fn reports_malformed_and_overbroad_scope_deterministically() {
        let flow=analyze_flow(&[r#"Bearer realm="r",service="s",scope="repository:team/app:pull""#.into(),r#"Bearer realm="r",service="s",scope="repository:team/app:push",scope="repository:../bad:pull""#.into()]);
        assert!(flow.findings.iter().any(|f| f.code == "overbroad_grant"));
        assert!(flow.findings.iter().any(|f| f.code == "malformed_scope"));
        assert_eq!(
            flow.steps[1].scopes[0]
                .actions
                .iter()
                .cloned()
                .collect::<Vec<_>>(),
            vec!["pull", "push"]
        );
    }

    #[test]
    fn diagnoses_missing_and_repeated_singleton_parameters() {
        let flow = analyze_flow(&[r#"Bearer service="",service="registry""#.into()]);
        assert!(flow.findings.iter().any(|f| f.code == "repeated_parameter"));
        assert!(flow.findings.iter().any(|f| f.code == "missing_service"));
        assert!(flow.findings.iter().any(|f| f.code == "missing_scope"));
    }

    #[test]
    fn rejects_scope_path_traversal_and_unknown_actions() {
        assert_eq!(
            parse_scope("repository:team/../app:pull").unwrap_err().code,
            "malformed_scope"
        );
        assert_eq!(
            parse_scope("repository:team/app:catalog").unwrap_err().code,
            "malformed_scope"
        );
    }
}
