//! Text redaction engine for diagnostics bundles.
//!
//! Owns the privacy pass applied to every text that reaches a bundle
//! or the clipboard summary: path-root and user-home scrubbing,
//! credential/header/key-value redaction, hardware-address and
//! identifier markers, serial-like values, JSON key redaction, log
//! tailing, and the shared doctor-findings line format.

use serde_json::Value;

use super::zip::flip_separators;

const REDACTED: &str = "<redacted>";
const PATH_MARKER: &str = "<path>";
const USER_HOME_MARKER: &str = "<user-home>";
const MAC_MARKER: &str = "<mac>";
const UUID_MARKER: &str = "<uuid>";
pub(super) const TRUNCATION_MARKER: &str = "[diagnostics: middle truncated]\n";
pub(super) const MAX_LOG_BYTES: usize = 512 * 1024;

/// Redacts sensitive material from text in a fixed, predictable order.
///
/// Roots are replaced with `<path>` longest first, including the variant
/// with `/` and `\` exchanged. Drive-letter and `POSIX` user profile
/// prefixes become `<user-home>`. Header credentials, sensitive
/// `key=value` and `key: value` tokens, and serial-like key values become
/// `<redacted>`; colon-separated hardware addresses become `<mac>` and
/// hyphenated identifiers become `<uuid>`. Finally, an uppercase serial
/// quoted in prose (`serial [number] [is] <value>`) becomes `<redacted>`.
/// The known gateway address `10.0.2.2` is not treated as secret by any
/// rule in this function.
pub(crate) fn redact_text(input: &str, roots: &[String]) -> String {
    let mut text = input.to_owned();
    for candidate in root_candidates(roots) {
        if text.contains(&candidate) {
            text = text.replace(&candidate, PATH_MARKER);
        }
    }
    text = scan_replace_patterns(&text, USER_HOME_MARKER, drive_user_home_len);
    text = scan_replace_patterns(&text, USER_HOME_MARKER, posix_user_home_len);
    text = redact_authorization_values(&text);
    text = redact_bearer_tokens(&text);
    // Recognized secret keys redact their value at any length (>= 1):
    // a short token is still a token.
    text = redact_key_values(&text, is_sensitive_key, 1);
    text = scan_replace_patterns(&text, MAC_MARKER, mac_len_at);
    text = scan_replace_patterns(&text, UUID_MARKER, uuid_len_at);
    text = redact_key_values(&text, is_serial_key, 1);
    text = redact_serial_phrase_values(&text);
    text
}

/// The text a "copy summary" action puts on the clipboard: the bundle's
/// summary passed through [`redact_text`] once more, so a summary built
/// under different roots (or a hand-built fixture) cannot leak a path or
/// credential that the current roots would scrub.
pub(crate) fn summary_for_clipboard(text: &str, roots: &[String]) -> String {
    redact_text(text, roots)
}

/// Recursively redacts values under sensitive object keys.
///
/// A key whose lowercase form contains `token`, `secret`, `password`,
/// `passwd`, `serial`, `uuid`, `mac`, `board`, `osk`, `authorization`, or
/// `cookie` has its complete value replaced by the string `"<redacted>"`.
/// This function is key-based only: callers that need path scrubbing inside
/// string values apply [`redact_text`] after serialization, as
/// [`crate::diagnostics::build_bundle`] does.
pub(crate) fn redact_json(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (key, item) in map.iter_mut() {
                if is_redacted_json_key(key) {
                    *item = Value::String(REDACTED.to_owned());
                } else {
                    redact_json(item);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                redact_json(item);
            }
        }
        _ => {}
    }
}

