use gitignore_semantics_engine::{json_escape, result_json, RuleStack};
use std::{
    env, fs,
    io::{self, BufRead},
    process,
};
fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        process::exit(2)
    }
}
fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("fixtures") {
        return fixtures(
            args.get(1)
                .map(String::as_str)
                .unwrap_or("projects/gitignore-semantics-engine/fixtures/cases.tsv"),
        );
    }
    if args.first().map(String::as_str) == Some("differential") {
        return differential();
    }
    let mut stack = RuleStack::default();
    let (mut json, mut paths) = (false, Vec::new());
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--rules" => {
                i += 1;
                let p = args.get(i).ok_or("--rules needs a file")?;
                let t = fs::read_to_string(p).map_err(|e| format!("{p}: {e}"))?;
                for d in stack.add_file(p, "", &t) {
                    eprintln!("{p}: {d}")
                }
            }
            "--rule-file" => {
                i += 1;
                let spec = args.get(i).ok_or("--rule-file needs BASE=FILE")?;
                let (b, p) = spec.split_once('=').ok_or("--rule-file needs BASE=FILE")?;
                let t = fs::read_to_string(p).map_err(|e| format!("{p}: {e}"))?;
                for d in stack.add_file(p, b, &t) {
                    eprintln!("{p}: {d}")
                }
            }
            "--json" => json = true,
            "--" => paths.extend(args[i + 1..].iter().cloned()),
            x if x.starts_with('-') => return Err(format!("unknown option {x}")),
            x => paths.push(x.into()),
        }
        i += 1
    }
    if paths.is_empty() {
        for l in io::stdin().lock().lines() {
            paths.push(l.map_err(|e| e.to_string())?)
        }
    }
    let results = paths
        .iter()
        .map(|p| stack.evaluate(p, false))
        .collect::<Vec<_>>();
    if json {
        println!(
            "[{}]",
            results
                .iter()
                .map(result_json)
                .collect::<Vec<_>>()
                .join(",")
        )
    } else {
        for r in results {
            println!(
                "{}\t{}\t{}",
                if r.ignored { "ignored" } else { "included" },
                r.path,
                r.last_match
                    .map(|m| format!("{}:{} ({})", m.source, m.line, m.action))
                    .unwrap_or("no matching rule".into())
            )
        }
    }
    Ok(())
}
fn differential() -> Result<(), String> {
    let root = env::temp_dir().join(format!("gitignore-differential-{}", process::id()));
    fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    let corpus =
        fs::read_to_string("projects/gitignore-semantics-engine/fixtures/differential.tsv")
            .map_err(|e| e.to_string())?;
    let mut count = 0;
    for (index, line) in corpus.lines().enumerate() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let fields: Vec<_> = line.split('|').collect();
        if fields.len() != 3 {
            return Err(format!(
                "differential fixture line {}: expected pattern|path|decision",
                index + 1
            ));
        }
        fs::write(root.join(".gitignore"), format!("{}\n", fields[0]))
            .map_err(|e| e.to_string())?;
        let _ = process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&root)
            .status()
            .map_err(|e| e.to_string())?;
        let target = root.join(fields[1]);
        if fields[0].ends_with('/') && fields[1] == fields[0].trim_matches('/') {
            fs::create_dir_all(&target).map_err(|e| e.to_string())?;
        } else if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let actual = process::Command::new("git")
            .args(["check-ignore", "-q", "--", fields[1]])
            .current_dir(&root)
            .status()
            .map_err(|e| e.to_string())?
            .success();
        let expected = fields[2] == "ignored";
        if actual != expected {
            return Err(format!(
                "differential fixture {} disagrees with expected result",
                index + 1
            ));
        }
        let mut stack = RuleStack::default();
        stack.add_file(".gitignore", "", fields[0]);
        let is_dir = fields[0].ends_with('/') && fields[1] == fields[0].trim_matches('/');
        if actual != stack.evaluate(fields[1], is_dir).ignored {
            return Err(format!(
                "differential fixture {} differs from engine",
                index + 1
            ));
        }
        count += 1
    }
    fs::remove_dir_all(root).map_err(|e| e.to_string())?;
    println!("differential: {count} cases agree with git check-ignore");
    Ok(())
}
fn fixtures(path: &str) -> Result<(), String> {
    let text = fs::read_to_string(path).map_err(|e| e.to_string())?;
    let mut assertions = 0;
    for (line_no, line) in text.lines().enumerate() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let fields: Vec<_> = line.split('|').collect();
        if fields.len() != 6 {
            return Err(format!(
                "fixture line {}: expected six tab fields",
                line_no + 1
            ));
        }
        let mut stack = RuleStack::default();
        let mut current_source = "";
        for item in fields[1].split(';') {
            if let Some((src, base, rules)) = item
                .split_once('@')
                .and_then(|(a, c)| c.split_once(':').map(|(b, d)| (a, b, d)))
            {
                current_source = src;
                let ds = stack.add_file(src, base, &rules.replace(';', "\n"));
                if !ds.is_empty() {
                    return Err(format!("fixture line {}: {ds:?}", line_no + 1));
                }
            }
        }
        let _ = current_source;
        let got = stack.evaluate(fields[2], fields[3] == "dir");
        let expected = fields[4] == "ignored";
        let last = got.last_match.map(|m| m.pattern).unwrap_or_default();
        let want = if fields[5] == "-" {
            String::new()
        } else {
            fields[5].to_string()
        };
        if got.ignored != expected || last != want {
            return Err(format!(
                "fixture {} mismatch: ignored={} last={last:?}",
                fields[0], got.ignored
            ));
        }
        assertions += 1
    }
    println!("fixtures: {assertions} path assertions passed");
    let sample = RuleStack::default().evaluate("plain", false);
    if result_json(&sample) != result_json(&sample) {
        return Err("JSON output is not deterministic".into());
    }
    let _ = json_escape("fixture");
    Ok(())
}
