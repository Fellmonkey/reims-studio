use std::path::{Path, PathBuf};

use reims_core::prelude::{ClipKind, ClipboardPolicy};

/// Pushes host clipboard text to the guest through the loopback bridge.
pub(crate) fn post_clipboard(
    port: u16,
    token: &str,
    text: &str,
    tr: &crate::i18n::Translator,
) -> Result<(), String> {
    let agent = crate::http::loopback_agent(std::time::Duration::from_secs(2));
    let url = format!("http://127.0.0.1:{port}/clipboard");
    agent
        .post(&url)
        .header("Authorization", format!("Bearer {token}"))
        .header("X-Reims-Clip-Origin", "host")
        .send(text.to_owned())
        .map(|_| ())
        .map_err(|error| {
            tr.format_args(
                "clip-write-failed",
                Some(&crate::i18n::make_args([(
                    "error",
                    crate::i18n::owned_arg(error.to_string()),
                )])),
            )
        })
}

/// What the host typed-clipboard capture found this round.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum HostTypedCapture {
    /// Files copied on the host, with bridge-safe names and their bytes.
    Files {
        /// Clipboard sequence the capture belongs to.
        sequence: u32,
        /// `(safe basename, bytes)` pairs within the bridge caps.
        entries: Vec<(String, Vec<u8>)>,
    },
    /// A PNG copied on the host.
    Image {
        /// Clipboard sequence the capture belongs to.
        sequence: u32,
        /// PNG bytes.
        png: Vec<u8>,
    },
    /// Nothing typed to sync (text is handled by the legacy text loop);
    /// carries the sequence seen so it is not re-probed every tick.
    Unchanged(u32),
}

/// Outcome of reading the typed bridge clipboard for the guest-to-host
/// direction. Applying to the OS clipboard already happened on the worker;
/// the handler only updates UI state.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum GuestTypedClipboard {
    /// The payload is the host's own echo, already applied, or empty.
    Unchanged,
    /// Guest text to write to the host clipboard.
    Text {
        /// Bridge payload id.
        id: u64,
        /// The text.
        text: String,
    },
    /// Guest files downloaded to a staging folder; `applied` says whether
    /// they also reached the OS clipboard.
    Files {
        /// Bridge payload id.
        id: u64,
        /// Staging folder holding the downloaded files.
        dir: PathBuf,
        /// Whether the OS clipboard now holds the files.
        applied: bool,
    },
    /// The payload's kind is forbidden for the guest-to-host direction
    /// by the current policy: nothing was downloaded or applied, and the
    /// handler must not mark the id applied (it only advances the
    /// longpoll `since` past it so the wait can park again).
    Forbidden {
        /// Bridge payload id.
        id: u64,
    },
    /// Guest image downloaded to a staging folder; `applied` says whether
    /// it also reached the OS clipboard. The staged `image.png` is the
    /// delivery when the platform clipboard write is unavailable (neither
    /// the bundled helper nor a system clipboard tool on Linux), so the
    /// payload is never lost.
    Image {
        /// Bridge payload id.
        id: u64,
        /// Staging folder holding `image.png`.
        dir: PathBuf,
        /// Whether the OS clipboard now holds the image.
        applied: bool,
    },
}

/// Drops every older payload's staging dir under `clipboard_guest` after a
/// successful delivery. Precision matters: only siblings whose names parse
/// as u64 payload ids (other than the current one) are ours to remove —
/// anything else in `clipboard-guest/` is not a payload dir — and symlinks
/// are skipped, never followed.
fn cleanup_stale_payload_dirs(parent: &Path, keep_id: u64) {
    let Ok(entries) = std::fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        let stale = entry.path();
        let Some(name) = stale.file_name() else {
            continue;
        };
        let Ok(payload_id) = name.to_string_lossy().parse::<u64>() else {
            continue;
        };
        if payload_id == keep_id {
            continue;
        }
        let Ok(metadata) = std::fs::symlink_metadata(&stale) else {
            continue;
        };
        if metadata.file_type().is_symlink() {
            continue;
        }
        // Payload dirs only: a numeric regular file in clipboard-guest/ is
        // not a staging dir we made and is left alone.
        if metadata.is_dir() {
            let _ = std::fs::remove_dir_all(&stale);
        }
    }
}

