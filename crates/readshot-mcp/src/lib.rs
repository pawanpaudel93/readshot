//! Readshot MCP server.
//!
//! Implements a minimal Model Context Protocol stdio server so AI
//! agents (Claude Desktop, Cursor, OpenAI desktop, etc.) can ask
//! Readshot to list displays, capture screenshots, and run OCR.
//!
//! ## Wire protocol
//!
//! MCP stdio transport is newline-delimited JSON-RPC 2.0: each
//! message is one line of UTF-8 JSON terminated by `\n`. Servers
//! must not write anything else to stdout. Logging goes to stderr.
//!
//! ## Methods implemented
//!
//! | Method            | Purpose                                       |
//! |-------------------|-----------------------------------------------|
//! | `initialize`      | Negotiate protocol version + advertise tools  |
//! | `tools/list`      | Return the Readshot tool descriptors         |
//! | `tools/call`      | Dispatch a tool by name                       |
//! | `ping`            | Health-check (returns `{}`)                   |
//! | `shutdown`        | Acknowledge an orderly shutdown               |
//!
//! Other JSON-RPC methods return method-not-found per spec so
//! agents can probe the server safely.
//!
//! ## Tools
//!
//! | Tool                       | Inputs                       | Output                          |
//! |----------------------------|------------------------------|---------------------------------|
//! | `list_displays`            | (none)                       | `[{ id, name, bounds, ... }]`   |
//! | `list_windows`             | (none)                       | `[{ id, app_name, bounds, ... }]` |
//! | `capture_region`           | display?, rect?, scale?, hide_cursor? | PNG image block |
//! | `capture_window`           | window, rect?, ignore_shadows? | PNG image block               |
//! | `capture_text`             | display?, rect?, scale?, hide_cursor?, languages?, language_correction? | `{ text, average_confidence }` |
//! | `capture_region_and_text`  | as `capture_text`            | PNG image block + `{ text, average_confidence }` |
//! | `recent_captures`          | limit?                       | recent history records          |
//! | `latest_capture`           | (none)                       | newest history record           |
//! | `get_capture`              | id                           | one history record              |
//! | `search_captures`          | query, limit?                | matching history records        |
//!
//! All `capture_*` tools accept an optional `display` (id from
//! `list_displays`) and an optional `rect = {x,y,width,height}`. If
//! either is omitted, the server defaults to the primary display
//! and its full bounds — same defaults as the CLI.
//!
//! ## Permissions
//!
//! The MCP server inherits the host process's TCC / portal grants.
//! On macOS, agents must launch `readshot-mcp` from a Terminal /
//! launcher that already has Screen Recording permission, or grant
//! the agent's parent application directly. A failed capture (permission
//! included) is a tool result with `isError: true` and a human-readable
//! text, per the MCP spec for errors raised while a tool runs, so the
//! agent can prompt the user. JSON-RPC errors are only for protocol
//! problems (unknown tool or method, invalid arguments).

// No unsafe code here: platform FFI lives in readshot-app, -capture and
// -ocr (AGENTS.md, "Things to avoid").
#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine as _;
use image::RgbaImage;
use readshot_capture::{
    crop_window_relative_rect, display_local_bounds, CaptureRequest, Capturer, DisplayInfo,
    WindowCaptureRequest, WindowId, WindowInfo,
};
use readshot_core::error::{CaptureError, HistoryError, OCRError};
use readshot_core::geom::Rect;
use readshot_core::{CaptureRecord, HistoryStore};
use readshot_ocr::{OCREngine, OCRRequest, OCRResult};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::Semaphore;
use uuid::Uuid;

/// MCP protocol version we advertise. The agent picks the highest
/// version both sides accept; older versions are still permitted.
pub const MCP_PROTOCOL_VERSION: &str = "2024-11-05";

/// JSON-RPC 2.0 request envelope. We only deserialize the fields we
/// care about; extra members are ignored.
#[derive(Debug, Deserialize)]
struct RpcRequest {
    jsonrpc: Option<String>,
    method: String,
    #[serde(default)]
    params: Value,
}

/// JSON-RPC 2.0 response envelope.
#[derive(Debug, Serialize)]
#[serde(untagged)]
enum RpcResponseBody {
    Result {
        jsonrpc: &'static str,
        id: Value,
        result: Value,
    },
    Error {
        jsonrpc: &'static str,
        id: Value,
        error: RpcError,
    },
}

#[derive(Debug, Serialize)]
struct RpcError {
    code: i32,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    data: Option<Value>,
}

/// Standard JSON-RPC 2.0 error codes plus an MCP-specific one for
/// server errors raised inside a tool call.
mod codes {
    pub const PARSE_ERROR: i32 = -32700;
    pub const INVALID_REQUEST: i32 = -32600;
    pub const METHOD_NOT_FOUND: i32 = -32601;
    pub const INVALID_PARAMS: i32 = -32602;
    pub const SERVER_ERROR: i32 = -32001;
}

/// The MCP server holds the same service handles the GUI and CLI use
/// — just bound to JSON-RPC instead of clap. Cloneable via `Arc`: the
/// stdio runner handles each message in a task of its own.
#[derive(Clone)]
pub struct McpServer {
    capturer: Arc<dyn Capturer>,
    ocr: Arc<dyn OCREngine>,
    history: Option<HistoryArchive>,
    /// Capture tools running at once: each holds a screen of pixels.
    captures: Arc<Semaphore>,
    /// One look at the screen at a time. Portals take captures one by one,
    /// and a capture's timeout must not run while it waits its turn behind
    /// another's permission dialog.
    screen: Arc<Semaphore>,
    /// One recognition at a time: it already uses every core, and a second
    /// one would only push both toward the engine's timeout.
    recognitions: Arc<Semaphore>,
}

/// See [`McpServer::captures`].
const MAX_CAPTURES: usize = 4;

#[derive(Clone)]
struct HistoryArchive {
    store: Arc<dyn HistoryStore>,
    root: Option<PathBuf>,
}

impl McpServer {
    pub fn new(capturer: Arc<dyn Capturer>, ocr: Arc<dyn OCREngine>) -> Self {
        Self {
            capturer,
            ocr,
            history: None,
            captures: Arc::new(Semaphore::new(MAX_CAPTURES)),
            screen: Arc::new(Semaphore::new(1)),
            recognitions: Arc::new(Semaphore::new(1)),
        }
    }

    pub fn with_history(
        capturer: Arc<dyn Capturer>,
        ocr: Arc<dyn OCREngine>,
        history: Arc<dyn HistoryStore>,
    ) -> Self {
        Self {
            history: Some(HistoryArchive {
                store: history,
                root: None,
            }),
            ..Self::new(capturer, ocr)
        }
    }

    pub fn with_history_root(
        capturer: Arc<dyn Capturer>,
        ocr: Arc<dyn OCREngine>,
        history: Arc<dyn HistoryStore>,
        history_root: impl Into<PathBuf>,
    ) -> Self {
        Self {
            history: Some(HistoryArchive {
                store: history,
                root: Some(history_root.into()),
            }),
            ..Self::new(capturer, ocr)
        }
    }

    /// Handle one JSON-RPC frame. Returns `Some(response_line)` for
    /// every request that has an `id`, and `None` for notifications
    /// (no `id`). The returned string does **not** include a trailing
    /// newline — callers add the framing.
    pub async fn handle(&self, line: &str) -> Option<String> {
        let line = line.trim();
        if line.is_empty() {
            return None;
        }

        let value: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => {
                return Some(error_response(
                    Value::Null,
                    codes::PARSE_ERROR,
                    e.to_string(),
                ))
            }
        };
        // Per JSON-RPC 2.0 §4, `id` must be a string, number, or null.
        // Reject object/array/bool ids before attempting to dispatch.
        let raw_id = value.get("id").cloned();
        if let Some(ref v) = raw_id {
            if !(v.is_null() || v.is_string() || v.is_number()) {
                return Some(error_response(
                    Value::Null,
                    codes::INVALID_REQUEST,
                    "id must be a string, number, or null".into(),
                ));
            }
        }
        let req: RpcRequest = match serde_json::from_value(value) {
            Ok(r) => r,
            Err(e) => {
                // Structurally invalid: reply with id=Null per spec
                // rather than dropping the message silently.
                return Some(error_response(
                    raw_id.unwrap_or(Value::Null),
                    codes::INVALID_REQUEST,
                    format!("invalid request: {e}"),
                ));
            }
        };

        // Notifications carry no `id` member; we still process them but
        // never emit a reply (per JSON-RPC 2.0 §4.1). An explicit
        // `"id": null` is a request (serde reads it as `None`, so the
        // raw member decides) and is answered with `id: null`.
        let id = raw_id;

        if req.jsonrpc.as_deref() != Some("2.0") {
            // Even when id is missing the spec wants an error reply
            // with id=Null so clients can correlate malformed input.
            return Some(error_response(
                id.unwrap_or(Value::Null),
                codes::INVALID_REQUEST,
                "jsonrpc must be \"2.0\"".into(),
            ));
        }

        let response = self.dispatch(&req.method, req.params).await;

