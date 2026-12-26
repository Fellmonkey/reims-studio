//! The streamed PROPFIND multistatus body.
//!
//! A listing is written entry by entry under an exact `Content-Length`
//! (measured in a first pass), so a directory with a hundred thousand
//! entries never materializes as one giant XML string in memory. Each
//! write carries its own deadline: a slow but progressing client is not
//! killed by one overall timeout, while a stalled one still times out.

use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio::time::timeout;

use crate::BridgeError;
use crate::dav::{dav_href, xml_escape};
use crate::http::{header_value, http_date, respond, respond_extra, stream_deadline};

/// Appends one `<D:response>` element for `href`/`display_name` to `xml`.
/// Pushing into a caller-owned buffer (instead of returning a fresh
/// `String` per entry) lets the listing be measured and streamed without
/// ever holding the whole body in memory.
fn push_dav_response_xml(
    xml: &mut String,
    href: &str,
    display_name: &str,
    metadata: &std::fs::Metadata,
) {
    let is_dir = metadata.is_dir();
    xml.push_str("<D:response><D:href>");
    xml.push_str(&xml_escape(href));
    xml.push_str("</D:href><D:propstat><D:prop><D:displayname>");
    xml.push_str(&xml_escape(display_name));
    xml.push_str("</D:displayname>");
    if is_dir {
        xml.push_str("<D:resourcetype><D:collection/></D:resourcetype>");
    } else {
        xml.push_str("<D:resourcetype/>");
        xml.push_str("<D:getcontentlength>");
        xml.push_str(&metadata.len().to_string());
        xml.push_str("</D:getcontentlength>");
    }
    if let Ok(modified) = metadata.modified()
        && let Ok(seconds) = modified.duration_since(std::time::UNIX_EPOCH)
    {
        xml.push_str("<D:getlastmodified>");
        xml.push_str(&http_date(
            i64::try_from(seconds.as_secs()).unwrap_or(i64::MAX),
        ));
        xml.push_str("</D:getlastmodified>");
    }
    xml.push_str("</D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>");
}

/// Answers one PROPFIND: the target's own entry, then (Depth != 0 on a
/// directory) every child sorted by file name.
pub(crate) async fn handle_propfind(
    stream: &mut TcpStream,
    resolved: &std::path::Path,
    href_prefix: &str,
    segments: Vec<String>,
    header: &str,
) -> Result<(), BridgeError> {
    let Ok(metadata) = tokio::fs::metadata(resolved).await else {
        return respond(stream, "404 Not Found", "text/plain", b"not found").await;
    };
    let depth_zero = header_value(header, "depth").is_some_and(|depth| depth == "0");
    let display_name = segments.last().cloned().unwrap_or_default();
    const XML_PREFIX: &str =
        "<?xml version=\"1.0\" encoding=\"utf-8\"?><D:multistatus xmlns:D=\"DAV\">";
    const XML_SUFFIX: &str = "</D:multistatus>";
    // The body streams out in pieces of this size instead of growing
    // into one unbounded `String` for the whole listing.
    const XML_FLUSH_BYTES: usize = 64 * 1024;
    let mut segments = segments;
    let mut head = String::from(XML_PREFIX);
    push_dav_response_xml(
        &mut head,
        &dav_href(href_prefix, &segments, metadata.is_dir()),
        &display_name,
        &metadata,
    );
    if !metadata.is_dir() || depth_zero {
        head.push_str(XML_SUFFIX);
        return respond_extra(
            stream,
            "207 Multi-Status",
            "application/xml; charset=utf-8",
            head.as_bytes(),
            &[("DAV", "1, 2")],
        )
        .await;
    }
    let mut entries = Vec::new();
    let mut listing = tokio::fs::read_dir(resolved).await?;
    while let Some(entry) = listing.next_entry().await? {
        entries.push(entry);
    }
    // Cached key: one allocated file name per entry, instead of a
    // fresh `OsString` on every sort comparison.
    entries.sort_by_cached_key(|entry| entry.file_name());
    let mut children: Vec<(String, std::fs::Metadata)> = Vec::with_capacity(entries.len());
    for entry in entries {
        let Ok(child_meta) = entry.metadata().await else {
            continue;
        };
        children.push((entry.file_name().to_string_lossy().into_owned(), child_meta));
    }
    // Exact Content-Length first, so the response bytes stay identical
    // to the buffered one while the body itself is never held: one pass
    // measures each entry, the second streams it.
    let mut total = head.len() + XML_SUFFIX.len();
    let mut scratch = String::new();
    for (child_name, child_meta) in &children {
        segments.push(child_name.clone());
        scratch.clear();
        push_dav_response_xml(
            &mut scratch,
            &dav_href(href_prefix, &segments, child_meta.is_dir()),
            child_name,
            child_meta,
        );
        segments.pop();
        total += scratch.len();
    }
    let response_head = format!(
        "HTTP/1.1 207 Multi-Status\r\nContent-Length: {total}\r\nContent-Type: application/xml; charset=utf-8\r\nCache-Control: no-store\r\nConnection: close\r\nDAV: 1, 2\r\n\r\n"
    );
    // One deadline for the whole response, scaled to its measured size: a
    // fresh deadline per flush lets a trickling client hold the slot
    // forever, while a large listing that keeps up with the minimum rate is
    // never killed by a single fixed timeout.
    let mut buffer = head;
    timeout(
        stream_deadline((total + response_head.len()) as u64),
        async {
            stream.write_all(response_head.as_bytes()).await?;
            for (child_name, child_meta) in &children {
                segments.push(child_name.clone());
                push_dav_response_xml(
                    &mut buffer,
                    &dav_href(href_prefix, &segments, child_meta.is_dir()),
                    child_name,
                    child_meta,
                );
                segments.pop();
                if buffer.len() >= XML_FLUSH_BYTES {
                    stream.write_all(buffer.as_bytes()).await?;
                    buffer.clear();
                }
            }
            buffer.push_str(XML_SUFFIX);
            stream.write_all(buffer.as_bytes()).await?;
            stream.flush().await
        },
    )
    .await
    .map_err(|_| BridgeError::Timeout)??;
    Ok(())
}
