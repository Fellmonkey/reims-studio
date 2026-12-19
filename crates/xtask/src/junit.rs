//! Nextest JUnit report summary.
//!
//! A tiny streaming XML reader covers what JUnit reports use (elements,
//! attributes, entities, self-closing tags, comments, CDATA). It keeps only
//! the stack of open element names plus the summary counters, never the
//! element tree, so a report with 100k testcases costs no more memory than
//! one with ten. `xtask` has no third-party dependencies and the report only
//! needs a handful of attributes, so a full XML stack would be overkill.

use std::path::Path;

/// Aggregated counts of one nextest JUnit report.
#[derive(Debug, Clone, PartialEq)]
pub struct TestSummary {
    /// `tests` attributes summed over every suite.
    pub tests: i64,
    /// `failures` attributes summed over every suite.
    pub failures: i64,
    /// `errors` attributes summed over every suite.
    pub errors: i64,
    /// `skipped` attributes summed over every suite.
    pub skipped: i64,
    /// Elapsed seconds summed over the testcase elements, rounded to ms.
    pub time_seconds: f64,
    /// `classname.name` of every failing or erroring testcase.
    pub failed_tests: Vec<String>,
}

/// How a JUnit file was summarized, recorded in the fragment: `parsed`,
/// `missing` (the leg died before nextest wrote it) or `malformed`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JunitStatus {
    /// The report was read and summarized.
    Parsed,
    /// The file does not exist.
    Missing,
    /// The file exists but is not readable XML.
    Malformed,
}

impl JunitStatus {
    /// The status string recorded in the fragment.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Parsed => "parsed",
            Self::Missing => "missing",
            Self::Malformed => "malformed",
        }
    }
}

/// Summarizes `path`.
///
/// # Errors
///
/// Returns a message when a numeric JUnit attribute is not a valid number
/// (the Python script failed the same way with a `ValueError`).
pub fn summarize(path: &Path) -> Result<(Option<TestSummary>, JunitStatus), String> {
    if !path.is_file() {
        return Ok((None, JunitStatus::Missing));
    }
    let Ok(text) = std::fs::read_to_string(path) else {
        return Ok((None, JunitStatus::Malformed));
    };
    match scan(&text) {
        Ok(summary) => Ok((Some(summary), JunitStatus::Parsed)),
        Err(ScanError::Malformed) => Ok((None, JunitStatus::Malformed)),
        Err(ScanError::Attribute(message)) => Err(message),
    }
}

/// Why a JUnit document could not be summarized.
enum ScanError {
    /// The file is not well-formed XML.
    Malformed,
    /// A numeric attribute did not parse (the Python script raised too).
    Attribute(String),
}

impl From<String> for ScanError {
    fn from(_: String) -> Self {
        Self::Malformed
    }
}

impl From<&str> for ScanError {
    fn from(_: &str) -> Self {
        Self::Malformed
    }
}

/// Counts accumulated from one open `testsuite` element.
#[derive(Default)]
struct SuiteCounts {
    tests: i64,
    failures: i64,
    errors: i64,
    skipped: i64,
}

/// Summary state of one open `testcase` element.
struct CaseState {
    classname: String,
    name: String,
    time: f64,
    failed: bool,
}

/// What the summary needs to remember about one open element.
enum OpenKind {
    Other,
    Suite(SuiteCounts),
    Case(CaseState),
}

/// One element on the open-element stack: its name for closing-tag checks
/// and the counters it is accumulating. Children are never kept.
struct OpenElement {
    name: String,
    kind: OpenKind,
}

