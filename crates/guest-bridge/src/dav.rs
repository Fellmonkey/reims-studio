//! WebDAV semantics for the shared folder: PROPFIND listings, streamed
//! PUT uploads (temporary file, then rename into place), GET/HEAD via the
//! HTTP file responder, MKCOL, DELETE and exclusive depth-infinity write
//! locks (LOCK/UNLOCK; advertised as DAV classes 1 and 2 - macOS
//! `mount_webdav` mounts read-only unless the DAV header names class 2,
//! while COPY/MOVE are still not implemented and locks ignore the
//! requested Depth). Paths are decoded and resolved segment-by-segment so
//! a request can never escape the share directory.

use std::path::PathBuf;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

use crate::dav_propfind::handle_propfind;
use crate::http::{authorized, header_value, respond, respond_extra, respond_file};
use crate::{BridgeError, MAX_DAV_BYTES, REQUEST_TIMEOUT, State};

mod locks;
mod share_path;
pub(crate) use share_path::ensure_share_containment;

use locks::{
    bounded_lock_owner, lock_key, lock_key_is_strict_descendant, lock_table_has_capacity,
    root_case_insensitive,
};

pub(crate) fn is_dav_path(target: &str) -> bool {
    let path = target.split('?').next().unwrap_or_default();
    path == "/dav" || path.starts_with("/dav/") || path == "/davf" || path.starts_with("/davf/")
}
pub(crate) fn percent_decode(input: &str) -> Result<String, String> {
    let bytes = input.as_bytes();
    let mut output: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = bytes
                .get(index + 1..index + 3)
                .ok_or_else(|| String::from("bad percent escape"))?;
            let text = std::str::from_utf8(hex).map_err(|_| String::from("bad percent escape"))?;
            let byte =
                u8::from_str_radix(text, 16).map_err(|_| String::from("bad percent escape"))?;
            output.push(byte);
            index += 3;
        } else {
            output.push(bytes[index]);
            index += 1;
        }
    }
    Ok(String::from_utf8_lossy(&output).into_owned())
}
/// Percent-encodes one URL path segment: RFC 3986 unreserved bytes pass
/// through, everything else (spaces included) becomes `%XX`. Shared by
/// the DAV href builder and the launcher's clipboard-bytes URL, so names
/// with spaces travel encoded on every hop.
pub fn percent_encode_segment(segment: &str) -> String {
    reims_core::units::percent_encode_segment(segment)
}
pub(crate) fn xml_escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            _ => escaped.push(character),
        }
    }
    escaped
}
/// The normalized segments of a path or segment list: empty and `.`
/// segments carry no meaning and are dropped. Callers add their own
/// rules on top, such as unsafe-segment rejection in `resolve_share_path`.
fn normalized_segments<'a>(
    segments: impl Iterator<Item = &'a str> + 'a,
) -> impl Iterator<Item = &'a str> + 'a {
    segments.filter(|segment| !segment.is_empty() && *segment != ".")
}
/// Whether one decoded path segment may be pushed onto a share root: a
/// plain file name with no traversal, separators, controls, drive prefix
/// or colon, and no trailing dot or space.
///
/// The colon rule covers the Windows prefix (`C:`, `C:foo`, `c:`) and NTFS
/// alternate data streams (`name:stream`): `PathBuf::push` *replaces* the
/// whole accumulated path for a prefixed segment, so a colon must be
/// refused on every host, not only under `cfg(windows)` (the bridge runs on
/// Windows hosts and the path is resolved there too). A trailing dot or
/// space is refused on every host for the same reason: Windows strips both
/// when opening a name, so `foo.` / `foo ` would silently alias `foo` and
/// bypass a lock (or write) keyed on the spelled form.
fn is_plain_segment(segment: &str) -> bool {
    segment != ".."
        && !reims_core::contracts::has_windows_prefix(segment)
        && !segment.contains(['\\', '\0', ':'])
        && !segment.chars().any(|character| character < '\u{20}')
        && !segment.ends_with(['.', ' '])
}

/// Resolves a decoded WebDAV relative path inside the share directory.
///
/// Every segment must be a plain component (see [`is_plain_segment`]), and
/// after each push the accumulated path must still start with the share
/// root: a prefixed segment that replaced the base is refused as defense in
/// depth even if a new push-replacing spelling appears. The check is
/// component-wise and lexical, so it also holds for not-yet-existing targets
/// (PUT/DELETE/MKCOL) where canonicalization is impossible.
fn resolve_share_path(share_dir: &std::path::Path, relative: &str) -> Result<PathBuf, String> {
    let mut resolved = share_dir.to_path_buf();
    for segment in normalized_segments(relative.split('/')) {
        if !is_plain_segment(segment) {
            return Err(String::from("unsafe path"));
        }
        resolved.push(segment);
        if !resolved.starts_with(share_dir) {
            return Err(String::from("unsafe path"));
        }
    }
    Ok(resolved)
}

pub(crate) fn dav_href(href_prefix: &str, segments: &[String], is_dir: bool) -> String {
    let mut href = href_prefix.to_string();
    for segment in segments {
        href.push('/');
        href.push_str(&percent_encode_segment(segment));
    }
    if is_dir {
        href.push('/');
    }
    href
}
/// Why a WebDAV target could not be resolved to a folder. Callers map
/// `UnknownFolder` to 404 and the rest to 400.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum DavTargetError {
    /// `/davf/<id>/...` named a folder id that is not configured.
    UnknownFolder,
    /// The path itself was malformed (bad percent escapes, or not a DAV path).
    BadPath,
    /// The decoded relative path would escape its folder root.
    UnsafePath,
}

