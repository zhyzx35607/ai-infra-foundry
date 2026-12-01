use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, Write},
    path::{Component, Path, PathBuf},
    process::Command,
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ToolCall {
    pub name: String,
    pub input: serde_json::Value,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Turn {
    Message(String),
    Tool(ToolCall),
}
pub trait Provider {
    fn next_turn(&mut self, transcript: &[String]) -> Result<Turn>;
}

pub struct Agent<P> {
    pub provider: P,
    pub root: PathBuf,
    pub max_steps: usize,
}
impl<P: Provider> Agent<P> {
    pub fn run(&mut self, prompt: &str) -> Result<String> {
        let mut transcript = vec![format!("user: {prompt}")];
        for _ in 0..self.max_steps {
            match self.provider.next_turn(&transcript)? {
                Turn::Message(message) => {
                    transcript.push(format!("assistant: {message}"));
                    return Ok(message);
                }
                Turn::Tool(call) => {
                    let result = execute_tool(&self.root, &call)?;
                    transcript.push(format!("tool {}: {}", call.name, result));
                }
            }
        }
        bail!("agent exceeded {} steps", self.max_steps)
    }
}

pub fn checked_path(root: &Path, raw: &str) -> Result<PathBuf> {
    let path = Path::new(raw);
    if path.is_absolute()
        || path.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        bail!("path escapes workspace");
    }
    let root = fs::canonicalize(root).context("workspace does not exist")?;
    let candidate = root.join(path);
    let resolved = if candidate.exists() {
        fs::canonicalize(&candidate)?
    } else {
        let parent = candidate.parent().context("invalid workspace path")?;
        fs::canonicalize(parent)?.join(candidate.file_name().context("invalid workspace path")?)
    };
    if !resolved.starts_with(&root) {
        bail!("path escapes workspace");
    }
    Ok(candidate)
}

pub fn replace_exact(root: &Path, file: &str, old: &str, new: &str) -> Result<()> {
    if old.is_empty() {
        bail!("search text cannot be empty");
    }
    let path = checked_path(root, file)?;
    let contents =
        fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let count = contents.matches(old).count();
    if count != 1 {
        bail!("expected one exact match, found {count}");
    }
    let updated = contents.replacen(old, new, 1);
    let mut temp = path.clone();
    temp.set_extension("forge-tmp");
    fs::write(&temp, updated)?;
    fs::rename(temp, path)?;
    Ok(())
}

