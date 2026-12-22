//! The one-shot exchange helpers over [`BridgeClient`]: a longpoll tick
//! that applies a host payload, the files download-by-expectation step,
//! and the guest-to-host uploads (text, image, files). Split out of
//! `bridge.rs` for the workspace source-files line cap; re-exported from
//! the crate root so their public surface is unchanged.

use std::path::{Path, PathBuf};

use crate::Pasteboard;
use crate::bridge::{
    ApplyOutcome, BridgeClient, ClipboardMetaWire, ExchangeError, GuestExchangeState,
    is_safe_download_name, unique_macos_name,
};

/// One longpoll tick of the exchange: poll, and when the host posted
/// a new payload, download and size-verify it, write it to the
/// pasteboard, then ack and record its id. A download whose bytes
/// contradict the meta is refused before any pasteboard write and
/// never acked. `None` means "nothing new" (304, or the defensive
/// echo guard when the meta id already equals `host_last_id`).
pub async fn poll_and_apply(
    client: &BridgeClient,
    pasteboard: &dyn Pasteboard,
    state: &mut GuestExchangeState,
    download_dir: &Path,
    wait_secs: u64,
) -> Result<Option<ApplyOutcome>, ExchangeError> {
    let response = client.longpoll_meta(state.host_last_id, wait_secs).await?;
    if response.unchanged {
        return Ok(None);
    }
    let meta = response
        .meta
        .ok_or_else(|| ExchangeError::BadResponse(String::from("changed without meta")))?;
    if meta.id == state.host_last_id && state.host_last_id != 0 {
        // Echo guard: this payload is already recorded as ours or
        // already applied — never write it to the pasteboard again.
        return Ok(None);
    }
    match meta.kind.as_str() {
        "text" => {
            // The line-form meta carries no text; fetch the typed
            // JSON form for the payload itself.
            let text = fetch_meta_text(client, meta.id).await?;
            pasteboard.write_text(&text, false)?;
        }
        "files" => {
            let expected: Vec<(String, u64)> = meta
                .files
                .iter()
                .map(|file| (file.name.clone(), file.size))
                .collect();
            apply_files_with_expected(client, pasteboard, download_dir, meta.id, &expected).await?;
        }
        "image" => {
            let png = client.download_image(meta.size).await?;
            pasteboard.write_image_png(&png)?;
        }
        other => {
            return Err(ExchangeError::BadResponse(format!(
                "unknown clipboard kind {other}"
            )));
        }
    }
    client.ack(meta.id).await?;
    state.host_last_id = meta.id;
    Ok(Some(ApplyOutcome::Applied { id: meta.id }))
}

/// Fetches the text of the current payload through the JSON meta
/// endpoint, re-checking that it is still the payload `id` (a host
/// post racing the poll must not apply the wrong text under `id`).
async fn fetch_meta_text(client: &BridgeClient, id: u64) -> Result<String, ExchangeError> {
    let response = client.request("GET", "/clipboard.json", b"", &[]).await?;
    response.ensure_success()?;
    let meta: ClipboardMetaWire = serde_json::from_slice(&response.body)
        .map_err(|error| ExchangeError::BadResponse(error.to_string()))?;
    if meta.id != id || meta.kind != "text" {
        return Err(ExchangeError::BadResponse(format!(
            "payload changed during apply: meta id {id}, fetched {} id {}",
            meta.kind, meta.id
        )));
    }
    meta.text
        .ok_or_else(|| ExchangeError::BadResponse(String::from("text meta without text")))
}