/// One streaming pass over the XML tokens: validates nesting and folds the
/// JUnit attributes into a [`TestSummary`] without building a tree.
///
/// Numeric attribute errors are deferred until the whole document is known
/// to be well-formed, matching the old parse-then-walk order (a malformed
/// file is reported as malformed even when an attribute is also invalid).
fn scan(text: &str) -> Result<TestSummary, ScanError> {
    let mut stack: Vec<OpenElement> = Vec::new();
    let mut summary = TestSummary {
        tests: 0,
        failures: 0,
        errors: 0,
        skipped: 0,
        time_seconds: 0.0,
        failed_tests: Vec::new(),
    };
    let mut attribute_error: Option<String> = None;
    let mut saw_element = false;
    let mut position = 0;
    while position < text.len() {
        if !text[position..].starts_with('<') {
            match text[position..].find('<') {
                Some(offset) => position += offset,
                None => break,
            }
            continue;
        }
        let rest = &text[position..];
        if rest.starts_with("<?") {
            position = skip_past(text, position, "?>")?;
        } else if rest.starts_with("<!--") {
            position = skip_past(text, position, "-->")?;
        } else if rest.starts_with("<![CDATA[") {
            position = skip_past(text, position, "]]>")?;
        } else if rest.starts_with("<!") {
            position = skip_past(text, position, ">")?;
        } else if rest.starts_with("</") {
            let (name, mut next) = parse_name(text, position + 2)?;
            skip_whitespace(text, &mut next);
            expect_byte(text, &mut next, b'>')?;
            let element = stack
                .pop()
                .ok_or_else(|| format!("unexpected closing tag </{name}>"))?;
            if element.name != name {
                return Err(format!(
                    "mismatched closing tag </{name}>, expected </{}>",
                    element.name
                )
                .into());
            }
            close_element(&mut stack, &mut summary, element);
            position = next;
        } else {
            let (name, mut next) = parse_name(text, position + 1)?;
            saw_element = true;
            // The old tree walk only read a testcase's attributes while
            // iterating a testsuite's descendants.
            let in_suite = stack
                .iter()
                .any(|frame| matches!(frame.kind, OpenKind::Suite(_)));
            let mut attributes: Vec<(String, String)> = Vec::new();
            loop {
                skip_whitespace(text, &mut next);
                let rest = &text[next..];
                if rest.starts_with("/>") {
                    let element = open_element(name, &attributes, in_suite, &mut attribute_error);
                    close_element(&mut stack, &mut summary, element);
                    next += 2;
                    break;
                }
                if rest.starts_with('>') {
                    let element = open_element(name, &attributes, in_suite, &mut attribute_error);
                    stack.push(element);
                    next += 1;
                    break;
                }
                let (attribute, after) = parse_name(text, next)?;
                next = after;
                skip_whitespace(text, &mut next);
                expect_byte(text, &mut next, b'=')?;
                skip_whitespace(text, &mut next);
                let quote = *text
                    .as_bytes()
                    .get(next)
                    .ok_or("unterminated attribute value")?;
                if quote != b'"' && quote != b'\'' {
                    return Err(format!("attribute {attribute} is not quoted").into());
                }
                next += 1;
                let end = text[next..]
                    .find(quote as char)
                    .ok_or("unterminated attribute value")?
                    + next;
                let value = unescape(&text[next..end])?;
                if attributes.iter().any(|(key, _)| key == &attribute) {
                    return Err(format!("duplicate attribute {attribute}").into());
                }
                attributes.push((attribute, value));
                next = end + 1;
            }
            position = next;
        }
    }
    if !stack.is_empty() {
        return Err(format!("unclosed element <{}>", stack[stack.len() - 1].name).into());
    }
    if !saw_element {
        return Err("no root element".to_owned().into());
    }
    if let Some(message) = attribute_error {
        return Err(ScanError::Attribute(message));
    }
    summary.time_seconds = round_milliseconds(summary.time_seconds);
    Ok(summary)
}

/// Folds a just-closed element into the summary. The stack already holds its
/// parent, so a `failure`/`error` here marks the enclosing `testcase` (the
/// direct-child rule of the old tree walk).
fn close_element(stack: &mut [OpenElement], summary: &mut TestSummary, element: OpenElement) {
    if (element.name == "failure" || element.name == "error")
        && let Some(OpenElement {
            kind: OpenKind::Case(case),
            ..
        }) = stack.last_mut()
    {
        case.failed = true;
    }
    match element.kind {
        OpenKind::Other => {}
        OpenKind::Suite(counts) => {
            summary.tests += counts.tests;
            summary.failures += counts.failures;
            summary.errors += counts.errors;
            summary.skipped += counts.skipped;
        }
        OpenKind::Case(case) => {
            let failed_name = case.failed.then(|| {
                if case.classname.is_empty() {
                    case.name.clone()
                } else {
                    format!("{}.{}", case.classname, case.name)
                }
            });
            // A case belongs to every enclosing suite, so nested suites
            // count it once each, like the old per-suite descendant walk.
            for frame in stack.iter() {
                if matches!(frame.kind, OpenKind::Suite(_)) {
                    summary.time_seconds += case.time;
                    if let Some(name) = &failed_name {
                        summary.failed_tests.push(name.clone());
                    }
                }
            }
        }
    }
}

/// Builds the open-element state for a start tag, recording the first
/// numeric attribute error instead of failing the scan.
fn open_element(
    name: String,
    attributes: &[(String, String)],
    in_suite: bool,
    attribute_error: &mut Option<String>,
) -> OpenElement {
    let kind = match name.as_str() {
        "testsuite" => OpenKind::Suite(SuiteCounts {
            tests: record(int_attribute(attributes, "tests"), 0, attribute_error),
            failures: record(int_attribute(attributes, "failures"), 0, attribute_error),
            errors: record(int_attribute(attributes, "errors"), 0, attribute_error),
            skipped: record(int_attribute(attributes, "skipped"), 0, attribute_error),
        }),
        "testcase" => OpenKind::Case(CaseState {
            classname: attribute(attributes, "classname").unwrap_or("").to_owned(),
            name: attribute(attributes, "name").unwrap_or("?").to_owned(),
            time: if in_suite {
                record(float_attribute(attributes, "time"), 0.0, attribute_error)
            } else {
                0.0
            },
            failed: false,
        }),
        _ => OpenKind::Other,
    };
    OpenElement { name, kind }
}

