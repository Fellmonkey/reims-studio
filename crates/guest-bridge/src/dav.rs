//! WebDAV semantics for the shared folder: PROPFIND listings, streamed
//! PUT uploads (temporary file, then rename into place), GET/HEAD via the
//! HTTP file responder, MKCOL and DELETE. Paths are decoded and resolved
//! segment-by-segment so a request can never escape the share directory.

use std::path::PathBuf;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

use crate::http::{authorized, header_value, http_date, respond, respond_extra, respond_file};
use crate::{BridgeError, MAX_DAV_BYTES, REQUEST_TIMEOUT, State};

pub(crate) fn is_dav_path(target: &str) -> bool {
    let path = target.split('?').next().unwrap_or_default();
    path == "/dav" || path.starts_with("/dav/")
}
fn percent_decode(input: &str) -> Result<String, String> {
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
fn href_escape(segment: &str) -> String {
    let mut escaped = String::new();
    for byte in segment.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                escaped.push(char::from(byte));
            }
            _ => escaped.push_str(&format!("%{byte:02X}")),
        }
    }
    escaped
}
fn xml_escape(text: &str) -> String {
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
/// Resolves a decoded WebDAV relative path inside the share directory.
///
/// Every segment must be a plain component: no traversal, separators, absolute
/// roots or controls, so a request can never escape the shared folder.
fn resolve_share_path(share_dir: &std::path::Path, relative: &str) -> Result<PathBuf, String> {
    let mut resolved = share_dir.to_path_buf();
    for segment in relative.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".."
            || segment.contains('\\')
            || segment.contains('\0')
            || segment.chars().any(|character| character < '\u{20}')
        {
            return Err(String::from("unsafe path"));
        }
        resolved.push(segment);
    }
    Ok(resolved)
}
fn dav_href(segments: &[String], is_dir: bool) -> String {
    let mut href = String::from("/dav");
    for segment in segments {
        href.push('/');
        href.push_str(&href_escape(segment));
    }
    if is_dir {
        href.push('/');
    }
    href
}
fn dav_response_xml(href: &str, display_name: &str, metadata: &std::fs::Metadata) -> String {
    let is_dir = metadata.is_dir();
    let mut xml = format!(
        "<D:response><D:href>{}</D:href><D:propstat><D:prop><D:displayname>{}</D:displayname>",
        xml_escape(href),
        xml_escape(display_name)
    );
    if is_dir {
        xml.push_str("<D:resourcetype><D:collection/></D:resourcetype>");
    } else {
        xml.push_str("<D:resourcetype/>");
        xml.push_str(&format!(
            "<D:getcontentlength>{}</D:getcontentlength>",
            metadata.len()
        ));
    }
    if let Ok(modified) = metadata.modified()
        && let Ok(seconds) = modified.duration_since(std::time::UNIX_EPOCH)
    {
        xml.push_str(&format!(
            "<D:getlastmodified>{}</D:getlastmodified>",
            http_date(seconds.as_secs() as i64)
        ));
    }
    xml.push_str("</D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>");
    xml
}
/// Handles one `/dav` request (everything except PUT, which streams in
/// `handle_connection` before the body is buffered).
pub(crate) async fn dispatch_dav(
    stream: &mut TcpStream,
    state: &State,
    method: &str,
    target: &str,
    header: &str,
) -> Result<(), BridgeError> {
    let path_only = target.split('?').next().unwrap_or_default();
    let relative_raw = path_only.strip_prefix("/dav").unwrap_or_default();
    let relative = match percent_decode(relative_raw) {
        Ok(relative) => relative,
        Err(_) => return respond(stream, "400 Bad Request", "text/plain", b"bad path").await,
    };
    let resolved = match resolve_share_path(&state.share_dir, &relative) {
        Ok(path) => path,
        Err(_) => return respond(stream, "400 Bad Request", "text/plain", b"unsafe path").await,
    };
    let segments: Vec<String> = relative
        .split('/')
        .filter(|segment| !segment.is_empty())
        .map(str::to_owned)
        .collect();
    tokio::fs::create_dir_all(&state.share_dir).await?;

    match method {
        "OPTIONS" => {
            respond_extra(
                stream,
                "200 OK",
                "text/plain",
                b"",
                &[
                    ("DAV", "1, 2"),
                    ("Allow", "OPTIONS, PROPFIND, GET, HEAD, PUT, DELETE, MKCOL"),
                ],
            )
            .await
        }
        "PROPFIND" => {
            let Ok(metadata) = tokio::fs::metadata(&resolved).await else {
                return respond(stream, "404 Not Found", "text/plain", b"not found").await;
            };
            let depth_zero = header_value(header, "depth").is_some_and(|depth| depth == "0");
            let display_name = segments.last().cloned().unwrap_or_default();
            let mut xml = String::from(
                "<?xml version=\"1.0\" encoding=\"utf-8\"?><D:multistatus xmlns:D=\"DAV\">",
            );
            xml.push_str(&dav_response_xml(
                &dav_href(&segments, metadata.is_dir()),
                &display_name,
                &metadata,
            ));
            if metadata.is_dir() && !depth_zero {
                let mut entries = Vec::new();
                let mut listing = tokio::fs::read_dir(&resolved).await?;
                while let Some(entry) = listing.next_entry().await? {
                    entries.push(entry);
                }
                entries.sort_by_key(|entry| entry.file_name());
                for entry in entries {
                    let Ok(child_meta) = entry.metadata().await else {
                        continue;
                    };
                    let child_name = entry.file_name().to_string_lossy().into_owned();
                    let mut child_segments = segments.clone();
                    child_segments.push(child_name.clone());
                    xml.push_str(&dav_response_xml(
                        &dav_href(&child_segments, child_meta.is_dir()),
                        &child_name,
                        &child_meta,
                    ));
                }
            }
            xml.push_str("</D:multistatus>");
            respond_extra(
                stream,
                "207 Multi-Status",
                "application/xml; charset=utf-8",
                xml.as_bytes(),
                &[("DAV", "1, 2")],
            )
            .await
        }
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
            if resolved.is_file() {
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
    let path_only = target.split('?').next().unwrap_or_default();
    let relative_raw = path_only.strip_prefix("/dav").unwrap_or_default();
    let relative = match percent_decode(relative_raw) {
        Ok(relative) => relative,
        Err(_) => return respond(stream, "400 Bad Request", "text/plain", b"bad path").await,
    };
    if relative.trim_matches('/').is_empty() {
        return respond(
            stream,
            "405 Method Not Allowed",
            "text/plain",
            b"cannot PUT the share root",
        )
        .await;
    }
    let resolved = match resolve_share_path(&state.share_dir, &relative) {
        Ok(path) => path,
        Err(_) => return respond(stream, "400 Bad Request", "text/plain", b"unsafe path").await,
    };
    if (content_length as u64) > MAX_DAV_BYTES {
        return respond(
            stream,
            "413 Payload Too Large",
            "text/plain",
            b"body too large",
        )
        .await;
    }
    if resolved.is_dir() {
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
    let existed = resolved.exists();
    let tmp = PathBuf::from(format!("{}.part", resolved.to_string_lossy()));
    let _ = tokio::fs::remove_file(&tmp).await;
    let mut file = tokio::fs::File::create(&tmp).await?;
    let mut written: u64 = 0;
    let first = &initial[..initial.len().min(content_length)];
    file.write_all(first).await?;
    written += first.len() as u64;
    let mut chunk = [0_u8; 8192];
    let mut truncated = false;
    while (written as usize) < content_length {
        let read = timeout(REQUEST_TIMEOUT, stream.read(&mut chunk))
            .await
            .map_err(|_| BridgeError::Timeout)??;
        if read == 0 {
            truncated = true;
            break;
        }
        let take = read.min(content_length - written as usize);
        file.write_all(&chunk[..take]).await?;
        written += take as u64;
        if written > MAX_DAV_BYTES {
            break;
        }
    }
    if truncated {
        drop(file);
        let _ = tokio::fs::remove_file(&tmp).await;
        return respond(stream, "400 Bad Request", "text/plain", b"truncated body").await;
    }
    if written > MAX_DAV_BYTES {
        drop(file);
        let _ = tokio::fs::remove_file(&tmp).await;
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
    if existed {
        tokio::fs::remove_file(&resolved).await?;
    }
    tokio::fs::rename(&tmp, &resolved).await?;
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
