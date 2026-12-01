use anyhow::Result;
use clap::{Parser, Subcommand};
use codesearch_rs::{index_path, parse_query, Index};
use std::{fs, path::PathBuf, thread, time::Duration};

#[derive(Parser)]
#[command(
    name = "codesearch",
    about = "Incremental trigram-indexed source search"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    Index {
        #[arg(default_value = ".")]
        root: PathBuf,
    },
    Query {
        query: String,
        #[arg(short, long, default_value_t = 20)]
        limit: usize,
        #[arg(default_value = ".")]
        root: PathBuf,
    },
    Serve {
        #[arg(short, long, default_value_t = 8080)]
        port: u16,
        #[arg(default_value = ".")]
        root: PathBuf,
    },
}
fn load(root: &std::path::Path) -> Result<Index> {
    let path = index_path(root);
    if path.exists() {
        Index::load(&path)
    } else {
        Ok(Index::empty())
    }
}
fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Index { root } => {
            let mut idx = load(&root)?;
            let n = idx.update(&root)?;
            idx.save(&index_path(&root))?;
            println!("indexed {n} changed files, {} total", idx.documents.len());
        }
        Command::Query { query, limit, root } => {
            let idx = load(&root)?;
            let q = parse_query(&query)?;
            for r in idx.search(&q, limit) {
                println!("{:.3}\t{}:{}\t{}", r.score, r.path, r.line, r.text);
            }
        }
        Command::Serve { port, root } => {
            let path = index_path(&root);
            let mut idx = load(&root)?;
            let server = tiny_http::Server::http(("0.0.0.0", port))
                .map_err(|e| anyhow::anyhow!("bind HTTP server: {e}"))?;
            eprintln!("listening on http://0.0.0.0:{port}");
            for request in server.incoming_requests() {
                let url = request.url().to_string();
                if request.method() == &tiny_http::Method::Get && url.starts_with("/search") {
                    let query = url
                        .split_once("q=")
                        .map(|(_, v)| v.split('&').next().unwrap_or(""))
                        .unwrap_or("")
                        .replace('+', " ");
                    let response = match parse_query(&query) {
                        Ok(q) => tiny_http::Response::from_string(serde_json::to_string(
                            &idx.search(&q, 100),
                        )?)
                        .with_header(
                            tiny_http::Header::from_bytes(
                                &b"Content-Type"[..],
                                &b"application/json"[..],
                            )
                            .map_err(|_| anyhow::anyhow!("invalid content type header"))?,
                        ),
                        Err(e) => {
                            tiny_http::Response::from_string(e.to_string()).with_status_code(400)
                        }
                    };
                    request.respond(response)?;
                } else {
                    request.respond(tiny_http::Response::from_string("GET /search?q=term"))?;
                }
                if fs::metadata(&root).is_ok() {
                    let mut fresh = idx.clone();
                    if fresh.update(&root).unwrap_or(0) > 0 {
                        fresh.save(&path)?;
                        idx = fresh;
                    }
                }
                thread::sleep(Duration::from_millis(10));
            }
        }
    }
    Ok(())
}
