use quote::ToTokens;
use serde::Serialize;
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};
use syn::{spanned::Spanned, visit::Visit, Expr, ExprCall, ExprMethodCall, File, ItemFn, Pat};

#[derive(Debug, Serialize, Clone)]
pub struct Finding {
    pub path: String,
    pub rule: &'static str,
    pub certainty: &'static str,
    pub message: String,
    pub line: usize,
    pub column: usize,
    pub evidence: Vec<String>,
}

#[derive(Debug, Serialize, Clone)]
pub struct Diagnostic {
    pub path: String,
    pub line: usize,
    pub message: String,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub findings: Vec<Finding>,
    pub diagnostics: Vec<Diagnostic>,
    pub files_scanned: usize,
}

#[derive(Clone)]
struct Channel {
    label: String,
    unbounded: bool,
    line: usize,
    senders: BTreeSet<String>,
    receivers: BTreeSet<String>,
    sends: Vec<(usize, String, bool)>,
    receives: Vec<usize>,
}

struct Analyzer {
    path: String,
    findings: Vec<Finding>,
    diagnostics: Vec<Diagnostic>,
    channels: Vec<Channel>,
}

impl Analyzer {
    fn location(span: proc_macro2::Span) -> (usize, usize) {
        let position = span.start();
        (position.line, position.column + 1)
    }

    fn diagnostic(&mut self, span: proc_macro2::Span, message: impl Into<String>) {
        let (line, _) = Self::location(span);
        self.diagnostics.push(Diagnostic {
            path: self.path.clone(),
            line,
            message: message.into(),
        });
    }

    fn finish(&mut self) {
        for channel in &self.channels {
            if channel.unbounded {
                self.findings.push(Finding {
                    path: self.path.clone(),
                    rule: "unbounded-channel",
                    certainty: "proven",
                    message: format!("channel `{}` has no capacity bound", channel.label),
                    line: channel.line,
                    column: 1,
                    evidence: vec![
                        format!("constructor at line {}", channel.line),
                        format!(
                            "{} sender handle(s), {} receiver handle(s), {} send site(s), {} receive site(s)",
                            channel.senders.len(),
                            channel.receivers.len(),
                            channel.sends.len(),
                            channel.receives.len()
                        ),
                    ],
                });
                if channel.sends.iter().any(|(_, _, in_loop)| *in_loop) {
                    self.findings.push(Finding {
                        path: self.path.clone(),
                        rule: "unbounded-producer-loop",
                        certainty: "evidence",
                        message: format!(
                            "unbounded channel `{}` has a send in a loop",
                            channel.label
                        ),
                        line: channel.line,
                        column: 1,
                        evidence: vec!["tracked send site is inside repeated flow".into()],
                    });
                }
            }

            for (line, kind, visibly_handled) in &channel.sends {
                if kind == "send" && !visibly_handled {
                    self.findings.push(Finding {
                        path: self.path.clone(),
                        rule: "ignored-send-result",
                        certainty: "evidence",
                        message: format!(
                            "send result on `{}` is not visibly handled",
                            channel.label
                        ),
                        line: *line,
                        column: 1,
                        evidence: vec![format!(
                            "tracked sender handle; channel created at line {}",
                            channel.line
                        )],
                    });
                }
            }
        }
    }

    fn scan_file(&mut self, file: &File) {
        FlowVisitor {
            analyzer: self,
            loop_depth: 0,
        }
        .visit_file(file);
    }
}

struct FlowVisitor<'a> {
    analyzer: &'a mut Analyzer,
    loop_depth: usize,
}

