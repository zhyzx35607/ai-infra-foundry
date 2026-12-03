use linker_map_attributor::{compare, parse, parse_with_limits, Limits};

#[test]
fn parses_gnu_and_accounts_for_sections_symbols_and_discarded_bytes() {
    let report=parse(include_str!("../fixtures/gnu.map"));
    assert_eq!(report.format,linker_map_attributor::Format::GnuLd);
    assert_eq!(report.total_bytes,40);
    assert_eq!(report.discarded_bytes,8);
    assert_eq!(report.sections.iter().map(|s|s.unassigned_bytes).sum::<u64>(),0);
    assert_eq!(report.symbols.len(),6);
    assert_eq!(report.symbols.iter().find(|s|s.name=="helper").unwrap().object.as_deref(),Some("lib.a(helper.o)"));
}

#[test]
fn compares_stably_and_bounds_records() {
    let a=parse(include_str!("../fixtures/gnu.map")); let b=parse(include_str!("../fixtures/lld.map"));
    assert_eq!(b.format,linker_map_attributor::Format::LlvmLld);
    assert_eq!(b.total_bytes,40);
    assert!(b.diagnostics.is_empty());
    assert_eq!(b.sections.iter().map(|s|s.unassigned_bytes).sum::<u64>(),16);
    let x=compare(&a,&b,5); let y=compare(&a,&b,5); assert_eq!(x,y);
    assert!(x.top_growth.windows(2).all(|w|w[0].delta>=w[1].delta));
    let limited=parse_with_limits(include_str!("../fixtures/gnu.map"),Limits{max_bytes:4096,max_records:1});
    assert!(limited.diagnostics.iter().any(|d|d.code=="record_limit"));
}
