use std::path::{Path, PathBuf};

use reims_core::prelude::{ClipKind, ClipboardPolicy};

use super::file_delivery::FilesDeliveryTarget;

/// Pushes host clipboard text to the guest through the loopback bridge.
pub(crate) fn post_clipboard(
    port: u16,
    token: &str,
    text: &str,
    locale: crate::i18n::Locale,
) -> Result<(), String> {
    let agent = crate::http::loopback_agent(std::time::Duration::from_secs(2));
    let url = format!("http://127.0.0.1:{port}/clipboard");
    agent
        .post(&url)
        .header("Authorization", format!("Bearer {token}"))
        .header("X-Reims-Clip-Origin", "host")
        // Legacy text carries no JSON body to stamp, so the method
        // rides this header (the bridge reads it back into the
        // payload meta): host text pushes are clipboard captures.
        .header(
            "X-Reims-Clip-Method",
            reims_guest_bridge::ClipboardMethod::Copy.as_str(),
        )
        .send(text.to_owned())
        .map(|_| ())
        .map_err(|error| {
            // Only a failed post needs the bundle.
            crate::i18n::Translator::new(locale).format_args(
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

/// What the OS clipboard write of a staged guest payload did, as far as
/// the host can tell. The distinction matters for the ack: a payload that
/// could not be written because no backend exists is still delivered as
/// the staged folder, but a write that failed must be retried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClipboardWrite {
    /// The OS clipboard now holds the payload.
    Applied,
    /// No clipboard write backend exists on this host: nothing was
    /// attempted, and the staged folder is the delivery.
    Unsupported,
    /// A backend exists but the write failed: keep the payload unacked
    /// so the next poll retries it.
    Failed,
}

/// Where one guest files payload ended up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FilesDelivery {
    /// Delivered into a real folder (frontmost Explorer, the Desktop, or
    /// the share's `incoming` fallback): the payload was acked, nothing
    /// references the staging copy, and the OS clipboard was left
    /// untouched — the landed files are the one delivery; seeding them
    /// would make the next manual paste a second, colliding copy.
    Folder {
        /// Destinations that landed.
        files: Vec<PathBuf>,
        /// True when the frontmost Explorer tab could not be identified,
        /// so the folder is the Desktop fallback and the user is warned.
        ambiguous: bool,
    },
    /// No folder target: the staging folder stays and this is what the
    /// OS clipboard write did.
    Clipboard(ClipboardWrite),
}

impl ClipboardWrite {
    /// Whether this outcome settles the payload: the handler may mark it
    /// consumed for `Applied` (it landed) and `Unsupported` (the staged
    /// folder is the delivery). `Failed` stays unacked and is retried.
    pub(crate) fn is_settled(self) -> bool {
        matches!(self, Self::Applied | Self::Unsupported)
    }
}

/// Whether an OS clipboard write can be attempted on this host: the Win32
/// clipboard always exists on Windows, and on Linux the bundled
/// `reims-clip-tool` helper is the only write backend (the platform crate
/// exposes no capability const for it, so this mirrors its Linux
/// implementation's one dependency).
fn clipboard_write_supported() -> bool {
    cfg!(windows) || reims_platform::bundled_clip_tool_resolved()
}

/// The host OS clipboard side of the guest-to-host apply: one seam so the
/// apply outcome table is testable without a real clipboard. Production
/// uses [`PlatformHostClipboard`]; tests record the writes with a fake.
pub(crate) trait HostClipboard {
    /// Whether an OS clipboard write can be attempted on this host.
    fn supports(&self) -> bool;
    /// Puts `paths` on the OS clipboard; `false` when the backend failed.
    fn write_files(&self, paths: &[PathBuf]) -> bool;
    /// Puts PNG bytes on the OS clipboard; `false` when the backend failed.
    fn write_png(&self, png: &[u8]) -> bool;
}

/// The real OS clipboard: Win32 on Windows, the bundled `reims-clip-tool`
/// helper on Linux.
pub(crate) struct PlatformHostClipboard;

impl HostClipboard for PlatformHostClipboard {
    fn supports(&self) -> bool {
        clipboard_write_supported()
    }

    fn write_files(&self, paths: &[PathBuf]) -> bool {
        reims_platform::write_clipboard_files(paths)
    }

    fn write_png(&self, png: &[u8]) -> bool {
        reims_platform::write_clipboard_png(png)
    }
}

/// Classifies one platform write. `applied` is the backend's `bool`;
/// only a host with a backend can call a `false` one "failed".
fn classify_clipboard_write(applied: bool, supported: bool) -> ClipboardWrite {
    match (applied, supported) {
        (true, _) => ClipboardWrite::Applied,
        (false, true) => ClipboardWrite::Failed,
        (false, false) => ClipboardWrite::Unsupported,
    }
}

/// Outcome of reading the typed bridge clipboard for the guest-to-host
/// direction. Applying to the OS clipboard already happened on the worker;
/// the handler only updates UI state.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum GuestTypedClipboard {
    /// Nothing to apply: the longpoll expired (`id` 0), or the payload was
    /// the host's own echo / already applied and was acked (`id` is that
    /// payload). The handler must advance its longpoll `since` past `id`,
    /// or the next poll reads the same payload again and the echo-ack
    /// repeats in a tight loop.
    Unchanged {
        /// Bridge payload id consumed, 0 when nothing was delivered.
        id: u64,
    },
    /// Guest text to write to the host clipboard.
    Text {
        /// Bridge payload id.
        id: u64,
        /// The text.
        text: String,
    },
    /// Guest files downloaded to a staging folder, then either delivered
    /// into a real folder or left staged for the OS clipboard.
    Files {
        /// Bridge payload id.
        id: u64,
        /// Where the payload now lives: the direct destination folder for
        /// a folder delivery, else the staging folder the clipboard
        /// references.
        dir: PathBuf,
        /// What happened to the payload (see [`FilesDelivery`]).
        delivery: FilesDelivery,
    },
    /// The payload's kind is forbidden for the guest-to-host direction
    /// by the current policy: nothing was downloaded or applied, and the
    /// handler must not mark the id applied (it only advances the
    /// longpoll `since` past it so the wait can park again).
    Forbidden {
        /// Bridge payload id.
        id: u64,
    },
    /// Guest image downloaded to a staging folder; `write` says what the
    /// OS clipboard write did. The staged `image.png` is the delivery when
    /// the platform clipboard write is unavailable (neither the bundled
    /// helper nor a system clipboard tool on Linux), so the payload is
    /// never lost.
    Image {
        /// Bridge payload id.
        id: u64,
        /// Staging folder holding `image.png`.
        dir: PathBuf,
        /// What the OS clipboard write did (see [`ClipboardWrite`]).
        write: ClipboardWrite,
    },
}

/// The payload staging dirs under `clipboard-guest/`, freshest first by
/// (modification time, payload id). Precision matters: only siblings whose
/// names parse as u64 payload ids and that are real directories are ours —
/// anything else in `clipboard-guest/` is not a payload dir, and symlinks
/// are skipped, never followed.
fn payload_dirs_freshest_first(parent: &Path) -> Vec<(u64, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(parent) else {
        return Vec::new();
    };
    let mut dirs: Vec<(u64, PathBuf, Option<std::time::SystemTime>)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name() else {
            continue;
        };
        let Ok(payload_id) = name.to_string_lossy().parse::<u64>() else {
            continue;
        };
        let Ok(metadata) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        // Payload dirs only: a numeric regular file in clipboard-guest/ is
        // not a staging dir we made and is left alone.
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            continue;
        }
        dirs.push((payload_id, path, metadata.modified().ok()));
    }
    dirs.sort_by(|left, right| right.2.cmp(&left.2).then(right.0.cmp(&left.0)));
    dirs.into_iter()
        .map(|(payload_id, path, _modified)| (payload_id, path))
        .collect()
}

