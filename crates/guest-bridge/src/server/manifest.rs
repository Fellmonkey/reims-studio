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
    collect_manifest(&root, &root, &mut entries).await?;
    entries.sort();
    let mut body = String::new();
    for (relative, size, mtime) in entries {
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

/// Recursively collects `(relative path, size, mtime epoch)` for every
/// regular file below `dir`. Symlinks are skipped, never followed.
fn collect_manifest<'a>(
    dir: &'a Path,
    base: &'a Path,
    out: &'a mut Vec<(String, u64, u64)>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), BridgeError>> + Send + 'a>> {
    Box::pin(async move {
        let mut listing = match tokio::fs::read_dir(dir).await {
            Ok(listing) => listing,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        while let Some(entry) = listing.next_entry().await? {
            let file_type = entry.file_type().await?;
            let path = entry.path();
            if file_type.is_dir() {
                collect_manifest(&path, base, out).await?;
            } else if file_type.is_file() {
                let metadata = entry.metadata().await?;
                if let Ok(relative) = path.strip_prefix(base) {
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
        Ok(())
    })
}
