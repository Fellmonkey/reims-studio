//! `GET /clipboard/bytes/<id>/<name>`: one stored file entry, answered
//! from the shared payload. The payload bytes sit behind an `Arc`, so the
//! clone under the clipboard lock is O(1) and the response is written
//! after the lock is released.

use tokio::net::TcpStream;

use super::clipboard_http::ensure_enabled;
use crate::http::respond;
use crate::{BridgeError, ClipboardPayload, State};

pub(super) async fn handle_clipboard_bytes(
    stream: &mut TcpStream,
    state: &State,
    path: &str,
) -> Result<(), BridgeError> {
    if ensure_enabled(stream, state).await?.is_none() {
        return Ok(());
    }
    let rest = &path["/clipboard/bytes/".len()..];
    let requested: Option<(u64, String)> = match rest.split_once('/') {
        Some((id_text, raw_name)) if !raw_name.contains('/') => id_text
            .parse::<u64>()
            .ok()
            .zip(crate::dav::percent_decode(raw_name).ok()),
        _ => None,
    };
    let bytes = match requested {
        Some((id, name)) => {
            let clipboard = state.clipboard.lock().await;
            match clipboard.payload() {
                ClipboardPayload::Files {
                    id: payload_id,
                    entries,
                    ..
                } if *payload_id == id => entries
                    .iter()
                    .find(|(entry_name, _)| entry_name == &name)
                    .map(|(_, bytes)| std::sync::Arc::clone(bytes)),
                _ => None,
            }
        }
        None => None,
    };
    match bytes {
        Some(bytes) => respond(stream, "200 OK", "application/octet-stream", bytes.as_ref()).await,
        None => respond(stream, "404 Not Found", "text/plain", b"not found").await,
    }
}
