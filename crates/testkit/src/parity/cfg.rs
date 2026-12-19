//! `#[cfg(...)]` expressions for the platform-parity scan.
//!
//! Evaluation is three-valued: an atom this scanner does not know (a feature
//! flag, `test`, a build-script `rustc-cfg`) yields `None`, which can only
//! widen availability - a divergence is never invented from an unknown.

use std::collections::BTreeSet;

/// A parsed `#[cfg(...)]` expression, evaluated three-valued: `None` means
/// "an atom this scanner does not know" (a feature flag, `test`, …), which
/// can only ever widen availability.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum CfgExpr {
    All(Vec<Self>),
    Any(Vec<Self>),
    Not(Box<Self>),
    Os(String),
    Arch(String),
    Unix,
    Unknown,
}

impl CfgExpr {
    /// `Some(true)`/`Some(false)` when every relevant atom is known,
    /// `None` when an unknown atom could still flip the answer.
    #[cfg(test)]
    pub(super) fn eval(&self, os: &str, arch: &str) -> Option<bool> {
        self.eval_with(os, arch, &BTreeSet::new())
    }

    /// [`eval`](Self::eval) with `blind` atoms (names a build script may set)
    /// treated as unknown: a platform atom a build script can redefine is no
    /// longer a definite fact.
    pub(super) fn eval_with(&self, os: &str, arch: &str, blind: &BTreeSet<String>) -> Option<bool> {
        match self {
            Self::All(items) => {
                let mut unknown = false;
                for item in items {
                    match item.eval_with(os, arch, blind) {
                        Some(false) => return Some(false),
                        None => unknown = true,
                        Some(true) => {}
                    }
                }
                (!unknown).then_some(true)
            }
            Self::Any(items) => {
                let mut unknown = false;
                for item in items {
                    match item.eval_with(os, arch, blind) {
                        Some(true) => return Some(true),
                        None => unknown = true,
                        Some(false) => {}
                    }
                }
                (!unknown).then_some(false)
            }
            Self::Not(inner) => inner.eval_with(os, arch, blind).map(|value| !value),
            Self::Os(name) => {
                (!blind.contains(name) && !blind.contains("target_os")).then(|| name == os)
            }
            Self::Arch(name) => {
                (!blind.contains(name) && !blind.contains("target_arch")).then(|| name == arch)
            }
            Self::Unix => (!blind.contains("unix") && !blind.contains("target_family"))
                .then(|| os != "windows"),
            Self::Unknown => None,
        }
    }

    /// Whether the expression mentions an OS at all.
    pub(super) fn mentions_os(&self) -> bool {
        match self {
            Self::All(items) | Self::Any(items) => items.iter().any(Self::mentions_os),
            Self::Not(inner) => inner.mentions_os(),
            Self::Os(_) | Self::Unix => true,
            Self::Arch(_) | Self::Unknown => false,
        }
    }

    /// Whether the expression mentions an architecture at all.
    pub(super) fn mentions_arch(&self) -> bool {
        match self {
            Self::All(items) | Self::Any(items) => items.iter().any(Self::mentions_arch),
            Self::Not(inner) => inner.mentions_arch(),
            Self::Arch(_) => true,
            _ => false,
        }
    }

    /// Whether the expression mentions an OS or architecture at all.
    pub(super) fn gates_on_platform(&self) -> bool {
        self.mentions_os() || self.mentions_arch()
    }
}

