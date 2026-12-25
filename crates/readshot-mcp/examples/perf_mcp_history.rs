//! How long the MCP server's history tools take to answer, on a history
//! made by readshot-core's `perf_history gen DIR N`:
//! `cargo run --release -p readshot-mcp --example perf_mcp_history -- DIR`.
//! One line per request: median ms, min ms, runs, answer size.

use std::sync::Arc;
use std::time::Instant;

use readshot_capture::fake::FakeCapturer;
use readshot_core::{FsHistoryStore, HistoryStore};
use readshot_mcp::McpServer;
use readshot_ocr::fake::FakeOcrEngine;
use serde_json::json;

const RUNS: usize = 7;

#[tokio::main]
async fn main() {
    let Some(root) = std::env::args().nth(1).map(std::path::PathBuf::from) else {
        eprintln!("usage: perf_mcp_history DIR");
        std::process::exit(64);
    };
    let store = Arc::new(FsHistoryStore::new(&root));
    let oldest = store
        .list()
        .unwrap()
        .last()
        .expect("an empty history")
        .id
        .to_string();
    let server = McpServer::with_history_root(
        Arc::new(FakeCapturer::default()),
        Arc::new(FakeOcrEngine::no_text()),
        store,
        root,
    );
    let calls = [
        ("latest_capture", json!({})),
        ("recent_captures", json!({ "limit": 20 })),
        ("get_capture", json!({ "id": oldest })),
        (
            "search_captures",
            json!({ "query": "invoice", "limit": 20 }),
        ),
        ("search_captures", json!({ "query": "no such words" })),
    ];
    for (tool, args) in calls {
        let request = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": tool, "arguments": args },
        })
        .to_string();
        let mut answer = server.handle(&request).await.unwrap();
        let mut times = Vec::new();
        for _ in 0..RUNS {
            let t = Instant::now();
            let again = server.handle(&request).await.unwrap();
            times.push(t.elapsed().as_secs_f64() * 1000.0);
            assert_eq!(again, answer, "the same answer each time");
            answer = again;
        }
        times.sort_by(f64::total_cmp);
        println!(
            "{:<52} median {:>10.3} ms  min {:>10.3} ms  n={RUNS}  {} bytes",
            format!("{tool} {args}"),
            times[RUNS / 2],
            times[0],
            answer.len()
        );
    }
}