/// Maps a host file name onto the bridge's clipboard-name charset
/// (alphanumerics, `._-` and internal spaces — the bridge's
/// `is_valid_clipboard_name` policy), de-duplicated within one payload.
/// Only characters outside that set are renamed (to `_`); `my notes.txt`
/// keeps its name. The result is capped at the bridge's 128-byte limit
/// (the mapped name is pure ASCII, so truncation stays on a boundary).
pub(super) fn safe_clipboard_name(raw: &str, taken: &mut Vec<String>) -> String {
    let mut cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | ' ') {
                c
            } else {
                '_'
            }
        })
        .collect();
    // Edge spaces do not survive the bridge's line-based guest protocols,
    // and a leading dot must not survive either — but trimming one can
    // expose the other (" .hidden" -> ".hidden" -> "hidden"), so repeat
    // until stable.
    loop {
        let before = cleaned.clone();
        cleaned = cleaned.trim_matches(' ').to_owned();
        while cleaned.starts_with('.') {
            cleaned.remove(0);
        }
        if cleaned == before {
            break;
        }
    }
    if cleaned.len() > 128 {
        cleaned.truncate(128);
        cleaned = cleaned.trim_matches(' ').to_owned();
    }
    if cleaned.is_empty() {
        cleaned = String::from("file");
    }
    let stem = cleaned.clone();
    let mut candidate = cleaned;
    let mut suffix = 2u32;
    while taken.contains(&candidate) {
        // The dedup suffix must fit the same 128-byte cap: truncate the
        // stem first, then re-trim a trailing space the cut may expose.
        let suffix_text = format!("-{suffix}");
        let mut truncated = stem.clone();
        truncated.truncate(128usize.saturating_sub(suffix_text.len()));
        let truncated = truncated.trim_end_matches(' ').to_owned();
        candidate = format!("{truncated}{suffix_text}");
        suffix += 1;
    }
    debug_assert!(reims_guest_bridge::is_valid_clipboard_name(&candidate));
    taken.push(candidate.clone());
    candidate
}

/// Fingerprint of a files payload (`name:size,…`), used to recognize the
/// host's own payload coming back from the guest.
pub(crate) fn typed_fingerprint(entries: &[(String, Vec<u8>)]) -> String {
    files_fingerprint(
        entries
            .iter()
            .map(|(name, bytes)| (name.as_str(), bytes.len() as u64)),
    )
}

/// The one files-fingerprint shape, shared by the host capture side
/// (entries with bytes) and the guest metadata side (names with sizes).
fn files_fingerprint<'a>(entries: impl Iterator<Item = (&'a str, u64)>) -> String {
    entries
        .map(|(name, size)| format!("{name}:{size}"))
        .collect::<Vec<_>>()
        .join(",")
}

/// The fingerprint the host capture will stamp for `paths` *if* it posts
/// them: the same per-file and total caps [`capture_typed_clipboard`]
/// applies (a file over the bridge cap, or one that would push the total
/// over it, is skipped there — and here — in list order), with bridge-safe
/// de-duplicated basenames. The frontmost-app send compares the posted
/// fingerprint against this to learn that its files really reached the
/// bridge, instead of trusting a timer. An empty result means nothing in
/// the list is syncable at all.
pub(crate) fn expected_files_fingerprint(paths: &[PathBuf]) -> String {
    let cap = reims_guest_bridge::MAX_CLIPBOARD_FILES_BYTES as u64;
    let mut taken: Vec<String> = Vec::new();
    let mut total: u64 = 0;
    let mut entries: Vec<(String, u64)> = Vec::new();
    for path in paths {
        let Ok(metadata) = std::fs::metadata(path) else {
            continue;
        };
        if !metadata.is_file() || metadata.len() > cap || total.saturating_add(metadata.len()) > cap
        {
            continue;
        }
        total += metadata.len();
        let raw_name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| String::from("file"));
        let name = safe_clipboard_name(&raw_name, &mut taken);
        entries.push((name, metadata.len()));
    }
    files_fingerprint(entries.iter().map(|(name, size)| (name.as_str(), *size)))
}

/// Fingerprint of an image payload, one spelling everywhere it is built
/// (capture side stamps it onto the posted fingerprint, worker side
/// compares against it).
pub(crate) fn image_fingerprint(size: u64) -> String {
    format!("image:{size}")
}

