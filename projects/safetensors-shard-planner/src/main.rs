use safetensors_shard_planner::planner::{LoadPlan, ShardIndex};
use safetensors_shard_planner::safetensors::SafeTensors;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::error::Error;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args().skip(1);
    let Some(command) = args.next() else {
        return Err(usage().into());
    };
    let rest: Vec<String> = args.collect();

    match command.as_str() {
        "inspect" => inspect_command(&rest),
        "validate" => validate_command(&rest),
        "plan" => plan_command(&rest),
        "fixture" => fixture_command(&rest),
        "verify" => verify_command(&rest),
        "help" | "--help" | "-h" => {
            println!("{}", usage());
            Ok(())
        }
        _ => Err(format!("unknown command {command:?}\n{}", usage()).into()),
    }
}

fn inspect_command(args: &[String]) -> Result<(), Box<dyn Error>> {
    if args.len() != 1 {
        return Err(format!("usage: safetensors-shard-planner inspect FILE\n{}", usage()).into());
    }
    let reader = SafeTensors::open(&args[0])?;
    let tensors: Vec<Value> = reader
        .tensor_names()
        .map(|name| {
            let info = reader
                .tensor_info(name)
                .expect("tensor_names returns names with metadata");
            json!({
                "name": info.name,
                "dtype": info.dtype.as_str(),
                "shape": info.shape,
                "data_offsets": [info.data_offsets.start, info.data_offsets.end],
                "byte_length": info.data_offsets.end - info.data_offsets.start,
            })
        })
        .collect();
    print_json(json!({
        "valid": true,
        "path": reader.path(),
        "file_bytes": reader.file_len(),
        "payload_bytes": tensors.iter().map(|item| item["byte_length"].as_u64().unwrap_or(0)).sum::<u64>(),
        "tensor_count": tensors.len(),
        "metadata": reader.metadata(),
        "tensors": tensors,
    }))
}

fn validate_command(args: &[String]) -> Result<(), Box<dyn Error>> {
    if args.len() != 1 {
        return Err(format!(
            "usage: safetensors-shard-planner validate FILE\n{}",
            usage()
        )
        .into());
    }
    let reader = SafeTensors::open(&args[0])?;
    let payload_bytes: u64 = reader
        .tensor_names()
        .map(|name| {
            let info = reader
                .tensor_info(name)
                .expect("tensor_names returns names with metadata");
            (info.data_offsets.end - info.data_offsets.start) as u64
        })
        .sum();
    print_json(json!({
        "valid": true,
        "path": reader.path(),
        "file_bytes": reader.file_len(),
        "tensor_count": reader.tensor_names().count(),
        "payload_bytes": payload_bytes,
    }))
}

fn plan_command(args: &[String]) -> Result<(), Box<dyn Error>> {
    let mut indexes = Vec::new();
    let mut requested = Vec::new();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--index" => {
                index += 1;
                let Some(path) = args.get(index) else {
                    return Err("--index requires a file path".into());
                };
                indexes.push(PathBuf::from(path));
            }
            "--tensor" => {
                index += 1;
                let Some(name) = args.get(index) else {
                    return Err("--tensor requires a tensor name".into());
                };
                requested.push(name.clone());
            }
            option => {
                return Err(format!("unexpected plan argument {option:?}\n{}", usage()).into())
            }
        }
        index += 1;
    }
    if indexes.is_empty() || requested.is_empty() {
        return Err(format!(
            "plan requires at least one --index and one --tensor\n{}",
            usage()
        )
        .into());
    }

    let index = ShardIndex::from_paths(indexes)?;
    let plan = index.plan(&requested)?;
    print_plan(&plan)
}

fn fixture_command(args: &[String]) -> Result<(), Box<dyn Error>> {
    let mut output_dir = None;
    let mut seed = 89_u64;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--seed" => {
                index += 1;
                seed = parse_seed(args.get(index).ok_or("--seed requires a number")?)?;
            }
            option if option.starts_with('-') => {
                return Err(format!("unexpected fixture argument {option:?}\n{}", usage()).into());
            }
            path if output_dir.is_none() => output_dir = Some(PathBuf::from(path)),
            path => return Err(format!("unexpected positional argument {path:?}").into()),
        }
        index += 1;
    }
    let output_dir = output_dir.ok_or("fixture requires an output directory")?;
    let files = write_fixture_set(&output_dir, seed)?;
    print_json(json!({
        "seed": seed,
        "directory": output_dir,
        "shards": files,
    }))
}

