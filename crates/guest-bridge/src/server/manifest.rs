use std::path::Path;

use tokio::net::TcpStream;

use crate::http::{base64_encode, respond};
use crate::{BridgeError, State};

pub(super) async fn handle_bootstrap(
    stream: &mut TcpStream,
    state: &State,
    target: &str,
) -> Result<(), BridgeError> {
    // install.sh embeds the bridge bearer token: when the launcher
    // configured an install secret, only the command it rendered (which
    // carries `?secret=`) may fetch it. A local peer that cannot read the
    // owner-only token file cannot derive it.
    if let Some(expected) = state
        .install_secret
        .as_deref()
        .filter(|secret| !secret.is_empty())
    {
        let presented = bootstrap_secret(target).unwrap_or_default();
        if !crate::http::constant_time_eq(presented.as_bytes(), expected.as_bytes()) {
            return respond(stream, "401 Unauthorized", "text/plain", b"unauthorized").await;
        }
    }
    serve_share_file(stream, state, "install.sh").await
}

/// The `?secret=` value of a `/bootstrap` request target (the install
/// secret is hex, so no percent-decoding is needed).
fn bootstrap_secret(target: &str) -> Option<&str> {
    let (_, query) = target.split_once('?')?;
    query.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        (key == "secret").then_some(value)
    })
}

/// `GET /reims-install`: the autoinstall runner's Recovery-phase
/// script (erase + `startosinstall`), fetched by the single curl
/// line typed into the Recovery terminal. Public like `/bootstrap`
/// (same SLIRP trust boundary; the script carries no secrets — it
/// only drives `diskutil`/`startosinstall` on the guest itself).
pub(super) async fn handle_reims_install(
    stream: &mut TcpStream,
    state: &State,
) -> Result<(), BridgeError> {
    serve_share_file(stream, state, "reims-install.sh").await
}

async fn serve_share_file(
    stream: &mut TcpStream,
    state: &State,
    name: &str,
) -> Result<(), BridgeError> {
    match tokio::fs::read(state.share_dir.join(name)).await {
        Ok(content) => respond(stream, "200 OK", "text/x-shellscript", &content).await,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            respond(stream, "404 Not Found", "text/plain", b"not found").await
        }
        Err(error) => Err(error.into()),
    }
}

/// `GET /dav-manifest/<folder-id>`: one tab-separated line per regular
/// file below the folder — base64 relative path, size, mtime epoch
/// seconds — sorted by path. The guest agent's HTTP sync fallback diffs
/// this against its local state instead of parsing PROPFIND XML.
pub(super) async fn handle_manifest(
    stream: &mut TcpStream,
    state: &State,
    target: &str,
) -> Result<(), BridgeError> {
    let id = target
        .strip_prefix("/dav-manifest/")
        .unwrap_or_default()
        .trim_matches('/');
    let Some(mount) = state.folders.iter().find(|folder| folder.id == id) else {
        return respond(stream, "404 Not Found", "text/plain", b"unknown folder").await;
    };
    let root = mount.dir.clone();
    let mut entries: Vec<(String, u64, u64)> = Vec::new();
    // The whole walk runs under one deadline: every listing await is
    // cancellation-safe, and a slow tree fails the request instead of
    // holding the connection forever.
    match tokio::time::timeout(MANIFEST_DEADLINE, collect_manifest(&root, &mut entries)).await {
        Ok(Ok(())) => {}
        Ok(Err(ManifestWalkError::Io(error))) => return Err(error.into()),
        Ok(Err(ManifestWalkError::TooLarge)) => {
            return respond(
                stream,
                "413 Payload Too Large",
                "text/plain",
                b"manifest too large",
            )
            .await;
        }
        Err(_) => {
            return respond(
                stream,
                "503 Service Unavailable",
                "text/plain",
                b"manifest walk timed out",
            )
            .await;
        }
    }
    entries.sort();
    let mut body = String::new();
    for (relative, size, mtime) in entries {
        if body.len() >= MAX_MANIFEST_BODY_BYTES {
            return respond(
                stream,
                "413 Payload Too Large",
                "text/plain",
                b"manifest too large",
            )
            .await;
        }
        body.push_str(&format!(
            "{}\t{size}\t{mtime}\n",
            base64_encode(relative.as_bytes())
        ));
    }
    respond(
        stream,
        "200 OK",
        "text/plain; charset=utf-8",
        body.as_bytes(),
    )
    .await
}

/// Longest directory chain the manifest walk descends: a shared folder is
/// a normal tree, not an adversarial nesting bomb.
const MAX_MANIFEST_DEPTH: usize = 64;
/// Most entries (files *and* directories) one manifest visits, and the body
/// it may build: both keep the response bounded instead of growing with a
/// whole (possibly adversarial) tree. Counting directories too keeps a tree
/// of empty directories from growing the `pending` walk stack unbounded.
const MAX_MANIFEST_ENTRIES: usize = 100_000;
const MAX_MANIFEST_BODY_BYTES: usize = 32 * 1024 * 1024;
/// Overall budget for one manifest walk.
const MANIFEST_DEADLINE: std::time::Duration = std::time::Duration::from_secs(30);