/// Captures typed (files/image) host clipboard content when its sequence
/// changed. Blocking; call on a worker. `policy` gates each branch: when
/// neither files nor images may travel host-to-guest the sequence is not
/// even probed (on Linux that probe spawns the clip-tool helper).
pub(crate) fn capture_typed_clipboard(
    last_sequence: u32,
    policy: &ClipboardPolicy,
) -> HostTypedCapture {
    if !policy.allows_host_to_guest(ClipKind::Files)
        && !policy.allows_host_to_guest(ClipKind::Image)
    {
        return HostTypedCapture::Unchanged(last_sequence);
    }
    let sequence = reims_platform::clipboard_sequence();
    if sequence == 0 || sequence == last_sequence {
        return HostTypedCapture::Unchanged(sequence);
    }
    let clipboard_paths = if policy.allows_host_to_guest(ClipKind::Files) {
        reims_platform::read_clipboard_files().filter(|paths| !paths.is_empty())
    } else {
        None
    };
    if let Some(paths) = clipboard_paths {
        let mut entries: Vec<(String, Vec<u8>)> = Vec::new();
        let mut taken: Vec<String> = Vec::new();
        let mut total: u64 = 0;
        // Read/metadata IO failures are retryable: the file may still be
        // settling (or briefly locked) and the next tick can succeed.
        // Permanent skips (not a file, over a size cap) are *spent*: the
        // same clipboard content will never become syncable, so retrying
        // on every tick would re-read the same dead paths forever.
        let mut any_read_failure = false;
        for path in &paths {
            let Ok(metadata) = std::fs::metadata(path) else {
                any_read_failure = true;
                continue;
            };
            if !metadata.is_file()
                || metadata.len() > reims_guest_bridge::MAX_CLIPBOARD_FILES_BYTES as u64
                || total.saturating_add(metadata.len())
                    > reims_guest_bridge::MAX_CLIPBOARD_FILES_BYTES as u64
            {
                continue;
            }
            let Ok(bytes) = std::fs::read(path) else {
                any_read_failure = true;
                continue;
            };
            let raw_name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| String::from("file"));
            let name = safe_clipboard_name(&raw_name, &mut taken);
            total += bytes.len() as u64;
            entries.push((name, bytes));
        }
        if !entries.is_empty() {
            return HostTypedCapture::Files { sequence, entries };
        }
        // Nothing syncable was captured. If any read actually failed,
        // keep the old sequence so the next tick retries instead of
        // advancing past a change whose bytes were never captured.
        // Permanent-only emptiness advances to the new sequence below
        // (the content is spent; re-probing it every tick would not help).
        if any_read_failure {
            return HostTypedCapture::Unchanged(last_sequence);
        }
    }
    if policy.allows_host_to_guest(ClipKind::Image)
        && let Some(png) = reims_platform::read_clipboard_image_png()
        && !png.is_empty()
        && png.len() <= reims_guest_bridge::MAX_CLIPBOARD_IMAGE_BYTES
    {
        return HostTypedCapture::Image { sequence, png };
    }
    HostTypedCapture::Unchanged(sequence)
}

/// Posts a typed payload to the bridge as JSON. Blocking. On success the
/// `Ok` carries the payload fingerprint, so the caller stamps its echo
/// guard only once the post actually landed.
pub(crate) fn post_typed_clipboard(
    port: u16,
    token: &str,
    capture: &HostTypedCapture,
    tr: &crate::i18n::Translator,
) -> Result<String, String> {
    let (value, fingerprint) = match capture {
        HostTypedCapture::Files { entries, .. } => (
            serde_json::json!({
                "kind": reims_guest_bridge::ClipboardKind::Files.as_str(),
                "files": entries
                    .iter()
                    .map(|(name, bytes)| {
                        serde_json::json!({
                            "name": name,
                            "data_base64": reims_guest_bridge::base64_encode(bytes),
                        })
                    })
                    .collect::<Vec<_>>(),
            }),
            typed_fingerprint(entries),
        ),
        HostTypedCapture::Image { png, .. } => (
            serde_json::json!({
                "kind": reims_guest_bridge::ClipboardKind::Image.as_str(),
                "png_base64": reims_guest_bridge::base64_encode(png),
            }),
            image_fingerprint(png.len() as u64),
        ),
        HostTypedCapture::Unchanged(_) => return Ok(String::new()),
    };
    let agent = crate::http::loopback_agent(std::time::Duration::from_secs(10));
    let url = format!("http://127.0.0.1:{port}/clipboard.json");
    agent
        .post(&url)
        .header("Authorization", format!("Bearer {token}"))
        .header("X-Reims-Clip-Origin", "host")
        .header("Content-Type", "application/json")
        .send(value.to_string())
        .map(|_| fingerprint)
        .map_err(|error| {
            tr.format_args(
                "clip-write-failed",
                Some(&crate::i18n::make_args([(
                    "error",
                    crate::i18n::owned_arg(error.to_string()),
                )])),
            )
        })
}

