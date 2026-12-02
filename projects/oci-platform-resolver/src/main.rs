use oci_platform_resolver::{
    resolve, validate_manifest, Limits, Platform, ResolveOptions, VariantPolicy,
};
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::{self, Read};

fn main() {
    if let Err(error) = run() {
        eprintln!("oci-platform-resolver: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let command = args.next().ok_or_else(usage)?;
    if command == "validate-manifest" {
        let mut max_bytes = Limits::default().max_document_bytes;
        let mut input = None;
        while let Some(arg) = args.next() {
            if arg == "--max-bytes" {
                max_bytes = parse_usize(&args.next().ok_or_else(usage)?, "max-bytes")?;
            } else if input.replace(arg).is_some() {
                return Err(usage());
            }
        }
        let bytes = read_input(input.as_deref(), max_bytes)?;
        let findings = validate_manifest(
            &bytes,
            Limits {
                max_document_bytes: max_bytes,
                ..Limits::default()
            },
        )?;
        println!(
            "{}",
            serde_json::to_string(&findings).map_err(|e| e.to_string())?
        );
        return Ok(());
    }
    if command != "resolve" {
        return Err(usage());
    }
    let mut os = None;
    let mut architecture = None;
    let mut variant = None;
    let mut input = None;
    let mut options = ResolveOptions::default();
    let mut limits = Limits::default();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--os" => os = Some(args.next().ok_or_else(usage)?),
            "--architecture" => architecture = Some(args.next().ok_or_else(usage)?),
            "--variant" => variant = Some(args.next().ok_or_else(usage)?),
            "--variant-policy" => {
                options.variant_policy = match args.next().ok_or_else(usage)?.as_str() {
                    "exact" => VariantPolicy::Exact,
                    "allow-unspecified" => VariantPolicy::AllowUnspecified,
                    "ignore" => VariantPolicy::Ignore,
                    _ => {
                        return Err(
                            "variant policy must be exact, allow-unspecified, or ignore".into()
                        )
                    }
                }
            }
            "--allow-unspecified-platform" => options.allow_unspecified_platform = true,
            "--max-bytes" => {
                limits.max_document_bytes =
                    parse_usize(&args.next().ok_or_else(usage)?, "max-bytes")?
            }
            "--max-descriptors" => {
                limits.max_descriptors =
                    parse_usize(&args.next().ok_or_else(usage)?, "max-descriptors")?
            }
            "--max-string-bytes" => {
                limits.max_string_bytes =
                    parse_usize(&args.next().ok_or_else(usage)?, "max-string-bytes")?
            }
            value if value.starts_with('-') => {
                return Err(format!("unknown option {value}\n{}", usage()))
            }
            value => {
                if input.replace(value.to_owned()).is_some() {
                    return Err(usage());
                }
            }
        }
    }
    let requested = Platform {
        os: os.ok_or_else(usage)?,
        architecture: architecture.ok_or_else(usage)?,
        variant,
        os_version: None,
        os_features: BTreeMap::new(),
    };
    let bytes = read_input(input.as_deref(), limits.max_document_bytes)?;
    let result = resolve(&bytes, requested, limits, options)?;
    println!(
        "{}",
        serde_json::to_string(&result).map_err(|e| e.to_string())?
    );
    Ok(())
}

fn read_input(path: Option<&str>, max_bytes: usize) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    match path {
        Some("-") | None => {
            io::stdin()
                .take(max_bytes.saturating_add(1) as u64)
                .read_to_end(&mut bytes)
                .map_err(|e| e.to_string())?;
        }
        Some(path) => {
            let metadata = fs::metadata(path).map_err(|e| format!("{path}: {e}"))?;
            if metadata.len() > max_bytes as u64 {
                return Err(format!("resource limit: input exceeds {max_bytes} bytes"));
            }
            bytes = fs::read(path).map_err(|e| format!("{path}: {e}"))?;
        }
    };
    if bytes.len() > max_bytes {
        return Err(format!("resource limit: input exceeds {max_bytes} bytes"));
    }
    Ok(bytes)
}

fn parse_usize(value: &str, name: &str) -> Result<usize, String> {
    value
        .parse()
        .map_err(|_| format!("{name} must be a non-negative integer"))
}

fn usage() -> String {
    "usage: oci-platform-resolver resolve [INDEX.json|-] --os OS --architecture ARCH [--variant VARIANT] [--variant-policy exact|allow-unspecified|ignore] [--allow-unspecified-platform] [--max-bytes N] [--max-descriptors N] [--max-string-bytes N]\n       oci-platform-resolver validate-manifest [MANIFEST.json|-] [--max-bytes N]".into()
}