/// A WebDAV request target resolved once against the configured folders:
/// legacy `/dav/...` resolves to the default (`share`) folder, while
/// `/davf/<folder-id>/...` resolves inside that folder's directory and
/// produces hrefs under the `/davf/<folder-id>` prefix.
#[derive(Debug)]
pub(crate) struct DavTarget {
    /// Root directory of the resolved folder.
    pub(crate) root: PathBuf,
    /// Href prefix for this folder (`/dav` or `/davf/<id>`).
    pub(crate) href_prefix: String,
    /// Whether the resolved folder allows PUT/DELETE/MKCOL.
    pub(crate) writable: bool,
    /// Percent-decoded path below the folder prefix (may be empty).
    pub(crate) relative: String,
    /// `relative` resolved segment-by-segment inside `root`.
    pub(crate) resolved: PathBuf,
    /// Normalized segments of `relative` (empty and `.` segments
    /// removed, exactly as `resolve_share_path` treats them), for
    /// href/displayname building and lock keys.
    pub(crate) segments: Vec<String>,
}

fn resolve_dav_target(state: &State, target: &str) -> Result<DavTarget, DavTargetError> {
    let path_only = target.split('?').next().unwrap_or_default();
    let (href_prefix, relative_raw, root, writable) =
        if path_only == "/dav" || path_only.starts_with("/dav/") {
            // Legacy paths keep resolving to the default mount, whose
            // directory is the share dir from BridgeConfig::new.
            let mount = state.folders.iter().find(|folder| folder.id == "share");
            (
                String::from("/dav"),
                path_only
                    .strip_prefix("/dav")
                    .unwrap_or_default()
                    .to_string(),
                mount
                    .map(|folder| folder.dir.clone())
                    .unwrap_or_else(|| state.share_dir.clone()),
                mount.is_none_or(|folder| folder.writable),
            )
        } else if path_only == "/davf" || path_only.starts_with("/davf/") {
            let rest = path_only.strip_prefix("/davf").unwrap_or_default();
            let rest = rest.strip_prefix('/').unwrap_or(rest);
            if rest.is_empty() {
                return Err(DavTargetError::UnknownFolder);
            }
            let (raw_id, remainder) = match rest.split_once('/') {
                Some((id, tail)) => (id, format!("/{tail}")),
                None => (rest, String::new()),
            };
            let id = percent_decode(raw_id).map_err(|_| DavTargetError::BadPath)?;
            let mount = state
                .folders
                .iter()
                .find(|folder| folder.id == id)
                .ok_or(DavTargetError::UnknownFolder)?;
            (
                format!("/davf/{}", mount.id),
                remainder,
                mount.dir.clone(),
                mount.writable,
            )
        } else {
            return Err(DavTargetError::BadPath);
        };
    let relative = percent_decode(&relative_raw).map_err(|_| DavTargetError::BadPath)?;
    let resolved = resolve_share_path(&root, &relative).map_err(|_| DavTargetError::UnsafePath)?;
    // Normalize exactly like `resolve_share_path`: empty and `.`
    // segments carry no meaning, so `/dav/./file.txt` and
    // `/dav/file.txt` are the same target (and the same lock key).
    let segments: Vec<String> = normalized_segments(relative.split('/'))
        .map(str::to_owned)
        .collect();
    Ok(DavTarget {
        root,
        href_prefix,
        writable,
        relative,
        resolved,
        segments,
    })
}

/// Whether two existing paths name the same file. Unix compares device and
/// inode; elsewhere the canonical paths are compared (Windows resolves them
/// to the on-disk spelling).
fn same_file(first: &std::path::Path, second: &std::path::Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        match (std::fs::metadata(first), std::fs::metadata(second)) {
            (Ok(first), Ok(second)) => first.dev() == second.dev() && first.ino() == second.ino(),
            _ => false,
        }
    }
    #[cfg(not(unix))]
    {
        match (std::fs::canonicalize(first), std::fs::canonicalize(second)) {
            (Ok(first), Ok(second)) => first == second,
            _ => false,
        }
    }
}

/// Whether `root` sits on a case-insensitive filesystem, probed without
/// writing: canonicalize the root, flip the ASCII case of one existing
/// entry *inside* it, and see whether that spelling still names the same
/// file. Probing a child, never a component of the root's own path: when
/// the root is a mount point, its parent lives on a different filesystem
/// and its case sensitivity says nothing about the root's. A missing or
/// empty root, an entry without ASCII letters, or a metadata error other
/// than "not found" is inconclusive, so over-locking (case-insensitive) is
/// assumed: folding case for a shared lock key is safe, while *not* folding
/// on a filesystem that does fold would let a differently-cased spelling
/// sneak past a lock.
/// Case sensitivity is a filesystem property, not an OS property: a
/// Linux host serving exFAT is case-insensitive, a case-sensitive NTFS
/// directory is not.
pub(crate) fn case_insensitive_root(root: &std::path::Path) -> bool {
    fn probe(root: &std::path::Path) -> Option<bool> {
        let canonical = std::fs::canonicalize(root).ok()?;
        for entry in std::fs::read_dir(&canonical).ok()? {
            let Ok(entry) = entry else {
                continue;
            };
            let name = entry.file_name();
            // A non-UTF-8 name cannot be case-flipped textually: skip it
            // rather than probe a lossy (different) name.
            let Some(name) = name.to_str() else {
                continue;
            };
            let flipped: String = name
                .chars()
                .map(|character| match character {
                    'a'..='z' => character.to_ascii_uppercase(),
                    'A'..='Z' => character.to_ascii_lowercase(),
                    _ => character,
                })
                .collect();
            if flipped == name {
                // No ASCII letter to flip: try the next entry.
                continue;
            }
            let flipped = canonical.join(flipped);
            return match std::fs::metadata(&flipped) {
                Ok(_) => Some(same_file(&flipped, &entry.path())),
                // An existing entry whose case-flipped spelling does not
                // resolve proves the filesystem is case-sensitive.
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some(false),
                Err(_) => None,
            };
        }
        None
    }

    // When the probe is inconclusive, prefer over-locking: treat the root as
    // case-insensitive, so differently-cased spellings fold to one lock key.
    probe(root).unwrap_or(true)
}

