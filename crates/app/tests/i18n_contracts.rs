//! Locale bundle contracts, ported from the former Python checkers.
//!
//! Two invariants are checked against the real files:
//!
//! 1. Every bundle under `crates/app/src/i18n/locales` stays key-for-key in
//!    sync with `en.ftl`: no missing or extra keys, no duplicates, no empty
//!    values, valid key names, and the same `{ $name }` placeholder set per
//!    key.
//! 2. Every literal key passed to `tr`, `tr_args` or `tr_error` in the Rust
//!    sources exists in `en.ftl`: a typo compiles but silently renders the
//!    key name at runtime.
//!
//! The Fluent parsing is deliberately line based (a key starts at column 0,
//! indented lines continue the value), matching the bundle format this
//! project writes. Integration-test folders are not scanned for call sites:
//! their fixtures are not shipped strings.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Locales folder relative to the workspace root.
const LOCALES: &str = "crates/app/src/i18n/locales";

fn workspace_root() -> PathBuf {
    reims_testkit::workspace_root(env!("CARGO_MANIFEST_DIR"))
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()))
}

/// Splits Fluent source into `(key, value)` entries, in file order.
///
/// Values keep their continuation lines joined with newlines, so placeholder
/// extraction sees a whole select expression. Duplicate keys stay in the
/// list; [`Bundle`] decides how to report them.
fn parse_ftl(text: &str) -> Vec<(String, String)> {
    fn flush(current: &mut Option<(String, Vec<String>)>, entries: &mut Vec<(String, String)>) {
        if let Some((key, parts)) = current.take() {
            entries.push((key, parts.join("\n")));
        }
    }
    let mut entries = Vec::new();
    let mut current: Option<(String, Vec<String>)> = None;
    for line in text.lines() {
        if line.starts_with([' ', '\t']) {
            if let Some((_, parts)) = current.as_mut() {
                parts.push(line.to_owned());
            }
            continue;
        }
        if line.trim().is_empty() {
            if let Some((_, parts)) = current.as_mut() {
                parts.push(String::new());
            }
            continue;
        }
        if line.starts_with('#') {
            flush(&mut current, &mut entries);
            continue;
        }
        let key = line
            .split_once('=')
            .map(|(key, value)| (key.trim_end(), value))
            .filter(|(key, _)| {
                !key.is_empty()
                    && key
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
            });
        if let Some((key, value)) = key {
            flush(&mut current, &mut entries);
            current = Some((key.to_owned(), vec![value.to_owned()]));
            continue;
        }
        // A stray column-0 line ends the current entry.
        flush(&mut current, &mut entries);
    }
    flush(&mut current, &mut entries);
    entries
}

/// Placeholder names in one message value: `{ $name }` and numeric `{0}`.
fn placeholders(value: &str) -> BTreeSet<String> {
    let bytes = value.as_bytes();
    let mut names = BTreeSet::new();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'{' {
            index += 1;
            continue;
        }
        let mut cursor = index + 1;
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if bytes.get(cursor) == Some(&b'$') {
            cursor += 1;
            let start = cursor;
            while cursor < bytes.len()
                && (bytes[cursor].is_ascii_alphanumeric()
                    || bytes[cursor] == b'_'
                    || bytes[cursor] == b'-')
            {
                cursor += 1;
            }
            if cursor > start {
                names.insert(value[start..cursor].to_owned());
            }
            index = cursor;
            continue;
        }
        let start = cursor;
        while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
            cursor += 1;
        }
        if cursor > start {
            let mut close = cursor;
            while close < bytes.len() && bytes[close].is_ascii_whitespace() {
                close += 1;
            }
            if bytes.get(close) == Some(&b'}') {
                names.insert(value[start..cursor].to_owned());
            }
            index = close.max(index + 1);
        } else {
            index += 1;
        }
    }
    names
}