/// Parses the inside of `#[cfg( ... )]`.
pub(super) fn parse_cfg(text: &str) -> CfgExpr {
    struct Parser<'a> {
        text: &'a str,
        at: usize,
    }
    impl Parser<'_> {
        fn skip_ws(&mut self) {
            while self
                .text
                .as_bytes()
                .get(self.at)
                .is_some_and(u8::is_ascii_whitespace)
            {
                self.at += 1;
            }
        }

        fn eat(&mut self, word: &str) -> bool {
            self.skip_ws();
            if self.text[self.at..].starts_with(word) {
                self.at += word.len();
                true
            } else {
                false
            }
        }

        fn ident(&mut self) -> String {
            self.skip_ws();
            let start = self.at;
            while self
                .text
                .as_bytes()
                .get(self.at)
                .is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
            {
                self.at += 1;
            }
            self.text[start..self.at].to_owned()
        }

        /// An identifier or a quoted string (`target_os = "linux"`).
        fn value(&mut self) -> String {
            self.skip_ws();
            if self.text[self.at..].starts_with('"') {
                self.at += 1;
                let start = self.at;
                while self
                    .text
                    .as_bytes()
                    .get(self.at)
                    .is_some_and(|b| *b != b'"')
                {
                    self.at += 1;
                }
                let value = self.text[start..self.at].to_owned();
                self.at += usize::from(self.text[self.at..].starts_with('"'));
                value
            } else {
                self.ident()
            }
        }

        fn expr(&mut self) -> CfgExpr {
            self.skip_ws();
            for keyword in ["all", "any", "not"] {
                if self.eat(keyword) {
                    self.skip_ws();
                    if !self.eat("(") {
                        return CfgExpr::Unknown;
                    }
                    if keyword == "not" {
                        let inner = self.expr();
                        self.eat(")");
                        return CfgExpr::Not(Box::new(inner));
                    }
                    // `all()` is true and `any()` is false, and a trailing
                    // comma is legal: parse the list explicitly.
                    let mut items = Vec::new();
                    self.skip_ws();
                    if !self.eat(")") {
                        loop {
                            items.push(self.expr());
                            if !self.eat(",") {
                                break;
                            }
                            self.skip_ws();
                            if self.eat(")") {
                                break;
                            }
                        }
                        self.eat(")");
                    }
                    return if keyword == "all" {
                        CfgExpr::All(items)
                    } else {
                        CfgExpr::Any(items)
                    };
                }
            }
            let name = self.ident();
            if self.eat("=") {
                self.skip_ws();
                let value = self.value();
                return match name.as_str() {
                    "target_os" => CfgExpr::Os(value),
                    "target_arch" => CfgExpr::Arch(value),
                    _ => CfgExpr::Unknown,
                };
            }
            match name.as_str() {
                "windows" => CfgExpr::Os(String::from("windows")),
                "unix" => CfgExpr::Unix,
                _ => CfgExpr::Unknown,
            }
        }
    }
    Parser { text, at: 0 }.expr()
}

/// Splits `text` at top-level `separator` characters (outside parentheses,
/// brackets, braces and string literals).
fn split_top_level(text: &str, separator: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    let mut start = 0usize;
    for (at, ch) in text.char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            _ if ch == separator && depth == 0 => {
                parts.push(text[start..at].trim());
                start = at + ch.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(text[start..].trim());
    parts
}

/// The availability constraint of one attribute, if any.
///
/// `cfg(expr)` is `expr`. `cfg_attr(predicate, …)` applies its inner
/// attributes when the predicate holds, so its constraint is
/// `any(not(predicate), all(inner constraints))`; inner attributes that are
/// not `cfg`/`cfg_attr` (`expect`, `allow`, `derive`, …) constrain nothing.
pub(super) fn parse_attribute(text: &str) -> Option<CfgExpr> {
    let text = text.trim();
    let open = text.find('(')?;
    if !text.ends_with(')') {
        return None;
    }
    let args = &text[open + 1..text.len() - 1];
    match text[..open].trim() {
        "cfg" => Some(parse_cfg(args)),
        "cfg_attr" => {
            let mut parts = split_top_level(args, ',');
            if parts.is_empty() {
                return None;
            }
            let predicate = parse_cfg(parts.remove(0));
            let mut inner: Vec<CfgExpr> = parts
                .iter()
                .filter_map(|part| parse_attribute(part))
                .collect();
            let combined = match inner.len() {
                0 => return None,
                1 => inner.remove(0),
                _ => CfgExpr::All(inner),
            };
            Some(CfgExpr::Any(vec![
                CfgExpr::Not(Box::new(predicate)),
                combined,
            ]))
        }
        _ => None,
    }
}

/// Resumable scan for the `]` closing a `#[…]` attribute.
///
/// A caller that grows the attribute text line by line feeds each new suffix
/// to [`scan`](Self::scan): the bracket depth and string state carry over, so
/// the whole attribute is lexed once instead of once per appended line.
#[derive(Default)]
pub(super) struct AttributeScan {
    at: usize,
    depth: usize,
    in_string: bool,
    escaped: bool,
}

impl AttributeScan {
    /// Byte offset just past the `]` closing the attribute at the start of
    /// `text`, scanning only the bytes not seen by an earlier call (brackets
    /// are balanced and string literals skipped).
    pub(super) fn scan(&mut self, text: &str) -> Option<usize> {
        let from = self.at.min(text.len());
        for (offset, ch) in text[from..].char_indices() {
            let offset = from + offset;
            // The leading `#` and `[` of the attribute open nothing.
            if offset < 2 {
                continue;
            }
            if self.in_string {
                if self.escaped {
                    self.escaped = false;
                } else if ch == '\\' {
                    self.escaped = true;
                } else if ch == '"' {
                    self.in_string = false;
                }
                continue;
            }
            match ch {
                '"' => self.in_string = true,
                '[' => self.depth += 1,
                ']' if self.depth == 0 => {
                    self.at = offset + 1;
                    return Some(offset + 1);
                }
                ']' => self.depth -= 1,
                _ => {}
            }
        }
        self.at = text.len();
        None
    }
}