/// Bounds the staging dirs under `clipboard-guest/` after a new payload
/// was staged: keeps the current payload's dir plus the freshest other
/// one (an app may still read the previous payload through a file
/// reference the OS clipboard handed it), and removes every older dir.
/// Runs whether or not the platform clipboard write landed — a staged
/// payload supersedes the previous clipboard content either way, and a
/// host whose clipboard write is unavailable would otherwise accumulate
/// one staging dir (up to the bridge's files cap) per guest payload
/// forever.
fn cleanup_stale_payload_dirs(parent: &Path, keep_id: u64) {
    let dirs = payload_dirs_freshest_first(parent);
    let previous = dirs
        .iter()
        .find(|(payload_id, _path)| *payload_id != keep_id)
        .map(|(payload_id, _path)| *payload_id);
    for (payload_id, path) in &dirs {
        if *payload_id != keep_id && Some(*payload_id) != previous {
            let _ = std::fs::remove_dir_all(path);
        }
    }
}

/// Bounds the staging dirs left under `clipboard-guest/` by a previous
/// bridge session when a new bridge starts: keeps only the freshest
/// payload dir (the last delivery) and removes the older ones, so dirs
/// from a session whose payloads never got cleaned cannot outlive it.
pub(super) fn cleanup_clipboard_guest_at_start(parent: &Path) {
    for (index, (_payload_id, path)) in payload_dirs_freshest_first(parent).iter().enumerate() {
        if index > 0 {
            let _ = std::fs::remove_dir_all(path);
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
    // and edge dots must not survive either (a leading dot makes a
    // hidden name, a trailing dot is stripped by Windows path handling
    // and would not round-trip) — but trimming one can expose the
    // other (" .hidden" -> ".hidden" -> "hidden"), so repeat until
    // stable.
    loop {
        let before = cleaned.clone();
        cleaned = cleaned.trim_matches(' ').to_owned();
        while cleaned.starts_with('.') {
            cleaned.remove(0);
        }
        while cleaned.ends_with('.') {
            cleaned.pop();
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
    // Collision names follow the macOS convention (`name copy.ext`,
    // `name copy 2.ext`, …): the suffix goes before the extension, and
    // only ever appears on an actual conflict within this payload.
    let (stem_part, ext_part) = match cleaned.rfind('.') {
        Some(index) if index > 0 => (cleaned[..index].to_owned(), cleaned[index..].to_owned()),
        _ => (cleaned.clone(), String::new()),
    };
    let mut candidate = cleaned;
    let mut suffix = 1u32;
    while taken.contains(&candidate) {
        let suffix_text = if suffix == 1 {
            String::from(" copy")
        } else {
            format!(" copy {suffix}")
        };
        // The dedup suffix must fit the same 128-byte cap: truncate the
        // stem first, then re-trim a trailing space the cut may expose.
        let budget = 128usize
            .saturating_sub(suffix_text.len())
            .saturating_sub(ext_part.len());
        let mut truncated = stem_part.clone();
        truncated.truncate(budget);
        let truncated = truncated.trim_end_matches(' ').to_owned();
        candidate = format!("{truncated}{suffix_text}{ext_part}");
        if candidate.len() > 128 {
            // The extension alone busts the cap: fall back to a plain
            // truncation of the whole candidate (still bridge-valid).
            candidate.truncate(128);
            candidate = candidate.trim_end_matches([' ', '.']).to_owned();
            if candidate.is_empty() {
                candidate = String::from("file");
            }
        }
        suffix = suffix.saturating_add(1);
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
/// applies at `max_files_bytes` (the effective policy's files limit —
/// a file over it, or one that would push the total over it, is skipped
/// there — and here — in list order), with bridge-safe
/// de-duplicated basenames. The frontmost-app send compares the posted
/// fingerprint against this to learn that its files really reached the
/// bridge, instead of trusting a timer. An empty result means nothing in
/// the list is syncable at all.
pub(crate) fn expected_files_fingerprint(paths: &[PathBuf], max_files_bytes: u64) -> String {
    let cap = max_files_bytes;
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

/// Reads `paths` into `(safe basename, bytes)` capture entries under
/// the policy files cap `max_files_bytes`: a file over the cap — alone
/// or cumulatively — is skipped in list order, exactly as
/// [`expected_files_fingerprint`] predicts. Read/metadata IO failures
/// are retryable (the file may still be settling, and the next tick can
/// succeed), so they report through the returned flag; permanent skips
/// (not a file, over a size cap) are *spent* — the same clipboard
/// content will never become syncable, so retrying on every tick would
/// re-read the same dead paths forever.
fn capture_files_with_cap(
    paths: &[PathBuf],
    max_files_bytes: u64,
) -> (Vec<(String, Vec<u8>)>, bool) {
    let mut entries: Vec<(String, Vec<u8>)> = Vec::new();
    let mut taken: Vec<String> = Vec::new();
    let mut total: u64 = 0;
    let mut any_read_failure = false;
    for path in paths {
        let Ok(metadata) = std::fs::metadata(path) else {
            any_read_failure = true;
            continue;
        };
        if !metadata.is_file()
            || metadata.len() > max_files_bytes
            || total.saturating_add(metadata.len()) > max_files_bytes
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
        total = total.saturating_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
        entries.push((name, bytes));
    }
    (entries, any_read_failure)
}

/// Captures typed (files/image) host clipboard content when its sequence
/// changed. Blocking; call on a worker. `policy` gates each branch: when
/// neither files nor images may travel host-to-guest the sequence is not
/// even probed (on Linux that probe spawns the clip-tool helper). The
/// byte caps are the policy's own limits (`max_files_bytes` /
/// `max_image_bytes`), so a retuned limit applies to the very next
/// capture.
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
        let (entries, any_read_failure) =
            capture_files_with_cap(&paths, policy.limits.max_files_bytes);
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
        && u64::try_from(png.len()).unwrap_or(u64::MAX) <= policy.limits.max_image_bytes
    {
        return HostTypedCapture::Image { sequence, png };
    }
    HostTypedCapture::Unchanged(sequence)
}

/// The fingerprint a capture will stamp when posted (empty for an
/// [`HostTypedCapture::Unchanged`] round, which posts nothing).
pub(crate) fn capture_fingerprint(capture: &HostTypedCapture) -> String {
    match capture {
        HostTypedCapture::Files { entries, .. } => typed_fingerprint(entries),
        HostTypedCapture::Image { png, .. } => image_fingerprint(png.len() as u64),
        HostTypedCapture::Unchanged(_) => String::new(),
    }
}

/// The transfer method a typed capture should post with: `drag`
/// when the capture is the payload an armed frontmost send is
/// waiting for (the host-drop kick writes its files to the host
/// clipboard, and this capture is that write coming back — the
/// fingerprints matching is what ties the two together), falling
/// back to the in-flight write's method while that send's pending
/// is not armed yet (its clipboard write just landed and the
/// capture contour raced the write's answer). Everything else is a
/// plain host clipboard capture: `copy`.
pub(crate) fn method_for_capture(
    capture: &HostTypedCapture,
    frontmost_paste: Option<&crate::state::PendingFrontmostPaste>,
    write_in_flight_method: Option<reims_guest_bridge::ClipboardMethod>,
) -> reims_guest_bridge::ClipboardMethod {
    let fingerprint = capture_fingerprint(capture);
    if let Some(pending) = frontmost_paste
        && !fingerprint.is_empty()
        && pending.expected_fingerprint == fingerprint
    {
        return pending.method;
    }
    if let Some(method) = write_in_flight_method {
        return method;
    }
    reims_guest_bridge::ClipboardMethod::Copy
}

/// The JSON body and echo fingerprint for one typed post. `method`
/// is stamped as the additive `"method"` field the bridge carries
/// into its meta for the guest overlay journal (`"drag"` for a host
/// drop, `"copy"` for a clipboard capture); older bridges ignore
/// the unknown field.
///
/// Test-only since the post streams its body ([`TypedPayloadBody`]):
/// kept as the reference materialization the streaming body is checked
/// against, never built in production.
#[cfg(test)]
fn typed_payload_json(
    capture: &HostTypedCapture,
    method: reims_guest_bridge::ClipboardMethod,
) -> Option<(serde_json::Value, String)> {
    let (mut value, fingerprint) = match capture {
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
        HostTypedCapture::Unchanged(_) => return None,
    };
    value["method"] = serde_json::Value::String(method.as_str().to_owned());
    Some((value, fingerprint))
}

/// Base64 length (standard alphabet, padded) of `bytes`, matching
/// `reims_guest_bridge::base64_encode`.
fn base64_wire_len(bytes: usize) -> usize {
    bytes.div_ceil(3) * 4
}

/// File bytes encoded per streaming step: a multiple of three, so every
/// chunk but a file's last encodes without padding and the concatenated
/// chunks equal the whole file's encoding.
const BASE64_CHUNK_BYTES: usize = 48 * 1024;

/// A JSON string literal for `value` (quoted and escaped exactly as the
/// serde_json materialization spells it).
fn json_string(value: &str) -> String {
    serde_json::Value::String(value.to_owned()).to_string()
}

const FILES_PREFIX: &str = "{\"kind\":\"files\",\"files\":[";
const FILE_PREFIX: &str = "{\"data_base64\":\"";
const FILE_MIDDLE: &str = "\",\"name\":";
const FILES_SUFFIX_HEAD: &str = "],\"method\":\"";
const IMAGE_PREFIX: &str = "{\"kind\":\"image\",\"method\":\"";
const IMAGE_MIDDLE: &str = "\",\"png_base64\":\"";
/// Closing `"}` of the envelope (the method or the last base64 string).
const ENVELOPE_CLOSE: &str = "\"}";

/// Exact wire length of [`TypedPayloadBody`]'s output, computed without
/// materializing it so the request can declare `Content-Length` (the
/// bridge parses only length-framed bodies). `None` when there is
/// nothing to post.
fn typed_payload_len(
    capture: &HostTypedCapture,
    method: reims_guest_bridge::ClipboardMethod,
) -> Option<usize> {
    let method = method.as_str();
    match capture {
        HostTypedCapture::Files { entries, .. } => {
            let mut len = FILES_PREFIX.len();
            for (index, (name, bytes)) in entries.iter().enumerate() {
                if index > 0 {
                    len += 1;
                }
                len += FILE_PREFIX.len()
                    + base64_wire_len(bytes.len())
                    + FILE_MIDDLE.len()
                    + json_string(name).len()
                    + 1;
            }
            Some(len + FILES_SUFFIX_HEAD.len() + method.len() + ENVELOPE_CLOSE.len())
        }
        HostTypedCapture::Image { png, .. } => Some(
            IMAGE_PREFIX.len()
                + method.len()
                + IMAGE_MIDDLE.len()
                + base64_wire_len(png.len())
                + ENVELOPE_CLOSE.len(),
        ),
        HostTypedCapture::Unchanged(_) => None,
    }
}

/// Streaming JSON request body for one typed clipboard post: the envelope
/// and each file's base64 are produced chunk by chunk straight from the
/// capture, so a full-cap transfer never holds the capture plus a
/// base64 `serde_json::Value` plus its serialized text at once (the old
/// path peaked around 0.8 GiB).
struct TypedPayloadBody<'a> {
    capture: &'a HostTypedCapture,
    method: &'a str,
    pending: Vec<u8>,
    /// Bytes of `pending` already handed to the caller.
    pending_at: usize,
    state: BodyState,
}

/// Where [`TypedPayloadBody`] is in the envelope.
enum BodyState {
    /// Envelope prefix not written yet.
    Prefix,
    /// Writing file `index`'s bytes from `offset`.
    FileData { index: usize, offset: usize },
    /// Envelope suffix not written yet.
    Suffix,
    /// Everything was written.
    Done,
}

impl<'a> TypedPayloadBody<'a> {
    fn new(capture: &'a HostTypedCapture, method: reims_guest_bridge::ClipboardMethod) -> Self {
        Self {
            capture,
            method: method.as_str(),
            pending: Vec::new(),
            pending_at: 0,
            state: BodyState::Prefix,
        }
    }

    /// Fills `pending` with the next piece of the body, advancing the state.
    fn fill(&mut self) {
        match &mut self.state {
            BodyState::Prefix => {
                match self.capture {
                    HostTypedCapture::Files { .. } => {
                        self.pending.extend_from_slice(FILES_PREFIX.as_bytes())
                    }
                    HostTypedCapture::Image { .. } => {
                        self.pending.extend_from_slice(IMAGE_PREFIX.as_bytes());
                        self.pending.extend_from_slice(self.method.as_bytes());
                        self.pending.extend_from_slice(IMAGE_MIDDLE.as_bytes());
                    }
                    HostTypedCapture::Unchanged(_) => {}
                }
                self.state = BodyState::FileData {
                    index: 0,
                    offset: 0,
                };
            }
            BodyState::FileData { index, offset } => {
                let (name, bytes) = match self.capture {
                    HostTypedCapture::Files { entries, .. } => {
                        let Some((name, bytes)) = entries.get(*index) else {
                            self.state = BodyState::Suffix;
                            return;
                        };
                        (name.as_str(), bytes.as_slice())
                    }
                    HostTypedCapture::Image { png, .. } => ("", png.as_slice()),
                    HostTypedCapture::Unchanged(_) => {
                        self.state = BodyState::Done;
                        return;
                    }
                };
                if *offset == 0 && matches!(self.capture, HostTypedCapture::Files { .. }) {
                    if *index > 0 {
                        self.pending.push(b',');
                    }
                    // The object opens before its first byte, so an empty
                    // file still carries the empty base64 field.
                    self.pending.extend_from_slice(FILE_PREFIX.as_bytes());
                }
                let remaining = bytes.len().saturating_sub(*offset);
                if remaining == 0 {
                    // This file's bytes are done: close its object (files)
                    // or the envelope (image), then move on.
                    match self.capture {
                        HostTypedCapture::Files { .. } => {
                            self.pending.extend_from_slice(FILE_MIDDLE.as_bytes());
                            self.pending.extend_from_slice(json_string(name).as_bytes());
                            self.pending.push(b'}');
                            *index += 1;
                            *offset = 0;
                        }
                        HostTypedCapture::Image { .. } => self.state = BodyState::Suffix,
                        HostTypedCapture::Unchanged(_) => self.state = BodyState::Done,
                    }
                    return;
                }
                let take = remaining.min(BASE64_CHUNK_BYTES);
                let chunk = &bytes[*offset..*offset + take];
                self.pending
                    .extend_from_slice(reims_guest_bridge::base64_encode(chunk).as_bytes());
                *offset += take;
            }
            BodyState::Suffix => {
                match self.capture {
                    HostTypedCapture::Files { .. } => {
                        self.pending.extend_from_slice(FILES_SUFFIX_HEAD.as_bytes());
                        self.pending.extend_from_slice(self.method.as_bytes());
                    }
                    HostTypedCapture::Image { .. } => {}
                    HostTypedCapture::Unchanged(_) => {}
                }
                self.pending.extend_from_slice(ENVELOPE_CLOSE.as_bytes());
                self.state = BodyState::Done;
            }
            BodyState::Done => {}
        }
    }
}

impl std::io::Read for TypedPayloadBody<'_> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        while self.pending_at == self.pending.len() && !matches!(self.state, BodyState::Done) {
            self.pending.clear();
            self.pending_at = 0;
            self.fill();
        }
        let available = &self.pending[self.pending_at..];
        let take = out.len().min(available.len());
        out[..take].copy_from_slice(&available[..take]);
        self.pending_at += take;
        Ok(take)
    }
}

/// At most this many typed posts run at once: the bridge buffers one whole
/// request body per connection ([`reims_guest_bridge::MAX_BODY_BYTES`]),
/// so concurrency, not one payload, is what multiplies peak memory.
const MAX_CONCURRENT_TYPED_POSTS: usize = 2;

/// Slot pool capping concurrent typed posts (see
/// [`MAX_CONCURRENT_TYPED_POSTS`]).
struct TypedPostSlots {
    free: std::sync::Mutex<usize>,
    ready: std::sync::Condvar,
}

impl TypedPostSlots {
    fn new() -> Self {
        Self {
            free: std::sync::Mutex::new(MAX_CONCURRENT_TYPED_POSTS),
            ready: std::sync::Condvar::new(),
        }
    }

    /// Waits for one free slot and returns its RAII permit.
    fn acquire(&'static self) -> TypedPostPermit {
        let mut free = self
            .free
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        while *free == 0 {
            free = self
                .ready
                .wait(free)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
        *free -= 1;
        TypedPostPermit(self)
    }

    fn release(&self) {
        let mut free = self
            .free
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *free += 1;
        self.ready.notify_one();
    }
}

/// One held typed-post slot; dropping it wakes the next waiter.
struct TypedPostPermit(&'static TypedPostSlots);

impl Drop for TypedPostPermit {
    fn drop(&mut self) {
        self.0.release();
    }
}

/// Waits for a typed-post slot (see [`MAX_CONCURRENT_TYPED_POSTS`]).
fn acquire_typed_post_slot() -> TypedPostPermit {
    static SLOTS: std::sync::OnceLock<TypedPostSlots> = std::sync::OnceLock::new();
    SLOTS.get_or_init(TypedPostSlots::new).acquire()
}

/// Posts a typed payload to the bridge as JSON. Blocking. On success the
/// `Ok` carries the payload fingerprint, so the caller stamps its echo
/// guard only once the post actually landed.
///
/// The body is streamed ([`TypedPayloadBody`]) with an explicit
/// `Content-Length`, and the number of concurrent posts is capped
/// ([`MAX_CONCURRENT_TYPED_POSTS`]): the bridge buffers each body whole,
/// so both the per-transfer copies and the number of transfers in flight
/// are bounded.
pub(crate) fn post_typed_clipboard(
    port: u16,
    token: &str,
    capture: &HostTypedCapture,
    method: reims_guest_bridge::ClipboardMethod,
    locale: crate::i18n::Locale,
) -> Result<String, String> {
    let Some(length) = typed_payload_len(capture, method) else {
        return Ok(String::new());
    };
    let fingerprint = capture_fingerprint(capture);
    let _slot = acquire_typed_post_slot();
    // The body can legitimately reach the bridge's encoded cap
    // (~171 MiB of base64 for a full-cap files payload), so the post
    // gets the long-transfer budget instead of the 10 s probe budget:
    // a global timeout mid-body would strand payloads the bridge is
    // explicitly sized to accept. The capture contour stays pending
    // meanwhile, so no second post spawns over it.
    let agent = crate::http::loopback_agent(std::time::Duration::from_secs(120));
    let url = format!("http://127.0.0.1:{port}/clipboard.json");
    let mut body = TypedPayloadBody::new(capture, method);
    agent
        .post(&url)
        .header("Authorization", format!("Bearer {token}"))
        .header("X-Reims-Clip-Origin", "host")
        .header("Content-Type", "application/json")
        // ureq honors an explicit length and frames the streamed body with
        // it instead of chunked encoding, which the bridge does not parse.
        .header("Content-Length", length.to_string())
        .send(ureq::SendBody::from_reader(&mut body))
        .map(|_| fingerprint)
        .map_err(|error| {
            // Only a failed post needs the bundle.
            crate::i18n::Translator::new(locale).format_args(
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

/// Resolves `paths` against `cwd` when they are relative, normalizing
/// `.`/`..` lexically (no symlink resolution, no `\\?\` prefix).
/// `CF_HDROP` paths must be absolute: Explorer resolves relative ones
/// against its own working directory, not the launcher's, so a
/// relative portable root (e.g. `REIMS_PORTABLE_DIR=.`) would stage
/// files the user then cannot paste. Already-absolute paths pass
/// through unchanged.
pub(crate) fn absolutize_paths(paths: &[PathBuf], cwd: &Path) -> Vec<PathBuf> {
    use std::path::Component;

    paths
        .iter()
        .map(|path| {
            if path.is_absolute() {
                return path.clone();
            }
            let mut normalized = PathBuf::new();
            for component in cwd.join(path).components() {
                match component {
                    Component::CurDir => {}
                    Component::ParentDir => {
                        normalized.pop();
                    }
                    other => normalized.push(other.as_os_str()),
                }
            }
            normalized
        })
        .collect()
}

/// Reads a whole bridge response body under an explicit byte cap.
///
/// ureq's plain `read_to_string`/`read_to_vec` stop at a built-in 10 MiB
/// default, smaller than the clipboard policy caps (16 MiB text, 16 MiB
/// image and 128 MiB files by default): a guest file or image over
/// 10 MiB uploaded to the bridge fine, but the host read then failed on
/// that default on every poll — an empty staging dir and no delivery,
/// while small payloads worked. Every clipboard body read therefore
/// passes the cap its payload kind actually allows (`limit == size` is
/// allowed by ureq, so an exactly-at-cap body still reads whole).
fn read_body_string(body: &mut ureq::Body, limit: u64) -> Result<String, ureq::Error> {
    body.with_config().limit(limit).read_to_string()
}

/// Bytes counterpart of [`read_body_string`]; see its ureq-default note.
fn read_body_bytes(body: &mut ureq::Body, limit: u64) -> Result<Vec<u8>, ureq::Error> {
    body.with_config().limit(limit).read_to_vec()
}

/// The byte cap for one clipboard meta body under `policy`.
///
/// Text rides inside the meta JSON, and serde_json escaping inflates a
/// control character to at most `\u00XX` — six bytes per wire byte — so
/// a text payload at the policy cap needs six times its length on the
/// wire. Files and image meta carry no payload bytes (names and sizes
/// only); the bridge's own request-body allowance bounds their envelope
/// and entry list, since the meta is derived from an accepted body.
fn meta_body_limit(policy: &ClipboardPolicy) -> u64 {
    policy
        .limits
        .max_text_bytes
        .saturating_mul(6)
        .saturating_add(reims_guest_bridge::MAX_BODY_BYTES as u64)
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
/// recognize the host's own echo payloads. `delivery` resolves the folder
/// a files payload is handed to directly (frontmost Explorer, Desktop or
/// the incoming fallback, resolved lazily only when a files payload
/// arrives) and whether the Explorer tab was ambiguous; resolving to
/// `None` keeps the clipboard delivery. A folder
/// delivery deliberately does not seed the OS clipboard with the landed
/// paths: the landed file already is the delivery, and a seeded path
/// would invite a second copy (Explorer's same-name dialogs) on the
/// user's next paste.
///
/// The meta read is a longpoll: it asks for the payload after
/// `applied_id`, waiting up to 5 s bridge-side; a `304` (nothing new)
/// answers [`GuestTypedClipboard::Unchanged`] and the caller restarts
/// the wait at once instead of polling on the tick. `policy` gates the
/// payload kind before anything is downloaded or applied: a forbidden
/// kind answers [`GuestTypedClipboard::Forbidden`] untouched. `host` is
/// the OS clipboard seam: its answer decides the [`ClipboardWrite`]
/// outcome, and only an applied write is acked to the bridge.
#[expect(
    clippy::too_many_arguments,
    reason = "the endpoint, staging root, delivery and clipboard seams, echo guards and policy travel together; a struct would only rename the same fields"
)]
pub(crate) fn guest_typed_clipboard(
    port: u16,
    token: &str,
    root: &Path,
    delivery: &dyn Fn() -> Option<FilesDeliveryTarget>,
    posted_fingerprint: &str,
    applied_id: u64,
    policy: &ClipboardPolicy,
    host: &dyn HostClipboard,
) -> Result<GuestTypedClipboard, String> {
    let agent = crate::http::loopback_agent(std::time::Duration::from_secs(10));
    let auth = format!("Bearer {token}");
    let meta_url = format!("http://127.0.0.1:{port}/clipboard.json?since={applied_id}&wait=5");
    let mut response = match agent.get(&meta_url).header("Authorization", &auth).call() {
        Ok(response) => response,
        // ureq 3 surfaces the longpoll timeout as a status error.
        Err(ureq::Error::StatusCode(304)) => {
            return Ok(GuestTypedClipboard::Unchanged { id: 0 });
        }
        Err(error) => return Err(format!("clipboard meta request failed: {error}")),
    };
    let body = read_body_string(response.body_mut(), meta_body_limit(policy))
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
                return Ok(GuestTypedClipboard::Unchanged { id });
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
                return Ok(GuestTypedClipboard::Unchanged { id });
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
                // The cap is the entry's own declared size: the bridge
                // validated it against the policy when the guest posted,
                // and a body longer than declared is corrupt, not larger
                // content to accept.
                let bytes = read_body_bytes(file_response.body_mut(), entry.size)
                    .map_err(|error| format!("clipboard bytes body failed: {error}"))?;
                let path = dir.join(name);
                std::fs::write(&path, &bytes).map_err(|error| error.to_string())?;
                paths.push(path);
            }
            // Direct folder delivery first: a real destination (the
            // frontmost Explorer folder, the Desktop, or the share's
            // explicit incoming fallback) is where the user is looking,
            // so the files move there and the payload is acked. Only a
            // failed delivery falls back to the OS clipboard.
            if let Some(FilesDeliveryTarget { folder, ambiguous }) = delivery()
                && !paths.is_empty()
                && let Some(delivered) =
                    super::file_delivery::deliver_files_to_folder(&paths, &folder)
            {
                let _ = std::fs::remove_dir_all(&dir);
                // The folder keeps the files and the OS clipboard is
                // left untouched: seeding the delivered paths would
                // turn the user's next paste into a second copy of a
                // file that already landed (Explorer's same-name
                // self-copy dialog when pasting into the delivery
                // folder, Replace/Skip against a same-named file
                // elsewhere). The landed file is the one delivery.
                post_clipboard_ack(&agent, port, token, id);
                // The staging dir is gone; bound whatever older payload
                // dirs a previous session left behind.
                cleanup_stale_payload_dirs(dir.parent().unwrap_or(&dir), id);
                return Ok(GuestTypedClipboard::Files {
                    id,
                    dir: folder,
                    delivery: FilesDelivery::Folder {
                        files: delivered,
                        ambiguous,
                    },
                });
            }
            // CF_HDROP needs absolute paths (see `absolutize_paths`):
            // the staging root can be relative when the portable dir
            // was configured that way.
            let absolute_paths = absolutize_paths(
                &paths,
                &std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
            );
            let applied = !paths.is_empty() && host.write_files(&absolute_paths);
            // An empty list means every guest name was rejected: there is
            // nothing to hand to the OS clipboard, so the staged folder is
            // the delivery, exactly like a host with no backend.
            let write = if paths.is_empty() {
                ClipboardWrite::Unsupported
            } else {
                classify_clipboard_write(applied, host.supports())
            };
            if write == ClipboardWrite::Applied {
                post_clipboard_ack(&agent, port, token, id);
            }
            // Bound the staging dirs whether or not the OS write landed
            // (see cleanup_stale_payload_dirs): this payload supersedes
            // the previous one, and a host without a working platform
            // write must not leak one dir per guest payload.
            cleanup_stale_payload_dirs(dir.parent().unwrap_or(&dir), id);
            Ok(GuestTypedClipboard::Files {
                id,
                dir,
                delivery: FilesDelivery::Clipboard(write),
            })
        }
        reims_guest_bridge::ClipboardKind::Image => {
            let size = meta.size.unwrap_or(0);
            let fingerprint = image_fingerprint(size);
            if id == applied_id || fingerprint == posted_fingerprint {
                post_clipboard_ack(&agent, port, token, id);
                return Ok(GuestTypedClipboard::Unchanged { id });
            }
            let url = format!("http://127.0.0.1:{port}/clipboard/image");
            let mut image_response = agent
                .get(&url)
                .header("Authorization", &auth)
                .call()
                .map_err(|error| error.to_string())?;
            // Cap by the meta-declared size (the bridge validated it at
            // post time); a zero/missing size falls back to the policy
            // image cap so a malformed meta cannot zero the read.
            let image_limit = if size > 0 {
                size
            } else {
                policy.limits.max_image_bytes
            };
            let png = read_body_bytes(image_response.body_mut(), image_limit)
                .map_err(|error| error.to_string())?;
            // Stage before applying, exactly like the Files branch: when the
            // platform write is unavailable (neither the bundled helper
            // nor a system clipboard tool on Linux) the staged PNG is the
            // delivery, and the handler may mark the payload consumed
            // without losing the image.
            let dir = root.join("clipboard-guest").join(id.to_string());
            std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
            std::fs::write(dir.join("image.png"), &png).map_err(|error| error.to_string())?;
            let applied = host.write_png(&png);
            let write = classify_clipboard_write(applied, host.supports());
            if write == ClipboardWrite::Applied {
                post_clipboard_ack(&agent, port, token, id);
            }
            // Same bound as the Files branch: staging a new payload
            // supersedes the previous one even when the platform write
            // is unavailable and the staged PNG is the delivery.
            cleanup_stale_payload_dirs(dir.parent().unwrap_or(&dir), id);
            Ok(GuestTypedClipboard::Image { id, dir, write })
        }
    }
}

#[cfg(test)]
mod streaming_tests {
    use super::{HostTypedCapture, TypedPayloadBody, typed_payload_json, typed_payload_len};
    use reims_guest_bridge::ClipboardMethod;
    use std::io::Read;

    /// Reads the streamed body in small chunks (exercising partial reads).
    fn collect(capture: &HostTypedCapture, method: ClipboardMethod) -> String {
        let mut body = TypedPayloadBody::new(capture, method);
        let mut bytes = Vec::new();
        let mut chunk = [0_u8; 7];
        loop {
            let read = body.read(&mut chunk).expect("stream body");
            if read == 0 {
                break;
            }
            bytes.extend_from_slice(&chunk[..read]);
        }
        String::from_utf8(bytes).expect("utf-8 body")
    }

    /// The streamed body carries exactly the reference JSON - same declared
    /// length, same values - for empty, quoted-name, empty-file and
    /// multi-chunk payloads (where chunked base64 could corrupt padding).
    #[test]
    fn streamed_typed_body_matches_the_reference_json() {
        let captures = [
            HostTypedCapture::Files {
                sequence: 1,
                entries: Vec::new(),
            },
            HostTypedCapture::Files {
                sequence: 2,
                entries: vec![
                    (String::from("empty.txt"), Vec::new()),
                    (String::from("a \"quoted\" name.txt"), b"hello".to_vec()),
                    (
                        String::from("big.bin"),
                        vec![0xA5; super::BASE64_CHUNK_BYTES * 2 + 7],
                    ),
                ],
            },
            HostTypedCapture::Image {
                sequence: 3,
                png: b"\x89PNG".to_vec(),
            },
        ];
        for capture in &captures {
            for method in [ClipboardMethod::Copy, ClipboardMethod::Drag] {
                let text = collect(capture, method);
                let declared = typed_payload_len(capture, method).expect("payload");
                assert_eq!(
                    text.len(),
                    declared,
                    "the declared Content-Length matches the stream for {capture:?}"
                );
                let streamed: serde_json::Value =
                    serde_json::from_str(&text).expect("streamed JSON");
                let (reference, _) = typed_payload_json(capture, method).expect("reference");
                assert_eq!(streamed, reference, "same values for {capture:?}");
            }
        }
    }

    /// The permit pool caps concurrent typed posts and a dropped permit
    /// wakes the next waiter (a lost slot would wedge a clipboard worker).
    #[test]
    fn typed_post_slots_cap_concurrency_and_release_on_drop() {
        use super::TypedPostSlots;
        use std::time::Duration;

        // A private pool: the process-wide one is shared with parallel tests.
        let slots: &'static TypedPostSlots = Box::leak(Box::new(TypedPostSlots::new()));
        let first = slots.acquire();
        let second = slots.acquire();
        let (woke, woken) = std::sync::mpsc::channel();
        let waiter = std::thread::spawn(move || {
            let third = slots.acquire();
            woke.send(()).expect("waiter reports");
            drop(third);
        });
        assert!(
            woken.recv_timeout(Duration::from_millis(100)).is_err(),
            "a third post waits for a free slot"
        );
        drop(first);
        woken
            .recv_timeout(Duration::from_secs(2))
            .expect("a released slot wakes the waiter");
        drop(second);
        waiter.join().expect("waiter thread");
    }

    /// The typed post is length-framed on the wire: with a real ureq agent
    /// and a length-framed listener, the request carries `Content-Length`
    /// equal to the streamed body and no `Transfer-Encoding` (the bridge
    /// rejects chunked bodies), and exactly that many body bytes arrive.
    /// ureq honors an explicit length header for a reader body, so the
    /// streaming path keeps its bounded copies.
    #[test]
    fn typed_post_is_length_framed_without_chunked_encoding() {
        use super::{capture_fingerprint, post_typed_clipboard};
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::time::Duration;

        let capture = HostTypedCapture::Files {
            sequence: 11,
            entries: vec![
                (String::from("empty.txt"), Vec::new()),
                (String::from("small.txt"), b"hello".to_vec()),
                (
                    String::from("big.bin"),
                    vec![0x5A; super::BASE64_CHUNK_BYTES * 2 + 5],
                ),
            ],
        };
        let expected_len = typed_payload_len(&capture, ClipboardMethod::Copy)
            .expect("a typed payload has a length");
        let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
        let port = listener.local_addr().expect("address").port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .expect("read timeout");
            // Read until the head ends, keeping any body bytes that shared
            // the last read with it.
            let mut buffer = Vec::new();
            let mut chunk = [0_u8; 1024];
            let head_end = loop {
                if let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
                    break position + 4;
                }
                let read = stream.read(&mut chunk).expect("request head");
                assert!(read > 0, "the client closed before its head ended");
                buffer.extend_from_slice(&chunk[..read]);
            };
            let head = String::from_utf8(buffer[..head_end].to_vec()).expect("ascii head");
            let mut body = buffer[head_end..].to_vec();
            let declared: Option<usize> = head
                .to_ascii_lowercase()
                .lines()
                .find_map(|line| line.strip_prefix("content-length:"))
                .map(|value| value.trim().parse().expect("numeric Content-Length"));
            match declared {
                Some(declared) => {
                    assert!(body.len() <= declared, "bytes past the declared length");
                    let mut rest = vec![0_u8; declared - body.len()];
                    stream.read_exact(&mut rest).expect("declared body bytes");
                    body.extend_from_slice(&rest);
                }
                // No length: drain what the client writes (a chunked body
                // ends in a terminator, not a close), then still answer so
                // the assertion below fails instead of the post hanging.
                None => {
                    stream
                        .set_read_timeout(Some(Duration::from_millis(500)))
                        .expect("drain timeout");
                    loop {
                        match stream.read(&mut chunk) {
                            Ok(0) | Err(_) => break,
                            Ok(read) => body.extend_from_slice(&chunk[..read]),
                        }
                    }
                }
            }
            // Nothing past the declared length: chunked framing would leave
            // its terminator (or the next chunk header) here.
            stream
                .set_read_timeout(Some(Duration::from_millis(200)))
                .expect("short timeout");
            let mut extra = [0_u8; 1];
            let trailing = match stream.read(&mut extra) {
                Ok(read) => read,
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    0
                }
                Err(_) => 0,
            };
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .expect("response");
            (head, declared, body.len(), trailing)
        });
        let fingerprint = post_typed_clipboard(
            port,
            "test-token",
            &capture,
            ClipboardMethod::Copy,
            crate::i18n::Locale::ENGLISH,
        )
        .expect("the typed post lands");
        let (head, declared, body_len, trailing) = server.join().expect("server thread");
        assert!(
            !head.to_ascii_lowercase().contains("transfer-encoding"),
            "the bridge rejects Transfer-Encoding: {head}"
        );
        assert_eq!(
            declared,
            Some(expected_len),
            "Content-Length is the computed payload length"
        );
        assert_eq!(body_len, expected_len, "exactly the declared body bytes");
        assert_eq!(trailing, 0, "no bytes past the declared length");
        assert_eq!(fingerprint, capture_fingerprint(&capture));
    }
}

#[cfg(test)]
mod tests;
