//! Tiny JSON reader/writer for the build report.
//!
//! `xtask` has no third-party dependencies, so the fragment parser and the
//! report serializer live here. The writer reproduces Python's
//! `json.dump(payload, indent=2)`: insertion-ordered objects, two-space
//! indentation and `ensure_ascii` string escaping. That keeps the reports
//! byte-identical with the Python script the port replaced.

use std::fmt::Write as _;

/// A JSON value; objects keep their insertion order.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// `null`
    Null,
    /// `true` / `false`
    Bool(bool),
    /// An integer.
    Int(i64),
    /// A floating-point number.
    Float(f64),
    /// A string.
    String(String),
    /// An array.
    Array(Vec<Value>),
    /// An object, in insertion order.
    Object(Vec<(String, Value)>),
}

impl Value {
    /// Builds an object from ordered entries.
    #[must_use]
    pub fn object(entries: Vec<(&str, Value)>) -> Self {
        Self::Object(
            entries
                .into_iter()
                .map(|(key, value)| (key.to_owned(), value))
                .collect(),
        )
    }

    /// A string value.
    #[must_use]
    pub fn string(text: impl Into<String>) -> Self {
        Self::String(text.into())
    }

    /// The value for `key` when this is an object.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&Self> {
        match self {
            Self::Object(entries) => entries
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value),
            _ => None,
        }
    }

    /// The string inside a string value.
    #[must_use]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(text) => Some(text),
            _ => None,
        }
    }

    /// Whether this is an object.
    #[must_use]
    pub fn is_object(&self) -> bool {
        matches!(self, Self::Object(_))
    }

    /// The elements of an array.
    #[must_use]
    pub fn as_array(&self) -> Option<&[Self]> {
        match self {
            Self::Array(items) => Some(items),
            _ => None,
        }
    }
}

/// Parses one JSON document.
///
/// # Errors
///
/// Returns a message with the byte offset when the text is not valid JSON.
pub fn parse(text: &str) -> Result<Value, String> {
    let mut parser = Parser {
        bytes: text.as_bytes(),
        position: 0,
    };
    let value = parser.value()?;
    parser.skip_whitespace();
    if parser.position != parser.bytes.len() {
        return Err(format!("trailing data at byte {}", parser.position));
    }
    Ok(value)
}

