use std::{fs, process::Command};

#[cfg(target_os = "linux")]
use std::path::Path;

fn fixture(name: &str, content: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!(
        "rust-abi-auditor-{}-{name}.json",
        std::process::id()
    ));
    fs::write(&path, content).unwrap();
    path
}

#[cfg(target_os = "linux")]
enum ObjcopyError {
    UnsupportedTool(String),
    Failed(String),
}

#[cfg(target_os = "linux")]
fn strip_section_headers(input: &Path, output: &Path) -> Result<(), ObjcopyError> {
    let result = match Command::new("objcopy")
        .arg("--strip-section-headers")
        .arg(input)
        .arg(output)
        .output()
    {
        Ok(result) => result,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(ObjcopyError::UnsupportedTool(
                "objcopy is unavailable".into(),
            ));
        }
        Err(error) => {
            return Err(ObjcopyError::Failed(format!(
                "could not run objcopy: {error}"
            )))
        }
    };
    if result.status.success() {
        return Ok(());
    }

    let output = format!(
        "{}{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    let unsupported_option = output.contains("--strip-section-headers")
        && (output.contains("unrecognized option")
            || output.contains("unknown option")
            || output.contains("unrecognized command-line option"));
    if unsupported_option {
        Err(ObjcopyError::UnsupportedTool(
            "objcopy lacks --strip-section-headers".into(),
        ))
    } else {
        Err(ObjcopyError::Failed(format!(
            "objcopy could not strip section headers: {output}"
        )))
    }
}

#[cfg(target_os = "linux")]
fn assert_section_headers_stripped(data: &[u8]) {
    assert!(data.starts_with(b"\x7fELF"));
    let (section_offset, section_count) = match (data[4], data[5]) {
        (2, 1) => (
            u64::from_le_bytes(data[40..48].try_into().unwrap()),
            u16::from_le_bytes(data[60..62].try_into().unwrap()),
        ),
        (2, 2) => (
            u64::from_be_bytes(data[40..48].try_into().unwrap()),
            u16::from_be_bytes(data[60..62].try_into().unwrap()),
        ),
        (1, 1) => (
            u64::from(u32::from_le_bytes(data[32..36].try_into().unwrap())),
            u16::from_le_bytes(data[48..50].try_into().unwrap()),
        ),
        (1, 2) => (
            u64::from(u32::from_be_bytes(data[32..36].try_into().unwrap())),
            u16::from_be_bytes(data[48..50].try_into().unwrap()),
        ),
        _ => panic!("unsupported ELF class or endianness in fixture"),
    };
    assert_eq!(
        section_offset, 0,
        "objcopy left the ELF section table in place"
    );
    assert_eq!(
        section_count, 0,
        "objcopy left ELF section headers in place"
    );
}

#[cfg(target_os = "linux")]
fn assert_api_version_metadata(inventory: &rust_abi_auditor::Inventory) {
    let mut api_versions: Vec<_> = inventory
        .exports
        .iter()
        .filter(|export| export.name == "api")
        .collect();
    api_versions.sort_by(|left, right| left.version.cmp(&right.version));
    assert_eq!(api_versions.len(), 2);
    assert_eq!(api_versions[0].version.as_deref(), Some("LIB_1.0"));
    assert_eq!(api_versions[0].version_default, Some(false));
    assert_eq!(api_versions[1].version.as_deref(), Some("LIB_2.0"));
    assert_eq!(api_versions[1].version_default, Some(true));
    assert!(api_versions
        .iter()
        .all(|export| export.visibility == "default"));
}

