use seccomp_profile_diff::{diff, parse_profile, FindingKind};
use serde_json::json;
fn profile(v: serde_json::Value) -> seccomp_profile_diff::Profile {
    parse_profile(&v).unwrap()
}

#[test]
fn reordering_equivalent_rules_has_no_semantic_diff() {
    let a = json!({"defaultAction":"SCMP_ACT_ERRNO","architectures":["SCMP_ARCH_X86_64"],"syscalls":[{"names":["read","write"],"action":"SCMP_ACT_ALLOW"},{"names":["exit"],"action":"SCMP_ACT_ALLOW"}]});
    let b = json!({"defaultAction":"SCMP_ACT_ERRNO","architectures":["SCMP_ARCH_X86_64"],"syscalls":[{"names":["exit"],"action":"SCMP_ACT_ALLOW"},{"names":["write","read"],"action":"SCMP_ACT_ALLOW"}]});
    let d = diff(&profile(a), &profile(b));
    assert!(d.equivalent);
    assert!(d.findings.is_empty());
}
#[test]
fn widened_and_narrowed_access_get_correct_direction() {
    let base = json!({"defaultAction":"SCMP_ACT_ERRNO","architectures":["SCMP_ARCH_X86_64"],"syscalls":[]});
    let wide = json!({"defaultAction":"SCMP_ACT_ERRNO","architectures":["SCMP_ARCH_X86_64"],"syscalls":[{"names":["mount"],"action":"SCMP_ACT_ALLOW"}]});
    let d = diff(&profile(base.clone()), &profile(wide.clone()));
    assert!(d.findings.iter().any(
        |f| f.kind == FindingKind::PermissionExpansion && f.syscall.as_deref() == Some("mount")
    ));
    let d = diff(&profile(wide), &profile(base));
    assert!(d
        .findings
        .iter()
        .any(|f| f.kind == FindingKind::PermissionRestriction
            && f.syscall.as_deref() == Some("mount")));
}
#[test]
fn architecture_changes_and_argument_uncertainty_are_explicit() {
    let a = json!({"defaultAction":"SCMP_ACT_ERRNO","architectures":["SCMP_ARCH_X86_64"],"syscalls":[]});
    let b = json!({"defaultAction":"SCMP_ACT_ERRNO","architectures":["SCMP_ARCH_X86_64","SCMP_ARCH_AARCH64"],"syscalls":[{"names":["ioctl"],"action":"SCMP_ACT_ALLOW","args":[{"index":1,"op":"SCMP_CMP_EQ","value":3}]}]});
    let d = diff(&profile(a), &profile(b));
    assert!(d
        .findings
        .iter()
        .any(|f| f.kind == FindingKind::ArchitectureDivergence
            && f.architecture.as_deref() == Some("SCMP_ARCH_AARCH64")));
    assert!(d
        .findings
        .iter()
        .any(|f| f.kind == FindingKind::IndeterminateSemantics
            && f.syscall.as_deref() == Some("ioctl")));
}
#[test]
fn action_precedence_makes_conflicting_rule_order_irrelevant() {
    let a = json!({"defaultAction":"SCMP_ACT_ALLOW","architectures":[],"syscalls":[{"names":["open"],"action":"SCMP_ACT_ALLOW"},{"names":["open"],"action":"SCMP_ACT_ERRNO"}]});
    let b = json!({"defaultAction":"SCMP_ACT_ALLOW","architectures":[],"syscalls":[{"names":["open"],"action":"SCMP_ACT_ERRNO"},{"names":["open"],"action":"SCMP_ACT_ALLOW"}]});
    let d = diff(&profile(a), &profile(b));
    assert!(d.equivalent);
    assert!(d.findings.is_empty());
}

#[test]
fn identical_argument_filtered_rules_are_equivalent_after_reordering() {
    let a = json!({"defaultAction":"SCMP_ACT_ERRNO","architectures":["SCMP_ARCH_X86_64"],"syscalls":[{"names":["ioctl"],"action":"SCMP_ACT_ALLOW","args":[{"index":1,"op":"SCMP_CMP_EQ","value":3},{"index":0,"op":"SCMP_CMP_NE","value":0}]}]});
    let b = json!({"defaultAction":"SCMP_ACT_ERRNO","architectures":["SCMP_ARCH_X86_64"],"syscalls":[{"names":["ioctl"],"action":"SCMP_ACT_ALLOW","args":[{"index":0,"op":"SCMP_CMP_NE","value":0},{"index":1,"op":"SCMP_CMP_EQ","value":3}]}]});
    let d = diff(&profile(a), &profile(b));
    assert!(d.equivalent);
    assert!(d.findings.is_empty());
}

#[test]
fn default_action_changes_are_reported_without_explicit_rules() {
    let a = json!({"defaultAction":"SCMP_ACT_ERRNO","architectures":["SCMP_ARCH_X86_64"],"syscalls":[]});
    let b = json!({"defaultAction":"SCMP_ACT_ALLOW","architectures":["SCMP_ARCH_X86_64"],"syscalls":[]});
    let d = diff(&profile(a), &profile(b));
    assert!(!d.equivalent);
    assert!(d
        .findings
        .iter()
        .any(|f| f.kind == FindingKind::PermissionExpansion && f.syscall.is_none()));
}
