//! The stdio JSON-RPC protocol layer: `--mcp` argument parsing,
//! the NDJSON serve loop, request dispatch, and the `initialize`
//! negotiation. Stdout carries JSON-RPC only; the one stderr write
//! in `run` is the usage/error surface and never touches stdout.

use std::io::{BufRead, Write};
use std::path::PathBuf;

use serde_json::{Value, json};

use super::call_tool;
use super::executor::{Executor, ProdExecutor};
use super::tools_schema::tools_list;

/// Protocol versions negotiated at `initialize`, newest first; the
/// first entry is also the fallback offered to a client asking for a
/// version outside this list (per MCP negotiation, the client then
/// decides whether to continue).
const SUPPORTED_PROTOCOL_VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

/// Per-connection server state: whether `initialize` has completed.
/// `tools/list` and `tools/call` are refused with -32002 until then.
#[derive(Debug, Default)]
pub(crate) struct ServerState {
    pub(crate) initialized: bool,
}

/// Runs the `--mcp` entry point with the arguments after `--mcp`:
/// only `--portable <dir>` / `--portable=<dir>` is accepted (the root
/// defaults to [`crate::fsutil::portable_root`]); anything else is a
/// usage error on stderr with exit code 2. Serves until stdin EOF.
pub(crate) fn run(rest: &[String]) -> i32 {
    let root = match parse_mcp_root(rest) {
        Ok(root) => root,
        Err(error) => {
            eprintln!("{error}");
            eprintln!("Usage: reims-studio --mcp [--portable <dir>]");
            return 2;
        }
    };
    let executor = ProdExecutor::new(root);
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let code = match serve(stdin.lock(), stdout.lock(), &executor) {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("reims-mcp: {error}");
            1
        }
    };
    // EOF (clean client disconnect): release whatever this process
    // holds locally, so no guest key/button is left down. Holds taken
    // through a running GUI live in that process's ledger and are
    // released there by its sweeper at TTL — see docs/MCP.md.
    crate::cli_cmd::release_all_local();
    code
}

/// Parses the `--mcp` remainder into the portable root: `--portable`
/// with a separate or `=`-joined non-empty value, last one wins (the
/// same shape as `--cli` parsing); unknown words are a usage error.
pub(crate) fn parse_mcp_root(rest: &[String]) -> Result<PathBuf, String> {
    let mut root: Option<PathBuf> = None;
    let mut index = 0;
    while index < rest.len() {
        let arg = &rest[index];
        if arg == "--portable" {
            let value = rest
                .get(index + 1)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| String::from("--portable requires a directory"))?;
            root = Some(PathBuf::from(value));
            index += 2;
        } else if let Some(value) = arg.strip_prefix("--portable=") {
            if value.is_empty() {
                return Err(String::from("--portable requires a directory"));
            }
            root = Some(PathBuf::from(value));
            index += 1;
        } else {
            return Err(format!("Unknown option: {arg}"));
        }
    }
    Ok(root.unwrap_or_else(crate::fsutil::portable_root))
}

/// Longest accepted stdin message (one NDJSON line, newline excluded).
/// A line past this is answered with a parse error and drained, so the
/// server keeps serving instead of buffering without bound.
pub(crate) const MAX_LINE_BYTES: usize = 1024 * 1024;

/// The NDJSON serve loop: one JSON-RPC message per line in, one
/// response line (plus flush) per request out; notifications produce
/// no output, blank lines are skipped, and stdin EOF ends the loop.
/// Lines are bounded ([`MAX_LINE_BYTES`]) and invalid UTF-8 is a
/// per-line parse error, never the end of the server.
pub(crate) fn serve<R: BufRead, W: Write>(
    mut input: R,
    mut output: W,
    exec: &dyn Executor,
) -> std::io::Result<()> {
    let mut state = ServerState::default();
    loop {
        let Some(frame) = read_frame(&mut input)? else {
            return Ok(());
        };
        let response = match frame {
            Frame::TooLarge => error_response(
                Value::Null,
                -32700,
                format!("Parse error: request line exceeds {MAX_LINE_BYTES} bytes"),
            ),
            Frame::Line(bytes) => match std::str::from_utf8(&bytes) {
                // One bad line is answered and skipped: the old
                // read_line turned invalid UTF-8 into an io::Error
                // that ended the whole server.
                Err(_) => error_response(
                    Value::Null,
                    -32700,
                    String::from("Parse error: request is not valid UTF-8"),
                ),
                Ok(line) if line.trim().is_empty() => continue,
                Ok(line) => match handle_line(line, &mut state, exec) {
                    Some(response) => response,
                    None => continue,
                },
            },
        };
        write_response(&mut output, &response)?;
    }
}

