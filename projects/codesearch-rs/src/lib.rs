use anyhow::{Context, Result};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::{self, File},
    io::{BufReader, BufWriter},
    path::{Path, PathBuf},
    time::SystemTime,
};

const INDEX_VERSION: u32 = 2;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Document {
    pub path: String,
    pub language: String,
    pub content: String,
    pub symbols: Vec<String>,
    pub modified: u128,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Posting {
    pub document: usize,
    pub positions: Vec<u32>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Index {
    version: u32,
    pub documents: Vec<Document>,
    pub postings: BTreeMap<String, Vec<Posting>>,
}
#[derive(Debug, Clone, Default)]
pub struct Query {
    pub terms: Vec<String>,
    pub phrase: Option<String>,
    pub regex: Option<Regex>,
    pub language: Option<String>,
    pub path: Option<String>,
    pub symbol: Option<String>,
    pub excluded: Vec<String>,
    pub alternatives: Vec<Vec<String>>,
}
#[derive(Debug, Clone, Serialize)]
pub struct SearchResult {
    pub path: String,
    pub score: f64,
    pub line: usize,
    pub text: String,
    pub symbols: Vec<String>,
}

fn trigrams(s: &str) -> Vec<String> {
    let c: Vec<char> = s.to_lowercase().chars().collect();
    c.windows(3).map(|w| w.iter().collect()).collect()
}
fn language(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|x| x.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "rs" => "rust",
        "py" => "python",
        "go" => "go",
        "ts" | "tsx" => "typescript",
        "js" | "jsx" => "javascript",
        "java" => "java",
        "c" | "h" => "c",
        "cpp" | "cc" | "hpp" => "cpp",
        _ => "text",
    }
}
fn symbols(content: &str, lang: &str) -> Vec<String> {
    let pattern = match lang {
        "rust" => {
            r"(?m)^\s*(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?(?:fn|struct|enum|trait|type|mod)\s+([A-Za-z_][A-Za-z0-9_]*)"
        }
        "python" => r"(?m)^\s*(?:async\s+)?(?:def|class)\s+([A-Za-z_][A-Za-z0-9_]*)",
        "go" => r"(?m)^\s*(?:func|type|var|const)\s+(?:\([^)]*\)\s*)?([A-Za-z_][A-Za-z0-9_]*)",
        "typescript" => {
            r"(?m)^\s*(?:export\s+)?(?:default\s+)?(?:async\s+)?(?:function|class|interface|type|enum|const|let)\s+([A-Za-z_$][A-Za-z0-9_$]*)"
        }
        _ => return Vec::new(),
    };
    Regex::new(pattern)
        .expect("valid symbol pattern")
        .captures_iter(content)
        .filter_map(|c| c.get(1).map(|m| m.as_str().to_string()))
        .collect()
}
impl Index {
    pub fn empty() -> Self {
        Self {
            version: INDEX_VERSION,
            documents: Vec::new(),
            postings: BTreeMap::new(),
        }
    }
    pub fn load(path: &Path) -> Result<Self> {
        let mut f =
            BufReader::new(File::open(path).with_context(|| format!("open {}", path.display()))?);
        let mut magic = [0u8; 8];
        use std::io::Read;
        f.read_exact(&mut magic)?;
        anyhow::ensure!(&magic == b"CSIDX002", "unsupported index format");
        let index: Self = serde_json::from_reader(f)?;
        anyhow::ensure!(
            index.version == INDEX_VERSION,
            "unsupported index version {}",
            index.version
        );
        Ok(index)
    }
    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("tmp");
        use std::io::Write;
        let mut out = BufWriter::new(File::create(&tmp)?);
        out.write_all(b"CSIDX002")?;
        serde_json::to_writer(&mut out, self)?;
        out.flush()?;
        out.get_ref().sync_all()?;
        fs::rename(tmp, path)?;
        Ok(())
    }
    pub fn update(&mut self, root: &Path) -> Result<usize> {
        let root = fs::canonicalize(root)?;
        let mut fresh = HashMap::new();
        for entry in ignore::WalkBuilder::new(&root)
            .hidden(false)
            .git_ignore(true)
            .build()
        {
            let entry = entry?;
            if !entry.file_type().is_some_and(|t| t.is_file()) {
                continue;
            }
            let path = entry.path();
            let lang = language(path);
            if lang == "text" {
                continue;
            }
            let meta = fs::metadata(path)?;
            let modified = meta
                .modified()
                .unwrap_or(SystemTime::UNIX_EPOCH)
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let rel = path
                .strip_prefix(&root)?
                .to_string_lossy()
                .replace('\\', "/");
            fresh.insert(rel, (path.to_path_buf(), lang, modified));
        }
        let mut changed = 0;
        let mut next = Vec::with_capacity(fresh.len());
        for (rel, (path, lang, modified)) in fresh {
            if let Some(old) = self
                .documents
                .iter()
                .find(|d| d.path == rel && d.modified == modified)
            {
                next.push(old.clone());
                continue;
            }
            let content =
                fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
            next.push(Document {
                path: rel,
                language: lang.to_string(),
                symbols: symbols(&content, lang),
                content,
                modified,
            });
            changed += 1;
        }
        let old_count = self.documents.len();
        let new_count = next.len();
        if new_count < old_count {
            changed += old_count - new_count;
        }
        self.documents = next;
        self.rebuild();
        Ok(changed)
    }
    fn rebuild(&mut self) {
        self.postings.clear();
        for (id, doc) in self.documents.iter().enumerate() {
            let mut positions: HashMap<String, Vec<u32>> = HashMap::new();
            for (pos, gram) in trigrams(&doc.content).into_iter().enumerate() {
                positions.entry(gram).or_default().push(pos as u32);
            }
            for (gram, positions) in positions {
                self.postings.entry(gram).or_default().push(Posting {
                    document: id,
                    positions,
                });
            }
        }
    }
    pub fn search(&self, q: &Query, limit: usize) -> Vec<SearchResult> {
        if limit == 0 {
            return Vec::new();
        }
        let mut required: Vec<String> = q.terms.iter().flat_map(|t| trigrams(t)).collect();
        if let Some(p) = &q.phrase {
            required.extend(trigrams(p));
        }
        required.sort();
        required.dedup();
        let mut candidates: HashSet<usize> = if required.is_empty() {
            (0..self.documents.len()).collect()
        } else {
            let Some(mut lists) = required
                .iter()
                .map(|g| self.postings.get(g))
                .collect::<Option<Vec<_>>>()
            else {
                return Vec::new();
            };
            lists.sort_by_key(|l| l.len());
            let mut ids: HashSet<usize> = lists[0].iter().map(|p| p.document).collect();
            for list in lists.iter().skip(1) {
                let found: HashSet<usize> = list.iter().map(|p| p.document).collect();
                ids.retain(|id| found.contains(id));
            }
            ids
        };
        let n = self.documents.len() as f64;
        let mut results = Vec::new();
        for id in candidates.drain() {
            let d = &self.documents[id];
            let lower = d.content.to_lowercase();
            if q.language
                .as_ref()
                .is_some_and(|v| !d.language.eq_ignore_ascii_case(v))
                || q.path.as_ref().is_some_and(|v| !d.path.contains(v))
                || q.symbol.as_ref().is_some_and(|v| {
                    !d.symbols
                        .iter()
                        .any(|s| s.to_lowercase().contains(&v.to_lowercase()))
                })
            {
                continue;
            }
            if q.phrase
                .as_ref()
                .is_some_and(|p| !lower.contains(&p.to_lowercase()))
                || q.terms.iter().any(|t| !lower.contains(&t.to_lowercase()))
                || q.excluded.iter().any(|t| lower.contains(&t.to_lowercase()))
                || q.regex.as_ref().is_some_and(|r| !r.is_match(&d.content))
            {
                continue;
            }
            if !q.alternatives.is_empty()
                && !q
                    .alternatives
                    .iter()
                    .any(|g| g.iter().all(|t| lower.contains(&t.to_lowercase())))
            {
                continue;
            }
            let length = d.content.split_whitespace().count().max(1) as f64;
            let avg = self
                .documents
                .iter()
                .map(|x| x.content.split_whitespace().count().max(1) as f64)
                .sum::<f64>()
                / n.max(1.0);
            let mut score = 0.0;
            for term in &q.terms {
                let term = term.to_lowercase();
                let tf = lower.matches(&term).count() as f64;
                if tf == 0.0 {
                    continue;
                }
                let df = self
                    .documents
                    .iter()
                    .filter(|x| x.content.to_lowercase().contains(&term))
                    .count() as f64;
                let idf = ((n - df + 0.5) / (df + 0.5) + 1.0).ln();
                score += idf * tf * 2.2 / (tf + 1.2 * (0.25 + 0.75 * length / avg.max(1.0)));
            }
            if q.phrase
                .as_ref()
                .is_some_and(|p| lower.contains(&p.to_lowercase()))
            {
                score += 2.0;
            }
            if q.symbol.as_ref().is_some_and(|s| {
                d.symbols
                    .iter()
                    .any(|x| x.to_lowercase().contains(&s.to_lowercase()))
            }) {
                score += 5.0;
            }
            if q.path.as_ref().is_some_and(|p| d.path.contains(p)) {
                score += 1.5;
            }
            let (line, excerpt) = d
                .content
                .lines()
                .enumerate()
                .find(|(_, l)| {
                    q.terms
                        .iter()
                        .any(|t| l.to_lowercase().contains(&t.to_lowercase()))
                        || q.regex.as_ref().is_some_and(|r| r.is_match(l))
                })
                .map(|(i, l)| (i + 1, l.to_string()))
                .unwrap_or((1, d.content.lines().next().unwrap_or("").to_string()));
            results.push(SearchResult {
                path: d.path.clone(),
                score,
                line,
                text: excerpt,
                symbols: d.symbols.clone(),
            });
        }
        results.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| a.path.cmp(&b.path))
        });
        results.truncate(limit);
        results
    }
}