/// Returns `input` unchanged when it fits, or a whole-line head, the
/// truncation marker, and a whole-line tail when it does not.
///
/// The nominal head budget is one quarter of `max_bytes` and the nominal
/// tail budget is the remaining three quarters. The head end advances to
/// the next line boundary and the tail start retreats to a line start,
/// subject to the hard size bound: the result is at most
/// `max_bytes + TRUNCATION_MARKER.len()` bytes. When the line-boundary
/// cuts would exceed that bound, whole lines are dropped, tail first and
/// then head. A cut never splits a line or a UTF-8 character. Consequently
/// a single line longer than the available budgets can reduce to just the
/// marker line.
pub(crate) fn tail_text(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_owned();
    }
    if max_bytes == 0 {
        return TRUNCATION_MARKER.to_owned();
    }

    let head_budget = max_bytes / 4;
    let tail_budget = max_bytes - head_budget;
    let nominal_head = floor_boundary(input, head_budget);
    let mut head_end = next_line_end(input, nominal_head);
    let nominal_tail = floor_boundary(input, input.len() - tail_budget);
    let mut tail_start = line_start(input, nominal_tail);

    if head_end > tail_start {
        tail_start = line_start_at_or_after(input, head_end);
    }
    while head_end + (input.len() - tail_start) > max_bytes {
        if tail_start < input.len() {
            tail_start = next_line_end(input, tail_start);
        } else if head_end > 0 {
            head_end = previous_line_end(input, head_end);
        } else {
            break;
        }
    }

    let mut output =
        String::with_capacity(head_end + TRUNCATION_MARKER.len() + (input.len() - tail_start));
    output.push_str(&input[..head_end]);
    output.push_str(TRUNCATION_MARKER);
    output.push_str(&input[tail_start..]);
    output
}

/// Formats doctor findings as `[level] code: message` lines — the one
/// spelling shared by the GUI diagnostics export (from the stored
/// report) and the CLI export (from a fresh diagnosis), so the two
/// bundles cannot drift apart.
pub(crate) fn format_doctor_findings(findings: &[reims_platform::Finding]) -> Vec<String> {
    findings
        .iter()
        .map(|finding| {
            format!(
                "[{}] {}: {}",
                finding.level.label(),
                finding.code,
                finding.message
            )
        })
        .collect()
}

fn root_candidates(roots: &[String]) -> Vec<String> {
    let mut candidates = Vec::new();
    for root in roots {
        let core = root.trim_end_matches(['/', '\\']);
        if core.len() <= 1 || (core.len() == 2 && core.ends_with(':')) {
            continue;
        }
        for candidate in [core.to_owned(), flip_separators(core)] {
            if !candidates.contains(&candidate) {
                candidates.push(candidate);
            }
        }
    }
    candidates.sort_by(|left, right| right.len().cmp(&left.len()).then_with(|| left.cmp(right)));
    candidates
}

fn push_next_char(input: &str, output: &mut String, index: usize) -> usize {
    match input[index..].chars().next() {
        Some(character) => {
            output.push(character);
            character.len_utf8()
        }
        None => 0,
    }
}

fn scan_replace_patterns(
    input: &str,
    marker: &str,
    match_len: fn(&[u8], usize) -> Option<usize>,
) -> String {
    let bytes = input.as_bytes();
    let mut output = String::with_capacity(input.len());
    let mut index = 0usize;
    while index < bytes.len() {
        if let Some(length) = match_len(bytes, index)
            && length > 0
        {
            output.push_str(marker);
            index += length;
            continue;
        }
        index += push_next_char(input, &mut output, index);
    }
    output
}

fn drive_user_home_len(bytes: &[u8], start: usize) -> Option<usize> {
    if start > 0 && bytes[start - 1].is_ascii_alphanumeric() {
        return None;
    }
    if !bytes
        .get(start)
        .is_some_and(|byte| byte.is_ascii_alphabetic())
    {
        return None;
    }
    if bytes.get(start + 1) != Some(&b':') {
        return None;
    }
    if !matches!(bytes.get(start + 2), Some(b'\\') | Some(b'/')) {
        return None;
    }
    let users = bytes.get(start + 3..start + 8)?;
    if !users.eq_ignore_ascii_case(b"Users") {
        return None;
    }
    if !matches!(bytes.get(start + 8), Some(b'\\') | Some(b'/')) {
        return None;
    }
    let name_start = start + 9;
    let mut end = name_start;
    while end < bytes.len()
        && !matches!(
            bytes[end],
            b'\\' | b'/' | b'"' | b'\'' | b'\t' | b'\n' | b'\r'
        )
    {
        end += 1;
    }
    (end > name_start).then_some(end - start)
}