/// Keeps the first error and substitutes `fallback`, so the scan can finish
/// validating the document before the error is reported.
fn record<T>(result: Result<T, String>, fallback: T, slot: &mut Option<String>) -> T {
    match result {
        Ok(value) => value,
        Err(message) => {
            if slot.is_none() {
                *slot = Some(message);
            }
            fallback
        }
    }
}

/// The first value of attribute `name`.
fn attribute<'a>(attributes: &'a [(String, String)], name: &str) -> Option<&'a str> {
    attributes
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

/// Python's `int(attribute or 0)`: empty and missing attributes are zero.
fn int_attribute(attributes: &[(String, String)], name: &str) -> Result<i64, String> {
    match attribute(attributes, name) {
        None | Some("") => Ok(0),
        Some(raw) => parse_python_int(raw)
            .ok_or_else(|| format!("invalid integer in JUnit attribute {name}={raw:?}")),
    }
}

/// Python's `float(attribute or 0)`.
fn float_attribute(attributes: &[(String, String)], name: &str) -> Result<f64, String> {
    match attribute(attributes, name) {
        None | Some("") => Ok(0.0),
        Some(raw) => raw
            .trim()
            .parse::<f64>()
            .map_err(|_| format!("invalid float in JUnit attribute {name}={raw:?}")),
    }
}

/// Python's `int(text)`: surrounding whitespace, a sign and underscores
/// between digits are accepted.
fn parse_python_int(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    let (negative, digits) = match trimmed.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, trimmed.strip_prefix('+').unwrap_or(trimmed)),
    };
    if digits.is_empty() {
        return None;
    }
    let mut cleaned = String::with_capacity(digits.len());
    let mut previous_underscore = true;
    for character in digits.chars() {
        if character == '_' {
            if previous_underscore {
                return None;
            }
            previous_underscore = true;
        } else if character.is_ascii_digit() {
            cleaned.push(character);
            previous_underscore = false;
        } else {
            return None;
        }
    }
    if previous_underscore {
        return None;
    }
    let magnitude = cleaned.parse::<i128>().ok()?;
    let signed = if negative { -magnitude } else { magnitude };
    i64::try_from(signed).ok()
}

/// Python's `round(value, 3)`: the nearest float to the 3-decimal rounding.
fn round_milliseconds(value: f64) -> f64 {
    format!("{value:.3}").parse::<f64>().unwrap_or(value)
}

fn skip_past(text: &str, from: usize, needle: &str) -> Result<usize, String> {
    text[from..]
        .find(needle)
        .map(|offset| from + offset + needle.len())
        .ok_or_else(|| format!("missing {needle:?}"))
}

fn skip_whitespace(text: &str, position: &mut usize) {
    while text
        .as_bytes()
        .get(*position)
        .is_some_and(|byte| byte.is_ascii_whitespace())
    {
        *position += 1;
    }
}

fn expect_byte(text: &str, position: &mut usize, expected: u8) -> Result<(), String> {
    if text.as_bytes().get(*position) == Some(&expected) {
        *position += 1;
        Ok(())
    } else {
        Err(format!(
            "expected {:?} at byte {}",
            expected as char, *position
        ))
    }
}

fn parse_name(text: &str, from: usize) -> Result<(String, usize), String> {
    let bytes = text.as_bytes();
    let mut position = from;
    while let Some(byte) = bytes.get(position) {
        if byte.is_ascii_whitespace() || matches!(*byte, b'/' | b'>' | b'=' | b'<' | b'"' | b'\'') {
            break;
        }
        position += 1;
    }
    if position == from {
        return Err(format!(
            "expected an element or attribute name at byte {from}"
        ));
    }
    Ok((text[from..position].to_owned(), position))
}

