use incremental_sql_lexer::{lex, Dialect, Edit, IncrementalLexer, StreamingLexer, TokenKind};

#[test]
fn preserves_byte_spans_and_reports_incomplete_forms() {
    let input = "SELECT 'é'; /* unfinished";
    let result = lex(input, &Dialect::default());
    let string = result
        .tokens
        .iter()
        .find(|token| token.kind == TokenKind::String)
        .unwrap();
    assert_eq!(&input[string.span.start..string.span.end], "'é'");
    assert_eq!(result.diagnostics.len(), 1);
    assert_eq!(result.tokens.last().unwrap().kind, TokenKind::Incomplete);
}

#[test]
fn dialect_controls_quotes_comments_and_keywords() {
    let mut dialect = Dialect {
        dollar_quotes: false,
        nested_block_comments: true,
        ..Dialect::default()
    };
    dialect.keywords.insert("WIDGET".into());
    let result = lex("widget /* a /* b */ c */ $x", &dialect);
    assert_eq!(result.tokens[0].kind, TokenKind::Keyword);
    assert_eq!(result.tokens[1].kind, TokenKind::Comment);
    assert_eq!(result.tokens[2].kind, TokenKind::Parameter);
}

#[test]
fn seeded_edits_match_full_lex_and_reuse_untouched_suffix() {
    let fixtures = [
        "SELECT a, b FROM t WHERE id = 7; SELECT c FROM u;",
        "-- heading\nINSERT INTO x VALUES ('one', 2); SELECT * FROM y;",
        "SELECT $$body$$ AS value; SELECT z FROM q;",
    ];
    for fixture in fixtures {
        let mut incremental = IncrementalLexer::new(fixture, Dialect::default());
        let at = fixture.find("SELECT").unwrap();
        incremental
            .apply_edit(Edit {
                start: at,
                end: at + 6,
                replacement: "select".into(),
            })
            .unwrap();
        assert_eq!(
            incremental.lexed(),
            &lex(incremental.source(), &Dialect::default())
        );
        assert!(
            incremental.reused_tokens() > 0,
            "expected suffix reuse for {fixture}"
        );

        let source = incremental.source().to_owned();
        let string_start = source.find("$$body$$");
        if let Some(start) = string_start {
            incremental
                .apply_edit(Edit {
                    start: start + 2,
                    end: start + 6,
                    replacement: ";".into(),
                })
                .unwrap();
            assert_eq!(
                incremental.lexed(),
                &lex(incremental.source(), &Dialect::default())
            );
        }
    }
}

#[test]
fn rejects_invalid_utf8_boundaries_without_mutating_document() {
    let mut lexer = IncrementalLexer::new("é", Dialect::default());
    assert!(lexer
        .apply_edit(Edit {
            start: 1,
            end: 2,
            replacement: "x".into()
        })
        .is_err());
    assert_eq!(lexer.source(), "é");
}

#[test]
fn streaming_chunks_preserve_tokens_across_boundaries() {
    let mut stream = StreamingLexer::new(Dialect::default());
    let mut tokens = stream.feed("SELECT 'two ");
    tokens.extend(stream.feed("words' FROM t; "));
    let mut final_chunk = stream.finish().tokens;
    tokens.append(&mut final_chunk);
    assert_eq!(
        tokens,
        lex("SELECT 'two words' FROM t; ", &Dialect::default()).tokens
    );
}