/// One stdin frame: a line, or a line that outgrew [`MAX_LINE_BYTES`].
enum Frame {
    Line(Vec<u8>),
    TooLarge,
}

/// Reads one bounded line, draining the rest of an oversized one so the
/// next frame starts at a line boundary. `None` is EOF.
fn read_frame<R: BufRead>(input: &mut R) -> std::io::Result<Option<Frame>> {
    let mut bytes = Vec::new();
    let read = {
        let mut limited = std::io::Read::take(&mut *input, MAX_LINE_BYTES as u64 + 1);
        limited.read_until(b'\n', &mut bytes)?
    };
    if read == 0 {
        return Ok(None);
    }
    // A newline at exactly MAX_LINE_BYTES + 1 is a full line of exactly the
    // cap; anything else past the cap is truncated.
    let complete_at_cap = bytes.len() == MAX_LINE_BYTES + 1 && bytes.last() == Some(&b'\n');
    if bytes.len() > MAX_LINE_BYTES && !complete_at_cap {
        if bytes.last() != Some(&b'\n') {
            drain_line(input)?;
        }
        return Ok(Some(Frame::TooLarge));
    }
    Ok(Some(Frame::Line(bytes)))
}

/// Discards the rest of an oversized line through the reader's own
/// buffer: at most one buffered chunk is held at a time, so a 1 GB line
/// costs no more memory than a short one (reading the remainder into a
/// fresh `Vec` buffered the whole line).
fn drain_line<R: BufRead>(input: &mut R) -> std::io::Result<()> {
    loop {
        let buffered = input.fill_buf()?;
        if buffered.is_empty() {
            return Ok(());
        }
        let newline = buffered.iter().position(|byte| *byte == b'\n');
        let consumed = newline.map_or(buffered.len(), |newline| newline + 1);
        input.consume(consumed);
        if newline.is_some() {
            return Ok(());
        }
    }
}

/// Writes one JSON-RPC reply line and flushes it.
fn write_response<W: Write>(output: &mut W, response: &Value) -> std::io::Result<()> {
    // Serializing a `Value` built only from JSON data cannot fail in
    // practice; the fallback keeps stdout protocol-clean (a hard-coded
    // parse-error line) even then.
    let mut outgoing = serde_json::to_string(response).unwrap_or_else(|_| {
        String::from(
            "{\"jsonrpc\":\"2.0\",\"id\":null,\"error\":{\"code\":-32700,\"message\":\"Parse error\"}}",
        )
    });
    outgoing.push('\n');
    output.write_all(outgoing.as_bytes())?;
    output.flush()
}

/// Handles one input line: a single JSON-RPC message, or a batch array
/// processed element by element (the replies ride back as one JSON
/// array on one line; an all-notification batch answers nothing).
/// Broken JSON is a -32700 with `id: null`.
pub(crate) fn handle_line(
    line: &str,
    state: &mut ServerState,
    exec: &dyn Executor,
) -> Option<Value> {
    let parsed: Value = match serde_json::from_str(line) {
        Ok(value) => value,
        Err(_) => {
            return Some(error_response(
                Value::Null,
                -32700,
                String::from("Parse error"),
            ));
        }
    };
    match &parsed {
        Value::Array(items) => {
            if items.is_empty() {
                return Some(error_response(
                    Value::Null,
                    -32600,
                    String::from("Invalid Request: empty batch"),
                ));
            }
            let responses: Vec<Value> = items
                .iter()
                .filter_map(|item| handle_value(item, state, exec))
                .collect();
            if responses.is_empty() {
                None
            } else {
                Some(Value::Array(responses))
            }
        }
        other => handle_value(other, state, exec),
    }
}

/// Dispatches one JSON-RPC message value. A message without an `id`
/// member is a notification: processed (where meaningful) but never
/// answered; unknown notifications are ignored.
fn handle_value(value: &Value, state: &mut ServerState, exec: &dyn Executor) -> Option<Value> {
    let Some(object) = value.as_object() else {
        return Some(error_response(
            Value::Null,
            -32600,
            String::from("Invalid Request: message must be an object"),
        ));
    };
    if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Some(error_response(
            sanitize_id(object.get("id")),
            -32600,
            String::from("Invalid Request: jsonrpc must be \"2.0\""),
        ));
    }
    let Some(method) = object.get("method").and_then(Value::as_str) else {
        return Some(error_response(
            sanitize_id(object.get("id")),
            -32600,
            String::from("Invalid Request: method must be a string"),
        ));
    };
    let is_notification = !object.contains_key("id");
    let id = sanitize_id(object.get("id"));
    match method {
        "initialize" => {
            state.initialized = true;
            if is_notification {
                None
            } else {
                Some(success_response(
                    id,
                    initialize_result(object.get("params")),
                ))
            }
        }
        "notifications/initialized" => {
            state.initialized = true;
            if is_notification {
                None
            } else {
                Some(success_response(id, json!({})))
            }
        }
        "ping" => {
            if is_notification {
                None
            } else {
                Some(success_response(id, json!({})))
            }
        }
        "tools/list" => {
            if is_notification {
                return None;
            }
            if !state.initialized {
                return Some(not_initialized(id));
            }
            Some(success_response(id, json!({ "tools": tools_list() })))
        }
        "tools/call" => {
            if is_notification {
                return None;
            }
            if !state.initialized {
                return Some(not_initialized(id));
            }
            match call_tool(object.get("params"), exec) {
                Ok(result) => Some(success_response(id, result)),
                Err(message) => Some(error_response(id, -32602, message)),
            }
        }
        _ => {
            if is_notification {
                None
            } else {
                Some(error_response(
                    id,
                    -32601,
                    format!("Method not found: {method}"),
                ))
            }
        }
    }
}

