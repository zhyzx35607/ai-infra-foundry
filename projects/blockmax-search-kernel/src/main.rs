use blockmax_search_kernel::{
    exhaustive_search, search, workload::seeded_workload, DocumentInput, Segment,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::process::ExitCode;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::from(2)
        }
    }
}

fn run() -> Result<(), String> {
    let mut arguments = std::env::args().skip(1);
    let command = arguments.next().ok_or_else(usage)?;
    let arguments: Vec<String> = arguments.collect();

    match command.as_str() {
        "index" => run_index(parse_options(&arguments, &["--input", "--output"], &[])?),
        "query" => run_query(parse_options(
            &arguments,
            &["--index", "--query", "--top-k"],
            &[],
        )?),
        "verify" => run_verify(parse_options(
            &arguments,
            &["--seed", "--documents", "--queries", "--top-k"],
            &["--require-exact-top-k", "--require-pruning"],
        )?),
        _ => Err(usage()),
    }
}

fn run_index(options: Options) -> Result<(), String> {
    options.require_values(&["--input", "--output"])?;
    let input_path = options.value("--input")?;
    let output_path = options.value("--output")?;
    let file = File::open(input_path)
        .map_err(|error| format!("cannot open input {input_path}: {error}"))?;
    let reader = BufReader::new(file);
    let mut documents = Vec::new();
    for (line_index, line) in reader.lines().enumerate() {
        let line =
            line.map_err(|error| format!("cannot read input line {}: {error}", line_index + 1))?;
        if line.trim().is_empty() {
            continue;
        }
        let input: JsonDocument = serde_json::from_str(&line)
            .map_err(|error| format!("invalid JSON on input line {}: {error}", line_index + 1))?;
        documents.push(DocumentInput {
            id: input.id,
            text: input.text,
        });
    }

    let segment =
        Segment::build(&documents).map_err(|error| format!("cannot build segment: {error}"))?;
    segment
        .write_to(output_path)
        .map_err(|error| format!("cannot write segment: {error}"))?;
    print_json(json!({
        "documents": segment.doc_count(),
        "terms": segment.terms.len(),
        "segment": output_path,
    }))
}

fn run_query(options: Options) -> Result<(), String> {
    options.require_values(&["--index", "--query", "--top-k"])?;
    let index_path = options.value("--index")?;
    let query = options.value("--query")?;
    let top_k = parse_usize(options.value("--top-k")?, "--top-k")?;
    let segment = Segment::read_from(index_path)
        .map_err(|error| format!("cannot read index {index_path}: {error}"))?;
    let result = search(&segment, query, top_k);
    print_json(json!({
        "query": query,
        "top_k": top_k,
        "hits": hits_json(&result.hits),
        "stats": {
            "decoded_postings": result.stats.decoded_postings,
            "fully_scored_documents": result.stats.fully_scored_documents,
            "postings_skipped": result.stats.postings_skipped,
        },
    }))
}

fn run_verify(options: Options) -> Result<(), String> {
    options.require_values(&["--seed", "--documents", "--queries"])?;
    let seed = parse_u64(options.value("--seed")?, "--seed")?;
    let document_count = parse_usize(options.value("--documents")?, "--documents")?;
    let query_count = parse_usize(options.value("--queries")?, "--queries")?;
    let top_k = match options.values.get("--top-k") {
        Some(value) => parse_usize(value, "--top-k")?,
        None => 10,
    };
    if query_count == 0 {
        return Err("--queries must be greater than zero".to_owned());
    }

    let (documents, queries) = seeded_workload(seed, document_count, query_count)?;
    let segment = Segment::build(&documents)
        .map_err(|error| format!("cannot build generated segment: {error}"))?;
    let mut exact = true;
    let mut decoded_postings = 0_u64;
    let mut fully_scored_documents = 0_u64;
    let mut postings_skipped = 0_u64;
    let mut mismatches = Vec::new();

    for (query_index, query) in queries.iter().enumerate() {
        let actual = search(&segment, query, top_k);
        let expected = exhaustive_search(&segment, query, top_k);
        decoded_postings = decoded_postings
            .checked_add(actual.stats.decoded_postings)
            .ok_or_else(|| "decoded-posting counter overflow".to_owned())?;
        fully_scored_documents = fully_scored_documents
            .checked_add(actual.stats.fully_scored_documents)
            .ok_or_else(|| "scored-document counter overflow".to_owned())?;
        postings_skipped = postings_skipped
            .checked_add(actual.stats.postings_skipped)
            .ok_or_else(|| "skipped-posting counter overflow".to_owned())?;

        if !same_hits(&actual.hits, &expected.hits) {
            exact = false;
            if mismatches.len() < 5 {
                mismatches.push(json!({
                    "query_index": query_index,
                    "query": query,
                    "actual": hits_json(&actual.hits),
                    "expected": hits_json(&expected.hits),
                }));
            }
        }
    }

    let pruning_observed = postings_skipped > 0;
    let mut report = json!({
        "seed": seed,
        "documents": segment.doc_count(),
        "queries": query_count,
        "top_k": top_k,
        "exact_top_k": exact,
        "pruning_observed": pruning_observed,
        "postings_skipped": postings_skipped,
        "decoded_postings": decoded_postings,
        "fully_scored_documents": fully_scored_documents,
    });
    if !mismatches.is_empty() {
        report["mismatches"] = Value::Array(mismatches);
    }
    print_json(report)?;

    if options.flags.contains("--require-exact-top-k") && !exact {
        return Err("accelerated retrieval differs from exhaustive top-k".to_owned());
    }
    if options.flags.contains("--require-pruning") && !pruning_observed {
        return Err("verification observed no postings skipped".to_owned());
    }
    Ok(())
}

