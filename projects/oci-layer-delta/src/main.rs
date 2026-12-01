use std::path::PathBuf;
fn main() {
    let mut args = std::env::args_os().skip(1);
    let base = args.next().map(PathBuf::from);
    let target = args.next().map(PathBuf::from);
    let mut platform = "auto".to_string();
    while let Some(arg) = args.next() {
        if arg == "--platform" {
            match args.next() {
                Some(p) => platform = p.to_string_lossy().into_owned(),
                None => {
                    usage();
                    std::process::exit(2)
                }
            }
        } else {
            usage();
            std::process::exit(2)
        }
    }
    let (Some(base), Some(target)) = (base, target) else {
        usage();
        std::process::exit(2)
    };
    match oci_layer_delta::compare(&base, &target, &platform)
        .and_then(|r| serde_json::to_string_pretty(&r).map_err(Into::into))
    {
        Ok(json) => println!("{json}"),
        Err(e) => {
            eprintln!("oci-layer-delta: {e}");
            std::process::exit(2)
        }
    }
}
fn usage() {
    eprintln!(
        "usage: oci-layer-delta BASE_LAYOUT TARGET_LAYOUT [--platform os/architecture[/variant]]"
    )
}