/// Repository key convention: lowercase ASCII letters, digits and hyphens,
/// starting with a letter.
fn is_valid_key(key: &str) -> bool {
    let mut bytes = key.bytes();
    bytes.next().is_some_and(|first| first.is_ascii_lowercase())
        && bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// One parsed bundle: the first value per key plus the defects to report.
struct Bundle {
    values: BTreeMap<String, String>,
    duplicates: Vec<String>,
    empty: Vec<String>,
    invalid: Vec<String>,
}

impl Bundle {
    fn parse(text: &str) -> Self {
        let mut values = BTreeMap::new();
        let mut duplicates = BTreeSet::new();
        let mut empty = BTreeSet::new();
        for (key, value) in parse_ftl(text) {
            if values.contains_key(&key) {
                duplicates.insert(key);
                continue;
            }
            if value.trim().is_empty() {
                empty.insert(key.clone());
            }
            values.insert(key, value);
        }
        let invalid = values
            .keys()
            .filter(|key| !is_valid_key(key))
            .cloned()
            .collect();
        Self {
            values,
            duplicates: duplicates.into_iter().collect(),
            empty: empty.into_iter().collect(),
            invalid,
        }
    }

    fn placeholders(&self, key: &str) -> BTreeSet<String> {
        self.values
            .get(key)
            .map_or_else(BTreeSet::new, |value| placeholders(value))
    }
}

/// Every `.ftl` file under `directory` except `en.ftl`, with its report name
/// (relative path without the suffix, `/` separators).
fn locale_files(directory: &Path) -> Vec<(String, PathBuf)> {
    fn walk(directory: &Path, base: &Path, found: &mut Vec<(String, PathBuf)>) {
        let Ok(entries) = std::fs::read_dir(directory) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, base, found);
            } else if path.extension().is_some_and(|ext| ext == "ftl")
                && path.file_name().is_some_and(|name| name != "en.ftl")
            {
                let name = path
                    .strip_prefix(base)
                    .unwrap_or(&path)
                    .with_extension("")
                    .to_string_lossy()
                    .replace('\\', "/");
                found.push((name, path));
            }
        }
    }
    let mut found = Vec::new();
    walk(directory, directory, &mut found);
    found.sort();
    found
}

#[test]
fn locale_bundles_stay_in_sync_with_english() {
    let directory = workspace_root().join(LOCALES);
    let source = Bundle::parse(&read(&directory.join("en.ftl")));
    let locales = locale_files(&directory);
    assert!(!locales.is_empty(), "no locale bundles besides en.ftl");

    let mut problems = Vec::new();
    for defect in &source.duplicates {
        problems.push(format!("en.ftl: duplicate key {defect}"));
    }
    for defect in &source.empty {
        problems.push(format!("en.ftl: empty value {defect}"));
    }
    for defect in &source.invalid {
        problems.push(format!("en.ftl: invalid key name {defect}"));
    }
    for (name, path) in &locales {
        let locale = Bundle::parse(&read(path));
        for key in source
            .values
            .keys()
            .filter(|key| !locale.values.contains_key(*key))
        {
            problems.push(format!("{name}: missing {key}"));
        }
        for key in locale
            .values
            .keys()
            .filter(|key| !source.values.contains_key(*key))
        {
            problems.push(format!("{name}: extra {key}"));
        }
        for key in &locale.duplicates {
            problems.push(format!("{name}: duplicate key {key}"));
        }
        for key in &locale.empty {
            problems.push(format!("{name}: empty value {key}"));
        }
        for key in &locale.invalid {
            problems.push(format!("{name}: invalid key name {key}"));
        }
        for key in source
            .values
            .keys()
            .filter(|key| locale.values.contains_key(*key))
        {
            let expected = source.placeholders(key);
            let actual = locale.placeholders(key);
            if expected != actual {
                problems.push(format!(
                    "{name}: placeholder mismatch for {key}: expected {expected:?}, actual {actual:?}"
                ));
            }
        }
    }
    assert!(
        problems.is_empty(),
        "locale bundles drifted from en.ftl:\n{}",
        problems.join("\n")
    );
}