/// Drops locks whose expiry has passed. Called at the top of every lock
/// operation so stale locks never block their new owner.
async fn purge_expired_locks(state: &State) {
    let now = std::time::Instant::now();
    state
        .dav_locks
        .lock()
        .await
        .retain(|_, lock| lock.expires > now);
}

/// The lock token a request presents, from its `Lock-Token` header or any
/// `opaquelocktoken:…` mention (the `If` header form).
fn presented_lock_token(header: &str) -> Option<String> {
    if let Some(value) = header_value(header, "lock-token") {
        let token = value.trim().trim_matches(['<', '>', ' ', '"']).to_string();
        if !token.is_empty() {
            return Some(token);
        }
    }
    let start = header.find("opaquelocktoken:")?;
    let rest = &header[start..];
    let end = rest
        .find(['>', '<', ' ', '"', ')', ']', ','])
        .unwrap_or(rest.len());
    Some(rest[..end].to_string())
}

/// The token of a live lock covering normalized `target` or any of its
/// ancestors (depth-infinity semantics), looked up in an already-held
/// lock table.
fn covering_token_in(
    locks: &std::collections::HashMap<(PathBuf, String), crate::DavLock>,
    root: &std::path::Path,
    target: &str,
) -> Option<String> {
    let mut candidate = target;
    loop {
        if let Some(lock) = locks.get(&(root.to_path_buf(), candidate.to_string())) {
            return Some(lock.token.clone());
        }
        match candidate.rfind('/') {
            Some(index) => candidate = &candidate[..index],
            None if !candidate.is_empty() => candidate = "",
            None => return None,
        }
    }
}

/// The token of a live lock covering `segments` or any of its ancestors
/// (depth-infinity semantics), if one exists.
async fn covering_lock_token(
    state: &State,
    root: &std::path::Path,
    segments: &[String],
) -> Option<String> {
    let (key_root, key) = lock_key(root, segments, root_case_insensitive(state, root)).await;
    let locks = state.dav_locks.lock().await;
    covering_token_in(&locks, &key_root, &key)
}

/// The lock token a write to this path must present right now: the token
/// of the (single, deepest) covering lock after expired locks are
/// purged, or `None` when the path is unlocked. Callers that stream a
/// body before committing (PUT) capture this at check time and
/// re-verify it immediately before the rename, so a lock that expired
/// and was retaken mid-upload cannot be bypassed with the old token.
/// Overlapping locks cannot exist (creation rejects both ancestor and
/// descendant overlaps), so the deepest covering lock is the only one.
async fn expected_lock_token(
    state: &State,
    root: &std::path::Path,
    segments: &[String],
) -> Option<String> {
    purge_expired_locks(state).await;
    covering_lock_token(state, root, segments).await
}

/// Whether `presented` satisfies the lock covering this path: no lock, or
/// the presented token is that lock's token.
async fn lock_allows(
    state: &State,
    root: &std::path::Path,
    segments: &[String],
    header: &str,
) -> bool {
    match expected_lock_token(state, root, segments).await {
        None => true,
        Some(token) => presented_lock_token(header).as_deref() == Some(token.as_str()),
    }
}

/// Whether any lock in the table sits strictly below (`root`, `target`) —
/// a descendant path. Lock creation rejects ancestors-locked targets
/// already; this is the symmetric half: locking a child first must not
/// let a later lock of its parent also succeed, or two overlapping locks
/// would both claim to cover the child path.
fn has_descendant_lock(
    locks: &std::collections::HashMap<(PathBuf, String), crate::DavLock>,
    root: &std::path::Path,
    target: &str,
) -> bool {
    locks.keys().any(|(key_root, joined)| {
        key_root.as_path() == root && lock_key_is_strict_descendant(joined, target)
    })
}

/// Whether a DELETE of this target may proceed under the lock table:
/// the presented token must satisfy the covering lock (if any) *and*
/// every descendant lock below the target — each lock's token must
/// equal the presented one. With several descendant locks held under
/// different tokens no single presented token can satisfy all of them,
/// so the delete is refused until they are unlocked individually;
/// that is the depth-infinity lock doing its job.
async fn delete_lock_allows(
    state: &State,
    root: &std::path::Path,
    segments: &[String],
    header: &str,
) -> bool {
    purge_expired_locks(state).await;
    let presented = presented_lock_token(header);
    let (key_root, target) = lock_key(root, segments, root_case_insensitive(state, root)).await;
    let locks = state.dav_locks.lock().await;
    // Covering lock (deepest ancestor-or-self), if any.
    if let Some(token) = covering_token_in(&locks, &key_root, &target)
        && presented.as_deref() != Some(token.as_str())
    {
        return false;
    }
    // Every descendant lock must be satisfied by the same token.
    locks.iter().all(|((key_root, joined), lock)| {
        key_root.as_path() != root
            || !lock_key_is_strict_descendant(joined, &target)
            || presented.as_deref() == Some(lock.token.as_str())
    })
}

/// Process-unique monotonic counter, shared by lock-token minting and
/// PUT temporary names (both need uniqueness within the process only).
fn next_unique() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(1);
    COUNTER.fetch_add(1, Ordering::Relaxed)
}

/// A unique sibling of `path` with `tag` appended to its file name:
/// `file.txt` -> `file.txt.part-<pid>-<n>`. Built on the OS string, so a
/// non-UTF-8 name keeps its exact bytes (a lossy conversion would name a
/// different file, or none).
fn sibling_temp_path(path: &std::path::Path, tag: &str) -> PathBuf {
    let mut name = path
        .file_name()
        .map(std::ffi::OsStr::to_os_string)
        .unwrap_or_default();
    name.push(format!("{tag}-{}-{}", std::process::id(), next_unique()));
    path.with_file_name(name)
}

