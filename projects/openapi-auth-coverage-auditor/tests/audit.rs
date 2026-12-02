use openapi_auth_coverage_auditor::{audit, compare};

const DOC: &str = r##"{
 "openapi":"3.1.0",
 "security":[{"Bearer":[]}],
 "components":{"securitySchemes":{"Bearer":{"type":"http","scheme":"bearer"},"Alias":{"$ref":"#/components/securitySchemes/Bearer"}}},
 "paths":{
  "/inherited":{"get":{"responses":{}}},
  "/override":{"post":{"security":[{"Alias":[]}],"responses":{}}},
  "/public":{"get":{"security":[],"responses":{}}},
  "/missing":{"put":{"responses":{}}}
 }
}"##;

#[test]
fn resolves_effective_policy_and_reports_source_locations() {
    let result = audit(DOC).unwrap();
    assert_eq!(result.operations.len(), 4);
    assert_eq!(result.operations.iter().map(|o| o.policy.as_str()).collect::<Vec<_>>(), ["Bearer", "Bearer", "Alias", "anonymous"]);
    assert_eq!(result.findings.len(), 1);
    let anonymous = result.findings.iter().find(|f| f.code == "AUTH_ANONYMOUS").unwrap();
    assert_eq!((anonymous.path.as_str(), anonymous.method.as_str()), ("/public", "get"));
    assert_eq!(anonymous.location.line, 8);
    let undeclared = audit(r#"{"openapi":"3.0.3","paths":{"/x":{"get":{"responses":{}}}}}"#).unwrap();
    assert_eq!(undeclared.findings.len(), 1);
    assert_eq!(undeclared.findings[0].code, "AUTH_UNDECLARED");
    assert_eq!((undeclared.findings[0].path.as_str(), undeclared.findings[0].method.as_str()), ("/x", "get"));
}

#[test]
fn malformed_documents_and_bad_refs_fail_closed() {
    assert!(audit("{").unwrap_err().contains("invalid JSON"));
    let bad = DOC.replace("#/components/securitySchemes/Bearer", "#/components/securitySchemes/Nope");
    assert!(audit(&bad).unwrap_err().contains("unresolved reference"));
}

#[test]
fn comparison_detects_removed_global_security() {
    let before = audit(DOC).unwrap();
    let after = audit(&DOC.replace(" \"security\":[{\"Bearer\":[]}],", "")).unwrap();
    let changes = compare(&before, &after);
    assert_eq!(changes.len(), 2);
    assert_eq!(changes[0].code, "AUTH_WEAKENED");
    assert!(changes.iter().any(|f| f.path == "/inherited" && f.method == "get"));
}
