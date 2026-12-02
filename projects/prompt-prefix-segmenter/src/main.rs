use clap::{Parser, Subcommand};
use prompt_prefix_segmenter::{analyze, Context, Template};
use std::{fs, process};

#[derive(Parser)]
#[command(about = "Inspect prompt template segments and estimate reusable workload prefixes")]
struct Args {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    Inspect {
        template: String,
        #[arg(long, default_value = "{}")]
        context: String,
        #[arg(long, default_value = "unknown")]
        tokenizer: String,
        #[arg(long, default_value = "identity")]
        normalization: String,
    },
    Analyze {
        workload: String,
    },
}
#[derive(serde::Deserialize)]
struct Workload {
    #[serde(default = "default_tokenizer")]
    tokenizer: String,
    #[serde(default = "default_normalization")]
    normalization: String,
    prompts: Vec<Prompt>,
}
#[derive(serde::Deserialize)]
struct Prompt {
    template: String,
    #[serde(default)]
    values: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    conditions: std::collections::BTreeMap<String, bool>,
}
fn default_tokenizer() -> String {
    "unknown".into()
}
fn default_normalization() -> String {
    "identity".into()
}
fn read(s: &str) -> Result<String, String> {
    if s == "-" {
        use std::io::Read;
        let mut v = String::new();
        std::io::stdin()
            .take(1_048_577)
            .read_to_string(&mut v)
            .map_err(|e| e.to_string())?;
        if v.len() > 1_048_576 {
            return Err("input exceeds 1048576 byte limit".into());
        }
        Ok(v)
    } else {
        let v = fs::read_to_string(s).map_err(|e| e.to_string())?;
        if v.len() > 1_048_576 {
            return Err("input exceeds 1048576 byte limit".into());
        }
        Ok(v)
    }
}
fn output<T: serde::Serialize>(v: &T) {
    println!(
        "{}",
        serde_json::to_string_pretty(v).expect("serialize JSON")
    );
}
fn run() -> Result<(), String> {
    match Args::parse().command {
        Command::Inspect {
            template,
            context,
            tokenizer,
            normalization,
        } => {
            let t = Template::parse(&template)?;
            let c: Context =
                serde_json::from_str(&context).map_err(|e| format!("invalid context JSON: {e}"))?;
            output(&t.inspect(&c, &tokenizer, &normalization)?);
            Ok(())
        }
        Command::Analyze { workload } => {
            let w: Workload = serde_json::from_str(&read(&workload)?)
                .map_err(|e| format!("invalid workload JSON: {e}"))?;
            let mut templates = Vec::new();
            let mut contexts = Vec::new();
            for p in w.prompts {
                templates.push(Template::parse(&p.template)?);
                contexts.push(Context {
                    values: p.values,
                    conditions: p.conditions,
                });
            }
            output(&analyze(
                &templates,
                &contexts,
                &w.tokenizer,
                &w.normalization,
            )?);
            Ok(())
        }
    }
}
fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        process::exit(2);
    }
}
