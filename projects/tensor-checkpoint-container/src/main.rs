use std::env;
use std::fs::File;
use std::io::{self, BufWriter};
use std::path::Path;
use tensor_checkpoint_container::{Limits, Reader};

fn main() {
    if let Err(error) = run() {
        eprintln!("tensor-checkpoint: {error}");
        std::process::exit(2);
    }
}

fn run() -> io::Result<()> {
    let mut args = env::args().skip(1);
    let command = args.next().ok_or_else(usage)?;
    let mut positional = Vec::new();
    let mut limits = Limits::default();
    let mut range = None;

    while let Some(argument) = args.next() {
        if let Some(option) = argument.strip_prefix("--") {
            let value = args.next().ok_or_else(usage)?;
            match option {
                "max-file-bytes" => limits.max_file_bytes = parse_u64(&value)?,
                "max-index-bytes" => limits.max_index_bytes = parse_u64(&value)?,
                "max-tensor-bytes" => limits.max_tensor_bytes = parse_u64(&value)?,
                "chunk-bytes" => {
                    limits.chunk_bytes = value
                        .parse::<usize>()
                        .map_err(|_| invalid_argument("invalid chunk size"))?;
                    if limits.chunk_bytes == 0 {
                        return Err(invalid_argument("chunk size must be nonzero"));
                    }
                }
                "range" => range = Some(parse_range(&value)?),
                _ => return Err(invalid_argument("unknown option")),
            }
        } else {
            positional.push(argument);
        }
    }

    match command.as_str() {
        "list" if positional.len() == 1 && range.is_none() => {
            let reader = open(&positional[0], limits)?;
            println!("NAME\tDTYPE\tSHAPE\tBYTES\tOFFSET\tCRC32C");
            for entry in reader.entries() {
                let dimensions = entry
                    .shape
                    .iter()
                    .map(u64::to_string)
                    .collect::<Vec<_>>()
                    .join(",");
                println!(
                    "{:?}\t{:?}\t[{}]\t{}\t{}\t{:08x}",
                    entry.name, entry.dtype, dimensions, entry.len, entry.offset, entry.checksum
                );
            }
            Ok(())
        }
        "verify" if (1..=2).contains(&positional.len()) && range.is_none() => {
            let mut reader = open(&positional[0], limits)?;
            reader.verify(positional.get(1).map(String::as_str))?;
            match positional.get(1) {
                Some(name) => println!("verified {:?}", name),
                None => println!("verified {} tensor(s)", reader.entries().len()),
            }
            Ok(())
        }
        "extract" if positional.len() == 3 => {
            let mut reader = open(&positional[0], limits)?;
            let output_path = Path::new(&positional[2]);
            let file = File::create(output_path)?;
            let mut output = BufWriter::new(file);
            match range {
                Some((start, len)) => {
                    reader.extract_range_to(&positional[1], start, len, &mut output)?
                }
                None => reader.extract_to(&positional[1], &mut output)?,
            }
            use std::io::Write;
            output.flush()?;
            Ok(())
        }
        _ => Err(usage()),
    }
}

fn open(path: &str, limits: Limits) -> io::Result<Reader<File>> {
    Reader::open(File::open(path)?, limits)
}

fn parse_u64(value: &str) -> io::Result<u64> {
    value
        .parse()
        .map_err(|_| invalid_argument("expected a nonnegative integer"))
}

fn parse_range(value: &str) -> io::Result<(u64, u64)> {
    let (start, len) = value
        .split_once(':')
        .ok_or_else(|| invalid_argument("range must use START:LEN"))?;
    Ok((parse_u64(start)?, parse_u64(len)?))
}

fn invalid_argument(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn usage() -> io::Error {
    invalid_argument(
        "usage: tensor-checkpoint list FILE [LIMITS] | verify FILE [NAME] [LIMITS] | extract FILE NAME OUTPUT [--range START:LEN] [LIMITS]\nlimits: --max-file-bytes N --max-index-bytes N --max-tensor-bytes N --chunk-bytes N",
    )
}
