//! readshot-mcp — Model Context Protocol stdio server entry point.
//!
//! Reads newline-delimited JSON-RPC 2.0 requests from stdin, calls
//! into [`readshot_mcp::McpServer`], and writes responses (also
//! one-per-line) to stdout. All logging goes to stderr — stdout is
//! reserved for protocol traffic.
//!
//! Agents launch this binary directly; see `docs/MCP.md` for the
//! per-host configuration snippets (Claude Desktop, Cursor, OpenAI).

// No unsafe code here: platform FFI lives in readshot-app, -capture and
// -ocr (AGENTS.md, "Things to avoid").
#![forbid(unsafe_code)]

use std::future::{poll_fn, Future};
use std::sync::Arc;
use std::task::Poll;

use readshot_capture::default_capturer;
use readshot_core::{FsHistoryStore, HistoryStore};
use readshot_mcp::McpServer;
use readshot_ocr::default_engine;
use serde_json::json;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::Mutex;
use tokio::task::JoinSet;

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [] => {}
        [arg] if arg == "--help" || arg == "-h" => {
            print_help();
            return Ok(());
        }
        [arg] if arg == "--check" => {
            return run_check().await;
        }
        _ => {
            eprintln!("readshot-mcp: unknown argument. Use --help.");
            std::process::exit(64);
        }
    }

    // `RUST_LOG` picks the level, as for the app and the CLI; info
    // otherwise. Logs go to stderr: stdout carries the protocol.
    let rust_log = std::env::var("RUST_LOG").ok();
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(readshot_mcp::log_filter(rust_log.as_deref()))
        .with_target(true)
        .init();

    let server = build_server();
    serve_stdio(server).await
}

fn print_help() {
    println!(
        "\
Readshot MCP stdio server.

Usage: readshot-mcp [OPTIONS]

Options:
      --check    Print JSON diagnostics and exit
  -h, --help     Print help
"
    );
}