/// Fresh opaque lock token. Uniqueness within the process is enough here:
/// locks are in-memory and die with the bridge.
fn new_lock_token() -> String {
    let counter = next_unique();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    format!("opaquelocktoken:{}-{}-{nanos}", std::process::id(), counter)
}

/// Requested lock timeout in seconds (`Timeout: Second-600`), clamped to
/// a day; defaults to ten minutes.
fn requested_lock_timeout(header: &str) -> u64 {
    header_value(header, "timeout")
        .and_then(|value| {
            value
                .split(',')
                .find_map(|part| part.trim().strip_prefix("Second-"))
        })
        .and_then(|seconds| seconds.trim().parse::<u64>().ok())
        .map_or(600, |seconds| seconds.clamp(1, 86_400))
}

/// Extracts the text of the first `<tag>…</tag>` element (used for the
/// LOCK owner's `<D:href>`), without needing an XML parser.
fn xml_text_between(body: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = body.find(&open)? + open.len();
    let end = body[start..].find(&close)? + start;
    Some(body[start..end].trim().to_string())
}

/// Answers a failed target resolution with its HTTP status. Shared by
/// the buffered dispatch and the streaming PUT entry point.
async fn respond_target_error(
    stream: &mut TcpStream,
    error: DavTargetError,
) -> Result<(), BridgeError> {
    match error {
        DavTargetError::UnknownFolder => {
            respond(stream, "404 Not Found", "text/plain", b"unknown folder").await
        }
        DavTargetError::BadPath => {
            respond(stream, "400 Bad Request", "text/plain", b"bad path").await
        }
        DavTargetError::UnsafePath => {
            respond(stream, "400 Bad Request", "text/plain", b"unsafe path").await
        }
    }
}

