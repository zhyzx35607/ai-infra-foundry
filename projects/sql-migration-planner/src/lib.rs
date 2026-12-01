use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Location {
    pub line: usize,
    pub column: usize,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Operation {
    CreateTable {
        table: String,
        columns: Vec<String>,
        references: Vec<String>,
    },
    DropTable {
        table: String,
    },
    AddColumn {
        table: String,
        column: String,
        nullable: bool,
    },
    DropColumn {
        table: String,
        column: String,
    },
    CreateIndex {
        table: String,
        index: String,
        columns: Vec<String>,
    },
    DropIndex {
        index: String,
    },
    AddConstraint {
        table: String,
        name: String,
        references: Vec<String>,
    },
    DropConstraint {
        table: String,
        name: String,
    },
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Statement {
    pub location: Location,
    pub operation: Operation,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: String,
    pub message: String,
    pub location: Location,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Step {
    pub phase: String,
    pub operation: Operation,
    pub lock_risk: String,
    pub reason: String,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Plan {
    pub steps: Vec<Step>,
    pub diagnostics: Vec<Diagnostic>,
}

fn ident(s: &str) -> String {
    s.trim_matches('`').trim_matches('"').to_ascii_lowercase()
}
fn split_csv(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = 0;
    let mut quote = false;
    for (i, c) in s.char_indices() {
        match c {
            '\'' => quote = !quote,
            '(' if !quote => depth += 1,
            ')' if !quote => depth -= 1,
            ',' if !quote && depth == 0 => {
                out.push(s[start..i].trim());
                start = i + 1
            }
            _ => {}
        }
    }
    if start < s.len() {
        out.push(s[start..].trim());
    }
    out
}
fn word<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    s.get(prefix.len()..).filter(|_| {
        s.get(..prefix.len())
            .is_some_and(|p| p.eq_ignore_ascii_case(prefix))
    })
}
fn parse_statement(sql: &str, loc: Location) -> Result<Statement, Diagnostic> {
    let bad = |msg: String| Diagnostic {
        code: "unsupported_syntax".into(),
        message: msg,
        location: loc.clone(),
    };
    let s = sql.trim().trim_end_matches(';').trim();
    let upper = s.to_ascii_uppercase();
    if let Some(rest) = word(s, "CREATE TABLE ") {
        let open = rest
            .find('(')
            .ok_or_else(|| bad("CREATE TABLE requires a column list".into()))?;
        if !rest.ends_with(')') {
            return Err(bad("malformed CREATE TABLE column list".into()));
        }
        let table = ident(rest[..open].trim());
        let mut columns = Vec::new();
        let mut refs = Vec::new();
        for item in split_csv(&rest[open + 1..rest.len() - 1]) {
            let u = item.to_ascii_uppercase();
            if u.starts_with("CONSTRAINT ") || u.starts_with("FOREIGN KEY") {
                if let Some(r) = u.find("REFERENCES ") {
                    let target = item[r + 11..]
                        .split(|c: char| c == '(' || c.is_whitespace())
                        .next()
                        .unwrap_or("");
                    if !target.is_empty() {
                        refs.push(ident(target));
                    }
                }
            } else if u.starts_with("PRIMARY KEY")
                || u.starts_with("UNIQUE ")
                || u.starts_with("CHECK ")
            {
                continue;
            } else {
                let name = item.split_whitespace().next().unwrap_or("");
                if name.is_empty() {
                    return Err(bad("empty column definition".into()));
                }
                columns.push(ident(name));
                if let Some(r) = u.find("REFERENCES ") {
                    let target = item[r + 11..]
                        .split(|c: char| c == '(' || c.is_whitespace())
                        .next()
                        .unwrap_or("");
                    if !target.is_empty() {
                        refs.push(ident(target));
                    }
                }
            }
        }
        if table.is_empty() || columns.is_empty() {
            return Err(bad("table and at least one column are required".into()));
        }
        return Ok(Statement {
            location: loc,
            operation: Operation::CreateTable {
                table,
                columns,
                references: refs,
            },
        });
    }
    if let Some(rest) = word(s, "DROP TABLE ") {
        return Ok(Statement {
            location: loc,
            operation: Operation::DropTable {
                table: ident(
                    rest.split_whitespace()
                        .next()
                        .unwrap_or("")
                        .trim_end_matches(';'),
                ),
            },
        });
    }
    if let Some(rest) = word(s, "ALTER TABLE ") {
        let mut parts = rest.splitn(2, char::is_whitespace);
        let table = ident(parts.next().unwrap_or(""));
        let action = parts.next().unwrap_or("").trim();
        if let Some(a) = word(action, "ADD COLUMN ") {
            let col = a.split_whitespace().next().unwrap_or("");
            if col.is_empty() {
                return Err(bad("ADD COLUMN requires a name".into()));
            }
            return Ok(Statement {
                location: loc,
                operation: Operation::AddColumn {
                    table,
                    column: ident(col),
                    nullable: !a.to_ascii_uppercase().contains("NOT NULL"),
                },
            });
        }
        if let Some(a) = word(action, "DROP COLUMN ") {
            return Ok(Statement {
                location: loc,
                operation: Operation::DropColumn {
                    table,
                    column: ident(a.split_whitespace().next().unwrap_or("")),
                },
            });
        }
        if let Some(a) = word(action, "DROP CONSTRAINT ") {
            return Ok(Statement {
                location: loc,
                operation: Operation::DropConstraint {
                    table,
                    name: ident(a.split_whitespace().next().unwrap_or("")),
                },
            });
        }
        if let Some(a) = word(action, "ADD CONSTRAINT ") {
            let mut p = a.splitn(2, char::is_whitespace);
            let name = ident(p.next().unwrap_or(""));
            let def = p.next().unwrap_or("");
            let u = def.to_ascii_uppercase();
            let mut refs = Vec::new();
            if let Some(i) = u.find("REFERENCES ") {
                let target = def[i + 11..]
                    .split(|c: char| c == '(' || c.is_whitespace())
                    .next()
                    .unwrap_or("");
                if !target.is_empty() {
                    refs.push(ident(target));
                }
            }
            if name.is_empty() {
                return Err(bad("ADD CONSTRAINT requires a name".into()));
            }
            return Ok(Statement {
                location: loc,
                operation: Operation::AddConstraint {
                    table,
                    name,
                    references: refs,
                },
            });
        }
        return Err(bad(format!("unsupported ALTER TABLE operation: {action}")));
    }
    if let Some(rest) = word(s, "CREATE INDEX ") {
        let ix = rest
            .find(" ON ")
            .or_else(|| rest.to_ascii_uppercase().find(" ON "))
            .ok_or_else(|| bad("CREATE INDEX requires ON".into()))?;
        let index = ident(rest[..ix].trim());
        let tail = rest[ix + 4..].trim();
        let open = tail
            .find('(')
            .ok_or_else(|| bad("CREATE INDEX requires columns".into()))?;
        let table = ident(tail[..open].trim());
        if !tail.ends_with(')') {
            return Err(bad("malformed index columns".into()));
        }
        let columns = split_csv(&tail[open + 1..tail.len() - 1])
            .into_iter()
            .map(ident)
            .collect();
        return Ok(Statement {
            location: loc,
            operation: Operation::CreateIndex {
                table,
                index,
                columns,
            },
        });
    }
    if let Some(rest) = word(s, "DROP INDEX ") {
        return Ok(Statement {
            location: loc,
            operation: Operation::DropIndex {
                index: ident(rest.split_whitespace().next().unwrap_or("")),
            },
        });
    }
    Err(bad(format!(
        "unsupported statement: {}",
        upper.chars().take(80).collect::<String>()
    )))
}

pub fn parse(sql: &str) -> Result<Vec<Statement>, Vec<Diagnostic>> {
    let mut statements = Vec::new();
    let mut diagnostics = Vec::new();
    let mut buf = String::new();
    let mut start = Location { line: 1, column: 1 };
    let mut line = 1;
    let mut col = 1;
    let mut quote = false;
    for ch in sql.chars() {
        if buf.trim().is_empty() && !ch.is_whitespace() {
            start = Location { line, column: col };
        }
        if ch == '\'' {
            quote = !quote;
        }
        if ch == ';' && !quote {
            if !buf.trim().is_empty() {
                match parse_statement(&buf, start.clone()) {
                    Ok(s) => statements.push(s),
                    Err(e) => diagnostics.push(e),
                }
            }
            buf.clear();
        } else {
            buf.push(ch);
        }
        if ch == '\n' {
            line += 1;
            col = 1
        } else {
            col += 1;
        }
    }
    if !buf.trim().is_empty() {
        match parse_statement(&buf, start) {
            Ok(s) => statements.push(s),
            Err(e) => diagnostics.push(e),
        }
    }
    if diagnostics.is_empty() {
        Ok(statements)
    } else {
        Err(diagnostics)
    }
}

pub fn plan(statements: &[Statement]) -> Plan {
    let mut diagnostics = Vec::new();
    let mut tables: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut refs: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut indexes: BTreeMap<String, (String, Vec<String>)> = BTreeMap::new();
    let mut constraints: BTreeSet<(String, String)> = BTreeSet::new();
    let mut steps = Vec::new();
    for st in statements {
        let loc = st.location.clone();
        let mut push_diag = |code: &str, msg: String| {
            diagnostics.push(Diagnostic {
                code: code.into(),
                message: msg,
                location: loc.clone(),
            })
        };
        match &st.operation {
            Operation::CreateTable {
                table,
                columns,
                references: r,
            } => {
                if tables.contains_key(table) {
                    push_diag(
                        "conflicting_operation",
                        format!("table {table} is created more than once"),
                    );
                    continue;
                }
                tables.insert(table.clone(), columns.iter().cloned().collect());
                refs.insert(table.clone(), r.iter().cloned().collect());
                steps.push(step(
                    "expand",
                    st.operation.clone(),
                    "short",
                    "Creates the table before dependent objects are introduced.",
                ));
            }
            Operation::DropTable { table } => {
                if let Some(users) = refs
                    .iter()
                    .filter(|(_, v)| v.contains(table))
                    .map(|(k, _)| k.clone())
                    .collect::<Vec<_>>()
                    .first()
                {
                    push_diag(
                        "destructive_dependency",
                        format!("cannot drop {table}; referenced by {users}"),
                    );
                    continue;
                }
                if tables.remove(table).is_none() {
                    push_diag("missing_reference", format!("table {table} does not exist"));
                    continue;
                }
                steps.push(step(
                    "contract",
                    st.operation.clone(),
                    "long",
                    "Dropping a table requires exclusive metadata access and removes its data.",
                ));
            }
            Operation::AddColumn {
                table,
                column,
                nullable,
            } => match tables.get_mut(table) {
                None => push_diag("missing_reference", format!("table {table} does not exist")),
                Some(cols) => {
                    if !cols.insert(column.clone()) {
                        push_diag(
                            "conflicting_operation",
                            format!("column {table}.{column} already exists"),
                        );
                        continue;
                    }
                    let phase = if *nullable { "expand" } else { "backfill" };
                    steps.push(step(phase,st.operation.clone(),if *nullable{"short"}else{"long"},if *nullable{"Nullable column addition is typically metadata-only."}else{"Adding a required column may scan or rewrite existing rows and needs a backfill/default strategy."}));
                }
            },
            Operation::DropColumn { table, column } => {
                if let Some(users) = indexes
                    .iter()
                    .filter(|(_, (t, cs))| t == table && cs.contains(column))
                    .map(|(n, _)| n.clone())
                    .collect::<Vec<_>>()
                    .first()
                {
                    push_diag(
                        "destructive_dependency",
                        format!("cannot drop {table}.{column}; used by index {users}"),
                    );
                    continue;
                }
                match tables.get_mut(table) {
                    None => push_diag("missing_reference", format!("table {table} does not exist")),
                    Some(cols) => {
                        if !cols.remove(column) {
                            push_diag(
                                "missing_reference",
                                format!("column {table}.{column} does not exist"),
                            );
                            continue;
                        }
                        steps.push(step(
                            "contract",
                            st.operation.clone(),
                            "long",
                            "Dropping a column is destructive and may require a table rewrite.",
                        ));
                    }
                }
            }
            Operation::CreateIndex {
                table,
                index,
                columns,
            } => {
                if indexes.contains_key(index) {
                    push_diag(
                        "conflicting_operation",
                        format!("index {index} already exists"),
                    );
                    continue;
                }
                match tables.get(table) {
                    None => push_diag("missing_reference", format!("table {table} does not exist")),
                    Some(cols) if columns.iter().any(|c| !cols.contains(c)) => push_diag(
                        "missing_reference",
                        format!("index {index} references a missing column"),
                    ),
                    Some(_) => {
                        indexes.insert(index.clone(), (table.clone(), columns.clone()));
                        steps.push(step("expand",st.operation.clone(),"long","Index creation can scan the table and consume substantial I/O; use an online form where supported."));
                    }
                }
            }
            Operation::DropIndex { index } => {
                if indexes.remove(index).is_none() {
                    push_diag("missing_reference", format!("index {index} does not exist"))
                } else {
                    steps.push(step(
                        "contract",
                        st.operation.clone(),
                        "short",
                        "Index removal takes a brief metadata lock.",
                    ))
                }
            }
            Operation::AddConstraint {
                table,
                name,
                references: r,
            } => {
                if !tables.contains_key(table) {
                    push_diag("missing_reference", format!("table {table} does not exist"));
                    continue;
                }
                if constraints.contains(&(table.clone(), name.clone())) {
                    push_diag(
                        "conflicting_operation",
                        format!("constraint {table}.{name} already exists"),
                    );
                    continue;
                }
                constraints.insert((table.clone(), name.clone()));
                refs.entry(table.clone())
                    .or_default()
                    .extend(r.iter().cloned());
                steps.push(step(
                    "expand",
                    st.operation.clone(),
                    "long",
                    "Constraint validation may scan existing rows and hold locks.",
                ));
            }
            Operation::DropConstraint { table, name } => {
                if !constraints.remove(&(table.clone(), name.clone())) {
                    push_diag(
                        "missing_reference",
                        format!("constraint {table}.{name} does not exist"),
                    )
                } else {
                    steps.push(step(
                        "contract",
                        st.operation.clone(),
                        "short",
                        "Constraint removal changes compatibility and takes a metadata lock.",
                    ))
                }
            }
        }
    }
    let graph: BTreeMap<_, _> = refs
        .iter()
        .map(|(t, rs)| {
            (
                t.clone(),
                rs.iter()
                    .filter(|r| refs.contains_key(*r))
                    .cloned()
                    .collect::<Vec<_>>(),
            )
        })
        .collect();
    if cycle(&graph) {
        diagnostics.push(Diagnostic {
            code: "dependency_cycle".into(),
            message: "foreign-key dependency cycle detected".into(),
            location: Location { line: 1, column: 1 },
        });
    }
    for (table, rs) in &refs {
        for r in rs {
            if !tables.contains_key(r) {
                diagnostics.push(Diagnostic {
                    code: "missing_reference".into(),
                    message: format!("table {table} references missing table {r}"),
                    location: Location { line: 1, column: 1 },
                });
            }
        }
    }
    if !cycle(&graph) {
        order_table_creations(&mut steps, &graph);
    }
    Plan { steps, diagnostics }
}

fn order_table_creations(steps: &mut [Step], graph: &BTreeMap<String, Vec<String>>) {
    let create_indices: Vec<_> = steps
        .iter()
        .enumerate()
        .filter_map(|(i, step)| {
            matches!(step.operation, Operation::CreateTable { .. }).then_some(i)
        })
        .collect();
    let create_order: BTreeMap<_, _> = create_indices
        .iter()
        .enumerate()
        .filter_map(|(order, &index)| match &steps[index].operation {
            Operation::CreateTable { table, .. } => Some((table.clone(), order)),
            _ => None,
        })
        .collect();
    let mut indegree = vec![0; create_indices.len()];
    let mut dependents = vec![Vec::new(); create_indices.len()];
    for (table, dependencies) in graph {
        let Some(&table_order) = create_order.get(table) else {
            continue;
        };
        for dependency in dependencies {
            if let Some(&dependency_order) = create_order.get(dependency) {
                indegree[table_order] += 1;
                dependents[dependency_order].push(table_order);
            }
        }
    }

    let mut ready: BTreeSet<_> = indegree
        .iter()
        .enumerate()
        .filter_map(|(order, &degree)| (degree == 0).then_some(order))
        .collect();
    let mut ordered = Vec::with_capacity(create_indices.len());
    while let Some(order) = ready.pop_first() {
        ordered.push(create_indices[order]);
        for &dependent in &dependents[order] {
            indegree[dependent] -= 1;
            if indegree[dependent] == 0 {
                ready.insert(dependent);
            }
        }
    }

    let create_steps: Vec<_> = ordered
        .into_iter()
        .map(|order| steps[create_indices[order]].clone())
        .collect();
    for (&index, step) in create_indices.iter().zip(create_steps) {
        steps[index] = step;
    }
}
fn cycle(g: &BTreeMap<String, Vec<String>>) -> bool {
    fn visit(
        n: &str,
        g: &BTreeMap<String, Vec<String>>,
        gray: &mut BTreeSet<String>,
        black: &mut BTreeSet<String>,
    ) -> bool {
        if gray.contains(n) {
            return true;
        }
        if black.contains(n) {
            return false;
        }
        gray.insert(n.into());
        if let Some(ns) = g.get(n) {
            for x in ns {
                if visit(x, g, gray, black) {
                    return true;
                }
            }
        }
        gray.remove(n);
        black.insert(n.into());
        false
    }
    let (mut gray, mut black) = (BTreeSet::new(), BTreeSet::new());
    g.keys().any(|n| visit(n, g, &mut gray, &mut black))
}
fn step(phase: &str, operation: Operation, lock_risk: &str, reason: &str) -> Step {
    Step {
        phase: phase.into(),
        operation,
        lock_risk: lock_risk.into(),
        reason: reason.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_and_orders_safe_expansion() {
        let s = parse("CREATE TABLE users (id INT);\nALTER TABLE users ADD COLUMN email TEXT;")
            .unwrap();
        let p = plan(&s);
        assert!(p.diagnostics.is_empty());
        assert_eq!(
            p.steps.iter().map(|s| s.phase.as_str()).collect::<Vec<_>>(),
            vec!["expand", "expand"]
        );
    }
    #[test]
    fn rejects_cycle_and_dependent_drop() {
        let s=parse("CREATE TABLE a (id INT, b_id INT REFERENCES b(id)); CREATE TABLE b (id INT, a_id INT REFERENCES a(id)); DROP TABLE a;").unwrap();
        let p = plan(&s);
        assert!(p.diagnostics.iter().any(|d| d.code == "dependency_cycle"));
        assert!(p
            .diagnostics
            .iter()
            .any(|d| d.code == "destructive_dependency"));
    }
    #[test]
    fn rejects_unknown_syntax() {
        assert!(parse("TRUNCATE TABLE users;")
            .unwrap_err()
            .iter()
            .any(|d| d.code == "unsupported_syntax"));
    }
}
