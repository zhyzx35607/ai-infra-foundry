use python_marker_resolver::{evaluate_marker, resolve, Environment, Requirement};

fn env()->Environment{Environment{python_version:"3.10".into(),python_full_version:"3.10.2".into(),implementation_name:"cpython".into(),sys_platform:"linux".into(),platform_system:"Linux".into(),platform_machine:"x86_64".into(),os_name:"posix".into()}}

#[test]
fn marker_precedence_and_typed_version_ordering(){
    let e=env();
    assert!(evaluate_marker("python_version >= '3.9' and sys_platform == 'linux' or extra == 'force'",&e,"").unwrap());
    assert!(!evaluate_marker("python_version < '3.9' or sys_platform == 'win32' and extra == 'force'",&e,"standard").unwrap());
    assert!(evaluate_marker("python_version > '3.9'",&e,"").unwrap());
}

#[test]
fn extras_activate_nested_dependencies_and_cycles_are_explained(){
    let roots=vec![Requirement{name:"base".into(),extras:vec!["speed".into()],marker:None,dependencies:vec![Requirement{name:"fast".into(),extras:vec![],marker:Some("extra == 'speed'".into()),dependencies:vec![Requirement{name:"base".into(),extras:vec![],marker:None,dependencies:vec![]}]}]}];
    let r=resolve(&roots,&env());
    assert!(r.active.iter().any(|x|x.name=="fast"));
    assert!(r.diagnostics.iter().any(|d|d.contains("dependency cycle")));
    assert_eq!(r.active.iter().find(|x|x.name=="fast").unwrap().path,vec!["base","fast"]);
}

#[test]
fn malformed_marker_becomes_diagnostic_and_inactive_requirement(){
    let roots=vec![Requirement{name:"bad".into(),extras:vec![],marker:Some("python_version === '3.10'".into()),dependencies:vec![]}];
    let r=resolve(&roots,&env());
    assert!(r.inactive.iter().any(|x|x.name=="bad"));
    assert_eq!(r.diagnostics.len(),1);
}