/// Why a manifest walk stopped early: an I/O failure, or a tree past the
/// depth/entry caps (answered as `413`, not a silent truncation a diffing
/// client could mistake for deleted files).
enum ManifestWalkError {
    Io(std::io::Error),
    TooLarge,
}

impl From<std::io::Error> for ManifestWalkError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

/// Collects `(relative path, size, mtime epoch)` for every regular file
/// below `root` with an explicit stack: an iterative walk cannot overflow
/// the stack on a deep tree, and the depth and entry caps keep both the
/// walk and the response bounded. Symlinks are skipped, never followed.
async fn collect_manifest(
    root: &Path,
    out: &mut Vec<(String, u64, u64)>,
) -> Result<(), ManifestWalkError> {
    collect_manifest_limited(root, out, MAX_MANIFEST_ENTRIES).await
}

/// The walk behind [`collect_manifest`], with the entry limit as an explicit
/// parameter so the production cap and the tests exercise the same code.
async fn collect_manifest_limited(
    root: &Path,
    out: &mut Vec<(String, u64, u64)>,
    max_entries: usize,
) -> Result<(), ManifestWalkError> {
    let mut pending = vec![(root.to_path_buf(), 0_usize)];
    // Every visited entry — directories included — counts toward the cap. A
    // file-only cap would let a tree of millions of empty directories grow
    // the `pending` stack (and the walk) unbounded within the deadline.
    let mut visited = 0_usize;
    while let Some((dir, depth)) = pending.pop() {
        let mut listing = match tokio::fs::read_dir(&dir).await {
            Ok(listing) => listing,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        while let Some(entry) = listing.next_entry().await? {
            visited += 1;
            if visited > max_entries {
                return Err(ManifestWalkError::TooLarge);
            }
            let file_type = entry.file_type().await?;
            let path = entry.path();
            if file_type.is_dir() {
                if depth >= MAX_MANIFEST_DEPTH {
                    return Err(ManifestWalkError::TooLarge);
                }
                pending.push((path, depth + 1));
            } else if file_type.is_file() {
                if out.len() >= max_entries {
                    return Err(ManifestWalkError::TooLarge);
                }
                let metadata = entry.metadata().await?;
                if let Ok(relative) = path.strip_prefix(root) {
                    let joined = relative
                        .components()
                        .map(|component| component.as_os_str().to_string_lossy().into_owned())
                        .collect::<Vec<_>>()
                        .join("/");
                    if !joined.is_empty() {
                        let mtime = metadata
                            .modified()
                            .ok()
                            .and_then(|modified| {
                                modified.duration_since(std::time::UNIX_EPOCH).ok()
                            })
                            .map_or(0, |elapsed| elapsed.as_secs());
                        out.push((joined, metadata.len(), mtime));
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::tests::{fixture, http_request, request};

    /// A tree deeper than the walk limit is refused with a response: a
    /// truncated manifest would read as "these files were deleted" to a
    /// diffing client, so the walk fails loudly instead of recursing
    /// without a bound.
    #[tokio::test]
    async fn manifest_refuses_a_tree_deeper_than_the_limit() {
        let fixture = fixture().await;
        let mut dir = fixture.share.clone();
        for _ in 0..=super::MAX_MANIFEST_DEPTH + 1 {
            dir.push("d");
        }
        tokio::fs::create_dir_all(&dir).await.expect("deep dir");
        tokio::fs::write(dir.join("file.txt"), b"x")
            .await
            .expect("file");
        let response = request(
            fixture.address,
            &http_request("GET", "/dav-manifest/share", b""),
        )
        .await;
        assert!(
            response.contains("413 Payload Too Large"),
            "got: {response}"
        );
        assert!(response.contains("manifest too large"), "got: {response}");
    }

    /// A wide tree of empty directories must not grow the walk stack
    /// unbounded: directories count toward the entry cap, so too many empty
    /// dirs are refused instead of being walked (and buffered) forever. The
    /// limit is injected small so the test stays fast yet exercises the
    /// production cap path.
    #[tokio::test]
    async fn manifest_bounds_a_tree_of_empty_directories() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("share");
        std::fs::create_dir_all(&root).expect("root");
        for index in 0..=8 {
            std::fs::create_dir_all(root.join(format!("d{index}"))).expect("empty dir");
        }
        let mut out = Vec::new();
        assert!(matches!(
            super::collect_manifest_limited(&root, &mut out, 8).await,
            Err(super::ManifestWalkError::TooLarge)
        ));
    }
}