fn verify_command(args: &[String]) -> Result<(), Box<dyn Error>> {
    let mut seed = 89_u64;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--seed" => {
                index += 1;
                seed = parse_seed(args.get(index).ok_or("--seed requires a number")?)?;
            }
            option => {
                return Err(format!("unexpected verify argument {option:?}\n{}", usage()).into())
            }
        }
        index += 1;
    }

    let temporary = TemporaryDirectory::new(seed)?;
    let shards = write_fixture_set(&temporary.0, seed)?;
    let index = ShardIndex::from_paths(shards.iter().rev())?;
    let requested = vec!["layer.0.bias".to_owned(), "embedding.weight".to_owned()];
    let plan = index.plan(&requested)?;
    let mut expected = requested.clone();
    expected.sort();
    if plan.requested != expected {
        return Err(format!(
            "verification failed: resolved names {:?}, expected {:?}",
            plan.requested, expected
        )
        .into());
    }
    let expected_io_bytes = 24_u64 + 8;
    if plan.estimated_io_bytes != expected_io_bytes
        || plan.peak_materialized_bytes != expected_io_bytes
        || plan.mapped_file_bytes < plan.peak_materialized_bytes
        || plan.shards.len() != 2
    {
        return Err(format!(
            "verification failed: estimates or shard selection are inconsistent: {plan:?}"
        )
        .into());
    }

    let mut output = plan_to_json(&plan);
    if let Value::Object(fields) = &mut output {
        fields.insert("verified".into(), json!(true));
        fields.insert("seed".into(), json!(seed));
        fields.insert("requested_exactly".into(), json!(expected));
    }
    print_json(output)
}

fn print_plan(plan: &LoadPlan) -> Result<(), Box<dyn Error>> {
    print_json(plan_to_json(plan))
}

fn plan_to_json(plan: &LoadPlan) -> Value {
    let shards: Vec<Value> = plan
        .shards
        .iter()
        .map(|shard| {
            let tensors: Vec<Value> = shard
                .tensors
                .iter()
                .map(|info| {
                    json!({
                        "name": info.name,
                        "dtype": info.dtype.as_str(),
                        "shape": info.shape,
                        "data_offsets": [info.data_offsets.start, info.data_offsets.end],
                        "byte_length": info.data_offsets.end - info.data_offsets.start,
                    })
                })
                .collect();
            json!({
                "path": shard.path,
                "file_bytes": shard.file_size_bytes,
                "io_bytes": shard.io_bytes,
                "tensors": tensors,
            })
        })
        .collect();
    json!({
        "requested": plan.requested,
        "shards": shards,
        "estimated_io_bytes": plan.estimated_io_bytes,
        "mapped_file_bytes": plan.mapped_file_bytes,
        "peak_materialized_bytes": plan.peak_materialized_bytes,
    })
}

fn write_fixture_set(directory: &Path, seed: u64) -> Result<Vec<PathBuf>, Box<dyn Error>> {
    fs::create_dir_all(directory)?;
    let mut random = FixtureRandom(seed);
    let first = directory.join("model-00001-of-00002.safetensors");
    let second = directory.join("model-00002-of-00002.safetensors");
    write_shard(
        &first,
        vec![
            ("embedding.weight", "F32", vec![3, 2], random.bytes(24)),
            ("position_ids", "I64", vec![4], random.bytes(32)),
        ],
    )?;
    write_shard(
        &second,
        vec![
            ("layer.0.bias", "F32", vec![2], random.bytes(8)),
            ("layer.0.weight", "I16", vec![4], random.bytes(8)),
        ],
    )?;
    Ok(vec![first, second])
}

fn write_shard(
    path: &Path,
    tensors: Vec<(&str, &str, Vec<u64>, Vec<u8>)>,
) -> Result<(), Box<dyn Error>> {
    let mut headers = BTreeMap::new();
    let mut payload = Vec::new();
    for (name, dtype, shape, bytes) in tensors {
        let start = payload.len();
        payload.extend_from_slice(&bytes);
        let end = payload.len();
        headers.insert(
            name.to_owned(),
            json!({
                "dtype": dtype,
                "shape": shape,
                "data_offsets": [start, end],
            }),
        );
    }
    let header_value = Value::Object(headers.into_iter().collect::<Map<String, Value>>());
    let mut header = serde_json::to_vec(&header_value)?;
    while header.len() % 8 != 0 {
        header.push(b' ');
    }

    let header_len = u64::try_from(header.len())?;
    let mut file = File::create(path)?;
    file.write_all(&header_len.to_le_bytes())?;
    file.write_all(&header)?;
    file.write_all(&payload)?;
    file.sync_all()?;
    Ok(())
}

fn parse_seed(value: &str) -> Result<u64, Box<dyn Error>> {
    Ok(value.parse()?)
}

fn print_json(value: Value) -> Result<(), Box<dyn Error>> {
    println!("{}", serde_json::to_string_pretty(&value)?);
    Ok(())
}

struct FixtureRandom(u64);

impl FixtureRandom {
    fn bytes(&mut self, count: usize) -> Vec<u8> {
        (0..count)
            .map(|_| {
                self.0 ^= self.0 << 13;
                self.0 ^= self.0 >> 7;
                self.0 ^= self.0 << 17;
                self.0 as u8
            })
            .collect()
    }
}

struct TemporaryDirectory(PathBuf);

impl TemporaryDirectory {
    fn new(seed: u64) -> Result<Self, Box<dyn Error>> {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!(
            "safetensors-shard-planner-{}-{seed}-{nonce}",
            std::process::id()
        ));
        fs::create_dir(&path)?;
        Ok(Self(path))
    }
}

impl Drop for TemporaryDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn usage() -> &'static str {
    "Usage:\n  safetensors-shard-planner inspect FILE\n  safetensors-shard-planner validate FILE\n  safetensors-shard-planner plan --index FILE [--index FILE ...] --tensor NAME [--tensor NAME ...]\n  safetensors-shard-planner fixture DIRECTORY [--seed N]\n  safetensors-shard-planner verify [--seed N]"
}