async fn run_check() -> std::io::Result<()> {
    let history = check_history_root();
    let server = build_server();
    let tools_reply = server
        .handle(r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#)
        .await;
    let tools = tools_reply
        .as_deref()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
        .and_then(|value| value["result"]["tools"].as_array().map(|tools| tools.len()));
    let tools_ok = tools.is_some_and(|count| count > 0);
    let ok = history.writable && tools_ok;

    let payload = json!({
        "ok": ok,
        "server": "readshot-mcp",
        "version": env!("CARGO_PKG_VERSION"),
        "transport": "stdio",
        "tools": {
            "ok": tools_ok,
            "count": tools.unwrap_or(0),
        },
        "history": {
            "path": history.path,
            "writable": history.writable,
            "error": history.error,
        },
    });
    println!(
        "{}",
        serde_json::to_string_pretty(&payload).expect("diagnostic JSON cannot fail")
    );

    if ok {
        Ok(())
    } else {
        std::process::exit(70);
    }
}

struct HistoryCheck {
    path: Option<String>,
    writable: bool,
    error: Option<String>,
}

fn check_history_root() -> HistoryCheck {
    let Some(root) = default_history_root() else {
        return HistoryCheck {
            path: None,
            writable: false,
            error: Some("could not resolve platform data directory".to_string()),
        };
    };

    let result = std::fs::create_dir_all(&root).and_then(|_| {
        let probe = root.join(".readshot-mcp-check");
        std::fs::write(&probe, b"ok")?;
        std::fs::remove_file(probe)
    });

    HistoryCheck {
        path: Some(root.display().to_string()),
        writable: result.is_ok(),
        error: result.err().map(|err| err.to_string()),
    }
}

fn build_server() -> McpServer {
    let capturer = Arc::from(default_capturer());
    let ocr = Arc::from(default_engine());
    match default_history_root() {
        Some(root) => McpServer::with_history_root(
            capturer,
            ocr,
            Arc::new(FsHistoryStore::new(&root)) as Arc<dyn HistoryStore>,
            root,
        ),
        None => McpServer::new(capturer, ocr),
    }
}

/// Maximum bytes buffered for a single JSON-RPC request line. The input
/// source is an untrusted MCP host/agent, and every legitimate request to
/// this server is tiny (a display id, a rect, a short language list) —
/// base64 image data is only ever *output*. 8 MiB is far past any real
/// request and exists purely to bound memory: without it a client could
/// stream gigabytes on one newline-less line and OOM the server.
const MAX_LINE_BYTES: usize = 8 * 1024 * 1024;

/// Outcome of reading one newline-delimited line with a size bound.
#[derive(Debug, PartialEq, Eq)]
enum LineRead {
    /// A complete line within the cap (trailing `\n`/`\r\n` stripped).
    Line,
    /// End of stream with no further bytes.
    Eof,
    /// The line exceeded the cap; its bytes were drained to the next
    /// newline (so the stream stays in sync) but never buffered.
    Overflow,
}

/// Read one `\n`-terminated line into `out`, buffering at most `cap`
/// bytes. Reading from a [`BufReader`] keeps this cheap despite the
/// byte-at-a-time loop (each read is served from the in-memory buffer,
/// not a syscall). Over-long lines are drained without being stored, so a
/// malicious client cannot exhaust memory and the stream resynchronises
/// to the next request.
async fn read_line_capped<R>(
    reader: &mut R,
    out: &mut Vec<u8>,
    cap: usize,
) -> std::io::Result<LineRead>
where
    R: tokio::io::AsyncRead + Unpin,
{
    out.clear();
    let mut byte = [0u8; 1];
    let mut overflow = false;
    let mut saw_any = false;
    loop {
        if reader.read(&mut byte).await? == 0 {
            if !saw_any {
                return Ok(LineRead::Eof);
            }
            return Ok(if overflow {
                LineRead::Overflow
            } else {
                LineRead::Line
            });
        }
        saw_any = true;
        if byte[0] == b'\n' {
            if overflow {
                return Ok(LineRead::Overflow);
            }
            if out.last() == Some(&b'\r') {
                out.pop();
            }
            return Ok(LineRead::Line);
        }
        if out.len() < cap {
            out.push(byte[0]);
        } else {
            // Past the cap: stop storing, keep draining to the newline.
            overflow = true;
        }
    }
}

/// Requests in progress before the server stops reading more. Bounds the
/// lines held in memory; a normal client never has this many open.
const MAX_PENDING: usize = 16;

async fn serve_stdio(server: McpServer) -> std::io::Result<()> {
    tracing::info!(
        target: readshot_core::log::cat::MCP,
        "readshot-mcp {version} ready on stdio",
        version = env!("CARGO_PKG_VERSION"),
    );
    serve(
        server,
        BufReader::new(tokio::io::stdin()),
        tokio::io::stdout(),
    )
    .await
}

/// Answers every request line of `reader` on `writer` until it ends. A
/// request that needs no waiting (`ping`, `tools/list`, History, a bad
/// argument) is answered at once, in order. One that waits for the screen
/// or the text recognition goes on in a task of its own, so those after it
/// are not held up; clients match replies by `id` (JSON-RPC 2.0), not by
/// order. At the end of the input, requests still running are finished and
/// answered.
async fn serve<R, W>(server: McpServer, mut reader: R, writer: W) -> std::io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let writer = Arc::new(Mutex::new(writer));
    let mut pending: JoinSet<std::io::Result<()>> = JoinSet::new();
    let mut buf: Vec<u8> = Vec::new();
    loop {
        while let Some(done) = pending.try_join_next() {
            done??;
        }
        if pending.len() >= MAX_PENDING {
            if let Some(done) = pending.join_next().await {
                done??;
            }
        }
        match read_line_capped(&mut reader, &mut buf, MAX_LINE_BYTES).await? {
            LineRead::Eof => break,
            LineRead::Overflow => {
                tracing::warn!(
                    target: readshot_core::log::cat::MCP,
                    "rejected oversized request line (> {MAX_LINE_BYTES} bytes)"
                );
                // Reply with a JSON-RPC parse error but keep serving.
                let reply = r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"Parse error: request line exceeds maximum size"}}"#;
                write_reply(&writer, reply).await?;
            }
            LineRead::Line => {
                let line = String::from_utf8_lossy(&buf).into_owned();
                let server = server.clone();
                let mut answer = Box::pin(async move { server.handle(&line).await });
                match poll_fn(|cx| Poll::Ready(answer.as_mut().poll(cx))).await {
                    Poll::Ready(Some(reply)) => write_reply(&writer, &reply).await?,
                    Poll::Ready(None) => {}
                    Poll::Pending => {
                        let writer = Arc::clone(&writer);
                        pending.spawn(async move {
                            match answer.await {
                                Some(reply) => write_reply(&writer, &reply).await,
                                None => Ok(()),
                            }
                        });
                    }
                }
            }
        }
    }
    while let Some(done) = pending.join_next().await {
        done??;
    }
    Ok(())
}

/// One reply and its newline, never mixed with another task's.
async fn write_reply<W: AsyncWrite + Unpin>(writer: &Mutex<W>, reply: &str) -> std::io::Result<()> {
    let mut out = writer.lock().await;
    out.write_all(reply.as_bytes()).await?;
    out.write_all(b"\n").await?;
    out.flush().await
}

