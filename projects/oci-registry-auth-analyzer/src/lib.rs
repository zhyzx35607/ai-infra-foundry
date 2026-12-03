//! Bounded, offline parsing and least-privilege analysis for OCI registry challenges.

use std::collections::{BTreeMap, BTreeSet};

pub const MAX_HEADER_BYTES: usize = 16 * 1024;
pub const MAX_CHALLENGES: usize = 32;
pub const MAX_PARAMETERS: usize = 64;
pub const MAX_FLOW_STEPS: usize = 128;
pub const MAX_SCOPE_BYTES: usize = 4096;
pub const MAX_REPOSITORY_BYTES: usize = 255;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Challenge {
    /// Authentication scheme, normalized to lowercase ASCII.
    pub scheme: String,
    /// Repeated parameters are preserved in input order under lowercase names.
    pub parameters: BTreeMap<String, Vec<String>>,
    /// An opaque RFC token68 credential, when the challenge uses that form.
    pub token68: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParseError {
    pub code: &'static str,
    pub message: String,
}

/// Parse one bounded `WWW-Authenticate` field. Repeated parameters are retained.
pub fn parse_header(input: &str) -> Result<Vec<Challenge>, ParseError> {
    if input.len() > MAX_HEADER_BYTES {
        return Err(err(
            "header_too_large",
            "header exceeds configured byte limit",
        ));
    }

    let bytes = input.as_bytes();
    let mut pos = 0;
    let mut parameter_count = 0;
    let mut challenges = Vec::new();

    while pos < bytes.len() {
        skip_ows(bytes, &mut pos);
        if pos == bytes.len() {
            break;
        }
        if bytes[pos] == b',' {
            return Err(err("malformed_challenge", "empty challenge list member"));
        }
        if challenges.len() == MAX_CHALLENGES {
            return Err(err("too_many_challenges", "challenge count exceeds limit"));
        }

        let scheme = token(bytes, &mut pos)
            .ok_or_else(|| err("malformed_challenge", "expected authentication scheme"))?;
        let mut challenge = Challenge {
            scheme: scheme.to_ascii_lowercase(),
            parameters: BTreeMap::new(),
            token68: None,
        };

        if pos < bytes.len() && !is_ows(bytes[pos]) && bytes[pos] != b',' {
            return Err(err(
                "malformed_challenge",
                "expected whitespace or challenge separator after scheme",
            ));
        }
        skip_ows(bytes, &mut pos);

        if pos < bytes.len() && bytes[pos] != b',' {
            if looks_like_auth_param(bytes, pos) {
                loop {
                    let (name, value) = auth_param(bytes, &mut pos)?;
                    parameter_count += 1;
                    if parameter_count > MAX_PARAMETERS {
                        return Err(err(
                            "too_many_parameters",
                            "parameter count exceeds field limit",
                        ));
                    }
                    challenge
                        .parameters
                        .entry(name.to_ascii_lowercase())
                        .or_default()
                        .push(value);

                    skip_ows(bytes, &mut pos);
                    if pos == bytes.len() {
                        break;
                    }
                    if bytes[pos] != b',' {
                        return Err(err(
                            "malformed_parameter",
                            "expected comma between authentication parameters",
                        ));
                    }

                    pos += 1;
                    skip_ows(bytes, &mut pos);
                    if pos == bytes.len() || bytes[pos] == b',' {
                        return Err(err(
                            "malformed_challenge",
                            "empty or trailing challenge list member",
                        ));
                    }
                    if !looks_like_auth_param(bytes, pos) {
                        break;
                    }
                }
            } else {
                let end = token68_end(bytes, pos).ok_or_else(|| {
                    err(
                        "malformed_challenge",
                        "expected token68 or authentication parameter",
                    )
                })?;
                challenge.token68 = Some(String::from_utf8_lossy(&bytes[pos..end]).into_owned());
                pos = end;
                skip_ows(bytes, &mut pos);
                if pos < bytes.len() {
                    if bytes[pos] != b',' {
                        return Err(err(
                            "malformed_challenge",
                            "unexpected data after token68 credential",
                        ));
                    }
                    pos += 1;
                    skip_ows(bytes, &mut pos);
                    if pos == bytes.len() || bytes[pos] == b',' {
                        return Err(err(
                            "malformed_challenge",
                            "empty or trailing challenge list member",
                        ));
                    }
                }
            }
        } else if pos < bytes.len() {
            pos += 1;
            skip_ows(bytes, &mut pos);
            if pos == bytes.len() || bytes[pos] == b',' {
                return Err(err(
                    "malformed_challenge",
                    "empty or trailing challenge list member",
                ));
            }
        }

        challenges.push(challenge);
    }

    Ok(challenges)
}

fn err(code: &'static str, message: impl Into<String>) -> ParseError {
    ParseError {
        code,
        message: message.into(),
    }
}

fn is_ows(byte: u8) -> bool {
    byte == b' ' || byte == b'\t'
}

fn skip_ows(bytes: &[u8], pos: &mut usize) {
    while *pos < bytes.len() && is_ows(bytes[*pos]) {
        *pos += 1;
    }
}

fn is_token(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte)
}

