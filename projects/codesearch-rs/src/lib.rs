use anyhow::{Context, Result};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{BufReader, BufWriter},
    path::{Path, PathBuf},
    time::SystemTime,
};

const INDEX_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Document {
    pub path: String,
    pub language: String,
    pub content: String,
    pub symbols: Vec<String>,
    pub modified: u64,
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
    pub postings: HashMap<String, Vec<Posting>>,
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

fn trigrams(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.to_lowercase().chars().collect();
    chars.windows(3).map(|w| w.iter().collect()).collect()
}
fn language(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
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
        .unwrap()
        .captures_iter(content)
        .filter_map(|c| c.get(1).map(|m| m.as_str().to_string()))
        .collect()
}
impl Index {
    pub fn empty() -> Self {
        Self {
            version: INDEX_VERSION,
            documents: Vec::new(),
            postings: HashMap::new(),
        }
    }
    pub fn load(path: &Path) -> Result<Self> {
        let index: Self = serde_json::from_reader(BufReader::new(
            File::open(path).with_context(|| format!("open {}", path.display()))?,
        ))?;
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
        serde_json::to_writer(BufWriter::new(File::create(&tmp)?), self)?;
        fs::rename(tmp, path)?;
        Ok(())
    }
    pub fn update(&mut self, root: &Path) -> Result<usize> {
        let root = fs::canonicalize(root)?;
        let mut fresh = Vec::new();
        for entry in ignore::WalkBuilder::new(&root)
            .hidden(false)
            .git_ignore(true)
            .build()
        {
            let entry = entry?;
            if !entry.file_type().is_some_and(|t| t.is_file()) {
                continue;
            }
            let p = entry.path();
            let lang = language(p);
            if lang == "text" {
                continue;
            }
            let metadata = fs::metadata(p)?;
            let modified = metadata
                .modified()
                .unwrap_or(SystemTime::UNIX_EPOCH)
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            let rel = p.strip_prefix(&root)?.to_string_lossy().replace('\\', "/");
            fresh.push((rel, p.to_path_buf(), lang, modified));
        }
        let present: HashSet<String> = fresh.iter().map(|f| f.0.clone()).collect();
        self.documents.retain(|d| present.contains(&d.path));
        let existing: HashMap<String, (u64, usize)> = self
            .documents
            .iter()
            .enumerate()
            .map(|(i, d)| (d.path.clone(), (d.modified, i)))
            .collect();
        let mut changed = 0;
        for (rel, path, lang, modified) in fresh {
            if existing
                .get(&rel)
                .is_some_and(|(stamp, _)| *stamp == modified)
            {
                continue;
            }
            let content =
                fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
            let doc = Document {
                path: rel,
                language: lang.to_string(),
                symbols: symbols(&content, lang),
                content,
                modified,
            };
            if let Some(&(_, idx)) = existing.get(&doc.path) {
                self.documents[idx] = doc;
            } else {
                self.documents.push(doc);
            }
            changed += 1;
        }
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
        let query_text = q.phrase.as_deref().unwrap_or("");
        let mut query_grams: Vec<String> = q.terms.iter().flat_map(|t| trigrams(t)).collect();
        query_grams.extend(trigrams(query_text));
        query_grams.sort();
        query_grams.dedup();
        let mut candidates: HashSet<usize> = if query_grams.is_empty() {
            (0..self.documents.len()).collect()
        } else {
            let lists: Vec<&Vec<Posting>> = query_grams
                .iter()
                .filter_map(|g| self.postings.get(g))
                .collect();
            if lists.is_empty() {
                HashSet::new()
            } else {
                let mut lists = lists;
                lists.sort_by_key(|l| l.len());
                let mut ids: HashSet<usize> = lists[0].iter().map(|p| p.document).collect();
                for list in lists.iter().skip(1) {
                    let found: HashSet<usize> = list.iter().map(|p| p.document).collect();
                    ids.retain(|id| found.contains(id));
                }
                ids
            }
        };
        for (id, doc) in self.documents.iter().enumerate() {
            if q.language
                .as_ref()
                .is_some_and(|v| !doc.language.eq_ignore_ascii_case(v))
                || q.path.as_ref().is_some_and(|v| !doc.path.contains(v))
                || q.symbol
                    .as_ref()
                    .is_some_and(|v| !doc.symbols.iter().any(|s| s.contains(v)))
            {
                candidates.remove(&id);
                continue;
            }
            let lower = doc.content.to_lowercase();
            if q.phrase
                .as_ref()
                .is_some_and(|p| !lower.contains(&p.to_lowercase()))
                || q.terms.iter().any(|t| !lower.contains(&t.to_lowercase()))
                || q.excluded.iter().any(|t| lower.contains(&t.to_lowercase()))
            {
                candidates.remove(&id);
                continue;
            }
            if let Some(re) = &q.regex {
                if !re.is_match(&doc.content) {
                    candidates.remove(&id);
                }
            }
        }
        if !q.alternatives.is_empty() {
            candidates.retain(|id| {
                let text = self.documents[*id].content.to_lowercase();
                q.alternatives
                    .iter()
                    .any(|group| group.iter().all(|term| text.contains(&term.to_lowercase())))
            });
        }
        let n = self.documents.len() as f64;
        let mut results: Vec<SearchResult> = candidates
            .into_iter()
            .map(|id| {
                let d = &self.documents[id];
                let text = d.content.to_lowercase();
                let avg = (d.content.split_whitespace().count().max(1)) as f64;
                let mut score = 0.0;
                for term in &q.terms {
                    let tf = text.matches(&term.to_lowercase()).count() as f64;
                    let df = self
                        .documents
                        .iter()
                        .filter(|x| x.content.to_lowercase().contains(&term.to_lowercase()))
                        .count() as f64;
                    if tf > 0.0 {
                        score += ((n - df + 0.5) / (df + 0.5) + 1.0).ln() * tf * 2.2
                            / (tf + 1.2 * (0.25 + 0.75 * avg / avg));
                    }
                }
                if let Some(p) = &q.phrase {
                    if text.contains(&p.to_lowercase()) {
                        score += 2.0;
                    }
                }
                if let Some(s) = &q.symbol {
                    if d.symbols
                        .iter()
                        .any(|x| x.to_lowercase().contains(&s.to_lowercase()))
                    {
                        score += 5.0;
                    }
                }
                if let Some(p) = &q.path {
                    if d.path.contains(p) {
                        score += 1.5;
                    }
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
                SearchResult {
                    path: d.path.clone(),
                    score,
                    line,
                    text: excerpt,
                    symbols: d.symbols.clone(),
                }
            })
            .collect();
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
    let mut terms = Vec::new();
    let mut alternatives = Vec::new();
    let mut current = Vec::new();
    let tokens: Vec<&str> = input.split_whitespace().collect();
    let mut i = 0;
    while i < tokens.len() {
        let token = tokens[i];
        i += 1;
        if token.eq_ignore_ascii_case("OR") {
            if !current.is_empty() {
                alternatives.push(std::mem::take(&mut current));
            }
            continue;
        }
        if token.eq_ignore_ascii_case("AND") {
            continue;
        }
        if token.eq_ignore_ascii_case("NOT") {
            if i < tokens.len() {
                q.excluded.push(tokens[i].trim_matches('"').to_string());
                i += 1;
            }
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
        if token.starts_with('"') {
            let phrase = token.trim_matches('"').to_string();
            q.phrase = Some(phrase.clone());
            terms.extend(phrase.split_whitespace().map(str::to_string));
            continue;
        }
        let term = token.trim_matches(|c: char| !c.is_alphanumeric() && c != '_');
        if !term.is_empty() {
            terms.push(term.to_string());
            current.push(term.to_string());
        }
    }
    if !current.is_empty() {
        alternatives.push(current);
    }
    q.terms = terms;
    if alternatives.len() > 1 {
        q.alternatives = alternatives;
    }
    Ok(q)
}
pub fn index_path(root: &Path) -> PathBuf {
    root.join(".codesearch/index.json")
}
