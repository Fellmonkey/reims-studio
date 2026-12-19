//! Rust-source scanning shared by the architecture tests.
//!
//! The helpers here are deliberately a small hand lexer rather than a real
//! Rust parser: they only need to be right about token boundaries (braces in
//! comments, strings and char literals must not skew block depth), and every
//! ambiguity is turned into a loud failure instead of a silent guess.
//! They are pure functions over `&str`, so both the host architecture test
//! and the platform-parity test can share one implementation.

/// Per-line brace deltas for `text`, counting only braces in code.
///
/// Line/block comments (nested), normal and raw string literals, and char
/// literals are lexed over, so a `"{"` or a `// }` inside a test body cannot
/// skew depth. The vector is indexed like `text.lines()` (one entry per
/// line, trailing newline excluded).
pub(crate) fn line_brace_deltas(text: &str) -> Vec<i64> {
    #[derive(Clone, Copy, PartialEq)]
    enum Lex {
        Normal,
        LineComment,
        BlockComment(usize),
        Str,
        Raw(usize),
    }
    fn utf8_len(first: u8) -> usize {
        if first < 0x80 {
            1
        } else if first >= 0xF0 {
            4
        } else if first >= 0xE0 {
            3
        } else {
            2
        }
    }
    fn is_ident(byte: u8) -> bool {
        byte.is_ascii_alphanumeric() || byte == b'_'
    }
    /// `(prefix_len, hashes)` if a raw-string opening (`r#"`, `br##"`)
    /// starts at `i`, else `None`.
    fn raw_string_at(bytes: &[u8], i: usize) -> Option<(usize, usize)> {
        if i > 0 && is_ident(bytes[i - 1]) {
            return None;
        }
        let prefix = if bytes[i] == b'r' {
            1
        } else if bytes[i] == b'b' && bytes.get(i + 1) == Some(&b'r') {
            2
        } else {
            return None;
        };
        let mut j = i + prefix;
        let mut hashes = 0;
        while bytes.get(j) == Some(&b'#') {
            hashes += 1;
            j += 1;
        }
        (bytes.get(j) == Some(&b'"')).then_some((prefix, hashes))
    }
    /// Index just past the closing `'` if a char literal starts at `i`
    /// (which indexes the opening `'`), else `None` (a lifetime).
    fn char_literal_end(bytes: &[u8], i: usize) -> Option<usize> {
        let first = *bytes.get(i + 1)?;
        if first == b'\n' {
            return None;
        }
        if first == b'\\' {
            let mut j = i + 2;
            match bytes.get(j) {
                Some(b'u') if bytes.get(j + 1) == Some(&b'{') => {
                    j += 2;
                    while matches!(bytes.get(j), Some(b) if *b != b'}') {
                        j += 1;
                    }
                    j += 1;
                }
                Some(b'x') => {
                    j += 1;
                    for _ in 0..2 {
                        if bytes.get(j).is_some_and(|b| b.is_ascii_hexdigit()) {
                            j += 1;
                        }
                    }
                }
                Some(_) => j += 1,
                None => return None,
            }
            (bytes.get(j) == Some(&b'\'')).then_some(j + 1)
        } else {
            let j = i + 1 + utf8_len(first);
            (bytes.get(j) == Some(&b'\'')).then_some(j + 1)
        }
    }

    let bytes = text.as_bytes();
    let mut lex = Lex::Normal;
    let mut deltas: Vec<i64> = vec![0];
    let mut i = 0;
    while i < bytes.len() {
        let byte = bytes[i];
        let next = bytes.get(i + 1).copied();
        match lex {
            Lex::Normal => {
                if byte == b'\n' {
                    deltas.push(0);
                    i += 1;
                } else if byte == b'/' && next == Some(b'/') {
                    lex = Lex::LineComment;
                    i += 2;
                } else if byte == b'/' && next == Some(b'*') {
                    lex = Lex::BlockComment(1);
                    i += 2;
                } else if let Some((prefix, hashes)) = raw_string_at(bytes, i) {
                    lex = Lex::Raw(hashes);
                    i += prefix + hashes + 1;
                } else if byte == b'"' {
                    lex = Lex::Str;
                    i += 1;
                } else if byte == b'\'' {
                    // Char literal (consume whole) or lifetime (skip quote).
                    i = char_literal_end(bytes, i).unwrap_or(i + 1);
                } else {
                    if byte == b'{' {
                        *deltas.last_mut().expect("delta") += 1;
                    } else if byte == b'}' {
                        *deltas.last_mut().expect("delta") -= 1;
                    }
                    i += 1;
                }
            }
            Lex::LineComment => {
                if byte == b'\n' {
                    lex = Lex::Normal;
                    deltas.push(0);
                }
                i += 1;
            }
            Lex::BlockComment(depth) => {
                if byte == b'/' && next == Some(b'*') {
                    lex = Lex::BlockComment(depth + 1);
                    i += 2;
                } else if byte == b'*' && next == Some(b'/') {
                    lex = if depth == 1 {
                        Lex::Normal
                    } else {
                        Lex::BlockComment(depth - 1)
                    };
                    i += 2;
                } else {
                    if byte == b'\n' {
                        deltas.push(0);
                    }
                    i += 1;
                }
            }
            Lex::Str => match byte {
                b'\\' => {
                    if next == Some(b'\n') {
                        deltas.push(0);
                    }
                    i += 2;
                }
                b'"' => {
                    lex = Lex::Normal;
                    i += 1;
                }
                b'\n' => {
                    deltas.push(0);
                    i += 1;
                }
                _ => i += 1,
            },
            Lex::Raw(hashes) => {
                if byte == b'"' && (0..hashes).all(|k| bytes.get(i + 1 + k) == Some(&b'#')) {
                    lex = Lex::Normal;
                    i += 1 + hashes;
                } else {
                    if byte == b'\n' {
                        deltas.push(0);
                    }
                    i += 1;
                }
            }
        }
    }
    // One entry per line, exactly like `text.lines()`: the vector starts
    // with one entry and gains one per newline, so drop the trailing entry
    // that a final newline (or empty text) leaves behind.
    if text.is_empty() || text.ends_with('\n') {
        deltas.pop();
    }
    deltas
}