fn token(bytes: &[u8], pos: &mut usize) -> Option<String> {
    let start = *pos;
    while *pos < bytes.len() && is_token(bytes[*pos]) {
        *pos += 1;
    }
    if *pos == start {
        None
    } else {
        Some(String::from_utf8_lossy(&bytes[start..*pos]).into_owned())
    }
}

fn looks_like_auth_param(bytes: &[u8], pos: usize) -> bool {
    let mut cursor = pos;
    if token(bytes, &mut cursor).is_none() {
        return false;
    }
    skip_ows(bytes, &mut cursor);
    if cursor == bytes.len() || bytes[cursor] != b'=' {
        return false;
    }
    cursor += 1;
    skip_ows(bytes, &mut cursor);
    cursor < bytes.len() && (bytes[cursor] == b'"' || is_token(bytes[cursor]))
}

fn auth_param(bytes: &[u8], pos: &mut usize) -> Result<(String, String), ParseError> {
    let name =
        token(bytes, pos).ok_or_else(|| err("malformed_parameter", "expected parameter name"))?;
    skip_ows(bytes, pos);
    if *pos == bytes.len() || bytes[*pos] != b'=' {
        return Err(err(
            "malformed_parameter",
            "expected '=' after parameter name",
        ));
    }
    *pos += 1;
    skip_ows(bytes, pos);
    let value = parse_value(bytes, pos)?;
    Ok((name, value))
}

fn token68_end(bytes: &[u8], pos: usize) -> Option<usize> {
    let mut cursor = pos;
    let start = cursor;
    while cursor < bytes.len()
        && (bytes[cursor].is_ascii_alphanumeric() || b"-._~+/".contains(&bytes[cursor]))
    {
        cursor += 1;
    }
    if cursor == start {
        return None;
    }
    while cursor < bytes.len() && bytes[cursor] == b'=' {
        cursor += 1;
    }
    if cursor == bytes.len() || is_ows(bytes[cursor]) || bytes[cursor] == b',' {
        Some(cursor)
    } else {
        None
    }
}

fn parse_value(bytes: &[u8], pos: &mut usize) -> Result<String, ParseError> {
    if *pos >= bytes.len() {
        return Err(err("malformed_parameter", "missing parameter value"));
    }
    if bytes[*pos] != b'"' {
        return token(bytes, pos).ok_or_else(|| err("malformed_parameter", "invalid token value"));
    }

    *pos += 1;
    let mut output = Vec::new();
    while *pos < bytes.len() {
        match bytes[*pos] {
            b'"' => {
                *pos += 1;
                return Ok(String::from_utf8_lossy(&output).into_owned());
            }
            b'\\' => {
                *pos += 1;
                if *pos >= bytes.len() || !is_quoted_pair_byte(bytes[*pos]) {
                    return Err(err("malformed_quote", "invalid quoted escape"));
                }
                output.push(bytes[*pos]);
                *pos += 1;
            }
            byte if is_qdtext_byte(byte) => {
                output.push(byte);
                *pos += 1;
            }
            _ => return Err(err("malformed_quote", "control byte in quoted value")),
        }
    }
    Err(err("malformed_quote", "unterminated quoted value"))
}

fn is_qdtext_byte(byte: u8) -> bool {
    byte == b'\t'
        || byte == b' '
        || byte == b'!'
        || (b'#'..=b'[').contains(&byte)
        || (b']'..=b'~').contains(&byte)
        || byte >= 0x80
}