        match response {
            Ok(value) => id.map(|id| ok_response(id, value)),
            Err(err) => id.map(|id| error_response(id, err.code, err.message)),
        }
    }

    async fn dispatch(&self, method: &str, params: Value) -> Result<Value, RpcErr> {
        match method {
            "initialize" => Ok(self.initialize_response()),
            "ping" | "shutdown" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": tool_descriptors() })),
            "tools/call" => self.tool_call(params).await,
            _ => Err(RpcErr {
                code: codes::METHOD_NOT_FOUND,
                message: format!("method `{method}` not found"),
            }),
        }
    }

    fn initialize_response(&self) -> Value {
        json!({
            "protocolVersion": MCP_PROTOCOL_VERSION,
            "serverInfo": {
                "name": "readshot-mcp",
                "version": env!("CARGO_PKG_VERSION"),
            },
            "capabilities": {
                "tools": { "listChanged": false },
            },
        })
    }

    async fn tool_call(&self, params: Value) -> Result<Value, RpcErr> {
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| RpcErr {
                code: codes::INVALID_PARAMS,
                message: "tools/call missing `name`".into(),
            })?;
        let args = params.get("arguments").cloned().unwrap_or(Value::Null);

        // The capture tools check their own arguments; these have no
        // other parsing step, and their schemas promise
        // `additionalProperties: false` too.
        let allowed: Option<&[&str]> = match name {
            "list_displays" | "list_windows" | "latest_capture" => Some(&[]),
            "recent_captures" => Some(&["limit"]),
            "get_capture" => Some(&["id"]),
            "search_captures" => Some(&["query", "limit"]),
            _ => None,
        };
        if let Some(allowed) = allowed {
            validate_args_object(&args, allowed)?;
        }

        // Held until the result is built. Never closed, so never refused.
        let _slot = match name {
            "capture_region" | "capture_window" | "capture_text" | "capture_region_and_text" => {
                self.captures.acquire().await.ok()
            }
            _ => None,
        };
        let result = match name {
            "list_displays" => self.tool_list_displays().await,
            "list_windows" => self.tool_list_windows().await,
            "capture_region" => self.tool_capture_region(&args).await,
            "capture_window" => self.tool_capture_window(&args).await,
            "capture_text" => self.tool_capture_text(&args).await,
            "capture_region_and_text" => self.tool_capture_region_and_text(&args).await,
            "recent_captures" => self.tool_recent_captures(&args),
            "latest_capture" => self.tool_latest_capture(),
            "get_capture" => self.tool_get_capture(&args),
            "search_captures" => self.tool_search_captures(&args),
            other => {
                return Err(RpcErr {
                    code: codes::METHOD_NOT_FOUND,
                    message: format!("unknown tool `{other}`"),
                });
            }
        };

        match result {
            Ok(payload) => Ok(tool_result_ok(payload)),
            // A *tool execution* failure (capture/OCR/permission/history —
            // all SERVER_ERROR) is reported back to the agent as a tool
            // result with `isError: true` per the MCP spec, so the model
            // sees the message and can react (e.g. ask the user to grant
            // Screen Recording). Only *protocol* errors — bad params,
            // unknown tool — stay as JSON-RPC errors.
            Err(err) if err.code == codes::SERVER_ERROR => Ok(tool_result_error(err.message)),
            Err(err) => Err(err),
        }
    }

    fn history(&self) -> Result<&HistoryArchive, RpcErr> {
        self.history.as_ref().ok_or_else(|| RpcErr {
            code: codes::SERVER_ERROR,
            message: "history store unavailable".into(),
        })
    }

    fn tool_recent_captures(&self, args: &Value) -> Result<Value, RpcErr> {
        let limit = parse_limit(args, 20)?;
        let history = self.history()?;
        let records = history.store.recent(limit).map_err(history_to_rpc)?;
        Ok(json!({
            "captures": records
                .into_iter()
                .map(|record| record_to_json(&record, history.root.as_deref()))
                .collect::<Vec<_>>()
        }))
    }

    fn tool_latest_capture(&self) -> Result<Value, RpcErr> {
        let history = self.history()?;
        let records = history.store.recent(1).map_err(history_to_rpc)?;
        // An empty history is a normal state, not a server error.
        // Return `{"capture": null}` so MCP clients can distinguish
        // "no captures yet" from a backend failure.
        let capture = match records.first() {
            Some(record) => record_to_json(record, history.root.as_deref()),
            None => Value::Null,
        };
        Ok(json!({ "capture": capture }))
    }

    fn tool_get_capture(&self, args: &Value) -> Result<Value, RpcErr> {
        let id = args
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| RpcErr {
                code: codes::INVALID_PARAMS,
                message: "get_capture requires a non-empty `id`".into(),
            })?;
        let parsed = Uuid::parse_str(id).map_err(|_| RpcErr {
            code: codes::INVALID_PARAMS,
            message: format!("capture id `{id}` is not a valid UUID"),
        })?;
        let history = self.history()?;
        let record = history
            .store
            .get(parsed)
            .map_err(history_to_rpc)?
            .ok_or_else(|| RpcErr {
                code: codes::INVALID_PARAMS,
                message: format!("capture `{id}` not found"),
            })?;
        Ok(json!({
            "capture": record_to_json(&record, history.root.as_deref())
        }))
    }

    fn tool_search_captures(&self, args: &Value) -> Result<Value, RpcErr> {
        let query = args
            .get("query")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|q| !q.is_empty())
            .ok_or_else(|| RpcErr {
                code: codes::INVALID_PARAMS,
                message: "search_captures requires a non-empty `query`".into(),
            })?;
        let needle = query.to_lowercase();
        let limit = parse_limit(args, 20)?;
        let history = self.history()?;
        let records = history
            .store
            .search(&needle, limit)
            .map_err(history_to_rpc)?;
        Ok(json!({
            "captures": records
                .into_iter()
                .map(|record| record_to_json(&record, history.root.as_deref()))
                .collect::<Vec<_>>()
        }))
    }

    async fn tool_list_displays(&self) -> Result<Value, RpcErr> {
        let displays = self
            .capturer
            .list_displays()
            .await
            .map_err(capture_to_rpc)?;
        Ok(json!({ "displays": displays.iter().map(display_to_json).collect::<Vec<_>>() }))
    }

    async fn tool_list_windows(&self) -> Result<Value, RpcErr> {
        let windows = self.capturer.list_windows().await.map_err(capture_to_rpc)?;
        Ok(json!({ "windows": windows.iter().map(window_to_json).collect::<Vec<_>>() }))
    }

    async fn tool_capture_region(&self, args: &Value) -> Result<Value, RpcErr> {
        validate_args_object(args, &["display", "rect", "scale", "hide_cursor"])?;
        let req = self.build_request(args).await?;
        let img = self.capture(req).await?;
        Ok(json!({ "image_base64": encode_png(img.into()).await? }))
    }

    async fn tool_capture_window(&self, args: &Value) -> Result<Value, RpcErr> {
        validate_args_object(args, &["window", "rect", "ignore_shadows"])?;
        if args.get("window").is_some_and(|w| !w.is_string()) {
            return Err(RpcErr {
                code: codes::INVALID_PARAMS,
                message: "window must be a string (the id from list_windows)".into(),
            });
        }
        let window_id = args
            .get("window")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| RpcErr {
                code: codes::INVALID_PARAMS,
                message: "capture_window requires a non-empty `window` id".into(),
            })?;
        let window_id = WindowId(window_id.to_string());
        let ignore_shadows = parse_optional_bool(args, "ignore_shadows")?.unwrap_or(false);
        let request = WindowCaptureRequest {
            window_id: window_id.clone(),
            ignore_shadows,
        };
        let turn = self.screen.acquire().await.ok();
        let captured = self.capturer.capture_window(request).await;
        drop(turn);
        let mut img = captured.map_err(capture_to_rpc)?;
        if let Some(rect_value) = args.get("rect") {
            let rect = parse_rect_value(rect_value)?;
            let window_bounds = self.lookup_window_bounds(&window_id).await?;
            img = crop_window_relative_rect(img, window_bounds, rect).map_err(capture_to_rpc)?;
        }
        Ok(json!({ "image_base64": encode_png(img.into()).await? }))
    }

    async fn tool_capture_text(&self, args: &Value) -> Result<Value, RpcErr> {
        validate_args_object(
            args,
            &[
                "display",
                "rect",
                "scale",
                "hide_cursor",
                "languages",
                "language_correction",
            ],
        )?;
        let req = self.build_request(args).await?;
        let img = self.capture(req).await?;
        let result = self.recognise(ocr_request_from(args, img.into())?).await?;
        Ok(json!({
            "text": result.text,
            "average_confidence": result.average_confidence,
        }))
    }

    async fn tool_capture_region_and_text(&self, args: &Value) -> Result<Value, RpcErr> {
        validate_args_object(
            args,
            &[
                "display",
                "rect",
                "scale",
                "hide_cursor",
                "languages",
                "language_correction",
            ],
        )?;
        let req = self.build_request(args).await?;
        let img = self.capture(req).await?;
        let img = Arc::new(img);
        let request = ocr_request_from(args, Arc::clone(&img))?;
        let (png, result) = tokio::join!(encode_png(img), self.recognise(request));
        let (png, result) = (png?, result?);
        Ok(json!({
            "image_base64": png,
            "text": result.text,
            "average_confidence": result.average_confidence,
        }))
    }

    async fn capture(&self, request: CaptureRequest) -> Result<RgbaImage, RpcErr> {
        let _turn = self.screen.acquire().await.ok();
        let captured = self.capturer.capture_region(request).await;
        captured.map_err(capture_to_rpc)
    }

    async fn recognise(&self, request: OCRRequest) -> Result<OCRResult, RpcErr> {
        let _turn = self.recognitions.acquire().await.ok();
        let result = self.ocr.recognise(request).await.map_err(ocr_to_rpc)?;
        Ok(result.with_layout_text())
    }

    async fn build_request(&self, args: &Value) -> Result<CaptureRequest, RpcErr> {
        let requested_display = parse_optional_non_empty_str(args, "display")?;
        let requested_rect = match args.get("rect") {
            Some(v) => Some(parse_rect_value(v)?),
            None => None,
        };
        let requested_scale = parse_optional_positive_f32(args, "scale")?;
        let hide_cursor = parse_optional_bool(args, "hide_cursor")?.unwrap_or(true);

        let displays = self
            .capturer
            .list_displays()
            .await
            .map_err(capture_to_rpc)?;
        if displays.is_empty() {
            return Err(RpcErr {
                code: codes::SERVER_ERROR,
                message: "no displays available".into(),
            });
        }
        let chosen = match requested_display {
            Some(id) => displays.iter().find(|d| d.id == id).ok_or_else(|| RpcErr {
                code: codes::INVALID_PARAMS,
                message: format!("display `{id}` not found"),
            })?,
            None => displays
                .iter()
                .find(|d| d.is_primary)
                .unwrap_or(&displays[0]),
        };

        let rect = requested_rect.unwrap_or_else(|| display_local_bounds(chosen));
        let scale = requested_scale.unwrap_or(chosen.scale);
        if !scale.is_finite() || scale <= 0.0 {
            return Err(RpcErr {
                code: codes::INVALID_PARAMS,
                message: "scale must be a positive finite number".into(),
            });
        }
        validate_capture_pixels(rect, scale)?;
        // Capture exactly the part of the rect on the display, as the
        // CLI does; entirely off it is invalid params.
        let rect = readshot_capture::clip_rect_to_display(rect, chosen).map_err(capture_to_rpc)?;

        Ok(CaptureRequest {
            display_id: chosen.id.clone(),
            rect,
            scale,
            hide_cursor,
        })
    }

    async fn lookup_window_bounds(&self, window_id: &WindowId) -> Result<Rect, RpcErr> {
        readshot_capture::lookup_window_bounds(self.capturer.as_ref(), window_id)
            .await
            .map_err(capture_to_rpc)
    }
}