/// Returns `text` with every `#[cfg(test)]` region removed.
///
/// This is what keeps test-only fixtures (probes spawning processes,
/// printing, …) out of production ratchets. A `#[cfg(test)]` attribute line
/// preceding `mod tests` skips from the `mod tests` line until its matching
/// closing brace, and an item-level `#[cfg(test)]` (a `fn`, possibly with
/// the item starting on the attribute line) skips that one item the same
/// way.
///
/// # Panics
///
/// Panics when a skipped region never balances before EOF, or when a
/// trailing `#[cfg(test)]` attribute has no item: a silent overskip could
/// hide production code, so the failure is loud instead.
pub fn strip_cfg_test_regions(text: &str) -> String {
    strip_cfg_test_regions_with_deltas(text).0
}

/// [`strip_cfg_test_regions`], also returning the brace delta of every kept
/// line (indexed like `kept.lines()`), so a caller that needs per-line depths
/// does not have to lex the kept text a second time. The deltas are lexed from
/// the original text and carried over for kept lines: they describe each line
/// as it lexes in its original context, even where removing a skipped region
/// would change how the kept text lexes on its own.
///
/// # Panics
///
/// Same as [`strip_cfg_test_regions`].
pub(crate) fn strip_cfg_test_regions_with_deltas(text: &str) -> (String, Vec<i64>) {
    let deltas = line_brace_deltas(text);
    let mut kept = String::with_capacity(text.len());
    let mut kept_deltas: Vec<i64> = Vec::with_capacity(deltas.len());
    // One scratch buffer per file for the whitespace-compacted attribute
    // spelling, instead of one allocation per line.
    let mut scratch = String::new();
    let mut depth: i64 = 0;
    // Depth to return to for the region currently being skipped.
    let mut skip_until: Option<i64> = None;
    // 1-based line where the current skipped region started (for the
    // unbalanced-region failure below).
    let mut skip_start_line: usize = 0;
    let mut pending_test_attr = false;
    for (index, line) in text.lines().enumerate() {
        let delta = deltas.get(index).copied().unwrap_or(0);
        let trimmed = line.trim();
        if let Some(until) = skip_until {
            depth += delta;
            if depth <= until {
                skip_until = None;
            }
            continue;
        }
        if pending_test_attr && (trimmed.is_empty() || trimmed.starts_with("//")) {
            continue;
        }
        // Normalize whitespace away before matching, so spellings like
        // `#[ cfg ( test ) ]` match too, and allow a trailing comment
        // after the attribute (`#[cfg(test)] // fixture probe`) — the
        // item then starts on the next line, as with a bare attribute.
        // Only attribute-shaped lines can match, so every other line skips
        // the compaction; when a line needs it, the shared scratch buffer is
        // reused and a line without whitespace is borrowed as-is. (`#` rather
        // than `#[` so the split spelling `# [cfg(test)]` still matches.)
        let compact: &str = if pending_test_attr || trimmed.starts_with('#') {
            if trimmed.chars().any(char::is_whitespace) {
                scratch.clear();
                scratch.extend(trimmed.chars().filter(|c| !c.is_whitespace()));
                &scratch
            } else {
                trimmed
            }
        } else {
            ""
        };
        if pending_test_attr && compact.starts_with("#[") {
            // Stacked attributes belong to the same item: `#[cfg(test)]`
            // followed by `#[must_use]` (or another cfg) must keep
            // waiting for the real item, not treat the attribute as one.
            continue;
        }
        if let Some(rest) = compact
            .strip_prefix("#[cfg(test)]")
            .or_else(|| compact.strip_prefix("#[cfg(all(test"))
        {
            if rest.is_empty()
                || rest.starts_with("//")
                || rest.starts_with(',')
                || rest.starts_with(')')
            {
                pending_test_attr = true;
                continue;
            }
            // The item starts on the attribute line itself.
            let before = depth;
            depth += delta;
            if depth > before {
                skip_until = Some(before);
                skip_start_line = index + 1;
            }
            continue;
        }
        if pending_test_attr {
            // First real line after the attribute: `mod tests` or a
            // `#[cfg(test)]` item — skip it (and its body) entirely.
            pending_test_attr = false;
            let before = depth;
            depth += delta;
            if depth > before {
                skip_until = Some(before);
                skip_start_line = index + 1;
            }
            continue;
        }
        depth += delta;
        kept.push_str(line);
        kept.push('\n');
        kept_deltas.push(delta);
    }
    assert!(
        skip_until.is_none(),
        "#[cfg(test)] region starting at line {skip_start_line} never balances \
         before EOF (depth {depth}); refusing to guess where it ends"
    );
    assert!(
        !pending_test_attr,
        "#[cfg(test)] attribute at end of file has no item to skip"
    );
    (kept, kept_deltas)
}