struct Parser<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.position).copied()
    }

    fn bump(&mut self) -> Option<u8> {
        let byte = self.peek()?;
        self.position += 1;
        Some(byte)
    }

    fn skip_whitespace(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.position += 1;
        }
    }

    fn expect(&mut self, byte: u8) -> Result<(), String> {
        match self.bump() {
            Some(found) if found == byte => Ok(()),
            Some(found) => Err(format!(
                "expected {:?} at byte {}, found {:?}",
                byte as char,
                self.position - 1,
                found as char
            )),
            None => Err(format!("expected {:?} at end of input", byte as char)),
        }
    }

    fn value(&mut self) -> Result<Value, String> {
        self.skip_whitespace();
        match self.peek() {
            Some(b'{') => self.object(),
            Some(b'[') => self.array(),
            Some(b'"') => Ok(Value::String(self.string()?)),
            Some(b't') => {
                self.literal("true")?;
                Ok(Value::Bool(true))
            }
            Some(b'f') => {
                self.literal("false")?;
                Ok(Value::Bool(false))
            }
            Some(b'n') => {
                self.literal("null")?;
                Ok(Value::Null)
            }
            Some(b'-' | b'0'..=b'9') => self.number(),
            Some(byte) => Err(format!(
                "unexpected {:?} at byte {}",
                byte as char, self.position
            )),
            None => Err("unexpected end of input".to_owned()),
        }
    }

    fn literal(&mut self, word: &str) -> Result<(), String> {
        if self.bytes[self.position..].starts_with(word.as_bytes()) {
            self.position += word.len();
            Ok(())
        } else {
            Err(format!("invalid literal at byte {}", self.position))
        }
    }

    fn object(&mut self) -> Result<Value, String> {
        self.expect(b'{')?;
        let mut entries = Vec::new();
        self.skip_whitespace();
        if self.peek() == Some(b'}') {
            self.position += 1;
            return Ok(Value::Object(entries));
        }
        loop {
            self.skip_whitespace();
            let key = self.string()?;
            self.skip_whitespace();
            self.expect(b':')?;
            let value = self.value()?;
            entries.push((key, value));
            self.skip_whitespace();
            match self.bump() {
                Some(b',') => continue,
                Some(b'}') => return Ok(Value::Object(entries)),
                Some(found) => {
                    return Err(format!(
                        "expected ',' or '}}' at byte {}, found {:?}",
                        self.position - 1,
                        found as char
                    ));
                }
                None => return Err("unterminated object".to_owned()),
            }
        }
    }

    fn array(&mut self) -> Result<Value, String> {
        self.expect(b'[')?;
        let mut items = Vec::new();
        self.skip_whitespace();
        if self.peek() == Some(b']') {
            self.position += 1;
            return Ok(Value::Array(items));
        }
        loop {
            items.push(self.value()?);
            self.skip_whitespace();
            match self.bump() {
                Some(b',') => continue,
                Some(b']') => return Ok(Value::Array(items)),
                Some(found) => {
                    return Err(format!(
                        "expected ',' or ']' at byte {}, found {:?}",
                        self.position - 1,
                        found as char
                    ));
                }
                None => return Err("unterminated array".to_owned()),
            }
        }
    }

    fn string(&mut self) -> Result<String, String> {
        self.expect(b'"')?;
        let mut text = String::new();
        loop {
            let start = self.position;
            while let Some(byte) = self.peek() {
                if byte == b'"' || byte == b'\\' || byte < 0x20 {
                    break;
                }
                self.position += 1;
            }
            // The slice is valid UTF-8 because the input text is.
            text.push_str(
                std::str::from_utf8(&self.bytes[start..self.position]).unwrap_or_default(),
            );
            match self.bump() {
                Some(b'"') => return Ok(text),
                Some(b'\\') => {
                    let escaped = self.bump().ok_or("unterminated escape")?;
                    match escaped {
                        b'"' => text.push('"'),
                        b'\\' => text.push('\\'),
                        b'/' => text.push('/'),
                        b'b' => text.push('\u{8}'),
                        b'f' => text.push('\u{c}'),
                        b'n' => text.push('\n'),
                        b'r' => text.push('\r'),
                        b't' => text.push('\t'),
                        b'u' => {
                            let first = self.hex4()?;
                            let code = if (0xD800..=0xDBFF).contains(&first) {
                                self.expect(b'\\')?;
                                self.expect(b'u')?;
                                let second = self.hex4()?;
                                if !(0xDC00..=0xDFFF).contains(&second) {
                                    return Err("invalid surrogate pair".to_owned());
                                }
                                0x1_0000
                                    + ((u32::from(first) - 0xD800) << 10)
                                    + (u32::from(second) - 0xDC00)
                            } else {
                                u32::from(first)
                            };
                            let character = char::from_u32(code)
                                .ok_or_else(|| format!("invalid unicode escape \\u{code:04x}"))?;
                            text.push(character);
                        }
                        other => {
                            return Err(format!("invalid escape \\{}", other as char));
                        }
                    }
                }
                Some(byte) => return Err(format!("control character {byte:#04x} in string")),
                None => return Err("unterminated string".to_owned()),
            }
        }
    }

    fn hex4(&mut self) -> Result<u16, String> {
        let mut value = 0u16;
        for _ in 0..4 {
            let byte = self.bump().ok_or("truncated unicode escape")?;
            let digit = (byte as char)
                .to_digit(16)
                .ok_or_else(|| format!("invalid hex digit {:?}", byte as char))?;
            // Four hex digits always fit in u16.
            value = value * 16 + u16::try_from(digit).map_err(|_| "invalid hex digit")?;
        }
        Ok(value)
    }

    fn number(&mut self) -> Result<Value, String> {
        let start = self.position;
        if self.peek() == Some(b'-') {
            self.position += 1;
        }
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.position += 1;
        }
        let mut float = false;
        if self.peek() == Some(b'.') {
            float = true;
            self.position += 1;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.position += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            float = true;
            self.position += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.position += 1;
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.position += 1;
            }
        }
        let text = std::str::from_utf8(&self.bytes[start..self.position])
            .map_err(|_| "invalid number".to_owned())?;
        if !float && let Ok(integer) = text.parse::<i64>() {
            return Ok(Value::Int(integer));
        }
        text.parse::<f64>()
            .map(Value::Float)
            .map_err(|_| format!("invalid number {text:?}"))
    }
}

/// Serializes `value` exactly like Python's `json.dumps(value, indent=2)`
/// (plus the trailing newline the release scripts write after it).
#[must_use]
pub fn to_pretty_string(value: &Value) -> String {
    let mut text = String::new();
    write_value(&mut text, value, 0);
    text.push('\n');
    text
}