fn posix_user_home_len(bytes: &[u8], start: usize) -> Option<usize> {
    for prefix in ["/Users/", "/home/"] {
        if bytes
            .get(start..start + prefix.len())
            .is_some_and(|window| window == prefix.as_bytes())
        {
            let name_start = start + prefix.len();
            let mut end = name_start;
            while end < bytes.len()
                && bytes[end] != b'/'
                && bytes[end] != b'"'
                && bytes[end] != b'\''
                && bytes[end] != b','
                && bytes[end] != b';'
                && !bytes[end].is_ascii_whitespace()
            {
                end += 1;
            }
            if end > name_start {
                return Some(end - start);
            }
        }
    }
    None
}

fn starts_with_ignore_case(bytes: &[u8], start: usize, prefix: &str) -> bool {
    bytes
        .get(start..start + prefix.len())
        .is_some_and(|window| window.eq_ignore_ascii_case(prefix.as_bytes()))
}

fn has_word_boundary_before(bytes: &[u8], start: usize) -> bool {
    start == 0
        || !(bytes[start - 1].is_ascii_alphanumeric()
            || bytes[start - 1] == b'_'
            || bytes[start - 1] == b'-')
}

fn skip_spaces_tabs(bytes: &[u8], mut index: usize) -> usize {
    while matches!(bytes.get(index), Some(b' ') | Some(b'\t')) {
        index += 1;
    }
    index
}

fn authorization_range(bytes: &[u8], start: usize) -> Option<(usize, usize)> {
    if !has_word_boundary_before(bytes, start)
        || !starts_with_ignore_case(bytes, start, "authorization")
    {
        return None;
    }
    let mut index = skip_spaces_tabs(bytes, start + "authorization".len());
    if matches!(bytes.get(index), Some(b'"') | Some(b'\'')) {
        index = skip_spaces_tabs(bytes, index + 1);
    }
    if bytes.get(index) != Some(&b':') {
        return None;
    }
    let value_start = skip_spaces_tabs(bytes, index + 1);
    if value_start >= bytes.len() {
        return None;
    }
    let mut value_end = value_start;
    while value_end < bytes.len()
        && !matches!(bytes[value_end], b'\n' | b'\r' | b'"' | b'\'' | b';' | b',')
    {
        value_end += 1;
    }
    while value_end > value_start && matches!(bytes[value_end - 1], b' ' | b'\t') {
        value_end -= 1;
    }
    (value_end > value_start).then_some((value_start, value_end))
}

fn redact_authorization_values(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut output = String::with_capacity(input.len());
    let mut index = 0usize;
    while index < bytes.len() {
        if let Some((value_start, value_end)) = authorization_range(bytes, index) {
            output.push_str(&input[index..value_start]);
            output.push_str(REDACTED);
            index = value_end;
            continue;
        }
        index += push_next_char(input, &mut output, index);
    }
    output
}

fn bearer_range(bytes: &[u8], start: usize) -> Option<(usize, usize)> {
    if !has_word_boundary_before(bytes, start) || !starts_with_ignore_case(bytes, start, "bearer") {
        return None;
    }
    let after_name = skip_spaces_tabs(bytes, start + "bearer".len());
    if after_name == start + "bearer".len() {
        return None;
    }
    let mut token_end = after_name;
    while token_end < bytes.len() && is_token_char(bytes[token_end]) {
        token_end += 1;
    }
    (token_end > after_name).then_some((after_name, token_end))
}