/// Handles one `/dav` request (everything except PUT, which streams in
/// `handle_connection` before the body is buffered).
pub(crate) async fn dispatch_dav(
    stream: &mut TcpStream,
    state: &State,
    method: &str,
    target: &str,
    header: &str,
    body: &[u8],
) -> Result<(), BridgeError> {
    let DavTarget {
        root,
        href_prefix,
        writable,
        relative: _,
        resolved,
        segments,
    } = match resolve_dav_target(state, target) {
        Ok(target) => target,
        Err(error) => return respond_target_error(stream, error).await,
    };
    tokio::fs::create_dir_all(&root).await?;
    // Lexical resolution cannot see links: refuse a target whose on-disk
    // spelling escapes the share root (writes through any link at all).
    let for_write = matches!(method, "MKCOL" | "DELETE" | "LOCK");
    if ensure_share_containment(&root, &resolved, for_write)
        .await
        .is_err()
    {
        return respond(stream, "400 Bad Request", "text/plain", b"unsafe path").await;
    }

    match method {
        "OPTIONS" => {
            respond_extra(
                stream,
                "200 OK",
                "text/plain",
                b"",
                &[
                    // Class 1 plus the class-2 LOCK/UNLOCK method: macOS
                    // mount_webdav keeps the volume read-only unless the
                    // DAV header names class 2, even though COPY/MOVE stay
                    // unimplemented and locks are the exclusive
                    // depth-infinity subset below.
                    ("DAV", "1, 2"),
                    (
                        "Allow",
                        "OPTIONS, PROPFIND, GET, HEAD, PUT, DELETE, MKCOL, LOCK, UNLOCK",
                    ),
                ],
            )
            .await
        }
        "PROPFIND" => handle_propfind(stream, &resolved, &href_prefix, segments, header).await,
        "GET" | "HEAD" => {
            let Ok(metadata) = tokio::fs::metadata(&resolved).await else {
                return respond(stream, "404 Not Found", "text/plain", b"not found").await;
            };
            if metadata.is_dir() {
                return respond(
                    stream,
                    "405 Method Not Allowed",
                    "text/plain",
                    b"directory listing is PROPFIND only",
                )
                .await;
            }
            respond_file(stream, &resolved, method == "HEAD").await
        }
        "MKCOL" => {
            if !writable {
                return respond(stream, "403 Forbidden", "text/plain", b"read-only folder").await;
            }
            if !lock_allows(state, &root, &segments, header).await {
                return respond(stream, "423 Locked", "text/plain", b"locked").await;
            }
            if tokio::fs::metadata(&resolved)
                .await
                .is_ok_and(|metadata| metadata.is_file())
            {
                return respond(
                    stream,
                    "405 Method Not Allowed",
                    "text/plain",
                    b"a file exists there",
                )
                .await;
            }
            tokio::fs::create_dir_all(&resolved).await?;
            respond(stream, "201 Created", "text/plain", b"").await
        }
        "DELETE" => {
            if !writable {
                return respond(stream, "403 Forbidden", "text/plain", b"read-only folder").await;
            }
            if root == state.share_dir
                && segments.len() == 1
                && crate::server::manifest::is_host_managed_share_file(&segments[0])
            {
                return respond(stream, "403 Forbidden", "text/plain", b"host-managed file").await;
            }
            // A recursive delete must satisfy the covering lock *and*
            // every descendant lock; checking only the cover would let
            // `DELETE /dav/a` destroy a locked `/dav/a/b.txt`.
            if !delete_lock_allows(state, &root, &segments, header).await {
                return respond(stream, "423 Locked", "text/plain", b"locked").await;
            }
            let Ok(metadata) = tokio::fs::metadata(&resolved).await else {
                return respond(stream, "404 Not Found", "text/plain", b"not found").await;
            };
            if segments.is_empty() {
                return respond(
                    stream,
                    "403 Forbidden",
                    "text/plain",
                    b"cannot delete the share root",
                )
                .await;
            }
            if metadata.is_dir() {
                tokio::fs::remove_dir_all(&resolved).await?;
            } else {
                tokio::fs::remove_file(&resolved).await?;
            }
            respond(stream, "204 No Content", "text/plain", b"").await
        }
        "LOCK" => {
            handle_lock(
                stream,
                state,
                &root,
                &href_prefix,
                &segments,
                &resolved,
                writable,
                header,
                body,
            )
            .await
        }
        "UNLOCK" => handle_unlock(stream, state, &root, &segments, header).await,
        _ => {
            respond(
                stream,
                "501 Not Implemented",
                "text/plain",
                b"not supported",
            )
            .await
        }
    }
}
/// Exclusive write lock (depth infinity): an empty LOCK body refreshes the
/// lock the request already holds; a body creates a new one. Locking a
/// missing resource creates it as an empty lock-null file when the parent
/// exists. Simplified vs the full protocol: one exclusive lock per path,
/// no shared locks, no lock-token submission formats beyond the plain
/// token — enough for cooperative clients (the guest's Finder mount).
///
/// The decision and the insertion happen under one lock-table guard: a
/// second concurrent LOCK cannot slip between check and insert and
/// overwrite the first client's token. The lock is therefore reserved
/// before the lock-null file is touched, and removed again if creating
/// that file fails.
#[expect(
    clippy::too_many_arguments,
    reason = "LOCK needs the stream, state, target parts, writability, header and body as separate inputs"
)]
async fn handle_lock(
    stream: &mut TcpStream,
    state: &State,
    root: &std::path::Path,
    href_prefix: &str,
    segments: &[String],
    resolved: &std::path::Path,
    writable: bool,
    header: &str,
    body: &[u8],
) -> Result<(), BridgeError> {
    if !writable {
        return respond(stream, "403 Forbidden", "text/plain", b"read-only folder").await;
    }
    purge_expired_locks(state).await;
    let timeout_secs = requested_lock_timeout(header);
    let presented = presented_lock_token(header);
    let case_insensitive = root_case_insensitive(state, root);
    let key = lock_key(root, segments, case_insensitive).await;
    enum Decision {
        /// Refresh the lock already holding this token.
        Refresh(String),
        /// Another lock (here or on an ancestor) blocks this request.
        Locked,
        /// The lock table is full.
        Capacity,
        /// Nothing stands in the way; the lock is already reserved under
        /// this fresh token.
        Create(String),
    }
    let body_text = String::from_utf8_lossy(body);
    let decision = {
        let mut locks = state.dav_locks.lock().await;
        match locks.get(&key) {
            Some(existing) if presented.as_deref() == Some(existing.token.as_str()) => {
                Decision::Refresh(existing.token.clone())
            }
            Some(_) => Decision::Locked,
            None => {
                // Descendant overlap: an existing lock below this path
                // blocks creation exactly like an ancestor lock above it
                // does (checked symmetrically below), so overlapping
                // locks — where only the deepest token would be
                // consulted — can never come into existence.
                if has_descendant_lock(&locks, root, &key.1) {
                    Decision::Locked
                } else if covering_token_in(&locks, &key.0, &key.1).is_some() {
                    // An ancestor lock covers this target (the exact key
                    // was absent above, so any hit is a strict ancestor):
                    // overlapping locks never coexist, even for the
                    // ancestor lock's own holder — that holder refreshes
                    // the ancestor lock itself instead of minting a
                    // second, overlapping one here.
                    Decision::Locked
                } else if !lock_table_has_capacity(&locks) {
                    Decision::Capacity
                } else {
                    let token = new_lock_token();
                    let owner = bounded_lock_owner(
                        xml_text_between(&body_text, "D:href")
                            .unwrap_or_else(|| String::from("reims-bridge")),
                    );
                    locks.insert(
                        key.clone(),
                        crate::DavLock {
                            token: token.clone(),
                            owner,
                            expires: std::time::Instant::now()
                                + std::time::Duration::from_secs(timeout_secs),
                        },
                    );
                    Decision::Create(token)
                }
            }
        }
    };
    let token = match decision {
        Decision::Refresh(token) => token,
        Decision::Locked => {
            return respond(stream, "423 Locked", "text/plain", b"locked").await;
        }
        Decision::Capacity => {
            return respond(
                stream,
                "503 Service Unavailable",
                "text/plain",
                b"lock table full",
            )
            .await;
        }
        Decision::Create(token) => {
            if body_text.trim().is_empty() {
                let _ = state.dav_locks.lock().await.remove(&key);
                return respond(
                    stream,
                    "400 Bad Request",
                    "text/plain",
                    b"no lock to refresh",
                )
                .await;
            }
            if tokio::fs::metadata(resolved).await.is_err() {
                let parent_is_dir = match resolved.parent() {
                    Some(parent) => tokio::fs::metadata(parent)
                        .await
                        .is_ok_and(|metadata| metadata.is_dir()),
                    None => false,
                };
                if parent_is_dir {
                    if let Err(error) = tokio::fs::write(resolved, b"").await {
                        let _ = state.dav_locks.lock().await.remove(&key);
                        return Err(error.into());
                    }
                } else {
                    let _ = state.dav_locks.lock().await.remove(&key);
                    return respond(stream, "409 Conflict", "text/plain", b"parent missing").await;
                }
            }
            token
        }
    };
    lock_response(
        stream,
        state,
        root,
        href_prefix,
        segments,
        resolved,
        &token,
        timeout_secs,
    )
    .await
}