fn ocr_request_from(args: &Value, image: Arc<RgbaImage>) -> Result<OCRRequest, RpcErr> {
    let languages = parse_optional_string_list(args, "languages")?.unwrap_or_default();
    let use_language_correction = parse_optional_bool(args, "language_correction")?.unwrap_or(true);
    Ok(OCRRequest {
        image,
        languages,
        use_language_correction,
    })
}

/// The stderr log filter: `RUST_LOG` when it is set and valid (as the
/// app and CLI honour it), else info. `rust_log` is the variable's value.
pub fn log_filter(rust_log: Option<&str>) -> tracing_subscriber::EnvFilter {
    rust_log
        .and_then(|v| tracing_subscriber::EnvFilter::try_new(v).ok())
        .unwrap_or_else(|| tracing_subscriber::EnvFilter::new("info"))
}

// Request safety limits are shared with the CLI — single source of
// truth in readshot-capture so the two surfaces can't drift.
use readshot_capture::{MAX_RECT_DIM, MAX_SCALE};

fn validate_args_object(args: &Value, allowed: &[&str]) -> Result<(), RpcErr> {
    let Some(obj) = args.as_object() else {
        if args.is_null() {
            return Ok(());
        }
        return Err(RpcErr {
            code: codes::INVALID_PARAMS,
            message: "arguments must be an object".into(),
        });
    };
    for key in obj.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(RpcErr {
                code: codes::INVALID_PARAMS,
                message: format!("unknown argument `{key}`"),
            });
        }
    }
    Ok(())
}

fn validate_capture_pixels(rect: Rect, scale: f32) -> Result<(), RpcErr> {
    readshot_capture::validate_capture_pixels(rect, scale).map_err(capture_to_rpc)
}

fn parse_rect_value(v: &Value) -> Result<Rect, RpcErr> {
    let obj = v.as_object().ok_or_else(|| RpcErr {
        code: codes::INVALID_PARAMS,
        message: "rect must be an object {x,y,width,height}".into(),
    })?;
    let field = |k: &str| -> Result<f32, RpcErr> {
        obj.get(k)
            .and_then(Value::as_f64)
            .map(|f| f as f32)
            .ok_or_else(|| RpcErr {
                code: codes::INVALID_PARAMS,
                message: format!("rect.{k} missing or not a number"),
            })
    };
    let (x, y, w, h) = (field("x")?, field("y")?, field("width")?, field("height")?);
    for (name, v) in [("x", x), ("y", y), ("width", w), ("height", h)] {
        if !v.is_finite() {
            return Err(RpcErr {
                code: codes::INVALID_PARAMS,
                message: format!("rect.{name} must be finite"),
            });
        }
    }
    if w > MAX_RECT_DIM || h > MAX_RECT_DIM || x.abs() > MAX_RECT_DIM || y.abs() > MAX_RECT_DIM {
        return Err(RpcErr {
            code: codes::INVALID_PARAMS,
            message: format!("rect coordinates must not exceed {MAX_RECT_DIM} logical pixels"),
        });
    }
    let positive = || RpcErr {
        code: codes::INVALID_PARAMS,
        message: "rect must have positive width and height".into(),
    };
    if w <= 0.0 || h <= 0.0 {
        return Err(positive());
    }
    Rect::from_xywh(x, y, w, h).ok_or_else(positive)
}

fn parse_optional_non_empty_str<'a>(args: &'a Value, key: &str) -> Result<Option<&'a str>, RpcErr> {
    match args.get(key) {
        None => Ok(None),
        Some(value) => {
            let text = value.as_str().ok_or_else(|| RpcErr {
                code: codes::INVALID_PARAMS,
                message: format!("{key} must be a string"),
            })?;
            let text = text.trim();
            if text.is_empty() {
                return Err(RpcErr {
                    code: codes::INVALID_PARAMS,
                    message: format!("{key} must not be empty"),
                });
            }
            Ok(Some(text))
        }
    }
}

fn parse_optional_positive_f32(args: &Value, key: &str) -> Result<Option<f32>, RpcErr> {
    match args.get(key) {
        None => Ok(None),
        Some(value) => {
            let n = value.as_f64().ok_or_else(|| RpcErr {
                code: codes::INVALID_PARAMS,
                message: format!("{key} must be a number"),
            })? as f32;
            if !n.is_finite() || n <= 0.0 {
                return Err(RpcErr {
                    code: codes::INVALID_PARAMS,
                    message: format!("{key} must be a positive finite number"),
                });
            }
            if key == "scale" && n > MAX_SCALE {
                return Err(RpcErr {
                    code: codes::INVALID_PARAMS,
                    message: format!("scale must not exceed {MAX_SCALE}"),
                });
            }
            Ok(Some(n))
        }
    }
}

fn parse_optional_bool(args: &Value, key: &str) -> Result<Option<bool>, RpcErr> {
    match args.get(key) {
        None => Ok(None),
        Some(value) => value.as_bool().map(Some).ok_or_else(|| RpcErr {
            code: codes::INVALID_PARAMS,
            message: format!("{key} must be a boolean"),
        }),
    }
}

fn parse_optional_string_list(args: &Value, key: &str) -> Result<Option<Vec<String>>, RpcErr> {
    let Some(value) = args.get(key) else {
        return Ok(None);
    };
    let values = value.as_array().ok_or_else(|| RpcErr {
        code: codes::INVALID_PARAMS,
        message: format!("{key} must be an array of strings"),
    })?;
    let mut strings = Vec::with_capacity(values.len());
    for value in values {
        let text = value.as_str().ok_or_else(|| RpcErr {
            code: codes::INVALID_PARAMS,
            message: format!("{key} must be an array of strings"),
        })?;
        let text = text.trim();
        if text.is_empty() {
            return Err(RpcErr {
                code: codes::INVALID_PARAMS,
                message: format!("{key} must not contain empty strings"),
            });
        }
        strings.push(text.to_string());
    }
    Ok(Some(strings))
}

/// Off the async workers: a large image takes long enough to hold up every
/// other request.
async fn encode_png(img: Arc<RgbaImage>) -> Result<String, RpcErr> {
    let failed = |e: String| RpcErr {
        code: codes::SERVER_ERROR,
        message: format!("PNG encode failed: {e}"),
    };
    tokio::task::spawn_blocking(move || readshot_core::encode_png(&img).map(|png| B64.encode(&png)))
        .await
        .map_err(|e| failed(e.to_string()))?
        .map_err(|e| failed(e.to_string()))
}

fn display_to_json(d: &DisplayInfo) -> Value {
    json!({
        "id": d.id,
        "name": d.name,
        "is_primary": d.is_primary,
        "scale": d.scale,
        "bounds": {
            "x": d.bounds.x(),
            "y": d.bounds.y(),
            "width": d.bounds.width(),
            "height": d.bounds.height(),
        }
    })
}

