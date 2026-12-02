use std::collections::BTreeMap;
use wasm_fuel_cost_planner::{estimate, Profile};
#[test]
fn rejects_malformed_fixture() {
    let p = Profile {
        opcode_costs: BTreeMap::new(),
        host_import_costs: BTreeMap::new(),
        unknown_opcode_cost: 1,
        loop_iterations: 1,
        budget: 1,
    };
    assert!(estimate(include_bytes!("fixtures/malformed.wasm"), &p).is_err());
}