#[cfg(test)]
mod tests {
    use super::{line_brace_deltas, strip_cfg_test_regions, strip_cfg_test_regions_with_deltas};

    #[test]
    fn cfg_test_region_stripping_hides_test_probes_only() {
        let source = "fn prod() { Command::new(\"x\"); }\n\
#[cfg(test)]\n\
mod tests {\n\
    fn probe() { Command::new(\"powershell.exe\"); }\n\
}\n\
#[cfg(test)]\n\
fn helper() { Command::new(\"y\"); }\n\
fn after() {}\n";
        let stripped = strip_cfg_test_regions(source);
        assert!(stripped.contains("fn prod()"), "{stripped}");
        assert!(stripped.contains("fn after()"), "{stripped}");
        assert!(!stripped.contains("powershell.exe"), "{stripped}");
        assert!(!stripped.contains("mod tests"), "{stripped}");
        assert!(!stripped.contains("fn probe"), "{stripped}");
        assert!(!stripped.contains("fn helper"), "{stripped}");

        // A trailing comment after the attribute, and whitespace inside the
        // attribute brackets, must not break detection: the item on the
        // next line is still test-only.
        let commented = "fn prod() {}\n\
            #[cfg(test)] // fixture probe below\n\
            mod tests {\n\
                fn probe() { Command::new(\"powershell.exe\"); }\n\
            }\n\
            #[ cfg ( test ) ]\n\
            fn spaced_helper() { Command::new(\"y\"); }\n\
            fn after() {}\n";
        let stripped = strip_cfg_test_regions(commented);
        assert!(stripped.contains("fn prod()"), "{stripped}");
        assert!(stripped.contains("fn after()"), "{stripped}");
        assert!(!stripped.contains("powershell.exe"), "{stripped}");
        assert!(!stripped.contains("mod tests"), "{stripped}");
        assert!(!stripped.contains("fn probe"), "{stripped}");
        assert!(!stripped.contains("spaced_helper"), "{stripped}");

        // Stacked attributes on the same item (`#[cfg(test)]` then
        // `#[must_use]`) and `#[cfg(all(test, ...))]` are test-only too: the
        // attribute in between must not end the wait, and `all(test, ..)`
        // implies test.
        let stacked = "fn prod() {}\n\
            #[cfg(test)]\n\
            #[must_use]\n\
            fn stacked_helper() -> usize { 1 }\n\
            #[cfg(all(test, windows))]\n\
            fn all_helper() { Command::new(\"powershell.exe\"); }\n\
            fn after() {}\n";
        let stripped = strip_cfg_test_regions(stacked);
        assert!(stripped.contains("fn prod()"), "{stripped}");
        assert!(stripped.contains("fn after()"), "{stripped}");
        assert!(!stripped.contains("stacked_helper"), "{stripped}");
        assert!(!stripped.contains("all_helper"), "{stripped}");
        assert!(!stripped.contains("powershell.exe"), "{stripped}");

        // Braces inside strings, char literals, raw strings, and comments
        // must not skew the depth: production code after the test module
        // stays visible to the ratchets.
        let braced = r##"fn prod() { windows_sys::before(); }
#[cfg(test)]
mod tests {
    fn probe() { let s = "{"; let c = '}'; let r = r#"{"#; let sl = "g//{"; /* } */ Command::new("powershell.exe"); }
}
fn after() { windows_sys::after(); }
"##;
        let (stripped, kept_deltas) = strip_cfg_test_regions_with_deltas(braced);
        assert!(stripped.contains("windows_sys::before"), "{stripped}");
        assert!(
            stripped.contains("windows_sys::after"),
            "production code after the test module must not be skipped: {stripped}"
        );
        assert!(!stripped.contains("powershell.exe"), "{stripped}");
        assert_eq!(
            kept_deltas,
            line_brace_deltas(&stripped),
            "the deltas carried over for kept lines must match lexing the kept text"
        );
    }

    #[test]
    #[should_panic(expected = "never balances")]
    fn cfg_test_region_stripping_fails_loudly_when_unbalanced() {
        let _ = strip_cfg_test_regions("#[cfg(test)]\nmod tests {\n    fn probe() {\n");
    }
}