fn window_to_json(window: &WindowInfo) -> Value {
    json!({
        "id": window.id.0,
        "title": window.title,
        "app_name": window.app_name,
        "display_id": window.display_id,
        "bounds": {
            "x": window.bounds.x(),
            "y": window.bounds.y(),
            "width": window.bounds.width(),
            "height": window.bounds.height(),
        }
    })
}

const MAX_LIMIT: u64 = 100;

fn parse_limit(args: &Value, default: usize) -> Result<usize, RpcErr> {
    match args.get("limit") {
        None => Ok(default),
        Some(v) => {
            let n = v.as_u64().ok_or_else(|| RpcErr {
                code: codes::INVALID_PARAMS,
                message: "limit must be a positive integer".into(),
            })?;
            if n == 0 {
                return Err(RpcErr {
                    code: codes::INVALID_PARAMS,
                    message: "limit must be a positive integer".into(),
                });
            }
            if n > MAX_LIMIT {
                return Err(RpcErr {
                    code: codes::INVALID_PARAMS,
                    message: format!("limit must be <= {MAX_LIMIT}"),
                });
            }
            Ok(n as usize)
        }
    }
}

fn record_to_json(record: &CaptureRecord, history_root: Option<&Path>) -> Value {
    // No path while the image isn't on disk: a record whose scrub after
    // a redaction is still pending is text-only (its unredacted image was
    // removed and the redacted one hasn't landed).
    let image_path = history_root
        .map(|root| history_png_path(root, record))
        .filter(|p| !record.scrub_pending && p.exists());
    json!({
        "id": record.id.to_string(),
        "captured_at": record.captured_at.to_rfc3339(),
        "width_px": record.width_px,
        "height_px": record.height_px,
        "display_id": record.display_id,
        // A redacted capture's text is masked with `█` where the
        // redactions hide it, or null by design (see docs/MCP.md).
        "ocr_text": record.ocr_text,
        "redacted": record.redacted,
        "image_path": image_path.map(|p| p.to_string_lossy().to_string()),
    })
}

fn history_png_path(root: &Path, record: &CaptureRecord) -> PathBuf {
    readshot_core::FsHistoryStore::abs_png_path(root, record)
}

fn capture_to_rpc(e: CaptureError) -> RpcErr {
    let code = match e {
        CaptureError::InvalidRegion(_) => codes::INVALID_PARAMS,
        CaptureError::PermissionDenied => codes::SERVER_ERROR,
        _ => codes::SERVER_ERROR,
    };
    RpcErr {
        code,
        message: format!("capture: {e}"),
    }
}

fn ocr_to_rpc(e: OCRError) -> RpcErr {
    RpcErr {
        code: codes::SERVER_ERROR,
        message: format!("ocr: {e}"),
    }
}

fn history_to_rpc(e: HistoryError) -> RpcErr {
    RpcErr {
        code: codes::SERVER_ERROR,
        message: format!("history: {e}"),
    }
}

/// A successful `tools/call` result: the JSON payload as a text content
/// part, `isError: false`, plus the structured payload at the top level
/// for clients that prefer it (optional per MCP; ignorable by others).
///
/// A payload's `image_base64` (a PNG, often tens of MB) is sent once, as
/// an MCP image content block, and taken out of the text block and
/// `structuredContent`: clients feed text blocks to the model. The text
/// block is left out when the image was the only field.
fn tool_result_ok(mut payload: Value) -> Value {
    let image = payload
        .as_object_mut()
        .and_then(|o| o.remove("image_base64"));
    let mut content = Vec::new();
    let only_image = image.is_some() && payload.as_object().is_some_and(|o| o.is_empty());
    if let Some(data) = image {
        content.push(json!({ "type": "image", "data": data, "mimeType": "image/png" }));
    }
    if !only_image {
        content.push(json!({ "type": "text", "text": payload.to_string() }));
    }
    json!({
        "content": content,
        "isError": false,
        "structuredContent": payload,
    })
}

/// A failed-tool-execution result: per MCP, tool runtime errors are
/// returned as a normal result with `isError: true` (not a JSON-RPC
/// error), so the agent can read the message and adapt.
fn tool_result_error(message: String) -> Value {
    json!({
        "content": [
            { "type": "text", "text": message }
        ],
        "isError": true,
    })
}

fn ok_response(id: Value, result: Value) -> String {
    serde_json::to_string(&RpcResponseBody::Result {
        jsonrpc: "2.0",
        id,
        result,
    })
    .expect("serializing rpc result cannot fail")
}

fn error_response(id: Value, code: i32, message: String) -> String {
    serde_json::to_string(&RpcResponseBody::Error {
        jsonrpc: "2.0",
        id,
        error: RpcError {
            code,
            message,
            data: None,
        },
    })
    .expect("serializing rpc error cannot fail")
}

struct RpcErr {
    code: i32,
    message: String,
}

