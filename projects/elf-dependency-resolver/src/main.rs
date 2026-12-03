use elf_dependency_resolver::resolver::{analyze, EdgeStatus, Report, ResolverConfig};
use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Debug)]
struct Args {
    root: PathBuf,
    format: Format,
    env_paths: Vec<PathBuf>,
    system_roots: Vec<PathBuf>,
}

#[derive(Debug, Clone, Copy)]
enum Format {
    Text,
    Json,
}

fn main() -> ExitCode {
    let args = match parse_args(std::env::args_os().skip(1)) {
        Ok(Some(args)) => args,
        Ok(None) => {
            print!("{}", usage());
            return ExitCode::SUCCESS;
        }
        Err(error) => {
            eprintln!("elf-dependency-resolver: {error}\n{}", usage());
            return ExitCode::from(2);
        }
    };
    let config = ResolverConfig {
        env_paths: args.env_paths,
        system_roots: args.system_roots,
    };
    let report = match analyze(&args.root, &config) {
        Ok(report) => report,
        Err(error) => {
            eprintln!("elf-dependency-resolver: {error}");
            return ExitCode::from(2);
        }
    };

    let output = match args.format {
        Format::Json => render_json(&report),
        Format::Text => render_text(&report),
    };
    println!("{output}");

    if report
        .edges
        .iter()
        .any(|edge| matches!(edge.status, EdgeStatus::Missing | EdgeStatus::Ambiguous))
        || report
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "DEPENDENCY_CYCLE")
    {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

fn parse_args(arguments: impl Iterator<Item = OsString>) -> Result<Option<Args>, String> {
    let mut arguments = arguments.peekable();
    let mut root = None;
    let mut format = Format::Text;
    let mut env_paths = Vec::new();
    let mut system_roots = Vec::new();
    let mut positional_only = false;

    while let Some(argument) = arguments.next() {
        if !positional_only && argument == "--" {
            positional_only = true;
            continue;
        }
        if !positional_only && (argument == "--help" || argument == "-h") {
            return Ok(None);
        }
        if !positional_only && argument == "--format" {
            let value = arguments
                .next()
                .ok_or_else(|| "--format requires text or json".to_owned())?;
            format = match value.to_str() {
                Some("text") => Format::Text,
                Some("json") => Format::Json,
                _ => return Err("--format requires text or json".to_owned()),
            };
        } else if !positional_only && argument == "--env-path" {
            env_paths.push(PathBuf::from(
                arguments
                    .next()
                    .ok_or_else(|| "--env-path requires a directory".to_owned())?,
            ));
        } else if !positional_only && argument == "--system-root" {
            system_roots.push(PathBuf::from(
                arguments
                    .next()
                    .ok_or_else(|| "--system-root requires a directory".to_owned())?,
            ));
        } else if !positional_only
            && argument
                .to_str()
                .is_some_and(|value| value.starts_with('-'))
        {
            return Err(format!("unknown option {}", argument.to_string_lossy()));
        } else if root.replace(PathBuf::from(argument)).is_some() {
            return Err("exactly one ELF root path is required".to_owned());
        }
    }

    let root = root.ok_or_else(|| "an ELF root path is required".to_owned())?;
    Ok(Some(Args {
        root,
        format,
        env_paths,
        system_roots,
    }))
}

fn usage() -> &'static str {
    "Usage: elf-dependency-resolver [--format text|json] [--env-path DIR]... [--system-root DIR]... ROOT\n\
     Resolve ELF DT_NEEDED entries without executing inspected binaries.\n\
     --env-path DIR    Add an explicit environment search directory (repeatable).\n\
     --system-root DIR Add an explicit system library directory (repeatable).\n\
     --format FORMAT   Select stable text or JSON output (default: text).\n"
}

fn render_text(report: &Report) -> String {
    use std::fmt::Write as _;

    let mut output = format!("root: {}\n", report.root);
    for edge in &report.edges {
        let _ = write!(
            output,
            "edge: {} -> {} [{}]",
            edge.from,
            edge.needed,
            status_name(edge.status)
        );
        if let Some(selected_from) = &edge.selected_from {
            let _ = write!(
                output,
                " selected={}@{}",
                selected_from.source, selected_from.path
            );
        }
        if !edge.candidates.is_empty() {
            let _ = write!(output, " candidates={}", edge.candidates.join(","));
        }
        if !edge.searched.is_empty() {
            let provenance = edge
                .searched
                .iter()
                .map(|location| format!("{}@{}", location.source, location.path))
                .collect::<Vec<_>>()
                .join(",");
            let _ = write!(output, " searched={provenance}");
        }
        output.push('\n');
    }
    for diagnostic in &report.diagnostics {
        let _ = write!(output, "diagnostic: {}", diagnostic.code);
        if let Some(path) = &diagnostic.path {
            let _ = write!(output, " path={path}");
        }
        let _ = writeln!(output, " {}", diagnostic.message);
    }
    output
}

