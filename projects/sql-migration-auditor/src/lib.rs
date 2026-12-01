#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: &'static str,
    pub severity: &'static str,
    pub lock_impact: &'static str,
    pub table_rewrite: &'static str,
    pub reversibility: &'static str,
    pub file: String,
    pub line: usize,
    pub column: usize,
    pub statement: String,
    pub message: String,
    pub rationale: String,
    pub assumptions: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    Postgres,
    Mysql,
}

pub fn analyze(
    source: &str,
    file: &str,
    dialect: Dialect,
    large_table_rows: u64,
) -> Vec<Diagnostic> {
    let mut results = Vec::new();
    for (offset, statement) in statements(source) {
        let trimmed = statement.trim();
        if trimmed.is_empty() {
            continue;
        }
        let classified = without_leading_comments(trimmed);
        let upper = classified.to_ascii_uppercase();
        let sql_offset = source[offset..].find(classified).map_or(
            offset + statement.len() - statement.trim_start().len(),
            |index| offset + index,
        );
        let (line, column) = location(source, sql_offset);
        let table = object_after(trimmed, "TABLE").unwrap_or_else(|| "unknown table".into());
        let mut emit = |code: &'static str,
                        severity: &'static str,
                        message: &str,
                        rationale: String,
                        assumptions: Vec<String>| {
            results.push(Diagnostic {
                code,
                severity,
                lock_impact: match code {
                    "SQLMA001" | "SQLMA002" => "strong",
                    "SQLMA004" => "validation-scan",
                    "SQLMA003" => "exclusive",
                    _ => "unknown",
                },
                table_rewrite: match code {
                    "SQLMA001" | "SQLMA002" => "likely-or-possible",
                    "SQLMA004" => "no",
                    _ => "unknown",
                },
                reversibility: match code {
                    "SQLMA003" => "destructive",
                    "SQLMA900" => "unknown",
                    _ => "conditional",
                },
                file: file.into(),
                line,
                column,
                statement: trimmed.into(),
                message: message.to_owned(),
                rationale,
                assumptions,
            })
        };
        if upper.contains("ADD COLUMN") && upper.contains("NOT NULL") && !upper.contains("DEFAULT")
        {
            emit("SQLMA001", "high", "Adding a NOT NULL column without a default may fail on existing rows or require a table rewrite.", format!("Existing rows in {table} have no value for the new column."), vec!["Table contains existing rows".into()]);
        }
        if upper.starts_with("ALTER TABLE")
            && (upper.contains(" TYPE ") || upper.contains(" TYPE\n"))
        {
            emit(
                "SQLMA002",
                "high",
                "Changing a column type can rewrite the table and hold strong locks.",
                "Type conversion work may scale with table size.".into(),
                vec![
                    format!("Table has {large_table_rows} rows"),
                    format!(
                        "{} uses dialect-specific locking semantics",
                        dialect_name(dialect)
                    ),
                ],
            );
        }
        if upper.contains("DROP TABLE")
            || upper.contains("DROP COLUMN")
            || upper.contains("TRUNCATE TABLE")
        {
            emit(
                "SQLMA003",
                "critical",
                "Destructive schema operation removes table data or structure.",
                "The operation may irreversibly remove production data.".into(),
                vec!["Rollback requires backup or a compensating migration".into()],
            );
        }
        if upper.contains("ADD CONSTRAINT")
            && upper.contains("FOREIGN KEY")
            && !upper.contains("NOT VALID")
            && !upper.contains("NOT ENFORCED")
        {
            emit(
                "SQLMA004",
                "medium",
                "Foreign-key validation may scan the referencing table and acquire locks.",
                "Constraint validation work can delay concurrent writes.".into(),
                vec![
                    format!("Table has {large_table_rows} rows"),
                    "No supporting-index metadata is available".into(),
                ],
            );
        }
        let recognized = upper.starts_with("CREATE TABLE")
            || upper.starts_with("ALTER TABLE")
            || upper.starts_with("DROP TABLE")
            || upper.starts_with("TRUNCATE TABLE")
            || upper.starts_with("CREATE INDEX")
            || upper.starts_with("DROP INDEX");
        if !recognized {
            emit(
                "SQLMA900",
                "info",
                "Statement is outside the documented DDL subset and was not analyzed.",
                "Risk classification is unavailable for unsupported syntax.".into(),
                vec!["No SQL execution was performed".into()],
            );
        }
    }
    results
}