fn same_hits(
    actual: &[blockmax_search_kernel::Hit],
    expected: &[blockmax_search_kernel::Hit],
) -> bool {
    actual.len() == expected.len()
        && actual
            .iter()
            .zip(expected)
            .all(|(actual_hit, expected_hit)| {
                actual_hit.doc_id == expected_hit.doc_id
                    && (actual_hit.score - expected_hit.score).abs()
                        <= 1e-12 * expected_hit.score.abs().max(1.0)
            })
}

fn hits_json(hits: &[blockmax_search_kernel::Hit]) -> Vec<Value> {
    hits.iter()
        .map(|hit| json!({ "doc_id": hit.doc_id, "score": hit.score }))
        .collect()
}

fn print_json(value: Value) -> Result<(), String> {
    let output = serde_json::to_string(&value)
        .map_err(|error| format!("cannot encode JSON result: {error}"))?;
    println!("{output}");
    Ok(())
}

fn parse_usize(value: &str, option: &str) -> Result<usize, String> {
    value
        .parse::<usize>()
        .map_err(|error| format!("invalid value for {option}: {error}"))
}

fn parse_u64(value: &str, option: &str) -> Result<u64, String> {
    value
        .parse::<u64>()
        .map_err(|error| format!("invalid value for {option}: {error}"))
}

#[derive(Deserialize)]
struct JsonDocument {
    id: u32,
    text: String,
}

struct Options {
    values: BTreeMap<String, String>,
    flags: BTreeSet<String>,
}

impl Options {
    fn value(&self, key: &str) -> Result<&str, String> {
        self.values
            .get(key)
            .map(String::as_str)
            .ok_or_else(|| format!("missing required option {key}"))
    }

    fn require_values(&self, required: &[&str]) -> Result<(), String> {
        for key in required {
            if !self.values.contains_key(*key) {
                return Err(format!("missing required option {key}"));
            }
        }
        Ok(())
    }
}

fn parse_options(
    arguments: &[String],
    value_options: &[&str],
    flag_options: &[&str],
) -> Result<Options, String> {
    let mut options = Options {
        values: BTreeMap::new(),
        flags: BTreeSet::new(),
    };
    let mut index = 0;
    while index < arguments.len() {
        let option = arguments[index].as_str();
        if value_options.contains(&option) {
            let value = arguments
                .get(index + 1)
                .ok_or_else(|| format!("missing value for {option}"))?;
            if value.starts_with("--") {
                return Err(format!("missing value for {option}"));
            }
            if options
                .values
                .insert(option.to_owned(), value.clone())
                .is_some()
            {
                return Err(format!("duplicate option {option}"));
            }
            index += 2;
        } else if flag_options.contains(&option) {
            if !options.flags.insert(option.to_owned()) {
                return Err(format!("duplicate flag {option}"));
            }
            index += 1;
        } else {
            return Err(format!("unknown option {option}"));
        }
    }
    Ok(options)
}

fn usage() -> String {
    "usage: blockmax-search-kernel <index|query|verify> [options]".to_owned()
}