fn status_name(status: EdgeStatus) -> &'static str {
    match status {
        EdgeStatus::Resolved => "resolved",
        EdgeStatus::Missing => "missing",
        EdgeStatus::Ambiguous => "ambiguous",
    }
}

fn render_json(report: &Report) -> String {
    use std::fmt::Write as _;

    let mut output = String::new();
    output.push_str("{\"root\":");
    push_json_string(&mut output, &report.root);
    output.push_str(",\"nodes\":[");
    for (index, node) in report.nodes.iter().enumerate() {
        if index > 0 {
            output.push(',');
        }
        output.push_str("{\"path\":");
        push_json_string(&mut output, &node.path);
        let _ = write!(
            output,
            ",\"class\":{},\"machine\":{}",
            node.class, node.machine
        );
        output.push_str(",\"soname\":");
        push_json_option_string(&mut output, node.soname.as_deref());
        output.push('}');
    }
    output.push_str("],\"edges\":[");
    for (index, edge) in report.edges.iter().enumerate() {
        if index > 0 {
            output.push(',');
        }
        output.push_str("{\"from\":");
        push_json_string(&mut output, &edge.from);
        output.push_str(",\"needed\":");
        push_json_string(&mut output, &edge.needed);
        output.push_str(",\"status\":");
        push_json_string(&mut output, status_name(edge.status));
        output.push_str(",\"resolved\":");
        push_json_option_string(&mut output, edge.resolved.as_deref());
        output.push_str(",\"candidates\":[");
        for (candidate_index, candidate) in edge.candidates.iter().enumerate() {
            if candidate_index > 0 {
                output.push(',');
            }
            push_json_string(&mut output, candidate);
        }
        output.push_str("],\"searched\":[");
        push_search_locations(&mut output, &edge.searched);
        output.push_str("],\"selected_from\":");
        if let Some(location) = &edge.selected_from {
            push_search_location(&mut output, location);
        } else {
            output.push_str("null");
        }
        output.push('}');
    }
    output.push_str("],\"diagnostics\":[");
    for (index, diagnostic) in report.diagnostics.iter().enumerate() {
        if index > 0 {
            output.push(',');
        }
        output.push_str("{\"code\":");
        push_json_string(&mut output, &diagnostic.code);
        output.push_str(",\"message\":");
        push_json_string(&mut output, &diagnostic.message);
        output.push_str(",\"path\":");
        push_json_option_string(&mut output, diagnostic.path.as_deref());
        output.push('}');
    }
    output.push_str("]}");
    output
}

fn push_search_locations(
    output: &mut String,
    locations: &[elf_dependency_resolver::resolver::SearchLocation],
) {
    for (index, location) in locations.iter().enumerate() {
        if index > 0 {
            output.push(',');
        }
        push_search_location(output, location);
    }
}

fn push_search_location(
    output: &mut String,
    location: &elf_dependency_resolver::resolver::SearchLocation,
) {
    output.push_str("{\"source\":");
    push_json_string(output, &location.source);
    output.push_str(",\"path\":");
    push_json_string(output, &location.path);
    output.push('}');
}

fn push_json_option_string(output: &mut String, value: Option<&str>) {
    if let Some(value) = value {
        push_json_string(output, value);
    } else {
        output.push_str("null");
    }
}

fn push_json_string(output: &mut String, value: &str) {
    use std::fmt::Write as _;

    output.push('"');
    for character in value.chars() {
        match character {
            '"' => output.push_str("\\\""),
            '\\' => output.push_str("\\\\"),
            '\u{08}' => output.push_str("\\b"),
            '\u{0c}' => output.push_str("\\f"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            character if character < '\u{20}' => {
                let _ = write!(output, "\\u{:04x}", character as u32);
            }
            character => output.push(character),
        }
    }
    output.push('"');
}

#[cfg(test)]
mod tests {
    use super::push_json_string;

    #[test]
    fn json_string_escapes_quotes_backslashes_and_controls() {
        let mut output = String::new();
        push_json_string(&mut output, "quote\" slash\\ line\n\u{0001}");
        assert_eq!(output, "\"quote\\\" slash\\\\ line\\n\\u0001\"");
    }
}