/// Downloads one files payload by explicit expectation, writes the
/// files under `download_dir/clip-<id>/`, then publishes their paths
/// to the pasteboard. Every size is verified before the pasteboard
/// write; any mismatch (or unsafe name, or download failure) leaves
/// the pasteboard untouched.
pub async fn apply_files_with_expected(
    client: &BridgeClient,
    pasteboard: &dyn Pasteboard,
    download_dir: &Path,
    id: u64,
    expected: &[(String, u64)],
) -> Result<(), ExchangeError> {
    if expected.is_empty() {
        return Err(ExchangeError::BadResponse(String::from(
            "files meta without files",
        )));
    }
    let mut downloads: Vec<(String, Vec<u8>)> = Vec::with_capacity(expected.len());
    for (name, size) in expected {
        if !is_safe_download_name(name) {
            return Err(ExchangeError::BadResponse(format!(
                "unsafe clipboard file name {name:?}"
            )));
        }
        let bytes = client.download_clipboard_file(id, name, *size).await?;
        downloads.push((name.clone(), bytes));
    }
    let dir = download_dir.join(format!("clip-{id}"));
    tokio::fs::create_dir_all(&dir).await?;
    let mut paths: Vec<PathBuf> = Vec::with_capacity(downloads.len());
    for (name, bytes) in &downloads {
        let path = dir.join(name);
        // Defense in depth behind `is_safe_download_name`: the joined
        // path must stay inside the per-payload directory (a Windows
        // drive-relative name would replace it).
        if !path.starts_with(&dir) {
            return Err(ExchangeError::BadResponse(format!(
                "clipboard file name {name:?} escapes the download directory"
            )));
        }
        tokio::fs::write(&path, bytes).await?;
        paths.push(path);
    }
    pasteboard.write_files(&paths)?;
    Ok(())
}

/// Uploads the pasteboard text guest-to-host and records the
/// server-assigned payload id in `state.host_last_id`, so the next
/// poll reads the echo as already-seen (echo suppression).
pub async fn upload_guest_text(
    client: &BridgeClient,
    pasteboard: &dyn Pasteboard,
    state: &mut GuestExchangeState,
) -> Result<u64, ExchangeError> {
    client.set_clipboard_seen(state.host_last_id);
    let text = pasteboard
        .text()?
        .ok_or_else(|| ExchangeError::BadResponse(String::from("no text on the pasteboard")))?;
    client.post_text(&text).await?;
    let id = client.fetch_meta().await?.id;
    state.host_last_id = id;
    Ok(id)
}

/// Uploads the pasteboard PNG guest-to-host and records the
/// server-assigned payload id (echo suppression, as
/// [`upload_guest_text`]).
pub async fn upload_guest_image(
    client: &BridgeClient,
    pasteboard: &dyn Pasteboard,
    state: &mut GuestExchangeState,
) -> Result<u64, ExchangeError> {
    client.set_clipboard_seen(state.host_last_id);
    let png = pasteboard.image_png()?.ok_or_else(|| {
        ExchangeError::BadResponse(String::from("no PNG image on the pasteboard"))
    })?;
    client.post_image(&png).await?;
    let id = client.fetch_meta().await?.id;
    state.host_last_id = id;
    Ok(id)
}

/// Uploads local files guest-to-host: each file's bytes go to the
/// `/files` portal under its original basename (same-basename files
/// in one batch take the macOS ` copy` names, never a stamped prefix),
/// staged bridge-side under one upload-batch id, then one
/// `/clipboard/from-files` registration — carrying the same batch id
/// — publishes them as a files payload under a server-assigned id,
/// which is recorded for echo suppression.
pub async fn upload_guest_files(
    client: &BridgeClient,
    paths: &[PathBuf],
    state: &mut GuestExchangeState,
) -> Result<u64, ExchangeError> {
    if paths.is_empty() {
        return Err(ExchangeError::BadResponse(String::from(
            "no files to upload",
        )));
    }
    // The batch id only keys the bridge-side staging directory (and
    // rides the registration's `id=` line, which the bridge otherwise
    // ignores for payload-id assignment): derive it from the last
    // server id this guest saw so consecutive batches never share a
    // staging dir.
    let upload_id = state.host_last_id.saturating_add(1).max(1);
    let mut names: Vec<String> = Vec::with_capacity(paths.len());
    for path in paths {
        let base = path
            .file_name()
            .ok_or_else(|| ExchangeError::BadResponse(format!("no file name in {path:?}")))?
            .to_string_lossy()
            .into_owned();
        let name = unique_macos_name(&base, &mut names);
        let bytes = tokio::fs::read(path).await?;
        client
            .upload_portal_file_with_upload_id(&name, &bytes, Some(upload_id))
            .await?;
    }
    client.set_clipboard_seen(state.host_last_id);
    let id = client
        .register_from_files_with_requested_id(&names, upload_id)
        .await?;
    state.host_last_id = id;
    Ok(id)
}