impl<'ast> Visit<'ast> for FlowVisitor<'_> {
    fn visit_local(&mut self, node: &'ast syn::Local) {
        if let Some(initializer) = &node.init {
            if let Expr::Call(call) = &*initializer.expr {
                let name = expr_name(&call.func);
                let lower_name = name.to_ascii_lowercase();
                let recognized_library = ["mpsc", "broadcast", "oneshot", "flume", "async_channel"]
                    .iter()
                    .any(|library| lower_name.contains(library));
                if lower_name.contains("channel") && recognized_library {
                    let (line, _) = Analyzer::location(call.span());
                    let mut channel = Channel {
                        label: format!("channel@{line}"),
                        unbounded: lower_name.contains("unbounded"),
                        line,
                        senders: BTreeSet::new(),
                        receivers: BTreeSet::new(),
                        sends: Vec::new(),
                        receives: Vec::new(),
                    };
                    if let Pat::Tuple(tuple) = &node.pat {
                        for (index, pattern) in tuple.elems.iter().enumerate() {
                            if let Pat::Ident(binding) = pattern {
                                if index == 0 {
                                    channel.senders.insert(binding.ident.to_string());
                                } else {
                                    channel.receivers.insert(binding.ident.to_string());
                                }
                            }
                        }
                    }
                    self.analyzer.channels.push(channel);
                }
            } else if let Pat::Ident(binding) = &node.pat {
                let name = expr_name(&initializer.expr);
                if let Some(base) = name.strip_suffix(".clone()") {
                    for channel in &mut self.analyzer.channels {
                        if channel.senders.contains(base) {
                            channel.senders.insert(binding.ident.to_string());
                        }
                        if channel.receivers.contains(base) {
                            channel.receivers.insert(binding.ident.to_string());
                        }
                    }
                }
            }
        }
        syn::visit::visit_local(self, node);
    }

    fn visit_item_fn(&mut self, node: &'ast ItemFn) {
        syn::visit::visit_item_fn(self, node);
    }

    fn visit_expr_while(&mut self, node: &'ast syn::ExprWhile) {
        self.loop_depth += 1;
        syn::visit::visit_expr_while(self, node);
        self.loop_depth -= 1;
    }

    fn visit_expr_for_loop(&mut self, node: &'ast syn::ExprForLoop) {
        self.loop_depth += 1;
        syn::visit::visit_expr_for_loop(self, node);
        self.loop_depth -= 1;
    }

    fn visit_expr_loop(&mut self, node: &'ast syn::ExprLoop) {
        self.analyzer.diagnostic(
            node.span(),
            "loop contains queue/task activity; repeated-flow analysis is conservative",
        );
        self.loop_depth += 1;
        syn::visit::visit_expr_loop(self, node);
        self.loop_depth -= 1;
    }

    fn visit_expr_call(&mut self, node: &'ast ExprCall) {
        let name = expr_name(&node.func);
        if name.ends_with("spawn") || name.ends_with("spawn_local") {
            self.analyzer.diagnostic(
                node.span(),
                "spawned task capture and completion flow are unsupported",
            );
        }
        syn::visit::visit_expr_call(self, node);
    }

    fn visit_expr_method_call(&mut self, node: &'ast ExprMethodCall) {
        let method = node.method.to_string();
        let receiver = node.receiver.to_token_stream().to_string();
        let (line, _) = Analyzer::location(node.span());
        if matches!(method.as_str(), "send" | "try_send" | "blocking_send") {
            if let Some(channel) = self.analyzer.channels.iter_mut().find(|channel| {
                channel.senders.iter().any(|sender| {
                    receiver == *sender || receiver.starts_with(&format!("{sender}."))
                })
            }) {
                channel.sends.push((
                    line,
                    method.clone(),
                    method != "send" || self.loop_depth > 0,
                ));
            }
        }
        if matches!(method.as_str(), "recv" | "try_recv" | "recv_many") {
            if let Some(channel) = self.analyzer.channels.iter_mut().find(|channel| {
                channel.receivers.iter().any(|receiver_name| {
                    receiver == *receiver_name || receiver.starts_with(&format!("{receiver_name}."))
                })
            }) {
                channel.receives.push(line);
            }
        }
        syn::visit::visit_expr_method_call(self, node);
    }

    fn visit_expr_await(&mut self, node: &'ast syn::ExprAwait) {
        self.visit_expr(&node.base);
    }

    fn visit_stmt_macro(&mut self, node: &'ast syn::StmtMacro) {
        self.analyzer.diagnostic(
            node.span(),
            "macro body is opaque; queue/task flow is not analyzed",
        );
    }

    fn visit_expr_macro(&mut self, node: &'ast syn::ExprMacro) {
        self.analyzer.diagnostic(
            node.span(),
            "macro body is opaque; queue/task flow is not analyzed",
        );
    }
}

