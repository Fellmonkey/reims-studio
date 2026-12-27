//! Lightweight XML plist reading for `Info.plist` and `hdiutil` output.
//!
//! Only the top-level dictionary's string values are needed for app
//! metadata, and the first `mount-point` string for disk-image attach
//! output. Binary plists are converted to XML by the real backend
//! through `plutil` before they reach this parser.

use std::collections::BTreeMap;

/// Metadata read from an app bundle's `Info.plist`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppInfo {
    /// `CFBundleIdentifier` (may be empty for ad-hoc bundles).
    pub bundle: String,
    /// `CFBundleDisplayName` when present, else `CFBundleName`.
    pub name: Option<String>,
    /// `CFBundleShortVersionString` when present and non-empty.
    pub version: Option<String>,
    /// `CFBundleExecutable` when present.
    pub executable: Option<String>,
}

/// True when `bytes` starts with the binary plist magic `bplist00`.
#[must_use]
pub fn is_binary_plist(bytes: &[u8]) -> bool {
    bytes.starts_with(b"bplist")
}

/// Decodes the XML entities used in plist text.
#[must_use]
pub fn xml_unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(index) = rest.find('&') {
        out.push_str(&rest[..index]);
        let after = &rest[index..];
        let Some(end) = after.find(';') else {
            out.push_str(after);
            return out;
        };
        let entity = &after[1..end];
        match entity {
            "amp" => out.push('&'),
            "lt" => out.push('<'),
            "gt" => out.push('>'),
            "quot" => out.push('"'),
            "apos" => out.push('\''),
            _ => {
                if let Some(hex) = entity
                    .strip_prefix("#x")
                    .or_else(|| entity.strip_prefix("#X"))
                {
                    if let Ok(code) = u32::from_str_radix(hex, 16)
                        && let Some(ch) = char::from_u32(code)
                    {
                        out.push(ch);
                    }
                } else if let Some(dec) = entity.strip_prefix('#')
                    && let Ok(code) = dec.parse::<u32>()
                    && let Some(ch) = char::from_u32(code)
                {
                    out.push(ch);
                } else {
                    out.push_str(&after[..=end]);
                }
            }
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

/// One scanned plist tag: its name and whether it is a closing tag.
struct Tag<'a> {
    name: &'a str,
    closing: bool,
    self_closing: bool,
    end: usize,
}

fn next_tag(input: &str, from: usize) -> Option<Tag<'_>> {
    let bytes = input.as_bytes();
    let mut cursor = from;
    loop {
        let relative = input.get(cursor..)?.find('<')?;
        let start = cursor + relative;
        let rest = input.get(start..)?;
        if rest.starts_with("<!--") {
            let end = rest.find("-->")?;
            cursor = start + end + 3;
            continue;
        }
        if rest.starts_with("<?") {
            let end = rest.find("?>")?;
            cursor = start + end + 2;
            continue;
        }
        if rest.starts_with("<!") {
            let end = rest.find('>')?;
            cursor = start + end + 1;
            continue;
        }
        let close = rest.find('>')?;
        let inner = &rest[1..close];
        let closing = inner.starts_with('/');
        let inner = inner.strip_prefix('/').unwrap_or(inner);
        let name_end = inner
            .find(|ch: char| ch.is_whitespace() || ch == '/')
            .unwrap_or(inner.len());
        let name = &inner[..name_end];
        let self_closing = inner.trim_end().ends_with('/');
        let _ = bytes.len();
        return Some(Tag {
            name,
            closing,
            self_closing,
            end: start + close + 1,
        });
    }
}

fn capture_text(input: &str, from: usize) -> (String, usize) {
    let Some(relative) = input.get(from..).and_then(|rest| rest.find('<')) else {
        return (String::new(), input.len());
    };
    let end = from + relative;
    (xml_unescape(&input[from..end]), end)
}

/// Parses the top-level dictionary's string entries from an XML plist.
/// Returns `None` when no top-level `<dict>` is present.
#[must_use]
pub fn top_level_strings(xml: &str) -> Option<BTreeMap<String, String>> {
    let mut cursor = 0;
    let mut in_top = false;
    let mut depth = 0_usize;
    let mut pending_key: Option<String> = None;
    let mut map = BTreeMap::new();
    while let Some(tag) = next_tag(xml, cursor) {
        cursor = tag.end;
        match tag.name {
            "dict" => {
                if !in_top {
                    if !tag.closing && !tag.self_closing {
                        in_top = true;
                        depth = 1;
                    }
                } else if tag.closing {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return Some(map);
                    }
                } else if !tag.self_closing {
                    depth += 1;
                    if depth == 2 {
                        pending_key = None;
                    }
                }
            }
            "array" if in_top => {
                if tag.closing {
                    depth = depth.saturating_sub(1);
                } else if !tag.self_closing {
                    if depth == 1 {
                        pending_key = None;
                    }
                    depth += 1;
                }
            }
            "key" if in_top && depth == 1 && !tag.closing => {
                if tag.self_closing {
                    pending_key = Some(String::new());
                } else {
                    let (text, end) = capture_text(xml, cursor);
                    cursor = end;
                    pending_key = Some(text);
                }
            }
            "string" if in_top && depth == 1 && !tag.closing => {
                let text = if tag.self_closing {
                    String::new()
                } else {
                    let (text, end) = capture_text(xml, cursor);
                    cursor = end;
                    text
                };
                if let Some(key) = pending_key.take() {
                    map.insert(key, text);
                }
            }
            _ => {}
        }
    }
    None
}

/// Extracts app metadata from an XML `Info.plist`.
#[must_use]
pub fn parse_info_plist(xml: &str) -> Option<AppInfo> {
    let map = top_level_strings(xml)?;
    let bundle = map.get("CFBundleIdentifier").cloned().unwrap_or_default();
    let name = map
        .get("CFBundleDisplayName")
        .or_else(|| map.get("CFBundleName"))
        .filter(|value| !value.is_empty())
        .cloned();
    let version = map
        .get("CFBundleShortVersionString")
        .filter(|value| !value.is_empty())
        .cloned();
    let executable = map
        .get("CFBundleExecutable")
        .filter(|value| !value.is_empty())
        .cloned();
    Some(AppInfo {
        bundle,
        name,
        version,
        executable,
    })
}

/// Extracts the first `mount-point` string from `hdiutil attach -plist`
/// output.
#[must_use]
pub fn parse_mount_point(output: &str) -> Option<String> {
    let mut cursor = 0;
    let mut saw_key = false;
    while let Some(tag) = next_tag(output, cursor) {
        cursor = tag.end;
        match tag.name {
            "key" if !tag.closing => {
                let text = if tag.self_closing {
                    String::new()
                } else {
                    let (text, end) = capture_text(output, cursor);
                    cursor = end;
                    text
                };
                saw_key = text == "mount-point";
            }
            "string" if saw_key && !tag.closing => {
                let text = if tag.self_closing {
                    String::new()
                } else {
                    let (text, end) = capture_text(output, cursor);
                    cursor = end;
                    text
                };
                let trimmed = text.trim();
                if !trimmed.is_empty() && !trimmed.chars().any(char::is_control) {
                    return Some(trimmed.to_owned());
                }
                saw_key = false;
            }
            "dict" | "array" if !tag.closing => {
                saw_key = false;
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xml_entities_decode() {
        assert_eq!(xml_unescape("A &amp; B &lt;x&gt; &#65;"), "A & B <x> A");
    }
}
