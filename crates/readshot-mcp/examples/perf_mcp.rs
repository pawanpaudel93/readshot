//! Round trips through the MCP server.
//!
//! ```text
//! perf_mcp                 every tool in process, with fakes
//! perf_mcp SERVER_BINARY   the real server over stdio (needs a display,
//!                          and the OCR models for the text tools): how
//!                          long a fast request waits behind a slow one
//! ```
//!
//! Prints one line per case: name, median ms, min ms, runs.

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use readshot_capture::fake::FakeCapturer;
use readshot_mcp::McpServer;
use readshot_ocr::fake::FakeOcrEngine;
use serde_json::{json, Value};

const RUNS: usize = 5;

fn report(name: &str, mut ms: Vec<f64>) {
    ms.sort_by(f64::total_cmp);
    println!(
        "{name:<48} {:>9.2} {:>9.2} {:>3}",
        ms[ms.len() / 2],
        ms[0],
        ms.len()
    );
}

fn ms_since(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1e3
}

fn call(id: u32, tool: &str, args: &Value) -> String {
    json!({"jsonrpc":"2.0","id":id,"method":"tools/call",
           "params":{"name":tool,"arguments":args}})
    .to_string()
}

fn with_fakes() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let server = McpServer::new(
        Arc::new(FakeCapturer::new()),
        Arc::new(FakeOcrEngine::with_text("hello")),
    );
    for (tool, args) in [
        ("list_displays", json!({})),
        ("list_windows", json!({})),
        ("capture_region", json!({})),
        ("capture_window", json!({"window": "fake-window-0"})),
        ("capture_text", json!({})),
        ("capture_region_and_text", json!({})),
    ] {
        let ms = (0..RUNS)
            .map(|_| {
                let t = Instant::now();
                let reply = rt.block_on(server.handle(&call(1, tool, &args))).unwrap();
                let ms = ms_since(t);
                assert!(reply.contains("\"isError\":false"), "{reply}");
                ms
            })
            .collect();
        report(&format!("{tool} (fakes)"), ms);
    }
}

/// Sends `lines` at once and returns, per request id, when its reply was
/// complete (ms after the send) and its length.
fn exchange(
    stdin: &mut impl Write,
    replies: &std::sync::mpsc::Receiver<(Instant, String)>,
    lines: &[String],
) -> std::collections::BTreeMap<u64, (f64, usize)> {
    let t = Instant::now();
    for l in lines {
        writeln!(stdin, "{l}").unwrap();
    }
    stdin.flush().unwrap();
    let mut out = std::collections::BTreeMap::new();
    while out.len() < lines.len() {
        let (at, reply) = replies.recv_timeout(Duration::from_secs(60)).unwrap();
        let v: Value = serde_json::from_str(&reply).unwrap();
        assert!(v["result"]["isError"] != json!(true), "{reply}");
        let ms = at.duration_since(t).as_secs_f64() * 1e3;
        out.insert(v["id"].as_u64().unwrap(), (ms, reply.len()));
    }
    out
}

fn over_stdio(server: &str) {
    let mut child = Command::new(server)
        .env("RUST_LOG", "error")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            if tx.send((Instant::now(), line.unwrap())).is_err() {
                return;
            }
        }
    });
    let ping = |id: u32| json!({"jsonrpc":"2.0","id":id,"method":"ping"}).to_string();
    let none = json!({});
    exchange(&mut stdin, &rx, &[call(1, "capture_text", &none)]);
    let mut case = |name: &str, lines: &[String], id: u64| {
        let ms = (0..RUNS)
            .map(|_| exchange(&mut stdin, &rx, lines)[&id].0)
            .collect();
        report(name, ms);
    };
    case("ping alone", &[ping(1)], 1);
    case("list_displays alone", &[call(1, "list_displays", &none)], 1);
    case(
        "capture_region alone",
        &[call(1, "capture_region", &none)],
        1,
    );
    case("capture_text alone", &[call(1, "capture_text", &none)], 1);
    case(
        "capture_region_and_text alone",
        &[call(1, "capture_region_and_text", &none)],
        1,
    );
    case(
        "ping behind capture_region_and_text",
        &[call(1, "capture_region_and_text", &none), ping(2)],
        2,
    );
    case(
        "list_displays behind capture_region_and_text",
        &[
            call(1, "capture_region_and_text", &none),
            call(2, "list_displays", &none),
        ],
        2,
    );
    case(
        "capture_region behind capture_text",
        &[
            call(1, "capture_text", &none),
            call(2, "capture_region", &none),
        ],
        2,
    );
    let four: Vec<String> = (1..=4).map(|i| call(i, "capture_text", &none)).collect();
    let ms = (0..RUNS)
        .map(|_| {
            let r = exchange(&mut stdin, &rx, &four);
            r.values().map(|v| v.0).fold(0.0, f64::max)
        })
        .collect();
    report("4 capture_text sent together, last reply", ms);
    drop(stdin);
    child.wait().unwrap();
}

fn main() {
    println!(
        "{:<48} {:>9} {:>9} {:>3}",
        "case", "median ms", "min ms", "n"
    );
    match std::env::args().nth(1) {
        Some(server) => over_stdio(&server),
        None => with_fakes(),
    }
}
