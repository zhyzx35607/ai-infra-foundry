use wasm_fuel_budget_analyzer::{analyze,Policy};
#[test]
fn admits_simple_module_and_rejects_bad_magic(){let m=b"\0asm\x01\0\0\0";assert!(analyze(m,&Policy::default()).unwrap().admitted);assert!(analyze(b"nope",&Policy::default()).is_err());}