/// The 200 LOCK response: lockdiscovery carrying the token and owner,
/// with the granted timeout refreshed in the lock table on refreshes.
#[expect(
    clippy::too_many_arguments,
    reason = "the LOCK response needs the stream, state, target parts, token and granted timeout as separate inputs"
)]
async fn lock_response(
    stream: &mut TcpStream,
    state: &State,
    root: &std::path::Path,
    href_prefix: &str,
    segments: &[String],
    resolved: &std::path::Path,
    token: &str,
    timeout_secs: u64,
) -> Result<(), BridgeError> {
    let key = lock_key(root, segments, root_case_insensitive(state, root)).await;
    let owner = {
        let mut locks = state.dav_locks.lock().await;
        match locks.get_mut(&key) {
            // The stored token must still be the granted one: if the
            // reservation expired and was retaken (or removed) while the
            // lock-null resource was being created, answering 200 with
            // the old token would hand out a lock nobody holds.
            Some(lock) if lock.token == token => {
                lock.expires =
                    std::time::Instant::now() + std::time::Duration::from_secs(timeout_secs);
                Some(lock.owner.clone())
            }
            _ => None,
        }
    };
    let Some(owner) = owner else {
        return respond(stream, "423 Locked", "text/plain", b"locked").await;
    };
    let is_dir = tokio::fs::metadata(resolved)
        .await
        .is_ok_and(|metadata| metadata.is_dir());
    let href = dav_href(href_prefix, segments, is_dir);
    let body = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
         <D:prop xmlns:D=\"DAV\"><D:lockdiscovery><D:activelock>\
         <D:locktype><D:write/></D:locktype>\
         <D:lockscope><D:exclusive/></D:lockscope>\
         <D:depth>infinity</D:depth>\
         <D:owner><D:href>{}</D:href></D:owner>\
         <D:timeout>Second-{timeout_secs}</D:timeout>\
         <D:locktoken><D:href>{}</D:href></D:locktoken>\
         <D:lockroot><D:href>{}</D:href></D:lockroot>\
         </D:activelock></D:lockdiscovery></D:prop>",
        xml_escape(&owner),
        xml_escape(token),
        xml_escape(&href),
    );
    respond_extra(
        stream,
        "200 OK",
        "application/xml; charset=utf-8",
        body.as_bytes(),
        &[
            ("DAV", "1, 2"),
            ("Lock-Token", &format!("<{token}>")),
            ("Timeout", &format!("Second-{timeout_secs}")),
        ],
    )
    .await
}

/// Releases the lock on this path when the presented token matches.
async fn handle_unlock(
    stream: &mut TcpStream,
    state: &State,
    root: &std::path::Path,
    segments: &[String],
    header: &str,
) -> Result<(), BridgeError> {
    purge_expired_locks(state).await;
    let Some(token) = presented_lock_token(header) else {
        return respond(stream, "400 Bad Request", "text/plain", b"no lock token").await;
    };
    let key = lock_key(root, segments, root_case_insensitive(state, root)).await;
    enum UnlockDecision {
        Removed,
        Mismatch,
        NoLock,
    }
    let decision = {
        let mut locks = state.dav_locks.lock().await;
        if locks
            .get(&key)
            .is_some_and(|existing| existing.token == token)
        {
            locks.remove(&key);
            UnlockDecision::Removed
        } else if locks.contains_key(&key) {
            UnlockDecision::Mismatch
        } else {
            UnlockDecision::NoLock
        }
    };
    match decision {
        UnlockDecision::Removed => respond(stream, "204 No Content", "text/plain", b"").await,
        UnlockDecision::Mismatch => {
            respond(
                stream,
                "403 Forbidden",
                "text/plain",
                b"lock token mismatch",
            )
            .await
        }
        UnlockDecision::NoLock => {
            respond(stream, "400 Bad Request", "text/plain", b"no lock held").await
        }
    }
}