fn is_quoted_pair_byte(byte: u8) -> bool {
    byte == b'\t' || byte == b' ' || (b'!'..=b'~').contains(&byte) || byte >= 0x80
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Scope {
    pub repository: String,
    pub actions: BTreeSet<String>,
}

/// Parse a Docker/OCI repository scope and normalize `push` to include `pull`.
pub fn parse_scope(value: &str) -> Result<Scope, ParseError> {
    if value.len() > MAX_SCOPE_BYTES {
        return Err(err(
            "malformed_scope",
            "scope exceeds configured byte limit",
        ));
    }

    let mut parts = value.splitn(3, ':');
    if parts.next() != Some("repository") {
        return Err(err("malformed_scope", "scope type must be repository"));
    }
    let repository = parts.next().unwrap_or("");
    let action_text = parts.next().unwrap_or("");
    if !valid_repository(repository) {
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
            "" => return Err(err("malformed_scope", "scope contains an empty action")),
            _ => {
                return Err(err(
                    "malformed_scope",
                    format!("unsupported repository action '{action}'"),
                ));
            }
        }
    }
    if actions.is_empty() {
        return Err(err("malformed_scope", "scope has no actions"));
    }

    Ok(Scope {
        repository: repository.to_owned(),
        actions,
    })
}

fn valid_repository(repository: &str) -> bool {
    if repository.is_empty() || repository.len() > MAX_REPOSITORY_BYTES {
        return false;
    }
    repository.split('/').all(valid_repository_component)
}

fn valid_repository_component(component: &str) -> bool {
    let bytes = component.as_bytes();
    if bytes.is_empty() || !is_repo_alphanumeric(bytes[0]) {
        return false;
    }

    let mut pos = 0;
    while pos < bytes.len() {
        while pos < bytes.len() && is_repo_alphanumeric(bytes[pos]) {
            pos += 1;
        }
        if pos == bytes.len() {
            return true;
        }

        match bytes[pos] {
            b'.' => pos += 1,
            b'_' => {
                pos += 1;
                if pos < bytes.len() && bytes[pos] == b'_' {
                    pos += 1;
                }
            }
            b'-' => {
                while pos < bytes.len() && bytes[pos] == b'-' {
                    pos += 1;
                }
            }
            _ => return false,
        }
        if pos == bytes.len() || !is_repo_alphanumeric(bytes[pos]) {
            return false;
        }
    }
    false
}