fn not_initialized(id: Value) -> Value {
    error_response(
        id,
        -32002,
        String::from("Server not initialized: send initialize first"),
    )
}

/// The `id` to echo back: JSON-RPC ids are strings, numbers or null;
/// anything else (a malformed client) is answered with `null`.
fn sanitize_id(id: Option<&Value>) -> Value {
    match id {
        Some(value @ (Value::String(_) | Value::Number(_) | Value::Null)) => value.clone(),
        _ => Value::Null,
    }
}

fn success_response(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn error_response(id: Value, code: i32, message: String) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message },
    })
}

/// The `initialize` result: the client's requested protocol version
/// when supported, else the newest supported one; `tools` is the only
/// capability this server offers.
fn initialize_result(params: Option<&Value>) -> Value {
    let requested = params
        .and_then(|params| params.get("protocolVersion"))
        .and_then(Value::as_str);
    let version = requested
        .filter(|version| SUPPORTED_PROTOCOL_VERSIONS.contains(version))
        .unwrap_or(SUPPORTED_PROTOCOL_VERSIONS[0]);
    json!({
        "protocolVersion": version,
        "capabilities": { "tools": {} },
        "serverInfo": {
            "name": "reims-studio",
            "version": env!("CARGO_PKG_VERSION"),
        },
        "instructions": format!(
            "Drives the VMs of Reims Studio; every per-VM tool accepts a vm \
             name and defaults to the default VM ({}). Pointer coordinates are \
             USB-tablet device units 0..=32767 unless ref_width/ref_height are \
             given to scale from screenshot pixels. vm_suspend, vm_resume and \
             vm_restart are asynchronous: they return a job_id immediately \
             (job_status reports the outcome); vm_start and vm_stop block \
             until done.",
            reims_engine_mgr::DEFAULT_VM
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::{Frame, MAX_LINE_BYTES, read_frame};
    use std::io::Cursor;

    /// A line far past the cap is drained to its newline through a fixed
    /// buffer, so the next frame is the valid request that follows it, not
    /// a tail of the oversized line.
    #[test]
    fn a_line_far_past_the_cap_is_drained_and_the_next_request_parses() {
        let valid = br#"{"jsonrpc":"2.0","id":7,"method":"ping"}"#;
        let mut input = vec![b'a'; MAX_LINE_BYTES * 3 + 17];
        input.push(b'\n');
        input.extend_from_slice(valid);
        input.push(b'\n');
        let mut reader = Cursor::new(input);

        let first = read_frame(&mut reader)
            .expect("first frame reads")
            .expect("not EOF");
        assert!(
            matches!(first, Frame::TooLarge),
            "the oversized line is refused"
        );

        let second = read_frame(&mut reader)
            .expect("second frame reads")
            .expect("not EOF");
        let Frame::Line(line) = second else {
            panic!("the valid request after the oversized line must be the next frame");
        };
        assert_eq!(line, [valid.as_slice(), b"\n"].concat());

        assert!(
            read_frame(&mut reader).expect("eof reads").is_none(),
            "the input ends at the second newline"
        );
    }

    /// The drain also ends at EOF: an oversized final line without a
    /// newline consumes the rest of the input instead of leaving a tail
    /// to be misread as another frame.
    #[test]
    fn an_oversized_final_line_without_a_newline_drains_to_eof() {
        let input = vec![b'a'; MAX_LINE_BYTES * 2 + 5];
        assert_ne!(input.last(), Some(&b'\n'));
        let mut reader = Cursor::new(input);

        let frame = read_frame(&mut reader)
            .expect("frame reads")
            .expect("not EOF");
        assert!(matches!(frame, Frame::TooLarge));
        assert!(read_frame(&mut reader).expect("eof reads").is_none());
    }
}