pub fn parse_query(input: &str) -> Result<Query> {
    let mut q = Query::default();
    let mut groups = vec![Vec::new()];
    let tokens: Vec<&str> = input.split_whitespace().collect();
    let mut i = 0;
    while i < tokens.len() {
        let token = tokens[i];
        i += 1;
        if token.eq_ignore_ascii_case("OR") {
            if !groups.last().unwrap().is_empty() {
                groups.push(Vec::new());
            }
            continue;
        }
        if token.eq_ignore_ascii_case("AND") {
            continue;
        }
        if token.eq_ignore_ascii_case("NOT") {
            anyhow::ensure!(i < tokens.len(), "NOT requires a term");
            q.excluded.push(tokens[i].trim_matches('"').to_string());
            i += 1;
            continue;
        }
        if let Some(v) = token.strip_prefix("lang:") {
            q.language = Some(v.to_string());
            continue;
        }
        if let Some(v) = token.strip_prefix("path:") {
            q.path = Some(v.to_string());
            continue;
        }
        if let Some(v) = token.strip_prefix("sym:") {
            q.symbol = Some(v.to_string());
            continue;
        }
        if let Some(v) = token.strip_prefix("re:") {
            q.regex = Some(Regex::new(v.trim_matches('/'))?);
            continue;
        }
        let value = if token.starts_with('"') {
            let mut v = token.trim_start_matches('"').to_string();
            while !token.ends_with('"') && i < tokens.len() {
                let next = tokens[i];
                i += 1;
                v.push(' ');
                v.push_str(next.trim_end_matches('"'));
                if next.ends_with('"') {
                    break;
                }
            }
            q.phrase = Some(v.clone());
            v
        } else {
            token
                .trim_matches(|c: char| !c.is_alphanumeric() && c != '_')
                .to_string()
        };
        if !value.is_empty() {
            for part in value.split_whitespace() {
                q.terms.push(part.to_string());
                groups.last_mut().unwrap().push(part.to_string());
            }
        }
    }
    groups.retain(|g| !g.is_empty());
    if groups.len() > 1 {
        q.alternatives = groups;
    }
    Ok(q)
}
pub fn index_path(root: &Path) -> PathBuf {
    root.join(".codesearch/index.bin")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn multilingual_index_query_and_incremental_removal() -> Result<()> {
        let root = tempfile::tempdir()?;
        fs::write(
            root.path().join("lib.rs"),
            "pub fn LookupEngine() { trigram_search(); }\n",
        )?;
        fs::write(
            root.path().join("tool.py"),
            "class LookupEngine:\n    pass\n",
        )?;
        fs::write(
            root.path().join("main.go"),
            "func LookupEngine() { trigramSearch() }\n",
        )?;
        fs::write(
            root.path().join("app.ts"),
            "export function LookupEngine() { trigramSearch(); }\n",
        )?;
        let mut idx = Index::empty();
        assert_eq!(idx.update(root.path())?, 4);
        assert_eq!(
            idx.search(&parse_query("sym:LookupEngine lang:rust")?, 10)
                .len(),
            1
        );
        assert_eq!(
            idx.search(&parse_query("trigram_search OR trigramSearch")?, 10)
                .len(),
            2
        );
        let path = index_path(root.path());
        idx.save(&path)?;
        let loaded = Index::load(&path)?;
        assert_eq!(loaded.documents.len(), 4);
        fs::remove_file(root.path().join("tool.py"))?;
        assert_eq!(idx.update(root.path())?, 1);
        assert_eq!(idx.documents.len(), 3);
        Ok(())
    }
    #[test]
    fn parser_handles_phrases_regex_and_negation() -> Result<()> {
        let q = parse_query("\"alpha beta\" re:/gamma/ NOT delta")?;
        assert_eq!(q.phrase.as_deref(), Some("alpha beta"));
        assert_eq!(q.excluded, vec!["delta"]);
        assert!(q.regex.unwrap().is_match("gamma"));
        Ok(())
    }
}