fn is_repo_alphanumeric(byte: u8) -> bool {
    byte.is_ascii_lowercase() || byte.is_ascii_digit()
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
pub struct ScopeDifference {
    pub step: usize,
    pub repository: String,
    /// Actions from the previous scope-bearing step for this repository.
    pub previous_actions: BTreeSet<String>,
    /// Union of valid bearer actions requested for this repository in this step.
    pub requested_actions: BTreeSet<String>,
    /// Actions added relative to the previous scope-bearing step.
    pub added_actions: BTreeSet<String>,
    /// Actions removed relative to the previous scope-bearing step.
    pub removed_actions: BTreeSet<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FlowReport {
    pub steps: Vec<StepReport>,
    pub findings: Vec<Finding>,
    pub scope_differences: Vec<ScopeDifference>,
}

/// Analyze an ordered sequence of offline `WWW-Authenticate` fields.
pub fn analyze_flow(headers: &[String]) -> FlowReport {
    let mut report = FlowReport {
        steps: Vec::new(),
        findings: Vec::new(),
        scope_differences: Vec::new(),
    };
    let mut latest_by_repository = BTreeMap::<String, BTreeSet<String>>::new();
    let mut cumulative_by_repository = BTreeMap::<String, BTreeSet<String>>::new();

    if headers.len() > MAX_FLOW_STEPS {
        report.findings.push(Finding {
            code: "too_many_steps".into(),
            step: MAX_FLOW_STEPS + 1,
            detail: format!("flow exceeds the {MAX_FLOW_STEPS}-step limit"),
        });
    }

    for (index, header) in headers.iter().take(MAX_FLOW_STEPS).enumerate() {
        let step = index + 1;
        let challenges = match parse_header(header) {
            Ok(challenges) => challenges,
            Err(error) => {
                report.findings.push(Finding {
                    code: error.code.into(),
                    step,
                    detail: error.message,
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

        let mut requested_this_step = BTreeMap::<String, BTreeSet<String>>::new();
        for challenge in challenges {
            let realm = single(&challenge, "realm", step, &mut report.findings);
            let service = single(&challenge, "service", step, &mut report.findings);
            let mut scopes = Vec::new();

            if challenge.scheme == "bearer" {
                if is_missing_or_blank(realm.as_deref()) {
                    report.findings.push(Finding {
                        code: "missing_realm".into(),
                        step,
                        detail: "bearer challenge contains no realm".into(),
                    });
                }
                if is_missing_or_blank(service.as_deref()) {
                    report.findings.push(Finding {
                        code: "missing_service".into(),
                        step,
                        detail: "bearer challenge contains no service".into(),
                    });
                }

                for raw_scope in challenge.parameters.get("scope").into_iter().flatten() {
                    match parse_scope(raw_scope) {
                        Ok(scope) => {
                            requested_this_step
                                .entry(scope.repository.clone())
                                .or_default()
                                .extend(scope.actions.iter().cloned());
                            scopes.push(scope);
                        }
                        Err(error) => report.findings.push(Finding {
                            code: error.code.into(),
                            step,
                            detail: format!("{raw_scope}: {}", error.message),
                        }),
                    }
                }
                if scopes.is_empty() {
                    report.findings.push(Finding {
                        code: "missing_scope".into(),
                        step,
                        detail: "bearer challenge contains no valid repository scope".into(),
                    });
                }
            } else if challenge.scheme == "basic" {
                if is_missing_or_blank(realm.as_deref()) {
                    report.findings.push(Finding {
                        code: "missing_realm".into(),
                        step,
                        detail: "basic challenge contains no realm".into(),
                    });
                }
                if challenge.parameters.contains_key("scope") {
                    report.findings.push(Finding {
                        code: "unexpected_scope".into(),
                        step,
                        detail: "basic challenge carries a bearer repository scope".into(),
                    });
                }
            } else {
                report.findings.push(Finding {
                    code: "unsupported_scheme".into(),
                    step,
                    detail: challenge.scheme.clone(),
                });
            }

            report.steps.push(StepReport {
                step,
                scheme: challenge.scheme,
                service,
                scopes,
            });
        }

        for (repository, requested_actions) in requested_this_step {
            let previous_actions = latest_by_repository
                .get(&repository)
                .cloned()
                .unwrap_or_default();
            let added_actions: BTreeSet<String> = requested_actions
                .difference(&previous_actions)
                .cloned()
                .collect();
            let removed_actions: BTreeSet<String> = previous_actions
                .difference(&requested_actions)
                .cloned()
                .collect();
            let cumulative_prior = cumulative_by_repository
                .get(&repository)
                .cloned()
                .unwrap_or_default();
            let newly_requested: BTreeSet<String> = requested_actions
                .difference(&cumulative_prior)
                .cloned()
                .collect();

            report.scope_differences.push(ScopeDifference {
                step,
                repository: repository.clone(),
                previous_actions,
                requested_actions: requested_actions.clone(),
                added_actions,
                removed_actions,
            });

            if !cumulative_prior.is_empty() && !newly_requested.is_empty() {
                report.findings.push(Finding {
                    code: "overbroad_grant".into(),
                    step,
                    detail: format!(
                        "{repository} requests actions beyond prior request: {}",
                        newly_requested
                            .iter()
                            .cloned()
                            .collect::<Vec<_>>()
                            .join(",")
                    ),
                });
            }

            latest_by_repository.insert(repository.clone(), requested_actions.clone());
            cumulative_by_repository
                .entry(repository)
                .or_default()
                .extend(requested_actions);
        }
    }

    report
}

fn is_missing_or_blank(value: Option<&str>) -> bool {
    value.is_none_or(|value| value.trim().is_empty())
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

    fn bearer(scope: &str) -> String {
        format!(
            r#"Bearer realm="https://auth.example/token",service="registry.example",scope="{scope}""#
        )
    }

    #[test]
    fn parses_quoted_repeated_parameters_and_multiple_challenges() {
        let challenges = parse_header(
            r#"Bearer realm="https://auth.example/token",service="registry",scope="repository:team/app:pull",scope="repository:team/app:push", Basic realm="legacy \"login\"""#,
        )
        .unwrap();

        assert_eq!(challenges.len(), 2);
        assert_eq!(challenges[0].scheme, "bearer");
        assert_eq!(challenges[0].parameters["scope"].len(), 2);
        assert_eq!(challenges[1].parameters["realm"], vec!["legacy \"login\""]);
    }

    #[test]
    fn token68_challenges_are_parsed_without_treating_padding_as_parameters() {
        let challenge = parse_header("Basic YWJjZA==").unwrap().remove(0);
        assert_eq!(challenge.token68.as_deref(), Some("YWJjZA=="));
        assert!(challenge.parameters.is_empty());
    }

    #[test]
    fn rejects_missing_commas_and_empty_challenge_members() {
        for header in [
            "Bearer realm=x service=y",
            "Bearer realm=x,",
            ",Bearer realm=x",
            "Bearer realm=x,,Basic realm=y",
        ] {
            assert!(
                parse_header(header).is_err(),
                "accepted malformed header {header:?}"
            );
        }
    }

    #[test]
    fn push_normalizes_to_pull_and_repository_grammar_is_strict() {
        let scope = parse_scope("repository:team/my_app--v2:push,pull,push").unwrap();
        assert_eq!(
            scope.actions.into_iter().collect::<Vec<_>>(),
            ["pull", "push"]
        );
        assert_eq!(
            parse_scope("repository:team/../app:pull").unwrap_err().code,
            "malformed_scope"
        );
        assert!(parse_scope("repository:Team/app:pull").is_err());
        assert!(parse_scope("repository:team/app:pull,").is_err());
    }

    #[test]
    fn reports_step_aggregate_expansion_and_malformed_scope_stably() {
        let flow = analyze_flow(&[
            bearer("repository:team/app:pull"),
            r#"Bearer realm="r",service="s",scope="repository:team/app:push",scope="repository:../bad:pull""#.into(),
        ]);
        assert_eq!(flow.scope_differences.len(), 2);
        assert_eq!(
            flow.scope_differences[1]
                .previous_actions
                .iter()
                .cloned()
                .collect::<Vec<_>>(),
            ["pull"]
        );
        assert_eq!(
            flow.scope_differences[1]
                .requested_actions
                .iter()
                .cloned()
                .collect::<Vec<_>>(),
            ["pull", "push"]
        );
        assert_eq!(
            flow.scope_differences[1]
                .added_actions
                .iter()
                .cloned()
                .collect::<Vec<_>>(),
            ["push"]
        );
        assert!(flow
            .findings
            .iter()
            .any(|finding| finding.code == "overbroad_grant"));
        assert!(flow
            .findings
            .iter()
            .any(|finding| finding.code == "malformed_scope"));
    }

    #[test]
    fn repeated_scope_order_in_one_step_does_not_create_false_expansion() {
        let flow = analyze_flow(&[
            bearer("repository:team/app:push"),
            r#"Bearer realm="r",service="s",scope="repository:team/app:push",scope="repository:team/app:pull""#.into(),
        ]);
        assert!(!flow
            .findings
            .iter()
            .any(|finding| finding.code == "overbroad_grant"));
        assert!(flow.scope_differences[1].added_actions.is_empty());
        assert_eq!(flow.scope_differences[1].removed_actions, BTreeSet::new());
    }

    #[test]
    fn reports_narrowing_without_reclassifying_historical_actions_as_broad() {
        let flow = analyze_flow(&[
            bearer("repository:team/app:pull"),
            bearer("repository:team/app:push"),
            bearer("repository:team/app:pull"),
            bearer("repository:team/app:push"),
        ]);
        assert_eq!(
            flow.scope_differences[2].removed_actions,
            BTreeSet::from(["push".into()])
        );
        assert_eq!(
            flow.scope_differences[3].added_actions,
            BTreeSet::from(["push".into()])
        );
        assert!(!flow
            .findings
            .iter()
            .any(|finding| finding.step == 4 && finding.code == "overbroad_grant"));
    }

    #[test]
    fn reports_missing_bearer_fields_and_duplicate_singletons() {
        let flow = analyze_flow(&[r#"Bearer service="",service="registry""#.into()]);
        assert!(flow
            .findings
            .iter()
            .any(|finding| finding.code == "repeated_parameter"));
        assert!(flow
            .findings
            .iter()
            .any(|finding| finding.code == "missing_realm"));
        assert!(flow
            .findings
            .iter()
            .any(|finding| finding.code == "missing_service"));
        assert!(flow
            .findings
            .iter()
            .any(|finding| finding.code == "missing_scope"));
    }

    #[test]
    fn enforces_field_and_step_bounds() {
        let too_large = "a".repeat(MAX_HEADER_BYTES + 1);
        assert_eq!(
            parse_header(&too_large).unwrap_err().code,
            "header_too_large"
        );
        let headers = vec!["Basic realm=login".to_owned(); MAX_FLOW_STEPS + 1];
        let flow = analyze_flow(&headers);
        assert_eq!(flow.steps.len(), MAX_FLOW_STEPS);
        assert_eq!(flow.findings[0].code, "too_many_steps");
    }
}
