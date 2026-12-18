//! Nextest JUnit report summary.
//!
//! A tiny XML reader covers what JUnit reports use (elements, attributes,
//! entities, self-closing tags, comments, CDATA). `xtask` has no
//! third-party dependencies and the report only needs a handful of
//! attributes, so a full XML stack would be overkill.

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
    let Ok(root) = parse(&text) else {
        return Ok((None, JunitStatus::Malformed));
    };
    let mut tests = 0i64;
    let mut failures = 0i64;
    let mut errors = 0i64;
    let mut skipped = 0i64;
    let mut seconds = 0.0f64;
    let mut failed_tests = Vec::new();
    for suite in root.descendants("testsuite") {
        tests += int_attribute(suite, "tests")?;
        failures += int_attribute(suite, "failures")?;
        errors += int_attribute(suite, "errors")?;
        skipped += int_attribute(suite, "skipped")?;
        for case in suite.descendants("testcase") {
            seconds += float_attribute(case, "time")?;
            if case.child("failure").is_some() || case.child("error").is_some() {
                let classname = case.attribute("classname").unwrap_or("");
                let name = case.attribute("name").unwrap_or("?");
                if classname.is_empty() {
                    failed_tests.push(name.to_owned());
                } else {
                    failed_tests.push(format!("{classname}.{name}"));
                }
            }
        }
    }
    Ok((
        Some(TestSummary {
            tests,
            failures,
            errors,
            skipped,
            time_seconds: round_milliseconds(seconds),
            failed_tests,
        }),
        JunitStatus::Parsed,
    ))
}

/// Python's `int(attribute or 0)`: empty and missing attributes are zero.
fn int_attribute(element: &Element, name: &str) -> Result<i64, String> {
    match element.attribute(name) {
        None | Some("") => Ok(0),
        Some(raw) => parse_python_int(raw)
            .ok_or_else(|| format!("invalid integer in JUnit attribute {name}={raw:?}")),
    }
}

/// Python's `float(attribute or 0)`.
fn float_attribute(element: &Element, name: &str) -> Result<f64, String> {
    match element.attribute(name) {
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

/// One parsed XML element (text is irrelevant to the JUnit summary).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Element {
    name: String,
    attributes: Vec<(String, String)>,
    children: Vec<Element>,
}

impl Element {
    fn attribute(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    fn child(&self, name: &str) -> Option<&Self> {
        self.children.iter().find(|child| child.name == name)
    }

    /// Every descendant (including `self`) named `name`, in document order.
    fn descendants<'a>(&'a self, name: &str) -> Vec<&'a Self> {
        let mut found = Vec::new();
        if self.name == name {
            found.push(self);
        }
        for child in &self.children {
            found.extend(child.descendants(name));
        }
        found
    }
}

/// Parses one XML document into its root element.
fn parse(text: &str) -> Result<Element, String> {
    let mut stack: Vec<Element> = Vec::new();
    let mut root: Option<Element> = None;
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
                ));
            }
            match stack.last_mut() {
                Some(parent) => parent.children.push(element),
                None => root = Some(element),
            }
            position = next;
        } else {
            let (name, mut next) = parse_name(text, position + 1)?;
            let mut attributes: Vec<(String, String)> = Vec::new();
            loop {
                skip_whitespace(text, &mut next);
                let rest = &text[next..];
                if rest.starts_with("/>") {
                    let element = Element {
                        name,
                        attributes,
                        children: Vec::new(),
                    };
                    match stack.last_mut() {
                        Some(parent) => parent.children.push(element),
                        None => root = Some(element),
                    }
                    next += 2;
                    break;
                }
                if rest.starts_with('>') {
                    stack.push(Element {
                        name,
                        attributes,
                        children: Vec::new(),
                    });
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
                    return Err(format!("attribute {attribute} is not quoted"));
                }
                next += 1;
                let end = text[next..]
                    .find(quote as char)
                    .ok_or("unterminated attribute value")?
                    + next;
                let value = unescape(&text[next..end])?;
                if attributes.iter().any(|(key, _)| key == &attribute) {
                    return Err(format!("duplicate attribute {attribute}"));
                }
                attributes.push((attribute, value));
                next = end + 1;
            }
            position = next;
        }
    }
    if !stack.is_empty() {
        return Err(format!(
            "unclosed element <{}>",
            stack[stack.len() - 1].name
        ));
    }
    root.ok_or_else(|| "no root element".to_owned())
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
    use super::{Element, JunitStatus, parse, parse_python_int, summarize};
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
    fn parses_elements_attributes_and_entities() {
        let root = parse("<a x=\"1 &amp; 2\"><b/><b y='&lt;'/></a>").expect("xml");
        assert_eq!(root.name, "a");
        assert_eq!(root.attribute("x"), Some("1 & 2"));
        assert_eq!(root.children.len(), 2);
        assert_eq!(root.children[1].attribute("y"), Some("<"));
        assert!(parse("<a><b></a>").is_err());
        assert!(parse("<a>").is_err());
        assert!(parse("").is_err());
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

    #[test]
    fn element_lookup_is_by_exact_name() {
        let element = Element {
            name: "a".to_owned(),
            attributes: Vec::new(),
            children: Vec::new(),
        };
        assert_eq!(element.descendants("a").len(), 1);
        assert!(element.descendants("b").is_empty());
    }
}
