use sqlite_wal_inspector::inspect;
use std::{env, fs::File, process::ExitCode};

fn main() -> ExitCode {
    let mut json = false;
    let mut frames = false;
    let mut path = None;
    for arg in env::args().skip(1) {
        match arg.as_str() {
            "--json" => json = true,
            "--frames" => frames = true,
            "--help" | "-h" => {
                println!("Usage: sqlite-wal-inspector [--json] [--frames] <wal-file>");
                return ExitCode::SUCCESS;
            }
            _ if path.is_none() => path = Some(arg),
            _ => {
                eprintln!("unexpected argument: {arg}");
                return ExitCode::from(2);
            }
        }
    }
    let Some(path) = path else {
        eprintln!("Usage: sqlite-wal-inspector [--json] [--frames] <wal-file>");
        return ExitCode::from(2);
    };
    let result = File::open(&path)
        .map_err(|e| e.to_string())
        .and_then(|file| inspect(file).map_err(|e| e.to_string()));
    match result {
        Ok(mut analysis) => {
            let failed = !analysis.diagnostics.is_empty();
            if json {
                if !frames {
                    analysis.frames.clear();
                }
                println!(
                    "{}",
                    serde_json::to_string_pretty(&analysis).expect("serialize analysis")
                );
            } else {
                println!("WAL {}", path);
                println!("Page size: {} bytes", analysis.header.page_size);
                println!(
                    "Frames: {} seen, {} valid",
                    analysis.frames_seen, analysis.valid_frames
                );
                match (analysis.latest_commit_frame, analysis.committed_page_count) {
                    (Some(frame), Some(pages)) => {
                        println!("Latest commit: frame {frame}, {pages} pages")
                    }
                    _ => println!("Latest commit: none"),
                }
                println!(
                    "Frames after committed snapshot: {}",
                    analysis.frames_after_commit
                );
                for diagnostic in &analysis.diagnostics {
                    println!(
                        "{} at byte {}: {}",
                        diagnostic.kind, diagnostic.offset, diagnostic.message
                    );
                }
                if frames {
                    for frame in &analysis.frames {
                        println!("frame {} at byte {}: {} page={:?} commit_pages={:?}", frame.frame, frame.offset, frame.status, frame.page_number, frame.commit_page_count);
                    }
                }
            }
            if failed {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            }
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
