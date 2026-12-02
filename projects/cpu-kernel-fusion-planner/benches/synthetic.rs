use cpu_kernel_fusion_planner::{plan, Graph, Weights};
use std::time::Instant;
fn main() {
    for fixture in ["linear", "branched"] {
        let path = format!("{}/fixtures/{fixture}.json", env!("CARGO_MANIFEST_DIR"));
        let graph = Graph::parse_json(&std::fs::read_to_string(path).expect("fixture"))
            .expect("valid graph");
        let start = Instant::now();
        let mut baseline = None;
        for _ in 0..10_000 {
            let result = plan(&graph, &Weights::default()).expect("plan");
            if let Some(expected) = &baseline {
                assert_eq!(expected, &result);
            } else {
                baseline = Some(result);
            }
        }
        let result = baseline.expect("iterations");
        println!(
            "{fixture}: {:?} per 10000 plans, regions={}, launch_savings={}, rejected_edges={}",
            start.elapsed(),
            result.regions.len(),
            result.total_launch_savings,
            result.rejections.len()
        );
    }
}