/// Mints the opaque claim token for one press attempt: pid, a process-wide
/// counter and the wall-clock nanos make collisions between a GUI tick
/// press and a CLI press effectively impossible, and the bridge binds the
/// claim (and its confirmation) to this exact token.
pub(crate) fn new_paste_claim_token() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    format!("{}-{counter}-{nanos}", std::process::id())
}

/// Claims a staged guest paste for this presser under `claim_token`
/// (see [`new_paste_claim_token`]): exactly one of the GUI tick and a CLI
/// invocation may press the chord for a given sequence, and only the
/// token that claimed it may confirm it afterwards.
///
/// `Ok(true)` — we claimed it and must press; `Ok(false)` — a 409: another
/// presser already claimed it, stand down silently; `Err` — transport or
/// other failure (the caller logs/resets and retries).
pub(crate) fn claim_paste(
    agent: &ureq::Agent,
    port: u16,
    token: &str,
    claim_token: &str,
    seq: u64,
) -> Result<bool, String> {
    let url = format!("http://127.0.0.1:{port}/input/paste-claim");
    match agent
        .post(&url)
        .header("Authorization", format!("Bearer {token}"))
        .send(format!("{seq}:{claim_token}"))
    {
        Ok(_) => Ok(true),
        // ureq 3 surfaces non-2xx replies as `Error::StatusCode`.
        Err(ureq::Error::StatusCode(409)) => Ok(false),
        Err(error) => Err(format!("claiming the guest paste failed: {error}")),
    }
}

/// Confirms a pressed paste to the bridge under the same claim token that
/// claimed it; the bridge refuses (409) any other token.
pub(crate) fn confirm_paste_done(
    agent: &ureq::Agent,
    port: u16,
    token: &str,
    claim_token: &str,
    seq: u64,
) -> Result<(), String> {
    agent
        .post(&format!("http://127.0.0.1:{port}/input/paste-done"))
        .header("Authorization", format!("Bearer {token}"))
        .send(format!("{seq}:{claim_token}"))
        .map(|_| ())
        .map_err(|error| format!("confirming the guest paste failed: {error}"))
}

/// Acknowledges a bridge clipboard payload id (plain-text body).
fn post_clipboard_ack(agent: &ureq::Agent, port: u16, token: &str, id: u64) {
    let url = format!("http://127.0.0.1:{port}/clipboard/ack");
    let _ = agent
        .post(&url)
        .header("Authorization", format!("Bearer {token}"))
        .header("X-Reims-Clip-Origin", "host")
        .send(id.to_string());
}