fn write_value(out: &mut String, value: &Value, depth: usize) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Int(integer) => {
            let _ = write!(out, "{integer}");
        }
        Value::Float(float) => out.push_str(&format_python_float(*float)),
        Value::String(text) => write_string(out, text),
        Value::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push_str("[\n");
            for (index, item) in items.iter().enumerate() {
                indent(out, depth + 1);
                write_value(out, item, depth + 1);
                if index + 1 < items.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            indent(out, depth);
            out.push(']');
        }
        Value::Object(entries) => {
            if entries.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push_str("{\n");
            for (index, (key, item)) in entries.iter().enumerate() {
                indent(out, depth + 1);
                write_string(out, key);
                out.push_str(": ");
                write_value(out, item, depth + 1);
                if index + 1 < entries.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            indent(out, depth);
            out.push('}');
        }
    }
}

fn indent(out: &mut String, depth: usize) {
    for _ in 0..depth {
        out.push_str("  ");
    }
}

/// Python's `json.dump` escaping (`ensure_ascii=True`).
fn write_string(out: &mut String, text: &str) {
    out.push('"');
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            character if (' '..='~').contains(&character) => out.push(character),
            character => {
                let code = u32::from(character);
                if code < 0x1_0000 {
                    let _ = write!(out, "\\u{code:04x}");
                } else {
                    let code = code - 0x1_0000;
                    let high = 0xD800 + (code >> 10);
                    let low = 0xDC00 + (code & 0x3FF);
                    let _ = write!(out, "\\u{high:04x}\\u{low:04x}");
                }
            }
        }
    }
    out.push('"');
}

/// Python's `repr` for the floats this tool emits (test durations rounded to
/// milliseconds): shortest decimal, always with a fraction or exponent.
#[must_use]
pub fn format_python_float(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_owned();
    }
    if value.is_infinite() {
        return if value.is_sign_negative() {
            "-Infinity".to_owned()
        } else {
            "Infinity".to_owned()
        };
    }
    let mut text = format!("{:.3}", value.abs());
    while text.ends_with('0') {
        text.pop();
    }
    if text.ends_with('.') {
        text.pop();
    }
    if text.is_empty() {
        text.push('0');
    }
    if !text.contains('.') {
        text.push_str(".0");
    }
    if value.is_sign_negative() {
        format!("-{text}")
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::{Value, format_python_float, parse, to_pretty_string};

    #[test]
    fn parses_objects_arrays_and_scalars() {
        let value = parse(
            r#"{"kind": "leg", "n": 3, "ok": true, "missing": null, "items": [1, 2.5, "x"]}"#,
        )
        .expect("valid json");
        assert_eq!(value.get("kind").and_then(Value::as_str), Some("leg"));
        assert_eq!(value.get("n"), Some(&Value::Int(3)));
        assert_eq!(value.get("ok"), Some(&Value::Bool(true)));
        assert_eq!(value.get("missing"), Some(&Value::Null));
        assert_eq!(
            value.get("items").and_then(Value::as_array).map(<[_]>::len),
            Some(3)
        );
        assert!(parse("{\"a\": 1} trailing").is_err());
        assert!(parse("{\"a\": }").is_err());
    }

    #[test]
    fn strings_round_trip_through_escapes() {
        let value = parse(r#""tab\there \u00e9 \ud83d\ude00 \\ \" end""#).expect("string");
        assert_eq!(value.as_str(), Some("tab\there \u{e9} \u{1F600} \\ \" end"));
    }

    #[test]
    fn writes_python_style_pretty_json() {
        let value = Value::object(vec![
            ("kind", Value::string("leg")),
            ("legs", Value::Array(vec![])),
            (
                "run",
                Value::object(vec![("id", Value::Int(7)), ("url", Value::string(""))]),
            ),
            ("previous_tag", Value::Null),
        ]);
        assert_eq!(
            to_pretty_string(&value),
            "{\n  \"kind\": \"leg\",\n  \"legs\": [],\n  \"run\": {\n    \"id\": 7,\n    \"url\": \"\"\n  },\n  \"previous_tag\": null\n}\n"
        );
    }

    #[test]
    fn escapes_like_python_ensure_ascii() {
        let value = Value::String("caf\u{e9} \u{1F600} \u{7f} \"q\"".to_owned());
        assert_eq!(
            to_pretty_string(&value),
            "\"caf\\u00e9 \\ud83d\\ude00 \\u007f \\\"q\\\"\"\n"
        );
    }

    #[test]
    fn floats_use_python_repr() {
        assert_eq!(format_python_float(0.3), "0.3");
        assert_eq!(format_python_float(1.0), "1.0");
        assert_eq!(format_python_float(0.0), "0.0");
        assert_eq!(format_python_float(-0.0), "-0.0");
        assert_eq!(format_python_float(1234.5), "1234.5");
    }
}