/// Static tool descriptors returned by `tools/list`. The schemas are
/// JSON Schema fragments; agents use them to validate arguments
/// before calling the tool.
fn tool_descriptors() -> Value {
    let rect_schema = json!({
        "type": "object",
        "properties": {
            "x": { "type": "number" },
            "y": { "type": "number" },
            "width": { "type": "number" },
            "height": { "type": "number" }
        },
        "required": ["x", "y", "width", "height"]
    });
    let capture_args = json!({
        "type": "object",
        "properties": {
            "display": { "type": "string", "description": "Display id from list_displays. Defaults to primary." },
            "rect": rect_schema.clone(),
            "scale": { "type": "number", "description": "HiDPI scale; default = display's reported scale." },
            "hide_cursor": { "type": "boolean", "default": true },
        },
        "additionalProperties": false
    });
    let capture_text_args = json!({
        "type": "object",
        "properties": {
            "display": { "type": "string" },
            "rect": rect_schema.clone(),
            "scale": { "type": "number" },
            "hide_cursor": { "type": "boolean", "default": true },
            "languages": { "type": "array", "items": { "type": "string" }, "description": "BCP-47 codes" },
            "language_correction": { "type": "boolean", "default": true },
        },
        "additionalProperties": false
    });
    let capture_window_args = json!({
        "type": "object",
        "properties": {
            "window": { "type": "string", "minLength": 1, "description": "Window id from list_windows." },
            "ignore_shadows": { "type": "boolean", "default": false, "description": "Omit the native window shadow when the platform supports it." },
            "rect": {
                "type": "object",
                "description": "Window-relative region in logical pixels. Defaults to the full window.",
                "properties": {
                    "x": { "type": "number" },
                    "y": { "type": "number" },
                    "width": { "type": "number" },
                    "height": { "type": "number" }
                },
                "required": ["x", "y", "width", "height"]
            },
        },
        "required": ["window"],
        "additionalProperties": false
    });
    json!([
        {
            "name": "list_displays",
            "description": "List attached displays with id, bounds, and HiDPI scale.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        },
        {
            "name": "list_windows",
            "description": "List capturable app windows with id, app name, title, display id, and bounds.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        },
        {
            "name": "capture_region",
            "description": "Capture a region (or full display) and return it as a PNG image content block.",
            "inputSchema": capture_args
        },
        {
            "name": "capture_window",
            "description": "Capture a full window or a window-relative region and return it as a PNG image content block.",
            "inputSchema": capture_window_args
        },
        {
            "name": "capture_text",
            "description": "Capture a region and return the OCR-recognized text.",
            "inputSchema": capture_text_args.clone()
        },
        {
            "name": "capture_region_and_text",
            "description": "Capture a region and return both the PNG and the OCR text.",
            "inputSchema": capture_text_args
        },
        {
            "name": "recent_captures",
            "description": "Return recent saved captures from Readshot history, newest first.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100, "default": 20 }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "latest_capture",
            "description": "Return the newest saved capture from Readshot history.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        },
        {
            "name": "get_capture",
            "description": "Return one saved capture by history id.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string", "minLength": 1 }
                },
                "required": ["id"],
                "additionalProperties": false
            }
        },
        {
            "name": "search_captures",
            "description": "Search saved captures by OCR text, capture time (local, YYYY-MM-DD HH:MM:SS), display id or size (WxH). Case-insensitive substring match.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "minLength": 1 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100, "default": 20 }
                },
                "required": ["query"],
                "additionalProperties": false
            }
        }
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use readshot_capture::fake::FakeCapturer;
    use readshot_core::{CaptureRecord, FsHistoryStore, HistoryStore};
    use readshot_ocr::fake::FakeOcrEngine;
    use serde_json::Value;
    use std::sync::atomic::{AtomicU64, Ordering};

    static HISTORY_ROOT_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn server() -> McpServer {
        McpServer::new(
            Arc::new(FakeCapturer::new()),
            Arc::new(FakeOcrEngine::with_text("hello mcp")),
        )
    }

    fn server_with_history(records: Vec<CaptureRecord>) -> McpServer {
        let root = unique_history_root();
        let store = FsHistoryStore::new(&root);
        for record in records {
            store.save(&record, b"png").unwrap();
        }
        McpServer::with_history_root(
            Arc::new(FakeCapturer::new()),
            Arc::new(FakeOcrEngine::with_text("hello mcp")),
            Arc::new(store),
            root,
        )
    }

    fn unique_history_root() -> std::path::PathBuf {
        let mut root = std::env::temp_dir();
        let counter = HISTORY_ROOT_COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        root.push(format!(
            "readshot-mcp-test-{}-{counter}-{nanos}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        root
    }

    fn record(
        id: &str,
        captured_at: &str,
        width_px: u32,
        height_px: u32,
        display_id: &str,
        ocr_text: Option<&str>,
    ) -> CaptureRecord {
        serde_json::from_value(json!({
            "id": id,
            "captured_at": captured_at,
            "width_px": width_px,
            "height_px": height_px,
            "display_id": display_id,
            "ocr_text": ocr_text,
            "annotation_model": [],
        }))
        .unwrap()
    }

    async fn call(server: &McpServer, line: &str) -> Value {
        let raw = server.handle(line).await.expect("expected response");
        serde_json::from_str(&raw).expect("response is JSON")
    }

    #[tokio::test]
    async fn initialize_advertises_protocol_and_tool_capability() {
        let s = server();
        let resp = call(
            &s,
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
        )
        .await;
        assert_eq!(resp["id"], 1);
        assert_eq!(resp["result"]["protocolVersion"], MCP_PROTOCOL_VERSION);
        assert!(resp["result"]["capabilities"]["tools"].is_object());
        assert_eq!(resp["result"]["serverInfo"]["name"], "readshot-mcp");
    }

    #[tokio::test]
    async fn tools_list_returns_readshot_tools() {
        let s = server();
        let resp = call(&s, r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#).await;
        let tools = resp["result"]["tools"].as_array().unwrap();
        let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(
            names,
            vec![
                "list_displays",
                "list_windows",
                "capture_region",
                "capture_window",
                "capture_text",
                "capture_region_and_text",
                "recent_captures",
                "latest_capture",
                "get_capture",
                "search_captures"
            ]
        );
    }

    #[tokio::test]
    async fn tools_list_documents_window_shadow_control() {
        let s = server();
        let resp = call(&s, r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#).await;
        let tools = resp["result"]["tools"].as_array().unwrap();
        let capture_window = tools
            .iter()
            .find(|tool| tool["name"] == "capture_window")
            .expect("capture_window tool is advertised");

        assert_eq!(
            capture_window["inputSchema"]["properties"]["ignore_shadows"]["type"],
            "boolean"
        );
    }

    #[tokio::test]
    async fn tools_call_recent_captures_returns_newest_first_limited_records() {
        let s = server_with_history(vec![
            record(
                "00000000-0000-0000-0000-000000000001",
                "2026-01-01T00:00:00Z",
                100,
                50,
                "display-a",
                Some("older receipt"),
            ),
            record(
                "00000000-0000-0000-0000-000000000002",
                "2026-02-01T00:00:00Z",
                300,
                200,
                "display-b",
                Some("newer invoice"),
            ),
        ]);
        let resp = call(
            &s,
            r#"{"jsonrpc":"2.0","id":14,"method":"tools/call","params":{"name":"recent_captures","arguments":{"limit":1}}}"#,
        )
        .await;

        let captures = resp["result"]["structuredContent"]["captures"]
            .as_array()
            .unwrap();
        assert_eq!(captures.len(), 1);
        assert_eq!(captures[0]["id"], "00000000-0000-0000-0000-000000000002");
        assert_eq!(captures[0]["ocr_text"], "newer invoice");
        assert_eq!(captures[0]["width_px"], 300);
        assert_eq!(captures[0]["height_px"], 200);
        assert_eq!(captures[0]["display_id"], "display-b");
        assert_eq!(captures[0]["redacted"], false);
        assert!(captures[0]["image_path"]
            .as_str()
            .unwrap()
            .ends_with("2026/02/00000000-0000-0000-0000-000000000002.png"));
    }

    #[tokio::test]
    async fn tools_call_latest_capture_returns_newest_record() {
        let s = server_with_history(vec![
            record(
                "00000000-0000-0000-0000-000000000005",
                "2026-05-01T00:00:00Z",
                100,
                50,
                "display-a",
                Some("alpha older"),
            ),
            record(
                "00000000-0000-0000-0000-000000000006",
                "2026-06-01T00:00:00Z",
                300,
                200,
                "display-b",
                Some("beta newest"),
            ),
        ]);

        let resp = call(
            &s,
            r#"{"jsonrpc":"2.0","id":17,"method":"tools/call","params":{"name":"latest_capture","arguments":{}}}"#,
        )
        .await;

        assert_eq!(
            resp["result"]["structuredContent"]["capture"]["ocr_text"],
            "beta newest"
        );
        assert!(resp["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("beta newest"));
    }

    #[tokio::test]
    async fn tools_call_get_capture_returns_record_by_id() {
        let wanted_id = "00000000-0000-0000-0000-000000000007";
        let s = server_with_history(vec![
            record(
                wanted_id,
                "2026-07-01T00:00:00Z",
                100,
                50,
                "display-a",
                Some("needle capture"),
            ),
            record(
                "00000000-0000-0000-0000-000000000008",
                "2026-08-01T00:00:00Z",
                300,
                200,
                "display-b",
                Some("other capture"),
            ),
        ]);
        let req = format!(
            r#"{{"jsonrpc":"2.0","id":18,"method":"tools/call","params":{{"name":"get_capture","arguments":{{"id":"{wanted_id}"}}}}}}"#
        );

        let resp = call(&s, &req).await;

        assert_eq!(
            resp["result"]["structuredContent"]["capture"]["id"],
            wanted_id
        );
        assert!(resp["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("needle capture"));
    }

    #[tokio::test]
    async fn a_record_whose_scrub_is_pending_is_withheld() {
        use readshot_core::HistoryStore;
        let root = unique_history_root();
        let store = FsHistoryStore::new(&root);
        let mut r = record(
            "00000000-0000-0000-0000-000000000009",
            "2026-02-01T00:00:00Z",
            4,
            4,
            "d",
            Some("masked ████"),
        );
        store.save(&r, b"png").unwrap();
        r.redacted = true;
        r.redactions_complete = true;
        assert!(store.begin_scrub(&r).unwrap());
        let s = McpServer::with_history_root(
            Arc::new(FakeCapturer::new()),
            Arc::new(FakeOcrEngine::with_text("hello mcp")),
            Arc::new(store),
            root,
        );
        let resp = call(
            &s,
            r#"{"jsonrpc":"2.0","id":31,"method":"tools/call","params":{"name":"recent_captures","arguments":{"limit":1}}}"#,
        )
        .await;
        let capture = &resp["result"]["structuredContent"]["captures"][0];
        // Withheld until its redacted image lands: no text, no image.
        assert!(capture["ocr_text"].is_null(), "{capture}");
        assert!(capture["image_path"].is_null(), "{capture}");
    }

    #[test]
    fn a_record_says_whether_it_is_redacted() {
        let mut r = record(
            "00000000-0000-0000-0000-000000000011",
            "2026-02-01T00:00:00Z",
            4,
            4,
            "d",
            Some("plain"),
        );
        assert_eq!(record_to_json(&r, None)["redacted"], false);
        r.redacted = true;
        r.redactions_complete = true;
        r.ocr_text = Some("masked ████".into());
        let json = record_to_json(&r, None);
        assert_eq!(json["redacted"], true);
        assert_eq!(json["ocr_text"], "masked ████");
        // Unknown redaction list: no text, by design, and still flagged.
        r.redactions_complete = false;
        r.ocr_text = None;
        let json = record_to_json(&r, None);
        assert_eq!(json["redacted"], true);
        assert!(json["ocr_text"].is_null());
        assert!(
            json.get("redactions_complete").is_none(),
            "internal: never served"
        );
    }

    #[tokio::test]
    async fn a_cropped_record_of_an_older_rule_is_never_served_or_found_by_its_old_text() {
        let root = unique_history_root();
        let store = FsHistoryStore::new(&root);
        let mut r = record(
            "00000000-0000-0000-0000-000000000010",
            "2026-02-01T00:00:00Z",
            4,
            4,
            "d",
            Some("cutaway-word ████"),
        );
        r.redacted = true;
        r.geometry_id = Some("crop:9f3c2a1b0e7d6c54".into());
        store.save(&r, b"png").unwrap();
        let s = McpServer::with_history_root(
            Arc::new(FakeCapturer::new()),
            Arc::new(FakeOcrEngine::with_text("hello mcp")),
            Arc::new(store),
            root,
        );
        let resp = call(
            &s,
            r#"{"jsonrpc":"2.0","id":32,"method":"tools/call","params":{"name":"recent_captures","arguments":{"limit":1}}}"#,
        )
        .await;
        let capture = &resp["result"]["structuredContent"]["captures"][0];
        assert!(capture["ocr_text"].is_null(), "{capture}");
        let resp = call(
            &s,
            r#"{"jsonrpc":"2.0","id":33,"method":"tools/call","params":{"name":"search_captures","arguments":{"query":"cutaway"}}}"#,
        )
        .await;
        assert!(!resp.to_string().contains("cutaway-word"), "{resp}");
        assert_eq!(
            resp["result"]["structuredContent"]["captures"]
                .as_array()
                .map(Vec::len),
            Some(0),
            "{resp}"
        );
    }

    #[tokio::test]
    async fn tools_call_search_captures_matches_ocr_text_case_insensitively() {
        let s = server_with_history(vec![
            record(
                "00000000-0000-0000-0000-000000000003",
                "2026-03-01T00:00:00Z",
                100,
                50,
                "display-a",
                Some("Quarterly Budget Notes"),
            ),
            record(
                "00000000-0000-0000-0000-000000000004",
                "2026-04-01T00:00:00Z",
                100,
                50,
                "display-a",
                Some("unrelated"),
            ),
        ]);
        let resp = call(
            &s,
            r#"{"jsonrpc":"2.0","id":15,"method":"tools/call","params":{"name":"search_captures","arguments":{"query":"budget","limit":10}}}"#,
        )
        .await;

        let captures = resp["result"]["structuredContent"]["captures"]
            .as_array()
            .unwrap();
        assert_eq!(captures.len(), 1);
        assert_eq!(captures[0]["id"], "00000000-0000-0000-0000-000000000003");
        assert_eq!(captures[0]["ocr_text"], "Quarterly Budget Notes");
    }

    #[tokio::test]
    async fn tools_call_history_tool_without_store_returns_tool_error() {
        let s = server();
        let resp = call(
            &s,
            r#"{"jsonrpc":"2.0","id":16,"method":"tools/call","params":{"name":"recent_captures","arguments":{}}}"#,
        )
        .await;
        // A runtime failure (no history store configured) is an MCP tool
        // error (isError:true), not a JSON-RPC protocol error.
        assert!(resp.get("error").is_none());
        assert_eq!(resp["result"]["isError"], true);
        assert!(resp["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("history store unavailable"));
    }

    #[tokio::test]
    async fn tools_call_list_displays_returns_fake_display() {
        let s = server();
        let resp = call(
            &s,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"list_displays","arguments":{}}}"#,
        )
        .await;
        let structured = &resp["result"]["structuredContent"];
        let displays = structured["displays"].as_array().unwrap();
        assert_eq!(displays.len(), 1);
        assert_eq!(displays[0]["id"], "fake-0");
    }

    #[tokio::test]
    async fn tools_call_list_windows_returns_fake_window() {
        let s = server();
        let resp = call(
            &s,
            r#"{"jsonrpc":"2.0","id":19,"method":"tools/call","params":{"name":"list_windows","arguments":{}}}"#,
        )
        .await;
        let windows = resp["result"]["structuredContent"]["windows"]
            .as_array()
            .unwrap();
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0]["id"], "fake-window-0");
        assert_eq!(windows[0]["app_name"], "Readshot Test");
    }

    #[tokio::test]
    async fn tools_call_capture_region_returns_base64_png() {
        let s = server();
        let resp = call(
            &s,
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"capture_region","arguments":{"rect":{"x":0,"y":0,"width":64,"height":64}}}}"#,
        )
        .await;
        let b64 = png_block(&resp);
        let bytes = B64.decode(b64).unwrap();
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
    }

    #[tokio::test]
    async fn tools_call_capture_window_returns_base64_png() {
        let s = server();
        let resp = call(
            &s,
            r#"{"jsonrpc":"2.0","id":20,"method":"tools/call","params":{"name":"capture_window","arguments":{"window":"fake-window-0"}}}"#,
        )
        .await;
        let b64 = png_block(&resp);
        let bytes = B64.decode(b64).unwrap();
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
    }

    #[tokio::test]
    async fn tools_call_capture_window_with_rect_crops_relative_to_window() {
        let s = server();
        let resp = call(
            &s,
            r#"{"jsonrpc":"2.0","id":21,"method":"tools/call","params":{"name":"capture_window","arguments":{"window":"fake-window-0","rect":{"x":8,"y":12,"width":32,"height":24}}}}"#,
        )
        .await;
        let b64 = png_block(&resp);
        let bytes = B64.decode(b64).unwrap();
        let img = image::load_from_memory(&bytes).unwrap().to_rgba8();
        assert_eq!(img.width(), 32);
        assert_eq!(img.height(), 24);
    }

    #[tokio::test]
    async fn tools_call_capture_window_with_unknown_window_returns_tool_error() {
        let s = server();
        let resp = call(
            &s,
            r#"{"jsonrpc":"2.0","id":22,"method":"tools/call","params":{"name":"capture_window","arguments":{"window":"missing-window"}}}"#,
        )
        .await;
        // A capture runtime failure surfaces as an MCP tool error
        // (isError:true), not a JSON-RPC protocol error.
        assert!(resp.get("error").is_none());
        assert_eq!(resp["result"]["isError"], true);
        assert!(resp["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("window not found: missing-window"));
    }

    #[tokio::test]
    async fn tools_call_capture_text_ocr_failure_returns_tool_error() {
        let s = McpServer::new(
            Arc::new(FakeCapturer::new()),
            Arc::new(FakeOcrEngine::failing("vision crashed")),
        );
        let resp = call(
            &s,
            r#"{"jsonrpc":"2.0","id":23,"method":"tools/call","params":{"name":"capture_text","arguments":{"rect":{"x":0,"y":0,"width":32,"height":32}}}}"#,
        )
        .await;
        // An OCR backend failure surfaces as an MCP tool error
        // (isError:true) carrying the backend message, not a JSON-RPC
        // protocol error — mirrors the capture-failure contract.
        assert!(resp.get("error").is_none());
        assert_eq!(resp["result"]["isError"], true);
        assert!(resp["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("vision crashed"));
    }

    #[test]
    fn rust_log_sets_the_log_level_and_info_is_the_default() {
        use tracing_subscriber::filter::LevelFilter;
        assert_eq!(log_filter(None).max_level_hint(), Some(LevelFilter::INFO));
        assert_eq!(
            log_filter(Some("debug")).max_level_hint(),
            Some(LevelFilter::DEBUG)
        );
        assert_eq!(
            log_filter(Some("warn")).max_level_hint(),
            Some(LevelFilter::WARN)
        );
    }

    #[tokio::test]
    async fn tools_call_capture_text_returns_text() {
        let s = server();
        let resp = call(
            &s,
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"capture_text","arguments":{"rect":{"x":0,"y":0,"width":32,"height":32}}}}"#,
        )
        .await;
        assert_eq!(resp["result"]["structuredContent"]["text"], "hello mcp",);
    }

    /// The MCP capture tools return the GUI's layout text
    /// (`readshot_core::text_lines::layout_text`, which
    /// `CaptureCoordinator::recognise` returns), not the engine's flat
    /// lines. The app's `cli_ocr_text_equals_the_gui_pipeline` ties the
    /// same core function to the coordinator.
    #[tokio::test]
    async fn capture_text_tools_return_the_gui_layout_text() {
        let lines = FakeOcrEngine::layout_fixture_lines();
        let gui =
            readshot_core::text_lines::TextDocument::from_recognized(&lines, 32, 32).layout_text;
        let flat: Vec<&str> = lines.iter().map(|l| l.text.as_str()).collect();
        assert_ne!(gui, flat.join("\n"));
        let s = McpServer::new(
            Arc::new(FakeCapturer::new()),
            Arc::new(FakeOcrEngine::with_lines(lines)),
        );
        for tool in ["capture_text", "capture_region_and_text"] {
            let req = format!(
                r#"{{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{{"name":"{tool}","arguments":{{"rect":{{"x":0,"y":0,"width":32,"height":32}}}}}}}}"#
            );
            let resp = call(&s, &req).await;
            assert_eq!(resp["result"]["structuredContent"]["text"], gui, "{tool}");
        }
    }

    #[tokio::test]
    async fn tools_call_capture_region_and_text_returns_both() {
        let s = server();
        let resp = call(
            &s,
            r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"capture_region_and_text","arguments":{"rect":{"x":0,"y":0,"width":32,"height":32}}}}"#,
        )
        .await;
        let bytes = B64.decode(png_block(&resp)).unwrap();
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
        let payload = &resp["result"]["structuredContent"];
        assert_eq!(payload["text"], "hello mcp");
        // The other fields ride in one text block, as JSON.
        let texts: Vec<_> = resp["result"]["content"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["type"] == "text")
            .collect();
        assert_eq!(texts.len(), 1);
        let text: Value = serde_json::from_str(texts[0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(text["text"], "hello mcp");
        assert!(text.get("image_base64").is_none());
    }

    /// The PNG of an image tool result, checked to be sent exactly once:
    /// as an MCP image content block, never in a text block or in
    /// `structuredContent` (no tool declares an `outputSchema`).
    fn png_block(resp: &Value) -> &str {
        let result = &resp["result"];
        assert!(result["structuredContent"].get("image_base64").is_none());
        let content = result["content"].as_array().unwrap();
        let images: Vec<_> = content.iter().filter(|c| c["type"] == "image").collect();
        assert_eq!(images.len(), 1);
        assert_eq!(images[0]["mimeType"], "image/png");
        let data = images[0]["data"].as_str().unwrap();
        for c in content.iter().filter(|c| c["type"] == "text") {
            assert!(!c["text"].as_str().unwrap().contains(data));
        }
        data
    }

    #[tokio::test]
    async fn unknown_method_returns_method_not_found() {
        let s = server();
        let resp = call(&s, r#"{"jsonrpc":"2.0","id":7,"method":"nope/unknown"}"#).await;
        assert_eq!(resp["error"]["code"], codes::METHOD_NOT_FOUND);
    }

    #[tokio::test]
    async fn unknown_tool_returns_method_not_found() {
        let s = server();
        let resp = call(
            &s,
            r#"{"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"nope","arguments":{}}}"#,
        )
        .await;
        assert_eq!(resp["error"]["code"], codes::METHOD_NOT_FOUND);
    }

    #[tokio::test]
    async fn unknown_display_returns_invalid_params() {
        let s = server();
        let resp = call(
            &s,
            r#"{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"capture_region","arguments":{"display":"missing"}}}"#,
        )
        .await;
        assert_eq!(resp["error"]["code"], codes::INVALID_PARAMS);
    }

    #[tokio::test]
    async fn malformed_rect_returns_invalid_params() {
        let s = server();
        // Negative dimensions are rejected by Rect::from_xywh, which
        // surfaces as INVALID_PARAMS through `parse_rect_value`.
        let resp = call(
            &s,
            r#"{"jsonrpc":"2.0","id":10,"method":"tools/call","params":{"name":"capture_region","arguments":{"rect":{"x":0,"y":0,"width":-10,"height":-10}}}}"#,
        )
        .await;
        assert_eq!(resp["error"]["code"], codes::INVALID_PARAMS);
    }

    #[tokio::test]
    async fn invalid_scale_returns_invalid_params() {
        let s = server();
        let resp = call(
            &s,
            r#"{"jsonrpc":"2.0","id":23,"method":"tools/call","params":{"name":"capture_region","arguments":{"scale":"2"}}}"#,
        )
        .await;
        assert_eq!(resp["error"]["code"], codes::INVALID_PARAMS);
        assert!(resp["error"]["message"]
            .as_str()
            .unwrap()
            .contains("scale must be a number"));
    }

    #[tokio::test]
    async fn non_object_tool_arguments_return_invalid_params() {
        let s = server();
        let resp = call(
            &s,
            r#"{"jsonrpc":"2.0","id":26,"method":"tools/call","params":{"name":"capture_region","arguments":"rect=0,0,64,64"}}"#,
        )
        .await;

        assert_eq!(resp["error"]["code"], codes::INVALID_PARAMS);
        assert!(resp["error"]["message"]
            .as_str()
            .unwrap()
            .contains("arguments must be an object"));
    }

    #[tokio::test]
    async fn unknown_tool_argument_returns_invalid_params() {
        let s = server();
        let resp = call(
            &s,
            r#"{"jsonrpc":"2.0","id":27,"method":"tools/call","params":{"name":"capture_region","arguments":{"rectangle":{"x":0,"y":0,"width":64,"height":64}}}}"#,
        )
        .await;

        assert_eq!(resp["error"]["code"], codes::INVALID_PARAMS);
        assert!(resp["error"]["message"]
            .as_str()
            .unwrap()
            .contains("unknown argument `rectangle`"));
    }

    /// Every tool's schema says `additionalProperties: false`, so every
    /// tool refuses an argument it doesn't know (history and list tools
    /// used to ignore one, so a typo like `limt` silently did nothing).
    #[tokio::test]
    async fn every_tool_refuses_an_unknown_argument() {
        let s = server();
        for (i, tool) in [
            "list_displays",
            "list_windows",
            "recent_captures",
            "latest_capture",
            "get_capture",
            "search_captures",
        ]
        .into_iter()
        .enumerate()
        {
            let resp = call(
                &s,
                &format!(
                    r#"{{"jsonrpc":"2.0","id":{i},"method":"tools/call","params":{{"name":"{tool}","arguments":{{"limt":3}}}}}}"#
                ),
            )
            .await;
            assert_eq!(
                resp["error"]["code"],
                codes::INVALID_PARAMS,
                "{tool}: {resp}"
            );
            assert!(
                resp["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("unknown argument `limt`"),
                "{tool}: {resp}"
            );
        }
    }

    #[tokio::test]
    async fn oversized_scaled_capture_returns_invalid_params() {
        let s = server();
        let resp = call(
            &s,
            r#"{"jsonrpc":"2.0","id":28,"method":"tools/call","params":{"name":"capture_region","arguments":{"rect":{"x":0,"y":0,"width":10000,"height":10000},"scale":2}}}"#,
        )
        .await;

        assert_eq!(resp["error"]["code"], codes::INVALID_PARAMS);
        assert!(resp["error"]["message"]
            .as_str()
            .unwrap()
            .contains("too large"));
    }

    #[tokio::test]
    async fn invalid_ocr_languages_return_invalid_params() {
        let s = server();
        let resp = call(
            &s,
            r#"{"jsonrpc":"2.0","id":24,"method":"tools/call","params":{"name":"capture_text","arguments":{"languages":["en-US",42]}}}"#,
        )
        .await;
        assert_eq!(resp["error"]["code"], codes::INVALID_PARAMS);
        assert!(resp["error"]["message"]
            .as_str()
            .unwrap()
            .contains("languages must be an array of strings"));
    }

    #[tokio::test]
    async fn rect_missing_field_returns_invalid_params() {
        let s = server();
        let resp = call(
            &s,
            r#"{"jsonrpc":"2.0","id":13,"method":"tools/call","params":{"name":"capture_region","arguments":{"rect":{"x":0,"y":0}}}}"#,
        )
        .await;
        assert_eq!(resp["error"]["code"], codes::INVALID_PARAMS);
    }

    #[tokio::test]
    async fn parse_error_returns_minus_32700() {
        let s = server();
        let raw = s.handle("not json").await.unwrap();
        let resp: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(resp["error"]["code"], codes::PARSE_ERROR);
    }

    #[tokio::test]
    async fn structurally_invalid_request_returns_invalid_request() {
        let s = server();
        let raw = s.handle(r#"{"jsonrpc":"2.0","id":25}"#).await.unwrap();
        let resp: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(resp["error"]["code"], codes::INVALID_REQUEST);
    }

    #[tokio::test]
    async fn missing_jsonrpc_field_returns_invalid_request() {
        let s = server();
        let raw = s.handle(r#"{"id":11,"method":"ping"}"#).await.unwrap();
        let resp: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(resp["error"]["code"], codes::INVALID_REQUEST);
    }

    #[tokio::test]
    async fn notification_yields_no_response() {
        let s = server();
        let resp = s.handle(r#"{"jsonrpc":"2.0","method":"ping"}"#).await;
        assert!(resp.is_none(), "notifications must not produce a reply");
    }

    #[tokio::test]
    async fn empty_line_yields_no_response() {
        let s = server();
        assert!(s.handle("   \n").await.is_none());
        assert!(s.handle("").await.is_none());
    }

    #[tokio::test]
    async fn ping_returns_empty_object() {
        let s = server();
        let resp = call(&s, r#"{"jsonrpc":"2.0","id":12,"method":"ping"}"#).await;
        assert_eq!(resp["result"], serde_json::json!({}));
    }

    // ── W5c: what each tool hands the capturer and the OCR engine ──
    //
    // This crate has no `async-trait` dependency, so the recorders spell
    // out the boxed-future signatures the trait's macro generates.

    type BoxFuture<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

    #[derive(Default)]
    struct RecordingCapturer {
        inner: FakeCapturer,
        regions: std::sync::Mutex<Vec<CaptureRequest>>,
        windows: std::sync::Mutex<Vec<WindowCaptureRequest>>,
    }

    impl Capturer for RecordingCapturer {
        fn list_displays<'s, 'f>(&'s self) -> BoxFuture<'f, Result<Vec<DisplayInfo>, CaptureError>>
        where
            's: 'f,
            Self: 'f,
        {
            self.inner.list_displays()
        }

        fn capture_region<'s, 'f>(
            &'s self,
            req: CaptureRequest,
        ) -> BoxFuture<'f, Result<RgbaImage, CaptureError>>
        where
            's: 'f,
            Self: 'f,
        {
            self.regions.lock().unwrap().push(req.clone());
            self.inner.capture_region(req)
        }

        fn list_windows<'s, 'f>(&'s self) -> BoxFuture<'f, Result<Vec<WindowInfo>, CaptureError>>
        where
            's: 'f,
            Self: 'f,
        {
            self.inner.list_windows()
        }

        fn capture_window<'s, 'f>(
            &'s self,
            req: WindowCaptureRequest,
        ) -> BoxFuture<'f, Result<RgbaImage, CaptureError>>
        where
            's: 'f,
            Self: 'f,
        {
            self.windows.lock().unwrap().push(req.clone());
            self.inner.capture_window(req)
        }
    }

    struct RecordingOcr {
        inner: FakeOcrEngine,
        requests: std::sync::Mutex<Vec<(Vec<String>, bool)>>,
    }

    impl OCREngine for RecordingOcr {
        fn supported_languages(&self) -> Vec<String> {
            self.inner.supported_languages()
        }

        fn recognise<'s, 'f>(
            &'s self,
            req: OCRRequest,
        ) -> BoxFuture<'f, Result<readshot_ocr::OCRResult, OCRError>>
        where
            's: 'f,
            Self: 'f,
        {
            self.requests
                .lock()
                .unwrap()
                .push((req.languages.clone(), req.use_language_correction));
            self.inner.recognise(req)
        }
    }

    fn recording_server() -> (McpServer, Arc<RecordingCapturer>, Arc<RecordingOcr>) {
        let cap = Arc::new(RecordingCapturer::default());
        let ocr = Arc::new(RecordingOcr {
            inner: FakeOcrEngine::with_text("hello mcp"),
            requests: std::sync::Mutex::new(Vec::new()),
        });
        let server = McpServer::new(cap.clone(), ocr.clone());
        (server, cap, ocr)
    }

    fn tool_call_line(name: &str, arguments: Value) -> String {
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {"name": name, "arguments": arguments},
        })
        .to_string()
    }

    /// MCP-15, MCP-19: the cursor is hidden unless `hide_cursor: false`,
    /// for every region tool; a non-bool is an invalid-params error.
    #[tokio::test]
    async fn hide_cursor_reaches_the_capture_request() {
        for tool in ["capture_region", "capture_text", "capture_region_and_text"] {
            for (args, hidden) in [
                (json!({}), true),
                (json!({"hide_cursor": true}), true),
                (json!({"hide_cursor": false}), false),
            ] {
                let (server, cap, _) = recording_server();
                let resp = call(&server, &tool_call_line(tool, args.clone())).await;
                assert_eq!(resp["result"]["isError"], false, "{tool} {args}: {resp}");
                let reqs = cap.regions.lock().unwrap().clone();
                assert_eq!(reqs.len(), 1, "{tool}");
                assert_eq!(reqs[0].hide_cursor, hidden, "{tool} {args}");
                assert_eq!(reqs[0].display_id, "fake-0", "{tool}: the primary display");
                assert_eq!(reqs[0].scale, 1.0, "{tool}: the display's scale");
            }

            let (server, cap, _) = recording_server();
            let resp = call(&server, &tool_call_line(tool, json!({"hide_cursor": "no"}))).await;
            assert_eq!(resp["error"]["code"], -32602, "{tool}: {resp}");
            assert!(
                cap.regions.lock().unwrap().is_empty(),
                "{tool}: nothing captured"
            );
        }
    }

    /// MCP-26, MCP-27: languages and `language_correction` reach the OCR
    /// request (correction is on by default and can be turned off); a
    /// non-bool is an invalid-params error.
    #[tokio::test]
    async fn language_hints_and_correction_reach_the_ocr_request() {
        for tool in ["capture_text", "capture_region_and_text"] {
            for (args, expected) in [
                (json!({}), (Vec::<String>::new(), true)),
                (
                    json!({"languages": ["en-US", "fr-FR"], "language_correction": false}),
                    (vec!["en-US".to_string(), "fr-FR".to_string()], false),
                ),
                (json!({"language_correction": true}), (Vec::new(), true)),
            ] {
                let (server, _, ocr) = recording_server();
                let resp = call(&server, &tool_call_line(tool, args.clone())).await;
                assert_eq!(resp["result"]["isError"], false, "{tool} {args}: {resp}");
                assert_eq!(
                    ocr.requests.lock().unwrap().clone(),
                    vec![expected],
                    "{tool} {args}"
                );
            }

            let (server, _, ocr) = recording_server();
            let resp = call(
                &server,
                &tool_call_line(tool, json!({"language_correction": "off"})),
            )
            .await;
            assert_eq!(resp["error"]["code"], -32602, "{tool}: {resp}");
            assert!(ocr.requests.lock().unwrap().is_empty());
        }
    }

    /// MCP-24: `ignore_shadows` defaults to false and reaches the window
    /// capture; a non-bool is an invalid-params error.
    #[tokio::test]
    async fn ignore_shadows_reaches_the_window_request() {
        for (args, ignore) in [
            (json!({"window": "fake-window-0"}), false),
            (
                json!({"window": "fake-window-0", "ignore_shadows": false}),
                false,
            ),
            (
                json!({"window": "fake-window-0", "ignore_shadows": true}),
                true,
            ),
        ] {
            let (server, cap, _) = recording_server();
            let resp = call(&server, &tool_call_line("capture_window", args.clone())).await;
            assert_eq!(resp["result"]["isError"], false, "{args}: {resp}");
            let reqs = cap.windows.lock().unwrap().clone();
            assert_eq!(reqs.len(), 1);
            assert_eq!(reqs[0].ignore_shadows, ignore, "{args}");
        }

        let (server, cap, _) = recording_server();
        let resp = call(
            &server,
            &tool_call_line(
                "capture_window",
                json!({"window": "fake-window-0", "ignore_shadows": 1}),
            ),
        )
        .await;
        assert_eq!(resp["error"]["code"], -32602, "{resp}");
        assert!(cap.windows.lock().unwrap().is_empty());
    }

    /// MCP-10: `tools/call` without a `name` is an invalid-params error.
    #[tokio::test]
    async fn tools_call_without_a_name_is_invalid_params() {
        let s = server();
        for params in [json!({}), json!({"name": 7}), json!({"arguments": {}})] {
            let line = json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": params})
                .to_string();
            let resp = call(&s, &line).await;
            assert_eq!(resp["id"], 3);
            assert_eq!(resp["error"]["code"], -32602, "{params}: {resp}");
            assert!(resp["error"]["message"]
                .as_str()
                .unwrap()
                .contains("missing `name`"));
        }
    }

    // ── W5f: end-to-end bugs ──

    /// B7: an explicit `"id": null` is a request and gets a reply with
    /// `id: null`; only a missing `id` is a notification.
    #[tokio::test]
    async fn a_null_id_is_a_request_not_a_notification() {
        let s = server();
        let resp = call(&s, r#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#).await;
        assert_eq!(resp["id"], Value::Null);
        assert_eq!(resp["result"], json!({}));
        let resp = call(&s, r#"{"jsonrpc":"2.0","id":null,"method":"nope"}"#).await;
        assert_eq!(resp["id"], Value::Null);
        assert_eq!(resp["error"]["code"], codes::METHOD_NOT_FOUND);
        assert!(s
            .handle(r#"{"jsonrpc":"2.0","method":"nope"}"#)
            .await
            .is_none());
    }

    /// B2, B3: a rect partly off the display captures exactly its
    /// overlap; one entirely off is invalid params. B4: zero-sized
    /// rects are invalid params, for display and window captures.
    #[tokio::test]
    async fn capture_rects_are_clipped_to_the_display_and_zero_sizes_rejected() {
        // The fake display is 256x256.
        for tool in ["capture_region", "capture_text", "capture_region_and_text"] {
            for (rect, expected) in [
                (
                    json!({"x": -100, "y": 0, "width": 200, "height": 50}),
                    (0.0, 0.0, 100.0, 50.0),
                ),
                (
                    json!({"x": 200, "y": 240, "width": 100, "height": 100}),
                    (200.0, 240.0, 56.0, 16.0),
                ),
            ] {
                let (server, cap, _) = recording_server();
                let resp = call(&server, &tool_call_line(tool, json!({"rect": rect}))).await;
                assert_eq!(resp["result"]["isError"], false, "{tool} {rect}: {resp}");
                let r = cap.regions.lock().unwrap()[0].rect;
                assert_eq!(
                    (r.x(), r.y(), r.width(), r.height()),
                    expected,
                    "{tool} {rect}"
                );
            }
            for rect in [
                json!({"x": 5000, "y": 5000, "width": 100, "height": 100}),
                json!({"x": 0, "y": 0, "width": 0, "height": 10}),
                json!({"x": 0, "y": 0, "width": 10, "height": 0}),
            ] {
                let (server, cap, _) = recording_server();
                let resp = call(&server, &tool_call_line(tool, json!({"rect": rect}))).await;
                assert_eq!(resp["error"]["code"], -32602, "{tool} {rect}: {resp}");
                assert!(cap.regions.lock().unwrap().is_empty(), "{tool} {rect}");
            }
        }
        let (server, _, _) = recording_server();
        let resp = call(
            &server,
            &tool_call_line(
                "capture_window",
                json!({"window": "fake-window-0", "rect": {"x": 0, "y": 0, "width": 0, "height": 10}}),
            ),
        )
        .await;
        assert_eq!(resp["error"]["code"], -32602, "{resp}");
        assert!(resp["error"]["message"]
            .as_str()
            .unwrap()
            .contains("positive width and height"));
    }

    /// A numeric window id is a type error, not a missing id.
    #[tokio::test]
    async fn a_numeric_window_id_says_it_must_be_a_string() {
        let s = server();
        let resp = call(
            &s,
            &tool_call_line("capture_window", json!({"window": 3170})),
        )
        .await;
        assert_eq!(resp["error"]["code"], -32602, "{resp}");
        assert!(resp["error"]["message"]
            .as_str()
            .unwrap()
            .contains("window must be a string"));
    }

    /// B9: a window on no display has `display_id: null`.
    #[test]
    fn a_window_on_no_display_has_a_null_display_id() {
        let window = WindowInfo {
            id: WindowId("6874".into()),
            title: String::new(),
            app_name: "Brave".into(),
            display_id: None,
            bounds: Rect::from_xywh(0.0, -72.0, 1512.0, 40.0).unwrap(),
        };
        assert_eq!(window_to_json(&window)["display_id"], Value::Null);
    }
}
