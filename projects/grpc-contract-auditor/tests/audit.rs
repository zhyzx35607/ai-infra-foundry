use grpc_contract_auditor::{compare, load, Policy, Severity};
use prost::Message;
use prost_types::{
    field_descriptor_proto::{Label, Type},
    DescriptorProto, EnumDescriptorProto, EnumValueDescriptorProto, FieldDescriptorProto,
    FileDescriptorProto, FileDescriptorSet, MethodDescriptorProto, ServiceDescriptorProto,
};

fn fixture(changed: bool) -> Vec<u8> {
    let input = ".sample.Request";
    let output = if changed {
        ".sample.Result"
    } else {
        ".sample.Response"
    };
    let field_number = if changed { 4 } else { 1 };
    let set = FileDescriptorSet {
        file: vec![FileDescriptorProto {
            name: Some("api.proto".into()),
            package: Some("sample".into()),
            syntax: Some("proto3".into()),
            message_type: vec![
                DescriptorProto {
                    name: Some("Request".into()),
                    field: vec![FieldDescriptorProto {
                        name: Some("id".into()),
                        number: Some(field_number),
                        label: Some(Label::Optional as i32),
                        r#type: Some(Type::String as i32),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                DescriptorProto {
                    name: Some(if changed { "Result" } else { "Response" }.into()),
                    ..Default::default()
                },
            ],
            enum_type: vec![EnumDescriptorProto {
                name: Some("State".into()),
                value: vec![
                    EnumValueDescriptorProto {
                        name: Some("UNKNOWN".into()),
                        number: Some(0),
                        ..Default::default()
                    },
                    EnumValueDescriptorProto {
                        name: Some(if changed { "ACTIVE" } else { "READY" }.into()),
                        number: Some(1),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            }],
            service: vec![ServiceDescriptorProto {
                name: Some("Catalog".into()),
                method: vec![MethodDescriptorProto {
                    name: Some("Get".into()),
                    input_type: Some(input.into()),
                    output_type: Some(output.into()),
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        }],
    };
    set.encode_to_vec()
}

#[test]
fn checked_in_descriptors_cover_clean_and_breaking_comparisons() {
    let compatible_old = include_bytes!("../fixtures/compatible/baseline.desc");
    let compatible_new = include_bytes!("../fixtures/compatible/candidate.desc");
    let breaking_old = include_bytes!("../fixtures/breaking/baseline.desc");
    let breaking_new = include_bytes!("../fixtures/breaking/candidate.desc");
    assert!(compare(
        &load(compatible_old).unwrap(),
        &load(compatible_new).unwrap(),
        Policy::default()
    )
    .unwrap()
    .findings
    .is_empty());
    let report = compare(
        &load(breaking_old).unwrap(),
        &load(breaking_new).unwrap(),
        Policy::default(),
    )
    .unwrap();
    assert!(!report.compatible);
    assert!(report
        .findings
        .iter()
        .any(|finding| finding.code == "FIELD_RENUMBERED"));
    assert!(report
        .findings
        .iter()
        .any(|finding| finding.code == "RPC_SIGNATURE_CHANGED"));
    assert_eq!(
        serde_json::to_vec(&report).unwrap(),
        serde_json::to_vec(
            &compare(
                &load(breaking_old).unwrap(),
                &load(breaking_new).unwrap(),
                Policy::default()
            )
            .unwrap()
        )
        .unwrap()
    );
    let warning_policy = Policy {
        breaking: Severity::Warning,
        behavioral: Severity::Warning,
    };
    assert!(
        compare(
            &load(breaking_old).unwrap(),
            &load(breaking_new).unwrap(),
            warning_policy
        )
        .unwrap()
        .compatible
    );
}

#[test]
fn malformed_truncated_and_oversized_inputs_fail_cleanly() {
    assert!(load(&[0x0a, 0x05, 0x01]).unwrap_err().contains("truncated"));
    assert!(load(&vec![0; grpc_contract_auditor::MAX_INPUT_BYTES + 1])
        .unwrap_err()
        .contains("limit"));
}

#[test]
fn added_enum_value_is_policy_driven_behavioral_risk() {
    let old = fixture(false);
    let new = fixture(true);
    let report = compare(
        &load(&old).unwrap(),
        &load(&new).unwrap(),
        Policy::default(),
    )
    .unwrap();
    assert!(
        report
            .findings
            .iter()
            .any(|finding| finding.code == "ENUM_VALUE_ADDED"
                && finding.severity == Severity::Warning)
    );
}

#[test]
fn cli_exit_codes_follow_severity_and_json_is_stable() {
    use std::process::Command;
    let executable = env!("CARGO_BIN_EXE_grpc-contract-auditor");
    let baseline = "fixtures/breaking/baseline.desc";
    let candidate = "fixtures/breaking/candidate.desc";
    let breaking = Command::new(executable)
        .args([baseline, candidate])
        .output()
        .unwrap();
    assert_eq!(breaking.status.code(), Some(1));
    let downgraded = Command::new(executable)
        .args([baseline, candidate, "--breaking", "warning"])
        .output()
        .unwrap();
    assert_eq!(downgraded.status.code(), Some(0));
    assert_eq!(
        breaking.stdout,
        Command::new(executable)
            .args([baseline, candidate])
            .output()
            .unwrap()
            .stdout
    );
    let truncated = Command::new(executable)
        .args([baseline, "fixtures/breaking/truncated.desc"])
        .output()
        .unwrap();
    assert_eq!(truncated.status.code(), Some(2));
}