fn redact_bearer_tokens(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut output = String::with_capacity(input.len());
    let mut index = 0usize;
    while index < bytes.len() {
        if let Some((token_start, token_end)) = bearer_range(bytes, index) {
            output.push_str(&input[index..token_start]);
            output.push_str(REDACTED);
            index = token_end;
            continue;
        }
        index += push_next_char(input, &mut output, index);
    }
    output
}

fn has_word_boundary_after(bytes: &[u8], index: usize) -> bool {
    bytes
        .get(index)
        .is_none_or(|byte| !(byte.is_ascii_alphanumeric() || *byte == b'_' || *byte == b'-'))
}

fn serial_phrase_range(bytes: &[u8], start: usize) -> Option<(usize, usize)> {
    if !has_word_boundary_before(bytes, start) || !starts_with_ignore_case(bytes, start, "serial") {
        return None;
    }
    let after_serial = start + "serial".len();
    if !has_word_boundary_after(bytes, after_serial) {
        return None;
    }
    let mut index = skip_spaces_tabs(bytes, after_serial);
    if starts_with_ignore_case(bytes, index, "number")
        && has_word_boundary_after(bytes, index + "number".len())
    {
        index = skip_spaces_tabs(bytes, index + "number".len());
    }
    if starts_with_ignore_case(bytes, index, "is")
        && has_word_boundary_after(bytes, index + "is".len())
    {
        index = skip_spaces_tabs(bytes, index + "is".len());
    }
    if matches!(bytes.get(index), Some(b'"') | Some(b'\'')) {
        index += 1;
    }
    let value_start = index;
    let mut value_end = value_start;
    while value_end < bytes.len() && bytes[value_end].is_ascii_alphanumeric() {
        value_end += 1;
    }
    let value = &bytes[value_start..value_end];
    (value.len() >= 8
        && value
            .iter()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
        && value.iter().any(|byte| byte.is_ascii_digit()))
    .then_some((value_start, value_end))
}

fn redact_serial_phrase_values(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut output = String::with_capacity(input.len());
    let mut index = 0usize;
    while index < bytes.len() {
        if let Some((value_start, value_end)) = serial_phrase_range(bytes, index) {
            output.push_str(&input[index..value_start]);
            output.push_str(REDACTED);
            index = value_end;
            continue;
        }
        index += push_next_char(input, &mut output, index);
    }
    output
}

fn is_key_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.')
}

fn is_token_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~' | b'+' | b'/' | b'=')
}

fn is_sensitive_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    lower.contains("token")
        || lower.contains("secret")
        || lower.contains("password")
        || lower.contains("passwd")
}

fn is_serial_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    if lower.contains("serial")
        || lower.contains("board-id")
        || lower.contains("board_id")
        || lower.contains("boardid")
    {
        return true;
    }
    lower
        .split(['_', '-', '.'])
        .any(|segment| matches!(segment, "mlb" | "rom" | "osk"))
}

fn key_value_range(bytes: &[u8], key_end: usize, minimum_len: usize) -> Option<(usize, usize)> {
    let mut index = skip_spaces_tabs(bytes, key_end);
    if matches!(bytes.get(index), Some(b'"') | Some(b'\'')) {
        index = skip_spaces_tabs(bytes, index + 1);
    }
    if !matches!(bytes.get(index), Some(b'=') | Some(b':')) {
        return None;
    }
    let value_start = skip_spaces_tabs(bytes, index + 1);
    if value_start >= bytes.len() {
        return None;
    }
    if matches!(bytes.get(value_start), Some(b'"') | Some(b'\'')) {
        let quote = bytes[value_start];
        let content_start = value_start + 1;
        let closing = bytes[content_start..]
            .iter()
            .position(|byte| *byte == quote)
            .map(|offset| content_start + offset)?;
        let content = &bytes[content_start..closing];
        if content.len() >= minimum_len && content.iter().all(|byte| is_token_char(*byte)) {
            return Some((content_start, closing));
        }
        return None;
    }
    let mut value_end = value_start;
    while value_end < bytes.len() && is_token_char(bytes[value_end]) {
        value_end += 1;
    }
    (value_end - value_start >= minimum_len).then_some((value_start, value_end))
}

