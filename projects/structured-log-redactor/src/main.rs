use serde::Deserialize;
use std::fs;
use std::io::{self, Read, Write};
use structured_log_redactor::policy::{
    FieldPathRule, PatternRule, Policy, ReplacementMode,
};
use structured_log_redactor::stream::{process, Limits};

fn main() {
    if let Err(error) = run() {
        let stderr = io::stderr();
        let _ = writeln!(
            stderr.lock(),
            "{}",
            serde_json::json!({"error": error.to_string()})
        );
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut limits = Limits::default();
    let mut mode_override = None;
    let mut pseudonym_prefix = "pseudonym_".to_owned();
    let mut pseudonym_hex_chars = 16usize;
    let mut pseudonym_key = None;
    let mut policy_file = None;
    let mut command_paths = Vec::new();
    let mut command_patterns = Vec::new();
    let mut common_fields_override = None;
    let mut common_patterns_override = None;
    let mut args = std::env::args().skip(1);

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                print_help();
                return Ok(());
            }
            "--policy" => {
                policy_file = Some(args.next().ok_or("missing policy file")?);
            }
            "--max-record-bytes" => {
                limits.max_record_bytes = parse_usize(&mut args, "byte limit")?;
            }
            "--max-nesting" => {
                limits.max_nesting = parse_usize(&mut args, "nesting limit")?;
            }
            "--max-output-bytes" => {
                limits.max_output_bytes = parse_usize(&mut args, "output limit")?;
            }
            "--fail-closed" => limits.fail_closed = true,
            "--skip-invalid" => limits.fail_closed = false,
            "--path" => {
                let spec = args.next().ok_or("missing path rule")?;
                let (name, path) = split_rule_spec(&spec);
                command_paths.push(FieldPathRule { name, path });
            }
            "--pattern" => {
                let spec = args.next().ok_or("missing pattern NAME=NEEDLE")?;
                let (name, needle) = spec
                    .split_once('=')
                    .ok_or("pattern must be NAME=NEEDLE")?;
                command_patterns.push(PatternRule {
                    name: name.to_owned(),
                    needle: needle.to_owned(),
                });
            }
            "--mask" => {
                mode_override = Some(ReplacementMode::Mask(
                    args.next().ok_or("missing replacement text")?,
                ));
            }
            "--pseudonymize-key-hex" => {
                let encoded = args.next().ok_or("missing hexadecimal pseudonym key")?;
                pseudonym_key = Some(decode_hex_key(&encoded)?);
            }
            "--pseudonym-prefix" => {
                pseudonym_prefix = args.next().ok_or("missing pseudonym prefix")?;
            }
            "--pseudonym-hex-chars" => {
                pseudonym_hex_chars = parse_usize(&mut args, "pseudonym length")?;
            }
            "--no-common-fields" => common_fields_override = Some(false),
            "--no-common-patterns" => common_patterns_override = Some(false),
            _ => return Err(format!("unknown argument {arg}").into()),
        }
    }

    if mode_override.is_some() && pseudonym_key.is_some() {
        return Err("choose either --mask or --pseudonymize-key-hex".into());
    }
    let mut policy = match policy_file {
        Some(path) => load_policy(&path)?,
        None => Policy::default(),
    };
    policy.field_paths.extend(command_paths);
    policy.patterns.extend(command_patterns);
    if let Some(enabled) = common_fields_override {
        policy.detect_common_fields = enabled;
    }
    if let Some(enabled) = common_patterns_override {
        policy.detect_common_patterns = enabled;
    }
    if let Some(mode) = mode_override {
        policy.mode = mode;
    } else if let Some(key) = pseudonym_key {
        policy.mode = ReplacementMode::Pseudonymize {
            key,
            prefix: pseudonym_prefix,
            hex_chars: pseudonym_hex_chars,
        };
    }

    policy.validate().map_err(|_| "invalid redaction policy")?;
    let stdin = io::stdin();
    let stdout = io::stdout();
    let stderr = io::stderr();
    let mut audit = stderr.lock();
    match process(
        stdin.lock(),
        stdout.lock(),
        &mut audit,
        &limits,
        &policy,
    ) {
        Ok(counters) => {
            serde_json::to_writer(&mut audit, &serde_json::json!({"summary": counters}))?;
            audit.write_all(b"\n")?;
            Ok(())
        }
        Err(error) => Err(Box::new(error)),
    }
}

fn parse_usize(
    args: &mut impl Iterator<Item = String>,
    description: &str,
) -> Result<usize, Box<dyn std::error::Error>> {
    args.next()
        .ok_or_else(|| format!("missing {description}"))?
        .parse::<usize>()
        .map_err(|_| format!("invalid {description}").into())
}