/// Expands the five XML entities plus numeric character references.
fn unescape(raw: &str) -> Result<String, String> {
    let mut text = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(ampersand) = rest.find('&') {
        text.push_str(&rest[..ampersand]);
        let after = &rest[ampersand + 1..];
        let semicolon = after.find(';').ok_or("unterminated entity reference")?;
        let entity = &after[..semicolon];
        let character = match entity {
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            "apos" => '\'',
            _ => {
                let code = if let Some(hex) = entity.strip_prefix("#x") {
                    u32::from_str_radix(hex, 16).ok()
                } else if let Some(decimal) = entity.strip_prefix('#') {
                    decimal.parse::<u32>().ok()
                } else {
                    None
                };
                code.and_then(char::from_u32)
                    .ok_or_else(|| format!("unknown entity &{entity};"))?
            }
        };
        text.push(character);
        rest = &after[semicolon + 1..];
    }
    text.push_str(rest);
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::{JunitStatus, parse_python_int, summarize};
    use std::path::PathBuf;

    const JUNIT: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<testsuites>
  <testsuite name="reims-studio" tests="3" failures="1" errors="0" skipped="1" time="1.5">
    <testcase classname="gpu" name="probe_ok" time="0.1"/>
    <testcase classname="gpu" name="probe_bad" time="0.2">
      <failure message="boom">trace</failure>
    </testcase>
    <testcase classname="net" name="fetch" time="0.0"><skipped/></testcase>
  </testsuite>
</testsuites>
"#;

    fn temp_path(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("xtask-junit-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir.join("junit.xml")
    }

    #[test]
    fn parses_attributes_and_entities_and_rejects_malformed_xml() {
        let path = temp_path("entities");
        std::fs::write(
            &path,
            "<testsuites><testsuite tests=\"1\" failures=\"1\">\
             <testcase classname=\"a &amp; b\" name=\"c &lt; d\" time=\"0.5\">\
             <failure message=\"x\"/></testcase></testsuite></testsuites>",
        )
        .expect("junit");
        let (summary, status) = summarize(&path).expect("summary");
        assert_eq!(status, JunitStatus::Parsed);
        let summary = summary.expect("tests");
        assert_eq!(summary.tests, 1);
        assert_eq!(summary.failed_tests, vec!["a & b.c < d".to_owned()]);
        for malformed in ["<a><b></a>", "<a>", "", "<a x=\"1\" x=\"2\"/>"] {
            std::fs::write(&path, malformed).expect("junit");
            let (summary, status) = summarize(&path).expect("malformed");
            assert_eq!(
                (summary, status),
                (None, JunitStatus::Malformed),
                "{malformed}"
            );
        }
        let _ = std::fs::remove_dir_all(path.parent().expect("dir"));
    }

    #[test]
    fn invalid_numeric_attributes_are_errors_not_malformed() {
        let path = temp_path("bad-number");
        std::fs::write(&path, "<testsuite tests=\"many\"/>").expect("junit");
        let error = summarize(&path).expect_err("bad number");
        assert!(error.contains("invalid integer"), "{error}");
        // A testcase outside any testsuite was never visited by the old
        // tree walk, so its attributes are not parsed either.
        std::fs::write(&path, "<testcase time=\"many\"/>").expect("junit");
        let (summary, status) = summarize(&path).expect("outside a suite");
        assert_eq!(status, JunitStatus::Parsed);
        assert!(summary.is_some());
        let _ = std::fs::remove_dir_all(path.parent().expect("dir"));
    }

    #[test]
    fn summarizes_nextest_counts_and_failed_tests() {
        let path = temp_path("summary");
        std::fs::write(&path, JUNIT).expect("junit");
        let (summary, status) = summarize(&path).expect("summary");
        assert_eq!(status, JunitStatus::Parsed);
        let summary = summary.expect("tests");
        assert_eq!(summary.tests, 3);
        assert_eq!(summary.failures, 1);
        assert_eq!(summary.skipped, 1);
        assert_eq!(summary.failed_tests, vec!["gpu.probe_bad".to_owned()]);
        assert!((summary.time_seconds - 0.3).abs() < f64::EPSILON);
        let _ = std::fs::remove_dir_all(path.parent().expect("dir"));
    }

    #[test]
    fn missing_and_malformed_reports_are_statuses_not_errors() {
        let path = temp_path("missing");
        let (summary, status) = summarize(&path).expect("missing");
        assert_eq!((summary, status), (None, JunitStatus::Missing));
        std::fs::write(&path, "<not-closed>").expect("junit");
        let (summary, status) = summarize(&path).expect("malformed");
        assert_eq!((summary, status), (None, JunitStatus::Malformed));
        let _ = std::fs::remove_dir_all(path.parent().expect("dir"));
    }

    #[test]
    fn integers_follow_python_int() {
        assert_eq!(parse_python_int(" 3 "), Some(3));
        assert_eq!(parse_python_int("+4"), Some(4));
        assert_eq!(parse_python_int("-5"), Some(-5));
        assert_eq!(parse_python_int("1_000"), Some(1000));
        assert_eq!(parse_python_int("1.5"), None);
        assert_eq!(parse_python_int(""), None);
        assert_eq!(parse_python_int("_1"), None);
    }
}