fn dialect_name(d: Dialect) -> &'static str {
    match d {
        Dialect::Postgres => "PostgreSQL",
        Dialect::Mysql => "MySQL",
    }
}

fn without_leading_comments(mut sql: &str) -> &str {
    loop {
        sql = sql.trim_start();
        if let Some(rest) = sql.strip_prefix("--") {
            sql = rest.split_once('\n').map_or("", |(_, tail)| tail);
        } else if let Some(rest) = sql.strip_prefix("/*") {
            sql = rest.split_once("*/").map_or("", |(_, tail)| tail);
        } else {
            return sql;
        }
    }
}

fn location(source: &str, offset: usize) -> (usize, usize) {
    let prefix = &source[..offset.min(source.len())];
    let line = prefix.bytes().filter(|b| *b == b'\n').count() + 1;
    let column = prefix.rsplit('\n').next().unwrap_or("").chars().count() + 1;
    (line, column)
}

fn statements(sql: &str) -> Vec<(usize, &str)> {
    let bytes = sql.as_bytes();
    let (mut start, mut i, mut quote, mut line_comment, mut block_depth) =
        (0, 0, 0u8, false, 0usize);
    let mut found = Vec::new();
    while i < bytes.len() {
        if line_comment {
            if bytes[i] == b'\n' {
                line_comment = false;
            }
            i += 1;
            continue;
        }
        if block_depth > 0 {
            if bytes.get(i..i + 2) == Some(b"/*") {
                block_depth += 1;
                i += 2;
            } else if bytes.get(i..i + 2) == Some(b"*/") {
                block_depth -= 1;
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        if quote != 0 {
            if bytes[i] == quote {
                if bytes.get(i + 1) == Some(&quote) {
                    i += 2;
                    continue;
                }
                quote = 0;
            } else if bytes[i] == b'\\' && quote == b'\'' {
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        if bytes.get(i..i + 2) == Some(b"--") {
            line_comment = true;
            i += 2;
            continue;
        }
        if bytes.get(i..i + 2) == Some(b"/*") {
            block_depth = 1;
            i += 2;
            continue;
        }
        match bytes[i] {
            b'\'' | b'"' | b'`' => quote = bytes[i],
            b';' => {
                found.push((start, &sql[start..i]));
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    if start < sql.len() {
        found.push((start, &sql[start..]));
    }
    found
}

fn object_after(input: &str, keyword: &str) -> Option<String> {
    let upper = input.to_ascii_uppercase();
    let position = upper.find(keyword)? + keyword.len();
    let tail = input[position..].trim_start();
    let tail = tail
        .strip_prefix("IF EXISTS ")
        .or_else(|| tail.strip_prefix("IF NOT EXISTS "))
        .unwrap_or(tail);
    let name: String = tail
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '.' || *c == '"' || *c == '`')
        .collect();
    (!name.is_empty()).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn detects_risk_and_keeps_source_locations_with_quoted_semicolons() {
        let sql = "-- migration\nALTER TABLE accounts ADD COLUMN active boolean NOT NULL;\nALTER TABLE accounts ALTER COLUMN age TYPE bigint USING age::bigint;\nSELECT 'x;y';";
        let ds = analyze(sql, "risk.sql", Dialect::Postgres, 2_000_000);
        assert_eq!(
            ds.iter().map(|d| d.code).collect::<Vec<_>>(),
            ["SQLMA001", "SQLMA002", "SQLMA900"]
        );
        assert_eq!((ds[0].line, ds[0].column), (2, 1));
        assert_eq!(ds[2].line, 4);
    }
    #[test]
    fn classifies_destructive_and_constraints() {
        let ds = analyze("ALTER TABLE orders ADD CONSTRAINT fk FOREIGN KEY (user_id) REFERENCES users(id); DROP TABLE old;", "x", Dialect::Mysql, 10);
        assert_eq!(
            ds.iter().map(|d| d.code).collect::<Vec<_>>(),
            ["SQLMA004", "SQLMA003"]
        );
    }
}
