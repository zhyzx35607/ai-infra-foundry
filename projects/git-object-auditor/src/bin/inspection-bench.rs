use git_object_auditor::{parse_index, parse_pack, resolve};
use std::{env, fs, time::Instant};
fn main() {
    let root = env::args()
        .nth(1)
        .unwrap_or_else(|| "fixtures/generated".into());
    let p = std::path::Path::new(&root);
    let idx = fs::read(p.join("fixture.idx")).expect("fixture.idx");
    let pack = fs::read(p.join("fixture.pack")).expect("fixture.pack");
    let start = Instant::now();
    let entries = parse_index(&idx).expect("valid index");
    let parsed = parse_pack(&pack).expect("valid pack");
    let (good, errors) = resolve(&parsed.objects, &entries);
    println!(
        "objects={} verified={} errors={} elapsed_us={} pack_bytes={}",
        parsed.objects.len(),
        good.len(),
        errors.len(),
        start.elapsed().as_micros(),
        pack.len()
    );
}
