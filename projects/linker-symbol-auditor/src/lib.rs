use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_UNITS: usize = 4096;
pub const MAX_SYMBOLS: usize = 65536;
pub const MAX_NAME_LEN: usize = 1024;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Binding {
    Strong,
    Weak,
    Local,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Visibility {
    #[default]
    Default,
    Hidden,
    Protected,
    Internal,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Symbol {
    pub name: String,
    pub binding: Binding,
    #[serde(default)]
    pub visibility: Visibility,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Object {
    pub name: String,
    #[serde(default)]
    pub defines: Vec<Symbol>,
    #[serde(default)]
    pub references: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Archive {
    pub name: String,
    pub members: Vec<Object>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Manifest {
    #[serde(default)]
    pub objects: Vec<Object>,
    #[serde(default)]
    pub archives: Vec<Archive>,
    #[serde(default = "default_entry")]
    pub entry: Vec<String>,
}
fn default_entry() -> Vec<String> {
    vec!["main".into()]
}

#[derive(Clone, Debug, Serialize)]
pub struct Diagnostic {
    pub kind: String,
    pub symbol: String,
    pub message: String,
}
#[derive(Clone, Debug, Serialize)]
pub struct Resolution {
    pub symbol: String,
    pub selected: String,
    pub binding: Binding,
    pub visibility: Visibility,
    pub candidates: Vec<String>,
}
#[derive(Clone, Debug, Serialize)]
pub struct Extraction {
    pub archive: String,
    pub member: String,
    pub reason: Vec<String>,
}
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub extracted: Vec<Extraction>,
    pub resolutions: Vec<Resolution>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Clone)]
struct Definition {
    owner: String,
    symbol: Symbol,
}

impl Manifest {
    pub fn validate(&self) -> Result<(), String> {
        if self.objects.len() + self.archives.iter().map(|a| a.members.len()).sum::<usize>()
            > MAX_UNITS
        {
            return Err(format!("manifest exceeds {MAX_UNITS} object/member limit"));
        }
        if self.archives.iter().any(|a| a.members.is_empty()) {
            return Err("archives must contain at least one member".into());
        }
        let mut n = 0usize;
        for obj in self
            .objects
            .iter()
            .chain(self.archives.iter().flat_map(|a| a.members.iter()))
        {
            check_name(&obj.name)?;
            n = n
                .saturating_add(obj.defines.len())
                .saturating_add(obj.references.len());
            for s in &obj.defines {
                check_name(&s.name)?;
            }
            for r in &obj.references {
                check_name(r)?;
            }
        }
        for a in &self.archives {
            check_name(&a.name)?;
        }
        for e in &self.entry {
            check_name(e)?;
        }
        if n > MAX_SYMBOLS {
            return Err(format!(
                "manifest exceeds {MAX_SYMBOLS} symbol/reference limit"
            ));
        }
        Ok(())
    }

    pub fn analyze(&self) -> Result<Report, String> {
        self.validate()?;
        let mut included: Vec<(Option<String>, Object)> =
            self.objects.iter().cloned().map(|o| (None, o)).collect();
        let mut extracted = Vec::new();
        let mut required: BTreeSet<String> = self.entry.iter().cloned().collect();
        let mut loaded = BTreeSet::new();
        let defs = definitions(&included);
        for (_, obj) in &included {
            for r in &obj.references {
                if !is_resolved(&defs, r) {
                    required.insert(r.clone());
                }
            }
        }
        // Traditional left-to-right archive scan: each archive is scanned once, members within it
        // are reconsidered until its own unresolved set reaches a fixed point.
        for archive in &self.archives {
            loop {
                let defs = definitions(&included);
                let mut pulled = false;
                for (idx, member) in archive.members.iter().enumerate() {
                    let key = format!("{}::{}#{}", archive.name, member.name, idx);
                    if loaded.contains(&key) {
                        continue;
                    }
                    let available = unresolved(&required, &defs);
                    let reasons: Vec<String> = member
                        .defines
                        .iter()
                        .filter(|s| s.binding != Binding::Local && available.contains(&s.name))
                        .map(|s| s.name.clone())
                        .collect();
                    if reasons.is_empty() {
                        continue;
                    }
                    loaded.insert(key);
                    extracted.push(Extraction {
                        archive: archive.name.clone(),
                        member: member.name.clone(),
                        reason: reasons.clone(),
                    });
                    included.push((Some(archive.name.clone()), member.clone()));
                    for r in &member.references {
                        required.insert(r.clone());
                    }
                    pulled = true;
                }
                if !pulled {
                    break;
                }
            }
        }
        let defs = definitions(&included);
        let symbols: BTreeSet<String> = defs
            .keys()
            .cloned()
            .chain(required.iter().cloned())
            .collect();
        let mut resolutions = Vec::new();
        let mut diagnostics = Vec::new();
        for name in symbols {
            let mut candidates = defs.get(&name).cloned().unwrap_or_default();
            candidates.retain(|d| d.symbol.binding != Binding::Local);
            if candidates.is_empty() {
                if required.contains(&name) {
                    diagnostics.push(Diagnostic {
                        kind: "unresolved".into(),
                        symbol: name.clone(),
                        message: format!("no definition satisfies reference to '{name}'"),
                    });
                }
                continue;
            }
            candidates.sort_by(|a, b| {
                rank(a.symbol.binding)
                    .cmp(&rank(b.symbol.binding))
                    .then(a.owner.cmp(&b.owner))
            });
            let strong: Vec<_> = candidates
                .iter()
                .filter(|d| d.symbol.binding == Binding::Strong)
                .collect();
            if strong.len() > 1 {
                diagnostics.push(Diagnostic {
                    kind: "duplicate_strong".into(),
                    symbol: name.clone(),
                    message: format!(
                        "{} strong definitions: {}",
                        strong.len(),
                        strong
                            .iter()
                            .map(|d| d.owner.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                });
            }
            let chosen = &candidates[0];
            resolutions.push(Resolution {
                symbol: name,
                selected: chosen.owner.clone(),
                binding: chosen.symbol.binding,
                visibility: chosen.symbol.visibility,
                candidates: candidates
                    .iter()
                    .map(|d| format!("{} ({:?})", d.owner, d.symbol.binding).to_lowercase())
                    .collect(),
            });
        }
        Ok(Report {
            extracted,
            resolutions,
            diagnostics,
        })
    }
}
fn check_name(s: &str) -> Result<(), String> {
    if s.is_empty() || s.len() > MAX_NAME_LEN || s.chars().any(char::is_control) {
        Err(format!("invalid or overlong name: {s:?}"))
    } else {
        Ok(())
    }
}
fn rank(b: Binding) -> u8 {
    match b {
        Binding::Strong => 0,
        Binding::Weak => 1,
        Binding::Local => 2,
    }
}
fn definitions(objects: &[(Option<String>, Object)]) -> BTreeMap<String, Vec<Definition>> {
    let mut out = BTreeMap::new();
    for (archive, obj) in objects {
        let owner = archive
            .as_ref()
            .map(|a| format!("{}({})", a, obj.name))
            .unwrap_or_else(|| obj.name.clone());
        for s in &obj.defines {
            out.entry(s.name.clone())
                .or_insert_with(Vec::new)
                .push(Definition {
                    owner: owner.clone(),
                    symbol: s.clone(),
                });
        }
    }
    out
}
fn is_resolved(defs: &BTreeMap<String, Vec<Definition>>, name: &str) -> bool {
    defs.get(name)
        .is_some_and(|ds| ds.iter().any(|d| d.symbol.binding != Binding::Local))
}
fn unresolved(
    required: &BTreeSet<String>,
    defs: &BTreeMap<String, Vec<Definition>>,
) -> BTreeSet<String> {
    required
        .iter()
        .filter(|n| !is_resolved(defs, n))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sym(name: &str, binding: Binding) -> Symbol {
        Symbol {
            name: name.into(),
            binding,
            visibility: Visibility::Default,
        }
    }
    fn obj(name: &str, defines: Vec<Symbol>, references: &[&str]) -> Object {
        Object {
            name: name.into(),
            defines,
            references: references.iter().map(|s| s.to_string()).collect(),
        }
    }
    #[test]
    fn extraction_is_order_sensitive_and_reports_reason() {
        let m = Manifest {
            objects: vec![obj("main.o", vec![sym("main", Binding::Strong)], &["a"])],
            archives: vec![
                Archive {
                    name: "libx.a".into(),
                    members: vec![obj("a.o", vec![sym("a", Binding::Strong)], &["b"])],
                },
                Archive {
                    name: "liby.a".into(),
                    members: vec![obj("b.o", vec![sym("b", Binding::Strong)], &[])],
                },
            ],
            entry: vec!["main".into()],
        };
        let r = m.analyze().unwrap();
        assert_eq!(
            r.extracted
                .iter()
                .map(|e| e.member.as_str())
                .collect::<Vec<_>>(),
            vec!["a.o", "b.o"]
        );
        assert_eq!(r.extracted[0].reason, vec!["a"]);
        assert!(r.diagnostics.is_empty());
        let reverse = Manifest {
            objects: m.objects.clone(),
            archives: vec![m.archives[1].clone(), m.archives[0].clone()],
            entry: m.entry.clone(),
        };
        assert!(reverse
            .analyze()
            .unwrap()
            .diagnostics
            .iter()
            .any(|d| d.kind == "unresolved" && d.symbol == "b"));
    }
    #[test]
    fn strong_wins_weak_and_duplicates_are_diagnosed() {
        let m = Manifest {
            objects: vec![
                obj("w.o", vec![sym("f", Binding::Weak)], &[]),
                obj("s1.o", vec![sym("f", Binding::Strong)], &[]),
                obj("s2.o", vec![sym("f", Binding::Strong)], &[]),
            ],
            archives: vec![],
            entry: vec![],
        };
        let r = m.analyze().unwrap();
        assert_eq!(r.resolutions[0].selected, "s1.o");
        assert!(r.diagnostics.iter().any(|d| d.kind == "duplicate_strong"));
    }
    #[test]
    fn missing_reference_is_reported() {
        let m = Manifest {
            objects: vec![obj(
                "main.o",
                vec![sym("main", Binding::Strong)],
                &["missing"],
            )],
            archives: vec![],
            entry: vec!["main".into()],
        };
        assert!(m
            .analyze()
            .unwrap()
            .diagnostics
            .iter()
            .any(|d| d.kind == "unresolved" && d.symbol == "missing"));
    }
}
