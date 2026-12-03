use std::fs;
use std::path::PathBuf;
use std::process::Command;
use triton_kernel_trace_analyzer::{analyze_reader, Limits};

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures")
        .join(format!("{name}.json"))
}

#[test]
fn synthetic_fixtures_have_expected_efficiency_and_stable_cli_json() {
    let cases = [
        ("contiguous", 16, 1.0),
        ("masked", 8, 1.0),
        ("misaligned", 20, 0.8),
        ("strided", 128, 0.125),
    ];
    let mut efficiencies = Vec::new();

    for (name, transactions, efficiency) in cases {
        let path = fixture_path(name);
        let manifest = fs::read(&path).expect("fixture should be readable");
        let report = analyze_reader(manifest.as_slice(), &Limits::default())
            .expect("fixture should analyze");
        let access = &report.accesses[0];

        assert_eq!(access.transactions, transactions, "fixture {name}");
        assert_eq!(access.efficiency, efficiency, "fixture {name}");
        assert_eq!(report.block_dims, [128, 1, 1]);
        assert_eq!(report.grid_dims, [1, 1, 1]);
        assert_eq!(report.warps, 4);
        assert_eq!(report.threads_per_warp, 32);
        assert!(report.diagnostics[0].contains("launch-overhead event"));
        if efficiency < 1.0 {
            assert!(report.diagnostics[1].contains("access input"));
        }
        efficiencies.push((name, access.efficiency));

        let executable = env!("CARGO_BIN_EXE_triton-trace");
        let first = Command::new(executable)
            .arg(&path)
            .output()
            .expect("CLI should run");
        let second = Command::new(executable)
            .arg(&path)
            .output()
            .expect("CLI should run a second time");
        assert!(first.status.success(), "CLI failed for {name}");
        assert_eq!(first.stdout, second.stdout, "CLI JSON changed for {name}");
        let cli_report: serde_json::Value =
            serde_json::from_slice(&first.stdout).expect("CLI should emit JSON");
        assert_eq!(cli_report["accesses"][0]["transactions"], transactions);
    }

    assert!(efficiencies[3].1 < efficiencies[2].1);
    assert!(efficiencies[2].1 < efficiencies[0].1);
    assert_eq!(efficiencies[0].1, efficiencies[1].1);
}