fn redact_key_values(input: &str, is_sensitive: fn(&str) -> bool, minimum_len: usize) -> String {
    let bytes = input.as_bytes();
    let mut output = String::with_capacity(input.len());
    let mut index = 0usize;
    while index < bytes.len() {
        if is_key_char(bytes[index]) && (index == 0 || !is_key_char(bytes[index - 1])) {
            let mut key_end = index;
            while key_end < bytes.len() && is_key_char(bytes[key_end]) {
                key_end += 1;
            }
            if is_sensitive(&input[index..key_end])
                && let Some((value_start, value_end)) = key_value_range(bytes, key_end, minimum_len)
            {
                output.push_str(&input[index..value_start]);
                output.push_str(REDACTED);
                index = value_end;
                continue;
            }
            output.push_str(&input[index..key_end]);
            index = key_end;
            continue;
        }
        index += push_next_char(input, &mut output, index);
    }
    output
}

fn mac_len_at(bytes: &[u8], start: usize) -> Option<usize> {
    let window = bytes.get(start..start + 17)?;
    if start > 0 && (bytes[start - 1].is_ascii_hexdigit() || bytes[start - 1] == b':') {
        return None;
    }
    if bytes
        .get(start + 17)
        .is_some_and(|byte| byte.is_ascii_hexdigit() || *byte == b':')
    {
        return None;
    }
    for (position, byte) in window.iter().enumerate() {
        if matches!(position, 2 | 5 | 8 | 11 | 14) {
            if *byte != b':' {
                return None;
            }
        } else if !byte.is_ascii_hexdigit() {
            return None;
        }
    }
    Some(17)
}

fn uuid_len_at(bytes: &[u8], start: usize) -> Option<usize> {
    let window = bytes.get(start..start + 36)?;
    if start > 0 && (bytes[start - 1].is_ascii_hexdigit() || bytes[start - 1] == b'-') {
        return None;
    }
    if bytes
        .get(start + 36)
        .is_some_and(|byte| byte.is_ascii_hexdigit() || *byte == b'-')
    {
        return None;
    }
    for (position, byte) in window.iter().enumerate() {
        if matches!(position, 8 | 13 | 18 | 23) {
            if *byte != b'-' {
                return None;
            }
        } else if !byte.is_ascii_hexdigit() {
            return None;
        }
    }
    Some(36)
}

fn is_redacted_json_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    [
        "token",
        "secret",
        "password",
        "passwd",
        "serial",
        "uuid",
        "mac",
        "board",
        "osk",
        "authorization",
        "cookie",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn floor_boundary(input: &str, index: usize) -> usize {
    let mut index = index.min(input.len());
    while index > 0 && !input.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn next_line_end(input: &str, start: usize) -> usize {
    let start = start.min(input.len());
    input.as_bytes()[start..]
        .iter()
        .position(|byte| *byte == b'\n')
        .map_or(input.len(), |offset| start + offset + 1)
}

fn line_start(input: &str, index: usize) -> usize {
    let index = index.min(input.len());
    input.as_bytes()[..index]
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |position| position + 1)
}

fn line_start_at_or_after(input: &str, index: usize) -> usize {
    if index == 0 {
        return 0;
    }
    if index >= input.len() {
        return input.len();
    }
    if input.as_bytes()[index - 1] == b'\n' {
        index
    } else {
        next_line_end(input, index)
    }
}

fn previous_line_end(input: &str, end: usize) -> usize {
    if end == 0 {
        return 0;
    }
    let end = end.min(input.len());
    let limit = if input.as_bytes()[end - 1] == b'\n' {
        end - 1
    } else {
        end
    };
    input.as_bytes()[..limit]
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |position| position + 1)
}