/// Reads the typed bridge clipboard and applies files/image to the host.
/// Blocking; call on a worker. `posted_fingerprint` and `applied_id`
/// recognize the host's own echo payloads.
///
/// The meta read is a longpoll: it asks for the payload after
/// `applied_id`, waiting up to 5 s bridge-side; a `304` (nothing new)
/// answers [`GuestTypedClipboard::Unchanged`] and the caller restarts
/// the wait at once instead of polling on the tick. `policy` gates the
/// payload kind before anything is downloaded or applied: a forbidden
/// kind answers [`GuestTypedClipboard::Forbidden`] untouched.
pub(crate) fn guest_typed_clipboard(
    port: u16,
    token: &str,
    root: &Path,
    posted_fingerprint: &str,
    applied_id: u64,
    policy: &ClipboardPolicy,
) -> Result<GuestTypedClipboard, String> {
    let agent = crate::http::loopback_agent(std::time::Duration::from_secs(10));
    let auth = format!("Bearer {token}");
    let meta_url = format!("http://127.0.0.1:{port}/clipboard.json?since={applied_id}&wait=5");
    let mut response = match agent.get(&meta_url).header("Authorization", &auth).call() {
        Ok(response) => response,
        // ureq 3 surfaces the longpoll timeout as a status error.
        Err(ureq::Error::StatusCode(304)) => return Ok(GuestTypedClipboard::Unchanged),
        Err(error) => return Err(format!("clipboard meta request failed: {error}")),
    };
    let body = response
        .body_mut()
        .read_to_string()
        .map_err(|error| format!("clipboard meta body failed: {error}"))?;
    let meta: reims_guest_bridge::ClipboardMeta =
        serde_json::from_str(&body).map_err(|error| error.to_string())?;
    let id = meta.id;
    let kind = match meta.kind {
        reims_guest_bridge::ClipboardKind::Text => ClipKind::Text,
        reims_guest_bridge::ClipboardKind::Files => ClipKind::Files,
        reims_guest_bridge::ClipboardKind::Image => ClipKind::Image,
    };
    if !policy.allows_guest_to_host(kind) {
        return Ok(GuestTypedClipboard::Forbidden { id });
    }
    // Exhaustive over the typed kind: an unknown kind string now fails
    // the `ClipboardMeta` parse above instead of reaching this match.
    match meta.kind {
        reims_guest_bridge::ClipboardKind::Text => {
            if id == applied_id && id != 0 {
                return Ok(GuestTypedClipboard::Unchanged);
            }
            let text = meta.text.unwrap_or_default();
            post_clipboard_ack(&agent, port, token, id);
            Ok(GuestTypedClipboard::Text { id, text })
        }
        reims_guest_bridge::ClipboardKind::Files => {
            let files = &meta.files;
            let fingerprint =
                files_fingerprint(files.iter().map(|entry| (entry.name.as_str(), entry.size)));
            if id == applied_id
                || (!posted_fingerprint.is_empty() && fingerprint == posted_fingerprint)
            {
                post_clipboard_ack(&agent, port, token, id);
                return Ok(GuestTypedClipboard::Unchanged);
            }
            let dir = root.join("clipboard-guest").join(id.to_string());
            std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
            let mut paths: Vec<PathBuf> = Vec::new();
            for entry in files {
                let name = entry.name.as_str();
                // Guest-supplied names become disk paths here: re-validate
                // host-side with the bridge's own clipboard-name predicate
                // (internal spaces are legitimate file names) instead of
                // trusting the bridge's own checks.
                if !reims_guest_bridge::is_valid_clipboard_name(name) {
                    continue;
                }
                // Names with spaces must travel percent-encoded (a raw
                // space is not a valid request target).
                let encoded = reims_guest_bridge::percent_encode_segment(name);
                let url = format!("http://127.0.0.1:{port}/clipboard/bytes/{id}/{encoded}");
                let mut file_response = agent
                    .get(&url)
                    .header("Authorization", &auth)
                    .call()
                    .map_err(|error| format!("clipboard bytes request failed: {error}"))?;
                let bytes = file_response
                    .body_mut()
                    .read_to_vec()
                    .map_err(|error| format!("clipboard bytes body failed: {error}"))?;
                let path = dir.join(name);
                std::fs::write(&path, &bytes).map_err(|error| error.to_string())?;
                paths.push(path);
            }
            let applied = !paths.is_empty() && reims_platform::write_clipboard_files(&paths);
            if applied {
                post_clipboard_ack(&agent, port, token, id);
                // The staging folder for this payload is delivered; drop
                // every older payload's staging dir so they do not leak.
                cleanup_stale_payload_dirs(dir.parent().unwrap_or(&dir), id);
            }
            Ok(GuestTypedClipboard::Files { id, dir, applied })
        }
        reims_guest_bridge::ClipboardKind::Image => {
            let size = meta.size.unwrap_or(0);
            let fingerprint = image_fingerprint(size);
            if id == applied_id || fingerprint == posted_fingerprint {
                post_clipboard_ack(&agent, port, token, id);
                return Ok(GuestTypedClipboard::Unchanged);
            }
            let url = format!("http://127.0.0.1:{port}/clipboard/image");
            let mut image_response = agent
                .get(&url)
                .header("Authorization", &auth)
                .call()
                .map_err(|error| error.to_string())?;
            let png = image_response
                .body_mut()
                .read_to_vec()
                .map_err(|error| error.to_string())?;
            // Stage before applying, exactly like the Files branch: when the
            // platform write is unavailable (neither the bundled helper
            // nor a system clipboard tool on Linux) the staged PNG is the
            // delivery, and the handler may mark the payload consumed
            // without losing the image.
            let dir = root.join("clipboard-guest").join(id.to_string());
            std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
            std::fs::write(dir.join("image.png"), &png).map_err(|error| error.to_string())?;
            let applied = reims_platform::write_clipboard_png(&png);
            if applied {
                post_clipboard_ack(&agent, port, token, id);
                cleanup_stale_payload_dirs(dir.parent().unwrap_or(&dir), id);
            }
            Ok(GuestTypedClipboard::Image { id, dir, applied })
        }
    }
}