fn default_history_root() -> Option<std::path::PathBuf> {
    directories::ProjectDirs::from("np.com", "pawanpaudel", "Readshot")
        .map(|d| d.data_local_dir().join("history"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use readshot_capture::fake::FakeCapturer;
    use readshot_core::error::OCRError;
    use readshot_ocr::{OCREngine, OCRRequest, OCRResult};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncBufReadExt, BufReader};
    use tokio::sync::Semaphore;

    /// Recognizes only when the test lets it, and counts how many
    /// recognitions run at once.
    struct GatedOcr {
        gate: Semaphore,
        running: AtomicUsize,
        most: AtomicUsize,
    }

    impl OCREngine for GatedOcr {
        fn supported_languages(&self) -> Vec<String> {
            Vec::new()
        }

        fn recognise<'s, 'f>(
            &'s self,
            _: OCRRequest,
        ) -> std::pin::Pin<Box<dyn Future<Output = Result<OCRResult, OCRError>> + Send + 'f>>
        where
            's: 'f,
            Self: 'f,
        {
            Box::pin(async move {
                let now = self.running.fetch_add(1, Ordering::SeqCst) + 1;
                self.most.fetch_max(now, Ordering::SeqCst);
                self.gate.acquire().await.unwrap().forget();
                self.running.fetch_sub(1, Ordering::SeqCst);
                Ok(OCRResult {
                    text: "slow".into(),
                    average_confidence: 0.0,
                    lines: Vec::new(),
                })
            })
        }
    }

    /// Requests sent after text recognitions are answered while those still
    /// run (one at a time), and the recognitions are answered even though
    /// the input has ended by then.
    #[tokio::test]
    async fn fast_requests_do_not_wait_behind_a_recognition() {
        let ocr = Arc::new(GatedOcr {
            gate: Semaphore::new(0),
            running: AtomicUsize::new(0),
            most: AtomicUsize::new(0),
        });
        let server = McpServer::new(Arc::new(FakeCapturer::new()), ocr.clone());
        let call = |id: u32, tool: &str| {
            json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":tool}})
                .to_string()
        };
        let input = [
            call(1, "capture_text"),
            call(2, "capture_region_and_text"),
            json!({"jsonrpc":"2.0","id":3,"method":"ping"}).to_string(),
            call(4, "list_displays"),
            call(5, "capture_region"),
        ]
        .join("\n");
        let (out, replies) = tokio::io::duplex(1 << 20);
        let serving =
            tokio::spawn(async move { serve(server, BufReader::new(input.as_bytes()), out).await });
        let mut replies = BufReader::new(replies).lines();
        let mut next_id = async || {
            let line =
                tokio::time::timeout(std::time::Duration::from_secs(10), replies.next_line())
                    .await
                    .expect("a reply while the recognitions run")
                    .unwrap()
                    .expect("an open stream");
            let reply: serde_json::Value = serde_json::from_str(&line).unwrap();
            assert!(reply["result"]["isError"] != json!(true), "{line}");
            reply["id"].as_u64().unwrap()
        };
        let mut fast = [next_id().await, next_id().await, next_id().await];
        fast.sort_unstable();
        assert_eq!(fast, [3, 4, 5]);

        ocr.gate.add_permits(2);
        let mut slow = [next_id().await, next_id().await];
        slow.sort_unstable();
        assert_eq!(slow, [1, 2]);
        serving.await.unwrap().unwrap();
        assert_eq!(ocr.most.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn reads_consecutive_lines_then_eof() {
        let data = b"hello\nworld\n";
        let mut reader = BufReader::new(&data[..]);
        let mut buf = Vec::new();

        assert_eq!(
            read_line_capped(&mut reader, &mut buf, 1024).await.unwrap(),
            LineRead::Line
        );
        assert_eq!(buf, b"hello");
        assert_eq!(
            read_line_capped(&mut reader, &mut buf, 1024).await.unwrap(),
            LineRead::Line
        );
        assert_eq!(buf, b"world");
        assert_eq!(
            read_line_capped(&mut reader, &mut buf, 1024).await.unwrap(),
            LineRead::Eof
        );
    }

    #[tokio::test]
    async fn strips_trailing_carriage_return() {
        let data = b"crlf\r\n";
        let mut reader = BufReader::new(&data[..]);
        let mut buf = Vec::new();
        assert_eq!(
            read_line_capped(&mut reader, &mut buf, 1024).await.unwrap(),
            LineRead::Line
        );
        assert_eq!(buf, b"crlf");
    }

    #[tokio::test]
    async fn rejects_oversized_line_without_buffering_and_resyncs() {
        // A 5000-byte line under a 1024 cap must not buffer past the cap,
        // must report Overflow, and must leave the stream positioned at
        // the next line.
        let mut data = vec![b'a'; 5000];
        data.push(b'\n');
        data.extend_from_slice(b"ok\n");
        let mut reader = BufReader::new(&data[..]);
        let mut buf = Vec::new();

        assert_eq!(
            read_line_capped(&mut reader, &mut buf, 1024).await.unwrap(),
            LineRead::Overflow
        );
        assert!(
            buf.len() <= 1024,
            "buffered {} bytes, cap was 1024",
            buf.len()
        );

        assert_eq!(
            read_line_capped(&mut reader, &mut buf, 1024).await.unwrap(),
            LineRead::Line
        );
        assert_eq!(buf, b"ok");
    }
}