fn expr_name(expression: &Expr) -> String {
    match expression {
        Expr::Path(path) => path
            .path
            .segments
            .iter()
            .map(|segment| segment.ident.to_string())
            .collect::<Vec<_>>()
            .join("::"),
        Expr::Field(field) => format!(
            "{}.{}",
            expr_name(&field.base),
            field.member.to_token_stream()
        ),
        Expr::Reference(reference) => expr_name(&reference.expr),
        Expr::Paren(paren) => expr_name(&paren.expr),
        _ => expression.to_token_stream().to_string(),
    }
}

fn scan_path(path: &Path, root: &Path, report: &mut Report, max_files: usize) {
    if report.files_scanned >= max_files {
        return;
    }
    let relative = if path == root {
        path.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    } else {
        path.strip_prefix(root)
            .unwrap_or(path)
            .display()
            .to_string()
    };
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) => {
            report.diagnostics.push(Diagnostic {
                path: relative,
                line: 1,
                message: format!("cannot read path: {error}"),
            });
            return;
        }
    };
    if metadata.is_dir() {
        let mut entries = match fs::read_dir(path) {
            Ok(entries) => entries
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .collect::<Vec<_>>(),
            Err(error) => {
                report.diagnostics.push(Diagnostic {
                    path: relative,
                    line: 1,
                    message: format!("cannot scan directory: {error}"),
                });
                return;
            }
        };
        entries.sort();
        for entry in entries {
            if entry
                .file_name()
                .is_some_and(|name| name == "target" || name == ".git")
            {
                continue;
            }
            scan_path(&entry, root, report, max_files);
        }
        return;
    }
    if path.extension().is_none_or(|extension| extension != "rs") {
        return;
    }
    let source = match fs::read_to_string(path) {
        Ok(source) => source,
        Err(error) => {
            report.diagnostics.push(Diagnostic {
                path: relative,
                line: 1,
                message: format!("cannot read Rust source: {error}"),
            });
            return;
        }
    };
    report.files_scanned += 1;
    match syn::parse_file(&source) {
        Ok(file) => {
            let mut analyzer = Analyzer {
                path: relative,
                findings: Vec::new(),
                diagnostics: Vec::new(),
                channels: Vec::new(),
            };
            analyzer.scan_file(&file);
            analyzer.finish();
            report.findings.extend(analyzer.findings);
            report.diagnostics.extend(analyzer.diagnostics);
        }
        Err(error) => report.diagnostics.push(Diagnostic {
            path: relative,
            line: 1,
            message: format!("Rust syntax unsupported: {error}"),
        }),
    }
}

/// Analyze a Rust source file or directory, scanning at most `max_files` Rust files.
pub fn analyze_path(path: &Path, max_files: usize) -> Report {
    let mut report = Report {
        findings: Vec::new(),
        diagnostics: Vec::new(),
        files_scanned: 0,
    };
    scan_path(path, path, &mut report, max_files);
    report.findings.sort_by(|left, right| {
        (&left.path, left.line, left.column, left.rule, &left.message).cmp(&(
            &right.path,
            right.line,
            right.column,
            right.rule,
            &right.message,
        ))
    });
    report.diagnostics.sort_by(|left, right| {
        (&left.path, left.line, &left.message).cmp(&(&right.path, right.line, &right.message))
    });
    report
}

/// Analyze a Rust source file or directory using the default limit of 1,000 files.
pub fn analyze(path: &Path) -> Report {
    analyze_path(path, 1000)
}

/// Convert a path-like value to a path and analyze it with the default limit.
pub fn analyze_path_str(path: impl Into<PathBuf>) -> Report {
    analyze(&path.into())
}