fn execute_tool(root: &Path, call: &ToolCall) -> Result<String> {
    match call.name.as_str() {
        "read" => {
            let path = checked_path(
                root,
                call.input["path"].as_str().context("read.path required")?,
            )?;
            Ok(fs::read_to_string(path)?)
        }
        "replace" => {
            replace_exact(
                root,
                call.input["path"]
                    .as_str()
                    .context("replace.path required")?,
                call.input["old"].as_str().context("replace.old required")?,
                call.input["new"].as_str().context("replace.new required")?,
            )?;
            Ok("updated".into())
        }
        "shell" => {
            let command = call.input["command"]
                .as_str()
                .context("shell.command required")?;
            let sandbox = std::env::var("FORGE_SANDBOX").unwrap_or_else(|_| "bwrap".into());
            let output = Command::new(sandbox)
                .arg("--die-with-parent")
                .arg("--unshare-net")
                .arg("--ro-bind")
                .arg("/")
                .arg("/")
                .arg("--bind")
                .arg(fs::canonicalize(root)?)
                .arg(fs::canonicalize(root)?)
                .arg("--chdir")
                .arg(fs::canonicalize(root)?)
                .arg("--")
                .arg("sh")
                .arg("-c")
                .arg(command)
                .env_clear()
                .env("PATH", std::env::var("PATH").unwrap_or_default())
                .output()?;
            let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
            text.push_str(&String::from_utf8_lossy(&output.stderr));
            if !output.status.success() {
                bail!("shell exited {}: {}", output.status, text);
            }
            Ok(text)
        }
        _ => bail!("unknown tool {}", call.name),
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ContextState {
    pub invariants: Vec<String>,
    pub active_files: BTreeMap<String, String>,
    pub history: Vec<String>,
}
impl ContextState {
    pub fn compact(&mut self, budget: usize) {
        let fixed: usize = self
            .invariants
            .iter()
            .chain(self.active_files.iter().flat_map(|(k, v)| [k, v]))
            .map(|s| s.len())
            .sum();
        let mut remaining = budget.saturating_sub(fixed);
        let mut kept = Vec::new();
        for item in self.history.iter().rev() {
            if item.len() <= remaining {
                remaining -= item.len();
                kept.push(item.clone());
            }
        }
        kept.reverse();
        self.history = kept;
    }
    pub fn token_estimate(&self) -> usize {
        self.invariants
            .iter()
            .chain(self.active_files.iter().flat_map(|(k, v)| [k, v]))
            .chain(self.history.iter())
            .map(|s| s.len())
            .sum()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Event {
    pub kind: String,
    pub payload: serde_json::Value,
}
pub struct Session {
    path: PathBuf,
}
impl Session {
    pub fn open(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }
    pub fn append(&self, event: &Event) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        serde_json::to_writer(&mut file, event)?;
        file.write_all(b"\n")?;
        file.sync_data()?;
        Ok(())
    }
    pub fn replay(&self) -> Result<Vec<Event>> {
        let file = File::open(&self.path)?;
        BufReader::new(file)
            .lines()
            .map(|line| Ok(serde_json::from_str(&line?)?))
            .collect()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Task {
    pub id: String,
    pub files: BTreeSet<String>,
    pub messages: Vec<String>,
    pub result: Option<String>,
}
#[derive(Default)]
pub struct TaskTree {
    tasks: BTreeMap<String, Task>,
}
impl TaskTree {
    pub fn spawn(&mut self, id: String, files: BTreeSet<String>) -> Result<()> {
        if id.is_empty() || self.tasks.contains_key(&id) {
            bail!("task id must be unique and non-empty");
        }
        if self
            .tasks
            .values()
            .any(|task| !task.files.is_disjoint(&files))
        {
            bail!("task file ownership overlaps");
        }
        self.tasks.insert(
            id.clone(),
            Task {
                id,
                files,
                messages: vec![],
                result: None,
            },
        );
        Ok(())
    }
    pub fn message(&mut self, id: &str, message: String) -> Result<()> {
        self.tasks
            .get_mut(id)
            .context("unknown task")?
            .messages
            .push(message);
        Ok(())
    }
    pub fn collect(&mut self, id: &str, result: String) -> Result<()> {
        let task = self.tasks.get_mut(id).context("unknown task")?;
        if task.result.is_some() {
            bail!("task already collected");
        }
        task.result = Some(result);
        Ok(())
    }
    pub fn tasks(&self) -> impl Iterator<Item = &Task> {
        self.tasks.values()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Mock(Vec<Turn>);
    impl Provider for Mock {
        fn next_turn(&mut self, _: &[String]) -> Result<Turn> {
            if self.0.is_empty() {
                bail!("mock exhausted");
            }
            Ok(self.0.remove(0))
        }
    }
    #[test]
    fn loop_patch_compact_and_isolate() -> Result<()> {
        let dir = tempfile::tempdir()?;
        fs::write(dir.path().join("a.txt"), "old")?;
        let tool = Turn::Tool(ToolCall {
            name: "replace".into(),
            input: serde_json::json!({"path":"a.txt","old":"old","new":"new"}),
        });
        let mut agent = Agent {
            provider: Mock(vec![tool, Turn::Message("done".into())]),
            root: dir.path().into(),
            max_steps: 3,
        };
        assert_eq!(agent.run("change")?, "done");
        assert_eq!(fs::read_to_string(dir.path().join("a.txt"))?, "new");
        let mut state = ContextState {
            invariants: vec!["keep".into()],
            active_files: BTreeMap::from([("a".into(), "contents".into())]),
            history: vec!["old event".into(), "new".into()],
        };
        state.compact(18);
        assert_eq!(state.invariants, vec!["keep"]);
        assert_eq!(state.active_files["a"], "contents");
        assert!(!state.history.contains(&"old event".into()));
        let mut tree = TaskTree::default();
        tree.spawn("one".into(), BTreeSet::from(["a".into()]))?;
        assert!(tree
            .spawn("two".into(), BTreeSet::from(["a".into()]))
            .is_err());
        tree.spawn("two".into(), BTreeSet::from(["b".into()]))?;
        Ok(())
    }
}