#[test]
fn cli_distinguishes_compatible_and_breaking_inventory_changes() {
    let baseline = fixture(
        "baseline",
        r#"{"format":"json","exports":[{"name":"stable","visibility":"default"}]}"#,
    );
    let compatible = fixture(
        "compatible",
        r#"{"format":"json","exports":[{"name":"stable","visibility":"default"},{"name":"new","visibility":"default"}]}"#,
    );
    let breaking = fixture("breaking", r#"{"format":"json","exports":[]}"#);
    let binary = env!("CARGO_BIN_EXE_rust-abi-auditor");

    let compatible_run = Command::new(binary)
        .args(["compare"])
        .arg(&baseline)
        .arg(&compatible)
        .output()
        .unwrap();
    assert_eq!(compatible_run.status.code(), Some(0));
    let compatible_json = rust_abi_auditor::json::parse(&compatible_run.stdout).unwrap();
    assert_eq!(
        compatible_json.object().unwrap().get("compatible"),
        Some(&rust_abi_auditor::json::Value::Bool(true))
    );

    let breaking_run = Command::new(binary)
        .args(["compare"])
        .arg(&baseline)
        .arg(&breaking)
        .output()
        .unwrap();
    assert_eq!(breaking_run.status.code(), Some(1));
    let breaking_json = rust_abi_auditor::json::parse(&breaking_run.stdout).unwrap();
    let changes = breaking_json
        .object()
        .unwrap()
        .get("changes")
        .and_then(rust_abi_auditor::json::Value::array)
        .unwrap();
    assert_eq!(
        changes[0].object().unwrap().get("severity"),
        Some(&rust_abi_auditor::json::Value::String("breaking".into()))
    );

    for path in [baseline, compatible, breaking] {
        fs::remove_file(path).unwrap();
    }
}

#[test]
fn capture_normalizes_portable_inventory() {
    use rust_abi_auditor::inventory;

    let input = fixture(
        "capture-input",
        r#"{"architecture":"x86_64","exports":[{"name":"api","visibility":"default","calling_convention":"C"}]}"#,
    );
    let output = std::env::temp_dir().join(format!(
        "rust-abi-auditor-{}-capture-output.json",
        std::process::id()
    ));
    let run = Command::new(env!("CARGO_BIN_EXE_rust-abi-auditor"))
        .args(["capture"])
        .arg(&input)
        .arg(&output)
        .output()
        .unwrap();
    assert_eq!(run.status.code(), Some(0));
    let normalized = inventory(&fs::read(&output).unwrap()).unwrap();
    assert_eq!(normalized.format, "json");
    assert_eq!(normalized.architecture.as_deref(), Some("x86_64"));
    assert_eq!(normalized.exports[0].visibility, "default");
    assert_eq!(
        normalized.exports[0].calling_convention.as_deref(),
        Some("C")
    );
    fs::remove_file(input).unwrap();
    fs::remove_file(output).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn elf_cli_reports_removed_export_and_keeps_unchanged_export() {
    use rust_abi_auditor::inventory;

    let root = std::env::temp_dir().join(format!(
        "rust-abi-auditor-{}-elf-fixtures",
        std::process::id()
    ));
    fs::create_dir_all(&root).unwrap();
    let baseline_source = root.join("baseline.rs");
    let candidate_source = root.join("candidate.rs");
    let baseline_library = root.join("libbaseline.so");
    let candidate_library = root.join("libcandidate.so");
    fs::write(
        &baseline_source,
        "#[no_mangle]\npub extern \"C\" fn api_stable() -> u32 { 7 }\n#[no_mangle]\npub extern \"C\" fn api_removed() -> u32 { 9 }\n",
    )
    .unwrap();
    fs::write(
        &candidate_source,
        "#[no_mangle]\npub extern \"C\" fn api_stable() -> u32 { 7 }\n",
    )
    .unwrap();

    for (source, library) in [
        (&baseline_source, &baseline_library),
        (&candidate_source, &candidate_library),
    ] {
        let build = Command::new("rustc")
            .args(["--crate-type=cdylib", "--edition=2021"])
            .arg(source)
            .arg("-o")
            .arg(library)
            .output()
            .unwrap();
        assert!(
            build.status.success(),
            "rustc failed: {}",
            String::from_utf8_lossy(&build.stderr)
        );
    }

    let baseline = inventory(&fs::read(&baseline_library).unwrap()).unwrap();
    let candidate = inventory(&fs::read(&candidate_library).unwrap()).unwrap();
    let stable_before = baseline
        .exports
        .iter()
        .find(|export| export.name == "api_stable")
        .unwrap();
    let stable_after = candidate
        .exports
        .iter()
        .find(|export| export.name == "api_stable")
        .unwrap();
    assert_eq!(stable_before, stable_after);

    let report = Command::new(env!("CARGO_BIN_EXE_rust-abi-auditor"))
        .args(["compare"])
        .arg(&baseline_library)
        .arg(&candidate_library)
        .output()
        .unwrap();
    let report_json = String::from_utf8_lossy(&report.stdout);
    assert_eq!(report.status.code(), Some(1));
    assert!(report_json.contains("\"kind\":\"removed\""));
    assert!(report_json.contains("\"severity\":\"breaking\""));
    assert!(report_json.contains("\"symbol\":\"api_removed\""));
    assert!(!report_json.contains("api_stable"));

    fs::remove_dir_all(root).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn elf_inventory_reads_default_and_non_default_gnu_symbol_versions() {
    use rust_abi_auditor::inventory;

    let root = std::env::temp_dir().join(format!(
        "rust-abi-auditor-{}-symbol-versions",
        std::process::id()
    ));
    fs::create_dir_all(&root).unwrap();
    let source = root.join("versioned.rs");
    let version_script = root.join("versions.map");
    let library = root.join("libversioned.so");
    let sectionless_library = root.join("libversioned-sectionless.so");
    fs::write(
        &source,
        "#[no_mangle]\npub extern \"C\" fn api_v1() -> u32 { 1 }\n#[no_mangle]\npub extern \"C\" fn api_v2() -> u32 { 2 }\nstd::arch::global_asm!(\".symver api_v1, api@LIB_1.0\");\nstd::arch::global_asm!(\".symver api_v2, api@@LIB_2.0\");\n",
    )
    .unwrap();
    fs::write(
        &version_script,
        "LIB_1.0 { global: api; };\nLIB_2.0 { global: api; } LIB_1.0;\n",
    )
    .unwrap();

    let build = Command::new("rustc")
        .args(["--crate-type=cdylib", "--edition=2021"])
        .arg(&source)
        .arg("-C")
        .arg(format!(
            "link-arg=-Wl,--version-script={}",
            version_script.display()
        ))
        .arg("-o")
        .arg(&library)
        .output()
        .unwrap();
    if !build.status.success() {
        let stderr = String::from_utf8_lossy(&build.stderr);
        let unsupported_version_script = stderr.contains("version-script")
            && (stderr.contains("unrecognized option")
                || stderr.contains("unknown option")
                || stderr.contains("unknown argument"));
        let unavailable_linker = stderr.contains("linker")
            && (stderr.contains("not found") || stderr.contains("unavailable"));
        fs::remove_dir_all(root).unwrap();
        if unsupported_version_script || unavailable_linker {
            eprintln!("skipping GNU symbol-version fixture: {stderr}");
            return;
        }
        panic!("could not build GNU symbol-version fixture: {stderr}");
    }

    let versioned_inventory = inventory(&fs::read(&library).unwrap()).unwrap();
    assert_api_version_metadata(&versioned_inventory);

    match strip_section_headers(&library, &sectionless_library) {
        Ok(()) => {}
        Err(ObjcopyError::UnsupportedTool(reason)) => {
            fs::remove_dir_all(root).unwrap();
            eprintln!("skipping sectionless symbol-version check: {reason}");
            return;
        }
        Err(ObjcopyError::Failed(error)) => panic!("{error}"),
    }
    let sectionless = fs::read(&sectionless_library).unwrap();
    assert_section_headers_stripped(&sectionless);
    let sectionless_inventory = inventory(&sectionless).unwrap();
    assert_api_version_metadata(&sectionless_inventory);

    fs::remove_dir_all(root).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn elf_inventory_reads_exports_without_section_headers() {
    use rust_abi_auditor::inventory;

    let root = std::env::temp_dir().join(format!(
        "rust-abi-auditor-{}-sectionless-elf",
        std::process::id()
    ));
    fs::create_dir_all(&root).unwrap();
    let source = root.join("sectionless.rs");
    let library = root.join("libsectionless.so");
    let sectionless_library = root.join("libsectionless-stripped.so");
    fs::write(
        &source,
        "#[no_mangle]\npub extern \"C\" fn sectionless_api() -> u32 { 17 }\n",
    )
    .unwrap();
    let build = Command::new("rustc")
        .args(["--crate-type=cdylib", "--edition=2021"])
        .arg(&source)
        .arg("-o")
        .arg(&library)
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "rustc failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );

    match strip_section_headers(&library, &sectionless_library) {
        Ok(()) => {}
        Err(ObjcopyError::UnsupportedTool(reason)) => {
            fs::remove_dir_all(root).unwrap();
            eprintln!("skipping sectionless ELF fixture: {reason}");
            return;
        }
        Err(ObjcopyError::Failed(error)) => panic!("{error}"),
    }

    let stripped = fs::read(&sectionless_library).unwrap();
    assert_section_headers_stripped(&stripped);

    let inventory = inventory(&stripped).unwrap();
    assert!(
        inventory
            .exports
            .iter()
            .any(|export| export.name == "sectionless_api"),
        "program-header inventory did not find sectionless_api"
    );

    fs::remove_dir_all(root).unwrap();
}
