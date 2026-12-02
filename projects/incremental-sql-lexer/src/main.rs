use incremental_sql_lexer::{lex, Dialect, Edit, IncrementalLexer};
use serde::Deserialize;
use serde_json::json;
use std::io::{self, Read};

#[derive(Deserialize)]
struct Request {
    sql: String,
    #[serde(default)]
    edits: Vec<EditInput>,
}

#[derive(Deserialize)]
struct EditInput {
    start: usize,
    end: usize,
    replacement: String,
}

fn main() {
    let mut input = String::new();
    if let Err(error) = io::stdin().read_to_string(&mut input) {
        eprintln!("{error}");
        std::process::exit(2);
    }
    let output = match serde_json::from_str::<Request>(&input) {
        Ok(request) if request.edits.is_empty() => {
            json!({"tokens": lex(&request.sql, &Dialect::default()).tokens, "diagnostics": lex(&request.sql, &Dialect::default()).diagnostics})
        }
        Ok(request) => {
            let mut lexer = IncrementalLexer::new(request.sql, Dialect::default());
            let mut errors = Vec::new();
            for edit in request.edits {
                if let Err(error) = lexer.apply_edit(Edit {
                    start: edit.start,
                    end: edit.end,
                    replacement: edit.replacement,
                }) {
                    errors.push(error);
                    break;
                }
            }
            if errors.is_empty() {
                json!({"sql": lexer.source(), "tokens": lexer.lexed().tokens, "diagnostics": lexer.lexed().diagnostics, "reused_tokens": lexer.reused_tokens()})
            } else {
                json!({"error": errors[0]})
            }
        }
        Err(error) => json!({"error": format!("invalid request JSON: {error}")}),
    };
    println!("{output}");
}