fn split_rule_spec(spec: &str) -> (String, String) {
    match spec.split_once('=') {
        Some((name, path)) => (name.to_owned(), path.to_owned()),
        None => (format!("path:{spec}"), spec.to_owned()),
    }
}

fn decode_hex_key(encoded: &str) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    if encoded.is_empty() || encoded.len() % 2 != 0 {
        return Err("pseudonym key must be non-empty even-length hexadecimal".into());
    }
    encoded
        .as_bytes()
        .chunks_exact(2)
        .map(|pair| {
            let high = hex_nibble(pair[0]).ok_or("pseudonym key must be hexadecimal")?;
            let low = hex_nibble(pair[1]).ok_or("pseudonym key must be hexadecimal")?;
            Ok((high << 4) | low)
        })
        .collect()
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PolicyDocument {
    #[serde(default)]
    mode: Option<ModeDocument>,
    #[serde(default)]
    field_paths: Vec<FieldPathDocument>,
    #[serde(default)]
    patterns: Vec<PatternDocument>,
    #[serde(default)]
    detect_common_fields: Option<bool>,
    #[serde(default)]
    detect_common_patterns: Option<bool>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum ModeDocument {
    Mask {
        replacement: String,
    },
    Pseudonymize {
        key_hex: String,
        #[serde(default = "default_pseudonym_prefix")]
        prefix: String,
        #[serde(default = "default_pseudonym_hex_chars")]
        hex_chars: usize,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FieldPathDocument {
    name: String,
    path: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PatternDocument {
    name: String,
    needle: String,
}

fn default_pseudonym_prefix() -> String {
    "pseudonym_".to_owned()
}

fn default_pseudonym_hex_chars() -> usize {
    16
}

fn load_policy(path: &str) -> Result<Policy, Box<dyn std::error::Error>> {
    const MAX_POLICY_BYTES: u64 = 1024 * 1024;
    let file = fs::File::open(path)?;
    let mut limited = file.take(MAX_POLICY_BYTES + 1);
    let mut bytes = Vec::new();
    limited.read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_POLICY_BYTES {
        return Err("policy file exceeds the 1 MiB limit".into());
    }
    let document: PolicyDocument = serde_json::from_slice(&bytes)?;
    let mut policy = Policy::default();
    policy.field_paths = document
        .field_paths
        .into_iter()
        .map(|rule| FieldPathRule {
            name: rule.name,
            path: rule.path,
        })
        .collect();
    policy.patterns = document
        .patterns
        .into_iter()
        .map(|rule| PatternRule {
            name: rule.name,
            needle: rule.needle,
        })
        .collect();
    if let Some(enabled) = document.detect_common_fields {
        policy.detect_common_fields = enabled;
    }
    if let Some(enabled) = document.detect_common_patterns {
        policy.detect_common_patterns = enabled;
    }
    if let Some(mode) = document.mode {
        policy.mode = match mode {
            ModeDocument::Mask { replacement } => ReplacementMode::Mask(replacement),
            ModeDocument::Pseudonymize {
                key_hex,
                prefix,
                hex_chars,
            } => ReplacementMode::Pseudonymize {
                key: decode_hex_key(&key_hex)?,
                prefix,
                hex_chars,
            },
        };
    }
    Ok(policy)
}

fn print_help() {
    println!(
        "Usage: structured-log-redactor [OPTIONS]\n\
         Reads JSONL from stdin, writes redacted JSONL to stdout, and audit JSONL to stderr.\n\
         --policy FILE                 Load a JSON policy document\n\
         --path [NAME=]JSON.PATH       Add an explicit field-path rule\n\
         --pattern NAME=NEEDLE          Add a literal string rule\n\
         --mask TEXT                    Replace matches with TEXT (default: [REDACTED])\n\
         --pseudonymize-key-hex HEX     Use deterministic HMAC pseudonyms\n\
         --pseudonym-prefix TEXT        Set pseudonym prefix\n\
         --pseudonym-hex-chars N        Set pseudonym digest length (1-64)\n\
         --max-record-bytes N            Bound input record size\n\
         --max-output-bytes N            Bound serialized output record size\n\
         --max-nesting N                 Bound JSON container depth\n\
         --skip-invalid                  Skip invalid records and continue\n\
         --fail-closed                   Stop at the first invalid record (default)\n\
         --no-common-fields              Disable common sensitive field detection\n\
         --no-common-patterns            Disable built-in value detectors"
    );
}