/// Streams one WebDAV PUT body to a temporary file, then renames it into
/// place, so a failed upload never leaves a partial file at the destination.
pub(crate) async fn handle_dav_put(
    stream: &mut TcpStream,
    state: &State,
    header: &str,
    target: &str,
    content_length: usize,
    initial: Vec<u8>,
) -> Result<(), BridgeError> {
    if !authorized(header, &state.token) {
        return respond(stream, "401 Unauthorized", "text/plain", b"unauthorized").await;
    }
    let DavTarget {
        root,
        href_prefix: _,
        writable,
        relative,
        resolved,
        segments,
    } = match resolve_dav_target(state, target) {
        Ok(target) => target,
        Err(error) => return respond_target_error(stream, error).await,
    };
    if relative.trim_matches('/').is_empty() {
        return respond(
            stream,
            "405 Method Not Allowed",
            "text/plain",
            b"cannot PUT the folder root",
        )
        .await;
    }
    if !writable {
        return respond(stream, "403 Forbidden", "text/plain", b"read-only folder").await;
    }
    if root == state.share_dir
        && segments.len() == 1
        && crate::server::manifest::is_host_managed_share_file(&segments[0])
    {
        return respond(stream, "403 Forbidden", "text/plain", b"host-managed file").await;
    }
    if ensure_share_containment(&root, &resolved, true)
        .await
        .is_err()
    {
        return respond(stream, "400 Bad Request", "text/plain", b"unsafe path").await;
    }
    // Capture the token this write must present *now*; it is re-verified
    // immediately before the rename commits, so a lock expiring and
    // being retaken mid-upload aborts instead of writing through.
    let expected_token = expected_lock_token(state, &root, &segments).await;
    let presented_ok = match &expected_token {
        None => true,
        Some(token) => presented_lock_token(header).as_deref() == Some(token.as_str()),
    };
    if !presented_ok {
        return respond(stream, "423 Locked", "text/plain", b"locked").await;
    }
    if (content_length as u64) > MAX_DAV_BYTES {
        return respond(
            stream,
            "413 Payload Too Large",
            "text/plain",
            b"body too large",
        )
        .await;
    }
    if tokio::fs::metadata(&resolved)
        .await
        .is_ok_and(|metadata| metadata.is_dir())
    {
        return respond(
            stream,
            "405 Method Not Allowed",
            "text/plain",
            b"a directory exists there",
        )
        .await;
    }
    if let Some(parent) = resolved.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let existed = tokio::fs::metadata(&resolved).await.is_ok();
    // Unique temp name per PUT: concurrent uploads to the same target
    // must not share (and clobber) one `.part` file. Built on the OS
    // string so a non-UTF-8 target name is never mangled.
    let tmp = sibling_temp_path(&resolved, ".part");
    // RAII cleanup: every exit below (each `?`, the truncated/too-large
    // branches, a failed rename) removes the temp file unless the guard
    // is disarmed after a successful rename into place. The upload file
    // is declared after the guard, so it drops (closing the handle)
    // before the guard's removal runs.
    struct TmpGuard {
        path: PathBuf,
        armed: bool,
    }
    impl Drop for TmpGuard {
        fn drop(&mut self) {
            if self.armed {
                let _ = std::fs::remove_file(&self.path);
            }
        }
    }
    let mut tmp_guard = TmpGuard {
        path: tmp.clone(),
        armed: true,
    };
    // 64 KiB reads (one syscall each instead of eight 8 KiB ones) and a
    // buffered writer over the upload file: every read still carries its
    // own deadline, so a slow-but-progressing upload is never cut off by a
    // single overall timeout, while a stalled one still times out.
    const UPLOAD_CHUNK_BYTES: usize = 64 * 1024;
    let mut file = tokio::io::BufWriter::with_capacity(
        UPLOAD_CHUNK_BYTES,
        tokio::fs::File::create(&tmp).await?,
    );
    let mut written: u64 = 0;
    let first = &initial[..initial.len().min(content_length)];
    file.write_all(first).await?;
    written += first.len() as u64;
    let mut chunk = [0_u8; UPLOAD_CHUNK_BYTES];
    let mut truncated = false;
    // `written` stays in u64 so the loop bounds need no narrowing cast;
    // it never exceeds `content_length` (each `take` is capped by the
    // remaining count and the initial chunk by `min(content_length)`).
    let content_length_u64 = u64::try_from(content_length).unwrap_or(u64::MAX);
    while written < content_length_u64 {
        let read = timeout(REQUEST_TIMEOUT, stream.read(&mut chunk))
            .await
            .map_err(|_| BridgeError::Timeout)??;
        if read == 0 {
            truncated = true;
            break;
        }
        let take = read.min(usize::try_from(content_length_u64 - written).unwrap_or(usize::MAX));
        file.write_all(&chunk[..take]).await?;
        written += take as u64;
        if written > MAX_DAV_BYTES {
            break;
        }
    }
    if truncated {
        drop(file);
        return respond(stream, "400 Bad Request", "text/plain", b"truncated body").await;
    }
    if written > MAX_DAV_BYTES {
        drop(file);
        return respond(
            stream,
            "413 Payload Too Large",
            "text/plain",
            b"body too large",
        )
        .await;
    }
    file.flush().await?;
    drop(file);
    // RAII cleanup for the sibling backup used by the fallback below:
    // declared before any backup await, disarmed only once the backup
    // has been deleted or restored. A backup whose post-commit deletion
    // keeps failing retries once here and once more from `Drop` at the
    // end of the request; a backup that could not be restored into
    // place is deliberately kept (disarmed) and named in the error, so
    // the previous contents stay recoverable instead of vanishing.
    struct BackupGuard {
        path: PathBuf,
        armed: bool,
    }
    impl Drop for BackupGuard {
        fn drop(&mut self) {
            if self.armed {
                let _ = std::fs::remove_file(&self.path);
            }
        }
    }
    // Commit under the lock-table guard (a tokio mutex, held across
    // these short local rename awaits by design): re-verify the token
    // captured at check time and perform the rename while no LOCK,
    // UNLOCK, or competing PUT commit can change the covering lock in
    // between. If the lock expired and was retaken mid-upload (or the
    // path was locked meanwhile), abort — the temp guard removes the
    // uploaded body.
    let commit_key = lock_key(&root, &segments, root_case_insensitive(state, &root)).await;
    let lock_mismatch = {
        let mut locks = state.dav_locks.lock().await;
        let now = std::time::Instant::now();
        locks.retain(|_, lock| lock.expires > now);
        if covering_token_in(&locks, &commit_key.0, &commit_key.1) != expected_token {
            true
        } else {
            // Rename straight over the destination (replacement is
            // atomic on POSIX and MOVEFILE_REPLACE_EXISTING on
            // Windows); only if that fails, fall back via a unique
            // sibling backup: move the current destination aside,
            // rename the temp into place, and delete the backup. If
            // the second rename fails, move the backup back so the
            // destination is restored, then propagate the error (the
            // temp guard removes the temp file).
            match tokio::fs::rename(&tmp, &resolved).await {
                Ok(()) => {
                    tmp_guard.armed = false;
                    false
                }
                Err(_) => {
                    let backup = sibling_temp_path(&resolved, ".bak");
                    let backed_up = tokio::fs::metadata(&resolved).await.is_ok()
                        && tokio::fs::rename(&resolved, &backup).await.is_ok();
                    let mut backup_guard = BackupGuard {
                        path: backup.clone(),
                        armed: backed_up,
                    };
                    match tokio::fs::rename(&tmp, &resolved).await {
                        Ok(()) => {
                            tmp_guard.armed = false;
                            if backed_up {
                                // Delete now; on failure leave the guard
                                // armed so its Drop retries once more at
                                // the end of the request. The commit
                                // itself already landed, so a stubborn
                                // backup is a documented residual, not a
                                // failed upload.
                                if tokio::fs::remove_file(&backup).await.is_ok() {
                                    backup_guard.armed = false;
                                }
                            }
                            false
                        }
                        Err(error) => {
                            if backed_up {
                                match tokio::fs::rename(&backup, &resolved).await {
                                    Ok(()) => {
                                        backup_guard.armed = false;
                                    }
                                    Err(restore_error) => {
                                        // Keep the backup for recovery
                                        // and say where it is.
                                        backup_guard.armed = false;
                                        return Err(BridgeError::InvalidRequest(format!(
                                            "upload failed ({error}) and the previous file \
                                             could not be restored ({restore_error}); it is \
                                             preserved at {}",
                                            backup.display()
                                        )));
                                    }
                                }
                            }
                            return Err(error.into());
                        }
                    }
                }
            }
        }
    };
    if lock_mismatch {
        return respond(stream, "423 Locked", "text/plain", b"locked").await;
    }
    respond(
        stream,
        if existed {
            "204 No Content"
        } else {
            "201 Created"
        },
        "text/plain",
        b"",
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::{case_insensitive_root, percent_decode, resolve_share_path};
    use std::path::Path;

    #[test]
    fn resolve_share_path_rejects_traversal_separators_controls_and_colons() {
        let root = Path::new("share-root");
        for relative in [
            "..",
            "a/../b",
            "../up",
            "a\\b",
            "a\0b",
            "a\tb",
            "a:b",
            "C:",
            "C:foo",
            "C:..",
            "c:",
            "sub/C:foo",
            // Windows silently strips a trailing dot or space when opening,
            // so these spellings alias `a`/`dir` and would bypass a lock or
            // overwrite keyed on the plain name. Refused on every host.
            "a.",
            "a ",
            "dir/a. ",
            "dir/trailing.",
            "trailing ",
        ] {
            assert!(
                resolve_share_path(root, relative).is_err(),
                "{relative:?} must not resolve"
            );
        }
    }

    #[test]
    fn resolve_share_path_keeps_plain_segments_under_the_root() {
        let root = Path::new("share-root");
        for relative in [
            "",
            "a",
            "a/b.txt",
            "./a/./b",
            "sub dir/отчёт.pdf",
            "a..b",
            ".hidden/x",
            "a.b/c",
        ] {
            let resolved = resolve_share_path(root, relative).expect("plain path");
            assert!(
                resolved.starts_with(root),
                "{relative:?} resolved outside: {resolved:?}"
            );
        }
    }

    #[test]
    fn percent_decoded_drive_prefix_is_rejected_after_decoding() {
        let decoded = percent_decode("%43%3Aevil").expect("valid escape");
        assert_eq!(decoded, "C:evil");
        assert!(resolve_share_path(Path::new("share-root"), &decoded).is_err());
    }

    /// The case probe reads the root's own filesystem through a child
    /// entry; an empty root is inconclusive and falls back to the host
    /// default instead of guessing from the root's parent path.
    #[test]
    fn case_probe_uses_a_child_of_the_root() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("share");
        std::fs::create_dir_all(&root).expect("root");
        std::fs::write(root.join("Child.txt"), b"x").expect("child");
        // Independent expectation: does the case-flipped whole name resolve?
        let expected = std::fs::metadata(root.join("child.txt")).is_ok();
        assert_eq!(case_insensitive_root(&root), expected);
        let empty = temp.path().join("empty");
        std::fs::create_dir_all(&empty).expect("empty");
        // An inconclusive probe must over-lock (case-insensitive): folding
        // case is safe, not folding can bypass a lock.
        assert!(
            case_insensitive_root(&empty),
            "inconclusive probe must over-lock"
        );
    }

    /// PUT temp/backup siblings keep a non-UTF-8 file name byte for byte:
    /// a lossy conversion would name a different file (or none) and the
    /// upload would land nowhere.
    #[cfg(unix)]
    #[test]
    fn put_sibling_names_keep_non_utf8_file_names() {
        use std::ffi::OsString;
        use std::os::unix::ffi::{OsStrExt, OsStringExt};

        let name = OsString::from_vec(b"report-\xff.txt".to_vec());
        let target = Path::new("/share").join(&name);
        let sibling = super::sibling_temp_path(&target, ".part");
        assert_eq!(sibling.parent(), target.parent());
        let sibling_name = sibling.file_name().expect("name").as_bytes();
        assert!(
            sibling_name.starts_with(name.as_bytes()),
            "{sibling_name:?}"
        );
        assert!(
            sibling_name.windows(5).any(|window| window == b".part"),
            "{sibling_name:?}"
        );
    }

    /// The Windows counterpart: a name with an unpaired surrogate is not
    /// valid UTF-8 and must survive the sibling-name construction too.
    #[cfg(windows)]
    #[test]
    fn put_sibling_names_keep_wide_file_names() {
        use std::ffi::OsString;
        use std::os::windows::ffi::{OsStrExt, OsStringExt};

        let name = OsString::from_wide(&[0x72, 0xD800, 0x2E, 0x74]);
        assert!(name.to_str().is_none(), "the fixture must be non-UTF-8");
        let target = Path::new(r"C:\share").join(&name);
        let sibling = super::sibling_temp_path(&target, ".part");
        assert_eq!(sibling.parent(), target.parent());
        let encoded: Vec<u16> = sibling.file_name().expect("name").encode_wide().collect();
        assert!(
            encoded.starts_with(&[0x72, 0xD800, 0x2E, 0x74]),
            "{encoded:?}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn resolve_share_path_refuses_windows_push_replacement() {
        // On Windows `PathBuf::push("C:")` replaces the whole base, so the
        // resolver must refuse before the join and every accepted path must
        // stay under the root.
        let root = Path::new(r"C:\share-root");
        for relative in ["C:", "C:foo", "C:..", "c:", "a:b", "sub/C:evil"] {
            assert!(
                resolve_share_path(root, relative).is_err(),
                "{relative:?} must not resolve"
            );
        }
        let resolved = resolve_share_path(root, "sub/ok.txt").expect("inside");
        assert!(resolved.starts_with(root), "{resolved:?}");
        assert_eq!(resolved, root.join("sub").join("ok.txt"));
    }
}