/// Literal keys passed to the translator in one source text.
///
/// Comment lines are skipped; a key built from a variable or a macro is not a
/// literal and stays out.
fn literal_keys(text: &str) -> Vec<(usize, String)> {
    let mut keys = Vec::new();
    for (index, line) in text.lines().enumerate() {
        if line.trim_start().starts_with("//") {
            continue;
        }
        let mut from = 0;
        while let Some(found) = line[from..].find(".tr") {
            let at = from + found;
            from = at + 3;
            let after = &line[from..];
            let after = after
                .strip_prefix("_args")
                .or_else(|| after.strip_prefix("_error"))
                .unwrap_or(after);
            let after = after.trim_start();
            let Some(after) = after.strip_prefix('(') else {
                continue;
            };
            let after = after.trim_start();
            let Some(after) = after.strip_prefix('"') else {
                continue;
            };
            let mut raw = String::new();
            let mut chars = after.char_indices();
            while let Some((_, character)) = chars.next() {
                match character {
                    '\\' => {
                        raw.push('\\');
                        if let Some((_, escaped)) = chars.next() {
                            raw.push(escaped);
                        }
                    }
                    '"' => break,
                    other => raw.push(other),
                }
            }
            keys.push((index + 1, raw.replace("\\\"", "\"")));
        }
    }
    keys
}

/// Every Rust file under `crates`, with its `/`-separated relative path.
fn rust_sources(root: &Path) -> Vec<(String, PathBuf)> {
    fn walk(directory: &Path, root: &Path, found: &mut Vec<(String, PathBuf)>) {
        let Ok(entries) = std::fs::read_dir(directory) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, root, found);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                let rel = path
                    .strip_prefix(root)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .replace('\\', "/");
                found.push((rel, path));
            }
        }
    }
    let mut found = Vec::new();
    walk(&root.join("crates"), root, &mut found);
    found.sort();
    found
}

#[test]
fn literal_translation_keys_exist_in_english() {
    let root = workspace_root();
    let known = Bundle::parse(&read(&root.join(LOCALES).join("en.ftl"))).values;
    let mut missing = Vec::new();
    for (rel, path) in rust_sources(&root) {
        // Integration-test fixtures are not shipped strings.
        if rel.contains("/tests/") || rel.ends_with("tests.rs") {
            continue;
        }
        for (line, key) in literal_keys(&read(&path)) {
            if !known.contains_key(&key) {
                missing.push(format!("{rel}:{line}: {key}"));
            }
        }
    }
    assert!(
        missing.is_empty(),
        "message keys used in code but missing from en.ftl:\n{}",
        missing.join("\n")
    );
}

#[cfg(test)]
mod tests {
    use super::{literal_keys, parse_ftl, placeholders};

    #[test]
    fn ftl_parser_keeps_continuations_and_drops_comments() {
        let entries = parse_ftl("# comment\nkey = one\n  continued\n\nother = two\n");
        assert_eq!(
            entries,
            vec![
                (String::from("key"), String::from(" one\n  continued\n")),
                (String::from("other"), String::from(" two")),
            ]
        );
    }

    #[test]
    fn placeholders_read_variables_and_numbers() {
        // `{ count }` without `$` is not a Fluent variable placeable and is
        // ignored, exactly like the Python checker did.
        assert_eq!(
            placeholders("Hi { $name }, you have { count } and {0}"),
            ["0", "name"].into_iter().map(str::to_owned).collect()
        );
        assert!(placeholders("no placeables here").is_empty());
    }

    #[test]
    fn literal_keys_reads_tr_calls_and_skips_dynamic_ones() {
        let sample = ".tr(\"a-key\") .tr_args(\"b-key\", &args) .tr_error(\"c-key\", e) .tr(key)";
        let keys: Vec<String> = literal_keys(sample)
            .into_iter()
            .map(|(_, key)| key)
            .collect();
        assert_eq!(keys, ["a-key", "b-key", "c-key"]);
        assert!(literal_keys("// .tr(\"commented\")").is_empty());
    }
}
