//! Checks the named regression registry required by change acceptance.
//!
//! `tests/regressions.tsv` maps every recorded regression id to the reason it
//! exists and to the concrete test that guards it. This file is a
//! line-oriented source scan (no Rust parser) with these rules:
//!
//! - ids are `local/NNN` and exactly `local/001..=local/<row count>`;
//! - every mapped name is defined as a real test (`#[test]`,
//!   `#[tokio::test]`, ...) somewhere under `crates/`, exactly once (two
//!   definitions would merge their scopes);
//! - when `REIMS_NEXTEST_LIST` is set (CI), every mapped name that is active
//!   on this host also appears in `cargo nextest list --run-ignored all`, so a
//!   test in an unreachable module cannot satisfy the registry;
//! - the whole attribute stack directly above the definition is read, so a
//!   multi-line `#[expect(...)]` cannot hide `#[ignore]` or an OS or
//!   architecture `cfg`;
//! - string and comment state is carried across lines, so text inside a
//!   multi-line string or block comment is never read as an attribute or an
//!   item;
//! - an `#[ignore]`d guard must be in [`IGNORED_TEST_ALLOWLIST`] with a reason
//!   and a workflow step that runs it;
//! - a test that guards several regressions must be in
//!   [`SHARED_GUARD_ALLOWLIST`] with a reason;
//! - an OS-gated guard must be in [`OS_SCOPED_TESTS`] with the exact set of
//!   OSes its `cfg` predicate allows and the CI legs that execute it, so a
//!   Windows-only guard is not silently green on the Linux leg;
//! - an architecture-gated guard must be in [`ARCH_SCOPED_TESTS`] with the
//!   exact set of architectures its `cfg` predicate allows and the CI legs
//!   that execute it, so an x86_64-only guard is not silently green on an ARM
//!   leg;
//! - every `fn regression_*` test has a registry row.
//!
//! Known limits of the line scan: a `cfg` on an enclosing module (rather than
//! on the test item or the file's inner attributes) is not part of the item's
//! attribute stack, and `cfg_attr` is not interpreted. Put gates directly on
//! the test and never hide `ignore`/`cfg` behind `cfg_attr`.

// Integration tests are not covered by clippy's `allow-expect-in-tests`.
#![allow(clippy::expect_used)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use reims_core::contracts::{
    EngineIndex, EngineManifest, Settings, Validate, VmConfig, load_json, load_toml, parse_json,
};

/// Columns shared by every registry row: id, reason and mapped test.
const REGISTRY_COLUMNS: usize = 3;

/// One operating system the scan evaluates `cfg` predicates against.
///
/// macOS is included even though the app tests do not run there: `cfg(unix)`
/// and `cfg(target_os = "macos")` must be classified correctly, and an
/// [`OS_SCOPED_TESTS`] entry must say which CI leg really runs the test.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Os {
    Windows,
    Linux,
    Macos,
}

impl Os {
    const ALL: [Self; 3] = [Self::Windows, Self::Linux, Self::Macos];

    fn name(self) -> &'static str {
        match self {
            Self::Windows => "windows",
            Self::Linux => "linux",
            Self::Macos => "macos",
        }
    }
}

/// One host architecture the scan evaluates `cfg` predicates against.
///
/// Both architectures are included even though the app tests run on x86_64 CI
/// legs today: `cfg(target_arch = "aarch64")` must be classified correctly,
/// and an [`ARCH_SCOPED_TESTS`] entry must say which CI legs really run the
/// test.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Arch {
    X86_64,
    Aarch64,
}

impl Arch {
    const ALL: [Self; 2] = [Self::X86_64, Self::Aarch64];

    fn name(self) -> &'static str {
        match self {
            Self::X86_64 => "x86_64",
            Self::Aarch64 => "aarch64",
        }
    }
}

struct Source {
    path: PathBuf,
    text: String,
}

fn rust_sources() -> Vec<Source> {
    let mut sources = Vec::new();
    collect_sources(
        &reims_testkit::workspace_root(env!("CARGO_MANIFEST_DIR")).join("crates"),
        &mut sources,
    );
    sources
}

fn collect_sources(dir: &Path, sources: &mut Vec<Source>) {
    let entries =
        std::fs::read_dir(dir).unwrap_or_else(|error| panic!("read {}: {error}", dir.display()));
    for entry in entries {
        let entry =
            entry.unwrap_or_else(|error| panic!("read entry of {}: {error}", dir.display()));
        let path = entry.path();
        if path.is_dir() {
            let skipped = path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| matches!(name, "target" | "node_modules"));
            if !skipped {
                collect_sources(&path, sources);
            }
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            let text = std::fs::read_to_string(&path)
                .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
            sources.push(Source { path, text });
        }
    }
}

/// Every workflow file, concatenated.
///
/// [`IGNORED_TEST_ALLOWLIST`] entries must name text that appears here, so an
/// ignored guard cannot be allowlisted without a CI step that runs it.
fn workflow_text(root: &Path) -> String {
    let directory = root.join(".github/workflows");
    let entries = std::fs::read_dir(&directory)
        .unwrap_or_else(|error| panic!("read {}: {error}", directory.display()));
    let mut text = String::new();
    for entry in entries {
        let entry =
            entry.unwrap_or_else(|error| panic!("read entry of {}: {error}", directory.display()));
        let path = entry.path();
        if path
            .extension()
            .is_some_and(|extension| matches!(extension.to_str(), Some("yml" | "yaml")))
            && path.is_file()
        {
            text.push_str(
                &std::fs::read_to_string(&path)
                    .unwrap_or_else(|error| panic!("read {}: {error}", path.display())),
            );
            text.push('\n');
        }
    }
    text
}

// ---------------------------------------------------------------------------
// `cfg` predicates
// ---------------------------------------------------------------------------

/// A parsed `cfg(...)` predicate: the subset of atoms the validator can decide.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Cfg {
    Atom(CfgAtom),
    All(Vec<Self>),
    Any(Vec<Self>),
    Not(Box<Self>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum CfgAtom {
    Test,
    Windows,
    Unix,
    TargetOs(String),
    TargetFamily(String),
    TargetArch(String),
    /// A predicate the evaluator does not know; evaluating it fails loudly.
    Unknown(String),
}

impl CfgAtom {
    fn from_name(name: &str) -> Self {
        match name {
            "test" => Self::Test,
            "windows" => Self::Windows,
            "unix" => Self::Unix,
            other => Self::Unknown(other.to_owned()),
        }
    }

    fn from_pair(key: &str, value: &str) -> Self {
        match key {
            "target_os" => Self::TargetOs(value.to_owned()),
            "target_family" => Self::TargetFamily(value.to_owned()),
            "target_arch" => Self::TargetArch(value.to_owned()),
            other => Self::Unknown(format!("{other} = \"{value}\"")),
        }
    }

    fn evaluate(&self, host: CfgHost) -> Option<bool> {
        match self {
            Self::Test => Some(host.test),
            Self::Windows => Some(host.os == Os::Windows),
            Self::Unix => Some(host.os != Os::Windows),
            Self::TargetOs(os) => Some(os == host.os.name()),
            Self::TargetFamily(family) => match family.as_str() {
                "windows" => Some(host.os == Os::Windows),
                "unix" => Some(host.os != Os::Windows),
                _ => None,
            },
            Self::TargetArch(arch) => Some(arch == host.arch.name()),
            Self::Unknown(_) => None,
        }
    }
}

impl Cfg {
    /// Evaluates the predicate for `host`, or `None` when it contains an atom
    /// the evaluator does not understand.
    ///
    /// `all`/`any` short-circuit on a decided operand, so
    /// `any(windows, feature = "x")` still answers on Windows.
    fn evaluate(&self, host: CfgHost) -> Option<bool> {
        match self {
            Self::Atom(atom) => atom.evaluate(host),
            Self::All(items) => {
                let mut unknown = false;
                for item in items {
                    match item.evaluate(host) {
                        Some(false) => return Some(false),
                        Some(true) => {}
                        None => unknown = true,
                    }
                }
                (!unknown).then_some(true)
            }
            Self::Any(items) => {
                let mut unknown = false;
                for item in items {
                    match item.evaluate(host) {
                        Some(true) => return Some(true),
                        Some(false) => {}
                        None => unknown = true,
                    }
                }
                (!unknown).then_some(false)
            }
            Self::Not(inner) => Some(!inner.evaluate(host)?),
        }
    }

    /// Whether the predicate can hold on `arch` under some modeled OS.
    ///
    /// OS atoms do not constrain the answer here: `cfg(windows)` is
    /// satisfiable on every architecture because Windows exists on each one,
    /// and [`Definition::active_os`] classifies the OS side separately.
    /// Unknown atoms still fail loudly instead of being guessed, and `test`
    /// stays true.
    fn eval_arch(&self, arch: Arch) -> Result<bool, String> {
        for os in Os::ALL {
            match self.evaluate(CfgHost {
                os,
                arch,
                test: true,
            }) {
                Some(true) => return Ok(true),
                Some(false) => {}
                None => return Err(format!("{self:?}")),
            }
        }
        Ok(false)
    }
}

/// The `cfg` facts assumed for one host while classifying a test.
#[derive(Clone, Copy)]
struct CfgHost {
    os: Os,
    arch: Arch,
    test: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Token {
    Ident(String),
    Value(String),
    Open,
    Close,
    Comma,
    Equals,
}

fn tokenize_cfg(input: &str) -> Option<Vec<Token>> {
    let mut tokens = Vec::new();
    let mut chars = input.chars().peekable();
    while let Some(&character) = chars.peek() {
        match character {
            c if c.is_whitespace() => {
                chars.next();
            }
            '(' => {
                chars.next();
                tokens.push(Token::Open);
            }
            ')' => {
                chars.next();
                tokens.push(Token::Close);
            }
            ',' => {
                chars.next();
                tokens.push(Token::Comma);
            }
            '=' => {
                chars.next();
                tokens.push(Token::Equals);
            }
            '"' => {
                chars.next();
                let mut value = String::new();
                loop {
                    match chars.next()? {
                        '"' => break,
                        '\\' => value.push(chars.next()?),
                        other => value.push(other),
                    }
                }
                tokens.push(Token::Value(value));
            }
            c if c.is_ascii_alphanumeric() || c == '_' => {
                let mut ident = String::new();
                while let Some(&c) = chars.peek() {
                    if c.is_ascii_alphanumeric() || c == '_' {
                        ident.push(c);
                        chars.next();
                    } else {
                        break;
                    }
                }
                tokens.push(Token::Ident(ident));
            }
            _ => return None,
        }
    }
    Some(tokens)
}

struct CfgTokens {
    tokens: Vec<Token>,
    position: usize,
}

impl CfgTokens {
    fn next(&mut self) -> Option<&Token> {
        let token = self.tokens.get(self.position)?;
        self.position += 1;
        Some(token)
    }

    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.position)
    }

    fn expression(&mut self) -> Option<Cfg> {
        let name = match self.next()? {
            Token::Ident(name) => name.clone(),
            _ => return None,
        };
        match name.as_str() {
            "all" | "any" => {
                if !matches!(self.next(), Some(Token::Open)) {
                    return None;
                }
                let mut items = Vec::new();
                if matches!(self.peek(), Some(Token::Close)) {
                    self.next();
                } else {
                    loop {
                        items.push(self.expression()?);
                        match self.next()? {
                            Token::Comma => {
                                if matches!(self.peek(), Some(Token::Close)) {
                                    self.next();
                                    break;
                                }
                            }
                            Token::Close => break,
                            _ => return None,
                        }
                    }
                }
                Some(if name == "all" {
                    Cfg::All(items)
                } else {
                    Cfg::Any(items)
                })
            }
            "not" => {
                if !matches!(self.next(), Some(Token::Open)) {
                    return None;
                }
                let inner = self.expression()?;
                if !matches!(self.next(), Some(Token::Close)) {
                    return None;
                }
                Some(Cfg::Not(Box::new(inner)))
            }
            _ => {
                if matches!(self.peek(), Some(Token::Equals)) {
                    self.next();
                    match self.next()? {
                        Token::Value(value) => Some(Cfg::Atom(CfgAtom::from_pair(&name, value))),
                        _ => None,
                    }
                } else {
                    Some(Cfg::Atom(CfgAtom::from_name(&name)))
                }
            }
        }
    }
}

/// Parses one full `cfg(...)` attribute body.
fn parse_cfg(attribute: &str) -> Option<Cfg> {
    let inner = attribute.strip_prefix("cfg(")?.strip_suffix(')')?;
    let tokens = tokenize_cfg(inner)?;
    let mut parser = CfgTokens {
        tokens,
        position: 0,
    };
    let expression = parser.expression()?;
    (parser.position == parser.tokens.len()).then_some(expression)
}

/// The predicate of a `cfg(...)` attribute, or `None` for any other attribute.
///
/// An unparseable predicate becomes [`CfgAtom::Unknown`], so the validator
/// fails with the raw text instead of silently accepting the test.
fn cfg_attribute(attribute: &str) -> Option<Cfg> {
    let attribute = attribute.trim();
    let path_end = attribute.find(['(', '=']).unwrap_or(attribute.len());
    (attribute[..path_end].trim() == "cfg").then(|| {
        parse_cfg(attribute).unwrap_or_else(|| Cfg::Atom(CfgAtom::Unknown(attribute.to_owned())))
    })
}

// ---------------------------------------------------------------------------
// Attribute stack per definition
// ---------------------------------------------------------------------------

/// The attributes that matter to the registry, in source order.
#[derive(Clone, Debug, Default)]
struct Attributes {
    is_test: bool,
    is_ignored: bool,
    cfgs: Vec<Cfg>,
}

impl Attributes {
    /// Folds one attribute body (the text between `#[` and `]`) into the stack.
    ///
    /// Test attributes are `test` and any path ending in `::test`
    /// (`tokio::test`, ...). `ignore` counts with or without a reason.
    /// `cfg` is parsed; `cfg_attr` is deliberately ignored (documented limit).
    fn absorb(&mut self, attribute: &str) {
        let attribute = attribute.trim();
        let path_end = attribute.find(['(', '=']).unwrap_or(attribute.len());
        let path = attribute[..path_end].trim();
        if path == "test" || path.ends_with("::test") {
            self.is_test = true;
        } else if path == "ignore" {
            self.is_ignored = true;
        } else if let Some(cfg) = cfg_attribute(attribute) {
            self.cfgs.push(cfg);
        }
    }
}

/// A `fn` definition found by the scan, with the attributes that apply to it.
struct Definition {
    path: PathBuf,
    line: usize,
    file_cfgs: Vec<Cfg>,
    attrs: Attributes,
}

impl Definition {
    fn location(&self) -> String {
        format!("{}:{}", self.path.display(), self.line)
    }

    fn is_test(&self) -> bool {
        self.attrs.is_test
    }

    fn is_ignored(&self) -> bool {
        self.attrs.is_ignored
    }

    /// The set of hosts (OS, architecture) on which this definition exists in
    /// a test build.
    ///
    /// `Err` carries the first predicate the evaluator does not understand;
    /// the validator fails loudly instead of guessing a gate.
    fn active_hosts(&self) -> Result<BTreeSet<(Os, Arch)>, String> {
        let mut active = BTreeSet::new();
        for os in Os::ALL {
            for arch in Arch::ALL {
                let host = CfgHost {
                    os,
                    arch,
                    test: true,
                };
                let mut enabled = true;
                for cfg in self.file_cfgs.iter().chain(&self.attrs.cfgs) {
                    match cfg.evaluate(host) {
                        Some(value) => enabled &= value,
                        None => return Err(format!("{cfg:?}")),
                    }
                }
                if enabled {
                    active.insert((os, arch));
                }
            }
        }
        Ok(active)
    }

    /// The set of OSes on which this definition exists in a test build,
    /// projected from [`Self::active_hosts`].
    fn active_os(&self) -> Result<BTreeSet<Os>, String> {
        Ok(self.active_hosts()?.into_iter().map(|(os, _)| os).collect())
    }

    /// The set of architectures on which this definition exists in a test
    /// build, projected from [`Self::active_hosts`].
    fn active_arch(&self) -> Result<BTreeSet<Arch>, String> {
        Ok(self
            .active_hosts()?
            .into_iter()
            .map(|(_, arch)| arch)
            .collect())
    }
}

/// Lexer state that must survive from one source line to the next.
///
/// The definition scan is line oriented, so a line that begins inside a
/// multi-line string or block comment must not be read as an attribute or an
/// item. This is the minimal subset of Rust's lexer needed for that: quoted
/// strings with escapes and `\` line continuations, raw strings, and nested
/// block comments.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum LexState {
    /// Outside any string or comment.
    #[default]
    Code,
    /// Inside a `"..."` string; `escaped` records a pending backslash.
    Quoted { escaped: bool },
    /// Inside a raw string `r#"..."#`.
    Raw {
        /// Number of `#`s in the opener.
        hashes: usize,
        /// Length of the current suffix that matches the closing `"###`.
        matched: usize,
    },
    /// Inside a `/* ... */` block comment.
    BlockComment {
        /// Nesting depth; Rust block comments nest.
        depth: usize,
    },
}

/// Advances `state` through one line and returns its bracket balance.
///
/// Only brackets outside strings and comments are counted. `state` carries
/// the string/comment context between lines, so `#[...]`-looking text inside
/// a multi-line string contributes nothing.
fn scan_line(line: &str, state: &mut LexState) -> i32 {
    let mut brackets = 0;
    let mut chars = line.chars().peekable();
    while let Some(character) = chars.next() {
        match *state {
            LexState::Code => match character {
                '"' => *state = LexState::Quoted { escaped: false },
                '\'' => skip_char_literal(&mut chars),
                '/' => match chars.peek() {
                    Some('/') => break,
                    Some('*') => {
                        chars.next();
                        *state = LexState::BlockComment { depth: 1 };
                    }
                    _ => {}
                },
                'r' => {
                    let mut hashes = 0;
                    while chars.peek() == Some(&'#') {
                        chars.next();
                        hashes += 1;
                    }
                    if chars.peek() == Some(&'"') {
                        chars.next();
                        *state = LexState::Raw { hashes, matched: 0 };
                    }
                }
                '[' => brackets += 1,
                ']' => brackets -= 1,
                _ => {}
            },
            LexState::Quoted { escaped } => {
                if escaped {
                    *state = LexState::Quoted { escaped: false };
                } else if character == '\\' {
                    *state = LexState::Quoted { escaped: true };
                } else if character == '"' {
                    *state = LexState::Code;
                }
            }
            LexState::Raw { hashes, matched } => {
                let matched = if character == '"' {
                    1
                } else if character == '#' && matched > 0 {
                    matched + 1
                } else {
                    0
                };
                *state = if matched == hashes + 1 {
                    LexState::Code
                } else {
                    LexState::Raw { hashes, matched }
                };
            }
            LexState::BlockComment { depth } => {
                if character == '/' && chars.peek() == Some(&'*') {
                    chars.next();
                    *state = LexState::BlockComment { depth: depth + 1 };
                } else if character == '*' && chars.peek() == Some(&'/') {
                    chars.next();
                    *state = if depth == 1 {
                        LexState::Code
                    } else {
                        LexState::BlockComment { depth: depth - 1 }
                    };
                }
            }
        }
    }
    // A backslash at the end of a line escapes the newline itself, not the
    // first character of the next line.
    if let LexState::Quoted { escaped: true } = *state {
        *state = LexState::Quoted { escaped: false };
    }
    brackets
}

/// Consumes a char literal so a quote or bracket inside it (`'"'`, `'['`) is
/// not read as code. A lone `'` starts a lifetime and is left untouched.
fn skip_char_literal(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    let mut lookahead = chars.clone();
    match lookahead.next() {
        Some('\\') => {
            lookahead.next();
            if lookahead.next() == Some('\'') {
                // The backslash, the escaped character and the closing quote.
                chars.next();
                chars.next();
                chars.next();
            }
        }
        Some(_) if lookahead.next() == Some('\'') => {
            // The character and the closing quote.
            chars.next();
            chars.next();
        }
        _ => {}
    }
}

/// Reads one attribute starting at `start`, including every continuation
/// line, and returns its body plus the index of the next line.
///
/// `state` is the lexer state at the start of `start` and is left at the end
/// of the last consumed line, so the caller keeps scanning from there.
fn collect_attribute(
    lines: &[&str],
    start: usize,
    prefix: &str,
    state: &mut LexState,
) -> (String, usize) {
    let mut depth = 0;
    let mut index = start;
    let mut parts = Vec::new();
    while index < lines.len() {
        let line = lines[index];
        depth += scan_line(line, state);
        parts.push(line.trim());
        index += 1;
        if depth <= 0 {
            break;
        }
    }
    let joined = parts.join(" ");
    let joined = joined.trim();
    let joined = joined.strip_prefix(prefix).unwrap_or(joined);
    let joined = joined.trim_end().strip_suffix(']').unwrap_or(joined);
    (joined.trim().to_owned(), index)
}

/// The name defined by a line like `pub(crate) async fn name(...)`, if any.
///
/// The scan is token-based and rejects lines whose leading tokens are not item
/// modifiers, so calls, closures, macros and comments do not produce
/// definitions.
fn defined_fn_name(line: &str) -> Option<String> {
    let trimmed = line.trim();
    if trimmed.starts_with("//") || trimmed.starts_with("/*") || trimmed.starts_with('*') {
        return None;
    }
    let mut tokens = trimmed.split_whitespace();
    while let Some(token) = tokens.next() {
        if token == "fn" {
            let signature = tokens.next()?;
            let end = signature.find(['(', '<']).unwrap_or(signature.len());
            let name = &signature[..end];
            return (!name.is_empty()
                && !name.starts_with(|first: char| first.is_ascii_digit())
                && name
                    .chars()
                    .all(|character| character == '_' || character.is_ascii_alphanumeric()))
            .then(|| name.to_owned());
        }
        if !is_fn_modifier(token) {
            return None;
        }
    }
    None
}

fn is_fn_modifier(token: &str) -> bool {
    matches!(
        token,
        "pub" | "async" | "unsafe" | "const" | "default" | "extern"
    ) || token.starts_with("pub(")
        || token.starts_with('"')
}

/// Indexes every `fn` definition under the scanned sources by name.
///
/// A pending attribute block is attached to the next item and cleared at any
/// other item line, so a previous item's `#[test]`/`#[ignore]` cannot leak.
/// Blank lines and comments between the attributes and the item keep the
/// block, matching Rust's grammar. Lines that begin inside a multi-line string
/// or block comment are skipped: their text is data, not attributes or items.
fn index_definitions(sources: &[Source]) -> BTreeMap<String, Vec<Definition>> {
    let mut definitions: BTreeMap<String, Vec<Definition>> = BTreeMap::new();
    for source in sources {
        let lines: Vec<&str> = source.text.lines().collect();
        let mut file_cfgs = Vec::new();
        // Inner attributes are file-level only before the first item; a later
        // `#![...]` belongs to a nested module or block and is not tracked.
        let mut file_prefix = true;
        let mut pending = Attributes::default();
        // Lexer state carried across lines; every line is fed to it once.
        let mut state = LexState::Code;
        let mut index = 0;
        while index < lines.len() {
            let line = lines[index];
            if state == LexState::Code {
                let trimmed = line.trim();
                if trimmed.starts_with("#![") {
                    let (attribute, next) = collect_attribute(&lines, index, "#![", &mut state);
                    if file_prefix && let Some(cfg) = cfg_attribute(&attribute) {
                        file_cfgs.push(cfg);
                    }
                    index = next;
                    continue;
                }
                if trimmed.starts_with("#[") {
                    let (attribute, next) = collect_attribute(&lines, index, "#[", &mut state);
                    pending.absorb(&attribute);
                    index = next;
                    continue;
                }
                if trimmed.is_empty()
                    || trimmed.starts_with("//")
                    || trimmed.starts_with("/*")
                    || trimmed.starts_with('*')
                {
                    scan_line(line, &mut state);
                    index += 1;
                    continue;
                }
                file_prefix = false;
                if let Some(name) = defined_fn_name(trimmed) {
                    let attrs = std::mem::take(&mut pending);
                    definitions.entry(name).or_default().push(Definition {
                        path: source.path.clone(),
                        line: index + 1,
                        file_cfgs: file_cfgs.clone(),
                        attrs,
                    });
                } else {
                    pending = Attributes::default();
                }
            }
            scan_line(line, &mut state);
            index += 1;
        }
    }
    definitions
}

// ---------------------------------------------------------------------------
// Registry allowlists
// ---------------------------------------------------------------------------

/// An `#[ignore]`d test that still guards a regression because a CI step runs
/// it explicitly.
struct IgnoredGuard {
    /// The mapped test name.
    test: &'static str,
    /// Why the guard is allowed to stay ignored.
    reason: &'static str,
    /// Text that must appear in a workflow file: the test name or the filter
    /// fragment that selects it. A renamed or deleted CI step then fails the
    /// validator instead of leaving a guard that nothing runs.
    ci_step: &'static str,
}

/// Currently empty: every mapped guard is a normal (non-ignored) test.
const IGNORED_TEST_ALLOWLIST: &[IgnoredGuard] = &[];

/// A test that guards several regressions at once.
///
/// Sharing is allowed only with a written reason: a rename shows up in one
/// place, and the reason records which regressions depend on the same
/// behaviour. Split the test when the cases stop sharing a setup.
struct SharedGuard {
    test: &'static str,
    reason: &'static str,
}

const SHARED_GUARD_ALLOWLIST: &[SharedGuard] = &[
    SharedGuard {
        test: "registration_is_stale_after_a_portable_move_or_engine_switch",
        reason: "one registration identity test covers stale paths after a move (031), \
                 installer eject (034) and the changed MAC/forwards (068); split it if the \
                 cases stop sharing the registration round-trip",
    },
    SharedGuard {
        test: "sealed_snapshots_validate_and_detect_config_changes",
        reason: "the seal/validate round-trip covers both the suspend seal (018) and the \
                 volatile vm.toml exclusion (036); one test is the honest guard for both",
    },
    SharedGuard {
        test: "sound_desktop_usb_warning_table",
        reason: "the warning table pins both the recording-device count (097) and the \
                 proven-output exception (114); extend the table for a new case",
    },
];

/// A mapped test whose `cfg` limits it to some OSes.
struct OsScopedGuard {
    test: &'static str,
    /// Exact set of OSes on which the test's `cfg` predicate is true in a test
    /// build. The validator compares it to the evaluated predicate, so a
    /// changed gate cannot drift from this declaration.
    active_on: &'static [Os],
    /// Workflow runner labels that actually execute the test. Every label
    /// must appear in .github/workflows, so a renamed or removed leg fails the
    /// validator instead of leaving a guard that nothing runs.
    legs: &'static [&'static str],
}

const OS_SCOPED_TESTS: &[OsScopedGuard] = &[
    OsScopedGuard {
        test: "tray_icon_renders_the_monitor_svg_at_32px",
        active_on: &[Os::Windows, Os::Linux],
        legs: &["ubuntu-22.04", "windows-latest"],
    },
    OsScopedGuard {
        test: "dropped_symlinks_are_skipped_not_followed",
        active_on: &[Os::Linux, Os::Macos],
        // The macOS job compiles host crates and runs guest-agent tests, not
        // the app suite this test belongs to.
        legs: &["ubuntu-22.04"],
    },
    OsScopedGuard {
        test: "windows_client_times_out_waiting_for_a_silent_server",
        active_on: &[Os::Windows],
        legs: &["windows-latest"],
    },
    OsScopedGuard {
        test: "linux_clipboard_sequence_tracks_stub_content",
        active_on: &[Os::Linux],
        legs: &["ubuntu-22.04"],
    },
    OsScopedGuard {
        test: "resolve_share_path_refuses_windows_push_replacement",
        active_on: &[Os::Windows],
        legs: &["windows-latest"],
    },
    OsScopedGuard {
        test: "run_bounded_grandchild_holding_stdout_still_returns",
        active_on: &[Os::Linux, Os::Macos],
        // guest-agent tests run natively in the macOS check job.
        legs: &["ubuntu-22.04", "macos-latest"],
    },
    OsScopedGuard {
        test: "overlapped_matches_the_win32_layout",
        active_on: &[Os::Windows],
        legs: &["windows-latest"],
    },
    OsScopedGuard {
        test: "tap_probe_guid_skips_absent_and_blank_values",
        active_on: &[Os::Windows],
        legs: &["windows-latest"],
    },
    OsScopedGuard {
        test: "prepare_writes_token_bearing_tools_files_owner_only",
        active_on: &[Os::Linux, Os::Macos],
        legs: &["ubuntu-22.04"],
    },
    OsScopedGuard {
        test: "a_hung_reims_ctl_is_killed_at_the_deadline",
        active_on: &[Os::Linux, Os::Macos],
        legs: &["ubuntu-22.04"],
    },
    OsScopedGuard {
        test: "reap_killed_does_not_drain_a_grandchild_held_pipe",
        active_on: &[Os::Linux, Os::Macos],
        legs: &["ubuntu-22.04"],
    },
    OsScopedGuard {
        test: "a_hung_registration_cleanup_is_reported_not_swallowed",
        active_on: &[Os::Linux, Os::Macos],
        legs: &["ubuntu-22.04"],
    },
    OsScopedGuard {
        test: "a_start_timeout_stops_the_qemu_the_killed_tool_left_behind",
        active_on: &[Os::Linux, Os::Macos],
        legs: &["ubuntu-22.04"],
    },
    OsScopedGuard {
        test: "the_check_shares_the_convert_deadline",
        active_on: &[Os::Linux, Os::Macos],
        legs: &["ubuntu-22.04"],
    },
    OsScopedGuard {
        test: "a_failed_create_keeps_the_preserved_nvram",
        active_on: &[Os::Linux, Os::Macos],
        legs: &["ubuntu-22.04"],
    },
    OsScopedGuard {
        test: "the_temp_fallback_socket_dir_is_per_user",
        active_on: &[Os::Linux, Os::Macos],
        legs: &["ubuntu-22.04"],
    },
    OsScopedGuard {
        test: "stale_socket_cleanup_is_serialized_by_the_endpoint_lock",
        active_on: &[Os::Linux, Os::Macos],
        legs: &["ubuntu-22.04"],
    },
    OsScopedGuard {
        test: "the_hook_callback_records_packets_without_writing_the_probe",
        active_on: &[Os::Windows],
        legs: &["windows-latest"],
    },
    OsScopedGuard {
        test: "close_waits_for_an_in_flight_reopen_and_reaps_its_reader",
        active_on: &[Os::Windows],
        legs: &["windows-latest"],
    },
    OsScopedGuard {
        test: "close_signals_without_closing_the_event_a_waiter_may_hold",
        active_on: &[Os::Windows],
        legs: &["windows-latest"],
    },
    OsScopedGuard {
        test: "read_only_directory_modes_do_not_wedge_extraction_or_the_next_install",
        active_on: &[Os::Linux, Os::Macos],
        legs: &["ubuntu-22.04"],
    },
    OsScopedGuard {
        test: "plain_unpack_does_not_follow_a_preexisting_symlink",
        active_on: &[Os::Linux, Os::Macos],
        legs: &["ubuntu-22.04"],
    },
    OsScopedGuard {
        test: "linux_appimage_update_stages_the_appimage_and_targets_the_file",
        active_on: &[Os::Linux],
        legs: &["ubuntu-22.04"],
    },
];

/// A mapped test whose `cfg` limits it to some architectures.
struct ArchScopedGuard {
    test: &'static str,
    /// Exact set of architectures on which the test's `cfg` predicate is true
    /// in a test build. The validator compares it to the evaluated predicate,
    /// so a changed gate cannot drift from this declaration.
    arch: &'static [Arch],
    /// Workflow runner labels that actually execute the test. Every label
    /// must appear in .github/workflows, so a renamed or removed leg fails the
    /// validator instead of leaving a guard that nothing runs.
    legs: &'static [&'static str],
}

const ARCH_SCOPED_TESTS: &[ArchScopedGuard] = &[ArchScopedGuard {
    test: "check_prefers_the_recorded_engine_over_the_settings_channel",
    arch: &[Arch::X86_64],
    legs: &["ubuntu-22.04", "windows-latest"],
}];

fn os_names(set: &BTreeSet<Os>) -> String {
    set.iter()
        .map(|os| os.name())
        .collect::<Vec<_>>()
        .join(", ")
}

fn arch_names(set: &BTreeSet<Arch>) -> String {
    set.iter()
        .map(|arch| arch.name())
        .collect::<Vec<_>>()
        .join(", ")
}

/// Every problem with the shared-guard declarations, as human-readable lines.
fn shared_guard_violations(
    rows_per_test: &BTreeMap<String, Vec<String>>,
    allowlist: &[SharedGuard],
) -> Vec<String> {
    let mut violations = Vec::new();
    for (test, ids) in rows_per_test {
        if ids.len() > 1 && !allowlist.iter().any(|guard| guard.test == test) {
            violations.push(format!(
                "`{test}` guards {} regressions ({}) but is not in SHARED_GUARD_ALLOWLIST; \
                 split it into distinct tests or document the sharing",
                ids.len(),
                ids.join(", ")
            ));
        }
    }
    for guard in allowlist {
        if guard.reason.trim().is_empty() {
            violations.push(format!(
                "SHARED_GUARD_ALLOWLIST entry `{}` has no reason",
                guard.test
            ));
        }
        match rows_per_test.get(guard.test) {
            Some(ids) if ids.len() > 1 => {}
            Some(ids) => violations.push(format!(
                "SHARED_GUARD_ALLOWLIST entry `{}` is stale: it guards only {} regression",
                guard.test,
                ids.len()
            )),
            None => violations.push(format!(
                "SHARED_GUARD_ALLOWLIST entry `{}` is not mapped in tests/regressions.tsv",
                guard.test
            )),
        }
    }
    violations
}

/// Every problem with the OS-scope declarations, as human-readable lines.
fn os_scope_violations(
    scopes: &BTreeMap<String, BTreeSet<Os>>,
    allowlist: &[OsScopedGuard],
    workflows: &str,
) -> Vec<String> {
    let mut violations = Vec::new();
    let all: BTreeSet<Os> = Os::ALL.into_iter().collect();
    for (test, active) in scopes {
        if active.is_empty() {
            violations.push(format!(
                "`{test}` is gated off on every OS (windows, linux and macos); \
                 the registry guard would never run"
            ));
            continue;
        }
        let entry = allowlist.iter().find(|guard| guard.test == test);
        if *active != all {
            match entry {
                None => violations.push(format!(
                    "`{test}` is OS-gated to {} but is not in OS_SCOPED_TESTS; \
                     declare the exact active set and the CI legs that run it",
                    os_names(active)
                )),
                Some(guard) => {
                    let declared: BTreeSet<Os> = guard.active_on.iter().copied().collect();
                    if declared != *active {
                        violations.push(format!(
                            "OS_SCOPED_TESTS entry `{test}` declares {} but its cfg allows {}",
                            os_names(&declared),
                            os_names(active)
                        ));
                    }
                    if guard.legs.is_empty() {
                        violations.push(format!(
                            "OS_SCOPED_TESTS entry `{test}` must name the CI legs that run it"
                        ));
                    }
                    for &leg in guard.legs {
                        if !workflows.contains(leg) {
                            violations.push(format!(
                                "OS_SCOPED_TESTS entry `{test}` names CI leg `{leg}`, \
                                 which no workflow uses"
                            ));
                        }
                    }
                }
            }
        } else if entry.is_some() {
            violations.push(format!(
                "OS_SCOPED_TESTS entry `{test}` is stale: the test is not OS-gated"
            ));
        }
    }
    for guard in allowlist {
        if !scopes.contains_key(guard.test) {
            violations.push(format!(
                "OS_SCOPED_TESTS entry `{}` is not mapped in tests/regressions.tsv",
                guard.test
            ));
        }
    }
    violations
}

/// Every problem with the arch-scope declarations, as human-readable lines.
fn arch_scope_violations(
    scopes: &BTreeMap<String, BTreeSet<Arch>>,
    allowlist: &[ArchScopedGuard],
    workflows: &str,
) -> Vec<String> {
    let mut violations = Vec::new();
    let all: BTreeSet<Arch> = Arch::ALL.into_iter().collect();
    for (test, active) in scopes {
        if active.is_empty() {
            violations.push(format!(
                "`{test}` is gated off on every architecture (x86_64 and aarch64); \
                 the registry guard would never run"
            ));
            continue;
        }
        let entry = allowlist.iter().find(|guard| guard.test == test);
        if *active != all {
            match entry {
                None => violations.push(format!(
                    "`{test}` is architecture-gated to {} but is not in ARCH_SCOPED_TESTS; \
                     declare the exact active set and the CI legs that run it",
                    arch_names(active)
                )),
                Some(guard) => {
                    let declared: BTreeSet<Arch> = guard.arch.iter().copied().collect();
                    if declared != *active {
                        violations.push(format!(
                            "ARCH_SCOPED_TESTS entry `{test}` declares {} but its cfg allows {}",
                            arch_names(&declared),
                            arch_names(active)
                        ));
                    }
                    if guard.legs.is_empty() {
                        violations.push(format!(
                            "ARCH_SCOPED_TESTS entry `{test}` must name the CI legs that run it"
                        ));
                    }
                    for &leg in guard.legs {
                        if !workflows.contains(leg) {
                            violations.push(format!(
                                "ARCH_SCOPED_TESTS entry `{test}` names CI leg `{leg}`, \
                                 which no workflow uses"
                            ));
                        }
                    }
                }
            }
        } else if entry.is_some() {
            violations.push(format!(
                "ARCH_SCOPED_TESTS entry `{test}` is stale: the test is not architecture-gated"
            ));
        }
    }
    for guard in allowlist {
        if !scopes.contains_key(guard.test) {
            violations.push(format!(
                "ARCH_SCOPED_TESTS entry `{}` is not mapped in tests/regressions.tsv",
                guard.test
            ));
        }
    }
    violations
}

/// Every problem with the ignored-guard declarations, as human-readable lines.
fn ignored_guard_violations(
    ignored: &BTreeSet<String>,
    allowlist: &[IgnoredGuard],
    workflows: &str,
) -> Vec<String> {
    let mut violations = Vec::new();
    for test in ignored {
        if !allowlist.iter().any(|guard| guard.test == test) {
            violations.push(format!(
                "regression guard `{test}` is #[ignore]d and not in IGNORED_TEST_ALLOWLIST; \
                 de-ignore it or document the CI step that runs it"
            ));
        }
    }
    for guard in allowlist {
        if guard.reason.trim().is_empty() {
            violations.push(format!(
                "IGNORED_TEST_ALLOWLIST entry `{}` has no reason",
                guard.test
            ));
        }
        if guard.ci_step.trim().is_empty() {
            violations.push(format!(
                "IGNORED_TEST_ALLOWLIST entry `{}` names no CI step",
                guard.test
            ));
        } else if !workflows.contains(guard.ci_step) {
            violations.push(format!(
                "IGNORED_TEST_ALLOWLIST entry `{}` names `{}`, which no workflow runs",
                guard.test, guard.ci_step
            ));
        }
        if !ignored.contains(guard.test) {
            violations.push(format!(
                "IGNORED_TEST_ALLOWLIST entry `{}` is stale: the test is not #[ignore]d",
                guard.test
            ));
        }
    }
    violations
}

/// Panics unless the ids are exactly `local/001..=local/<count>`.
fn check_id_sequence(ids: &BTreeSet<String>) {
    let mut numbers = Vec::new();
    for id in ids {
        let number: usize = id
            .strip_prefix("local/")
            .and_then(|suffix| suffix.parse().ok())
            .unwrap_or_else(|| panic!("regression id `{id}` must look like local/NNN"));
        assert_eq!(
            format!("local/{number:03}"),
            id.as_str(),
            "regression id `{id}` must use three digits"
        );
        numbers.push(number);
    }
    numbers.sort_unstable();
    let expected: Vec<usize> = (1..=numbers.len()).collect();
    assert_eq!(
        numbers,
        expected,
        "regression ids must be contiguous local/001..=local/{:03}",
        ids.len()
    );
}

fn is_rust_identifier(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(|first: char| first.is_ascii_digit())
        && name
            .chars()
            .all(|character| character == '_' || character.is_ascii_alphanumeric())
}

/// The single test definition behind a registry row.
///
/// More than one definition with the mapped name is rejected instead of
/// merged: an OS-gated and an ungated copy would union to "every OS" and hide
/// that one copy never runs on a leg.
fn single_test_definition<'a>(
    definitions: &'a BTreeMap<String, Vec<Definition>>,
    id: &str,
    test: &str,
) -> &'a Definition {
    let found: Vec<&Definition> = definitions
        .get(test)
        .unwrap_or_else(|| {
            panic!("regression {id} maps to `{test}`, but no `fn {test}` exists under crates/")
        })
        .iter()
        .filter(|definition| definition.is_test())
        .collect();
    assert!(
        !found.is_empty(),
        "regression {id} maps to `{test}`, but no definition carries a test attribute \
         (#[test], #[tokio::test], ...)"
    );
    assert_eq!(
        found.len(),
        1,
        "regression {id} maps to `{test}`, which is defined as a test {} times ({}); \
         merging their cfg scopes would hide a gate - rename the copies or map distinct names",
        found.len(),
        found
            .iter()
            .map(|definition| definition.location())
            .collect::<Vec<_>>()
            .join(", ")
    );
    found[0]
}

/// Every problem with the nextest listing, as human-readable lines.
///
/// `listing` is `cargo nextest list --workspace --run-ignored all
/// --message-format oneline` output, one `<binary-id> <test-name>` per line.
/// The source scan only proves an attribute exists somewhere; a test inside a
/// module that never compiles still satisfies it. nextest lists what the
/// compiler actually produced, so a mapped name missing from it would be a
/// registry row that runs nothing. Names gated to another OS or architecture
/// are not expected on this host.
/// Removes ANSI SGR/CSI escape sequences (`ESC [ ... <letter>`) so a
/// colorized CI listing parses exactly like a plain one. GitHub Actions sets
/// `CARGO_TERM_COLOR=always`, and nextest honours it for `list` output.
fn strip_ansi(text: &str) -> String {
    let mut stripped = String::with_capacity(text.len());
    let mut characters = text.chars().peekable();
    while let Some(character) = characters.next() {
        if character == '\u{1b}' && characters.peek() == Some(&'[') {
            characters.next();
            for next in characters.by_ref() {
                if next.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            stripped.push(character);
        }
    }
    stripped
}

fn listing_violations(
    mapped: &BTreeSet<String>,
    scopes: &BTreeMap<String, BTreeSet<Os>>,
    arch_scopes: &BTreeMap<String, BTreeSet<Arch>>,
    host_os: Os,
    host_arch: Arch,
    listing: &str,
) -> Vec<String> {
    let listed: BTreeSet<String> = listing
        .lines()
        .map(strip_ansi)
        .filter_map(|line| line.split_whitespace().last().map(str::to_owned))
        .map(|name| name.rsplit("::").next().unwrap_or(&name).to_owned())
        .collect();
    let mut violations = Vec::new();
    for test in mapped {
        let active_here = scopes.get(test).is_some_and(|set| set.contains(&host_os))
            && arch_scopes
                .get(test)
                .is_some_and(|set| set.contains(&host_arch));
        if active_here && !listed.contains(test.as_str()) {
            violations.push(format!(
                "`{test}` is mapped in tests/regressions.tsv but cargo nextest list does not \
                 list it on this host; it is inside a module that never compiles (or was renamed)"
            ));
        }
    }
    violations
}

fn host_os() -> Os {
    match std::env::consts::OS {
        "windows" => Os::Windows,
        "linux" => Os::Linux,
        "macos" => Os::Macos,
        other => panic!("this validator does not model host OS `{other}`"),
    }
}

fn host_arch() -> Arch {
    match std::env::consts::ARCH {
        "x86_64" => Arch::X86_64,
        "aarch64" => Arch::Aarch64,
        other => panic!("this validator does not model host architecture `{other}`"),
    }
}

// ---------------------------------------------------------------------------
// The registry check
// ---------------------------------------------------------------------------

#[test]
fn every_entry_has_a_matching_test() {
    let root = reims_testkit::workspace_root(env!("CARGO_MANIFEST_DIR"));
    let path = root.join("tests/regressions.tsv");
    let raw = std::fs::read_to_string(&path).expect("read regression registry");
    let mut ids = BTreeSet::new();
    let mut rows = Vec::new();
    for (index, line) in raw.lines().enumerate() {
        let fields: Vec<&str> = line.split('\t').collect();
        assert_eq!(
            fields.len(),
            REGISTRY_COLUMNS,
            "line {} of regressions.tsv must hold an id, a reason and a test",
            index + 1
        );
        let [id, reason, test] = [fields[0].trim(), fields[1].trim(), fields[2].trim()];
        assert!(
            !id.is_empty(),
            "empty regression name on line {}",
            index + 1
        );
        assert!(
            !reason.is_empty(),
            "empty regression reason on line {}",
            index + 1
        );
        assert!(
            !test.is_empty(),
            "regression {id} on line {} has no mapped test",
            index + 1
        );
        assert!(ids.insert(id.to_owned()), "duplicate regression name: {id}");
        rows.push((id.to_owned(), test.to_owned()));
    }
    for id in ["local/001", "local/002", "local/003"] {
        assert!(ids.contains(id), "regressions.tsv lost {id}");
    }
    check_id_sequence(&ids);

    let sources = rust_sources();
    let definitions = index_definitions(&sources);
    // A broken scan would silently pass every row, so pin the scanner itself.
    assert!(
        definitions
            .get("every_entry_has_a_matching_test")
            .is_some_and(|defs| defs.iter().any(Definition::is_test)),
        "the source scan found {} files and missed this test",
        sources.len()
    );
    let workflows = workflow_text(&root);

    let mut mapped = BTreeSet::new();
    let mut ignored = BTreeSet::new();
    let mut scopes: BTreeMap<String, BTreeSet<Os>> = BTreeMap::new();
    let mut arch_scopes: BTreeMap<String, BTreeSet<Arch>> = BTreeMap::new();
    let mut rows_per_test: BTreeMap<String, Vec<String>> = BTreeMap::new();

    for (id, test) in &rows {
        assert!(
            is_rust_identifier(test),
            "regression {id} maps to `{test}`, which is not a Rust test name"
        );
        let definition = single_test_definition(&definitions, id, test);
        mapped.insert(test.clone());
        rows_per_test
            .entry(test.clone())
            .or_default()
            .push(id.clone());

        if definition.is_ignored() {
            ignored.insert(test.clone());
        }
        let active = match definition.active_os() {
            Ok(set) => set,
            Err(cfg) => panic!(
                "regression {id} maps to `{test}` at {}, whose cfg `{cfg}` is not understood \
                 by this validator; extend the cfg evaluator in crates/core/tests/regressions.rs",
                definition.location()
            ),
        };
        let active_arch = match definition.active_arch() {
            Ok(set) => set,
            Err(cfg) => panic!(
                "regression {id} maps to `{test}` at {}, whose cfg `{cfg}` is not understood \
                 by this validator; extend the cfg evaluator in crates/core/tests/regressions.rs",
                definition.location()
            ),
        };
        scopes.insert(test.clone(), active);
        arch_scopes.insert(test.clone(), active_arch);
    }

    for (name, definitions_for_name) in &definitions {
        if name.starts_with("regression_") && definitions_for_name.iter().any(Definition::is_test) {
            assert!(
                mapped.contains(name),
                "`fn {name}` follows the regression_ naming convention but has no \
                 tests/regressions.tsv row"
            );
        }
    }

    let mut violations = Vec::new();
    violations.extend(shared_guard_violations(
        &rows_per_test,
        SHARED_GUARD_ALLOWLIST,
    ));
    violations.extend(os_scope_violations(&scopes, OS_SCOPED_TESTS, &workflows));
    violations.extend(arch_scope_violations(
        &arch_scopes,
        ARCH_SCOPED_TESTS,
        &workflows,
    ));
    violations.extend(ignored_guard_violations(
        &ignored,
        IGNORED_TEST_ALLOWLIST,
        &workflows,
    ));
    // CI dumps `cargo nextest list` into this file (rust-gates action); local
    // runs skip the check because nextest may not be installed.
    if let Ok(list_path) = std::env::var("REIMS_NEXTEST_LIST") {
        let path = root.join(&list_path);
        let listing = std::fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("read nextest list {}: {error}", path.display()));
        violations.extend(listing_violations(
            &mapped,
            &scopes,
            &arch_scopes,
            host_os(),
            host_arch(),
            &listing,
        ));
    }
    assert!(
        violations.is_empty(),
        "regression registry violations:\n{}",
        violations.join("\n")
    );
}

/// `reims-ctl` owns the VM lifecycle: a local QMP client or `vm.lock` used to
/// drift from upstream's protocol, so the launcher must not grow a second one.
///
/// The scan skips this file, which names the forbidden symbols on purpose.
#[test]
fn launcher_does_not_reimplement_the_vm_lifecycle() {
    for source in rust_sources() {
        if source.path.ends_with("regressions.rs") {
            continue;
        }
        for forbidden in ["QmpClient", "VmLock"] {
            assert!(
                !source.text.contains(forbidden),
                "{} reimplements {forbidden}; reims-ctl owns the VM lifecycle",
                source.path.display()
            );
        }
        assert!(
            !contains_bare_vm_lock(&source.text),
            "{} reimplements vm.lock; reims-ctl owns the VM lifecycle",
            source.path.display()
        );
    }
}

/// Whether `text` mentions the bare `vm.lock` token. A field access like
/// `vm.lock_aspect_ratio` is not the lifecycle lock file this guard exists
/// for, so the match must not be followed by an identifier character.
fn contains_bare_vm_lock(text: &str) -> bool {
    text.match_indices("vm.lock").any(|(index, _)| {
        let after = text[index + "vm.lock".len()..].chars().next();
        !after.is_some_and(|c| c.is_alphanumeric() || c == '_')
    })
}

#[test]
fn testkit_fixtures_round_trip_through_the_contracts() {
    let root = reims_testkit::temp_root();

    let manifest = reims_testkit::manifest();
    manifest.validate().expect("testkit manifest");
    let path = root.write("engine/manifest.json", reims_testkit::manifest_json());
    let loaded: EngineManifest = load_json(&path).expect("load manifest");
    assert_eq!(loaded, manifest);

    let index = reims_testkit::index();
    index.validate().expect("testkit index");
    let loaded: EngineIndex =
        parse_json(&reims_testkit::index_json(), Path::new("index.json")).expect("parse index");
    assert_eq!(loaded, index);

    let settings = reims_testkit::settings();
    settings.validate().expect("testkit settings");
    let path = root.write("settings.toml", reims_testkit::settings_toml());
    let loaded: Settings = load_toml(&path).expect("load settings");
    assert_eq!(loaded, settings);

    let vm = reims_testkit::vm_config();
    vm.validate().expect("testkit vm");
    let path = root.write("vms/macos-tahoe/vm.toml", reims_testkit::vm_toml());
    let loaded: VmConfig = load_toml(&path).expect("load vm");
    assert_eq!(loaded, vm);

    // Each manifest digest is the real SHA-256 of the bundle-relative path.
    for (relative, digest) in &manifest.files {
        assert_eq!(digest, &reims_testkit::sha256(relative), "{relative}");
    }
}

// ---------------------------------------------------------------------------
// Self-tests for the scan
// ---------------------------------------------------------------------------
//
// The fixture snippets below are ordinary text, but the scan reads this file
// too: every fixture item is named `fixture_*` so it cannot collide with a
// registry entry.

#[test]
fn attribute_scan_reads_the_whole_stack_and_stops_at_the_previous_item() {
    let text = "\
#[ignore]
#[test]
fn fixture_previous() {}

#[cfg(windows)]
#[expect(
    unsafe_code,
    reason = \"fixture\"
)]
#[test]
fn fixture_target() {}
";
    let sources = vec![Source {
        path: PathBuf::from("fixture.rs"),
        text: text.to_owned(),
    }];
    let definitions = index_definitions(&sources);

    let previous = &definitions["fixture_previous"][0];
    assert!(previous.is_test());
    assert!(previous.is_ignored());

    let target = &definitions["fixture_target"][0];
    assert!(target.is_test(), "test under a multi-line expect");
    assert!(
        !target.is_ignored(),
        "the previous item's #[ignore] must not leak"
    );
    assert_eq!(
        target.active_os().expect("windows cfg"),
        BTreeSet::from([Os::Windows])
    );
}

#[test]
fn inner_file_cfg_applies_to_every_definition() {
    let text = "\
#![cfg(windows)]

#[test]
fn fixture_inner() {}
";
    let sources = vec![Source {
        path: PathBuf::from("fixture.rs"),
        text: text.to_owned(),
    }];
    let definitions = index_definitions(&sources);
    assert_eq!(
        definitions["fixture_inner"][0].active_os().expect("cfg"),
        BTreeSet::from([Os::Windows])
    );
}

#[test]
fn comments_and_calls_are_not_definitions_or_attributes() {
    let text = "\
// #[test]
fn fixture_commented() {}

const MESSAGE: &str = \"#[test] is required\";
fn fixture_after_const() {}
";
    let sources = vec![Source {
        path: PathBuf::from("fixture.rs"),
        text: text.to_owned(),
    }];
    let definitions = index_definitions(&sources);
    assert!(!definitions["fixture_commented"][0].is_test());
    assert!(!definitions["fixture_after_const"][0].is_test());

    assert_eq!(
        defined_fn_name("fn real_name() {"),
        Some("real_name".to_owned())
    );
    assert_eq!(
        defined_fn_name("pub(crate) async fn real_name() {"),
        Some("real_name".to_owned())
    );
    assert_eq!(defined_fn_name("let value = fn_pointer("), None);
    assert_eq!(defined_fn_name("// fn commented() {"), None);
    assert_eq!(defined_fn_name("some_macro!(fn generated();"), None);
}

#[test]
fn multiline_strings_do_not_hide_later_definitions() {
    // The fixture text is a multi-line string with a `\` continuation and
    // escaped quotes. Its `#[cfg]`/`#[test]` lines are data: the scan must not
    // read them as attributes and must keep indexing what follows.
    let text = r#"let fixture = "\
#[cfg(target_arch = \"x86_64\")]
#[test]
fn fixture_hidden() {}
";

#[test]
fn fixture_visible() {}
"#;
    let sources = vec![Source {
        path: PathBuf::from("fixture.rs"),
        text: text.to_owned(),
    }];
    let definitions = index_definitions(&sources);
    assert!(
        !definitions.contains_key("fixture_hidden"),
        "a fn line inside a multi-line string must not be indexed"
    );
    let tests: BTreeSet<&str> = definitions
        .iter()
        .filter(|(_, found)| found.iter().any(Definition::is_test))
        .map(|(name, _)| name.as_str())
        .collect();
    assert_eq!(
        tests,
        BTreeSet::from(["fixture_visible"]),
        "only the definition after the multi-line string is a test"
    );
}

#[test]
fn raw_strings_and_block_comments_do_not_open_a_quoted_string() {
    // A quote inside a raw string or a block comment must not start quoted
    // string state that hides the definitions below.
    let text = r##"let raw = r#"a quote " inside"#;
/* a lone quote " in a block comment
#[test]
fn fixture_comment_hidden() {}
*/
#[test]
fn fixture_after_raw_and_comment() {}
"##;
    let sources = vec![Source {
        path: PathBuf::from("fixture.rs"),
        text: text.to_owned(),
    }];
    let definitions = index_definitions(&sources);
    assert!(
        !definitions.contains_key("fixture_comment_hidden"),
        "a fn line inside a block comment must not be indexed"
    );
    let tests: BTreeSet<&str> = definitions
        .iter()
        .filter(|(_, found)| found.iter().any(Definition::is_test))
        .map(|(name, _)| name.as_str())
        .collect();
    assert_eq!(
        tests,
        BTreeSet::from(["fixture_after_raw_and_comment"]),
        "the raw string and the block comment must not hide the later test"
    );
}

#[test]
fn cfg_evaluator_matches_all_any_not_and_os_atoms() {
    let linux = CfgHost {
        os: Os::Linux,
        arch: Arch::X86_64,
        test: true,
    };
    let windows = CfgHost {
        os: Os::Windows,
        arch: Arch::X86_64,
        test: true,
    };
    let macos = CfgHost {
        os: Os::Macos,
        arch: Arch::X86_64,
        test: true,
    };

    let cfg = parse_cfg("cfg(all(target_os = \"linux\", test))").expect("parse");
    assert_eq!(cfg.evaluate(linux), Some(true));
    assert_eq!(cfg.evaluate(windows), Some(false));
    assert_eq!(cfg.evaluate(macos), Some(false));

    let cfg = parse_cfg("cfg(any(windows, target_os = \"linux\"))").expect("parse");
    assert_eq!(cfg.evaluate(windows), Some(true));
    assert_eq!(cfg.evaluate(linux), Some(true));
    assert_eq!(cfg.evaluate(macos), Some(false));

    let cfg = parse_cfg("cfg(not(any(windows, target_os = \"linux\")))").expect("parse");
    assert_eq!(cfg.evaluate(macos), Some(true));
    assert_eq!(cfg.evaluate(linux), Some(false));

    let cfg = parse_cfg("cfg(unix)").expect("parse");
    assert_eq!(cfg.evaluate(linux), Some(true));
    assert_eq!(cfg.evaluate(macos), Some(true));
    assert_eq!(cfg.evaluate(windows), Some(false));
}

#[test]
fn cfg_evaluator_matches_target_arch_atoms() {
    let x86_64 = Arch::X86_64;
    let aarch64 = Arch::Aarch64;

    let cfg = parse_cfg("cfg(target_arch = \"x86_64\")").expect("parse");
    assert_eq!(cfg.eval_arch(x86_64), Ok(true));
    assert_eq!(cfg.eval_arch(aarch64), Ok(false));

    let cfg = parse_cfg("cfg(all(target_arch = \"aarch64\", test))").expect("parse");
    assert_eq!(cfg.eval_arch(aarch64), Ok(true));
    assert_eq!(cfg.eval_arch(x86_64), Ok(false));

    // OS atoms are satisfiable on both architectures and do not narrow the
    // arch answer; active_os classifies the OS side separately.
    let cfg = parse_cfg("cfg(any(target_arch = \"x86_64\", windows))").expect("parse");
    assert_eq!(cfg.eval_arch(x86_64), Ok(true));
    assert_eq!(cfg.eval_arch(aarch64), Ok(true));

    let cfg = parse_cfg("cfg(not(target_arch = \"x86_64\"))").expect("parse");
    assert_eq!(cfg.eval_arch(x86_64), Ok(false));
    assert_eq!(cfg.eval_arch(aarch64), Ok(true));

    // An architecture the enum does not model matches no known arch.
    let cfg = parse_cfg("cfg(target_arch = \"riscv64\")").expect("parse");
    assert_eq!(cfg.eval_arch(x86_64), Ok(false));
    assert_eq!(cfg.eval_arch(aarch64), Ok(false));

    // Unknown predicates still fail loudly.
    let cfg = parse_cfg("cfg(feature = \"extra\")").expect("parse");
    assert!(cfg.eval_arch(x86_64).is_err());
}

#[test]
fn arch_cfg_scopes_definition_activity() {
    let text = "\
#[cfg(target_arch = \"x86_64\")]
#[test]
fn fixture_x86_only() {}

#[cfg(all(windows, target_arch = \"x86_64\"))]
#[test]
fn fixture_windows_x86() {}
";
    let sources = vec![Source {
        path: PathBuf::from("fixture.rs"),
        text: text.to_owned(),
    }];
    let definitions = index_definitions(&sources);

    let x86_only = &definitions["fixture_x86_only"][0];
    assert_eq!(
        x86_only.active_arch().expect("arch cfg"),
        BTreeSet::from([Arch::X86_64])
    );
    assert_eq!(
        x86_only.active_os().expect("arch cfg"),
        BTreeSet::from(Os::ALL),
        "an arch gate does not restrict the OS projection"
    );

    let windows_x86 = &definitions["fixture_windows_x86"][0];
    assert_eq!(
        windows_x86.active_arch().expect("cfg"),
        BTreeSet::from([Arch::X86_64])
    );
    assert_eq!(
        windows_x86.active_os().expect("cfg"),
        BTreeSet::from([Os::Windows])
    );
}

#[test]
fn unknown_cfg_atoms_are_reported_not_guessed() {
    let cfg = parse_cfg("cfg(feature = \"extra\")").expect("parse");
    assert_eq!(
        cfg.evaluate(CfgHost {
            os: Os::Linux,
            arch: Arch::X86_64,
            test: true,
        }),
        None
    );
    // A decided operand still short-circuits an unknown one.
    let cfg = parse_cfg("cfg(any(windows, feature = \"extra\"))").expect("parse");
    assert_eq!(
        cfg.evaluate(CfgHost {
            os: Os::Windows,
            arch: Arch::X86_64,
            test: true,
        }),
        Some(true)
    );
}

#[test]
fn shared_guard_allowlist_must_match_the_registry_rows() {
    let rows = BTreeMap::from([
        (
            "fixture_shared".to_owned(),
            vec!["local/001".to_owned(), "local/002".to_owned()],
        ),
        ("fixture_single".to_owned(), vec!["local/003".to_owned()]),
    ]);
    let allowlist = [SharedGuard {
        test: "fixture_shared",
        reason: "fixture",
    }];
    assert!(shared_guard_violations(&rows, &allowlist).is_empty());
    assert!(!shared_guard_violations(&rows, &[]).is_empty());
    let stale = [SharedGuard {
        test: "fixture_single",
        reason: "fixture",
    }];
    assert!(!shared_guard_violations(&rows, &stale).is_empty());
}

#[test]
fn os_scope_allowlist_must_match_the_cfg_predicate() {
    let scopes = BTreeMap::from([
        ("fixture_windows".to_owned(), BTreeSet::from([Os::Windows])),
        ("fixture_all".to_owned(), BTreeSet::from(Os::ALL)),
    ]);
    let workflows = "runs-on: windows-latest";
    let allowlist = [OsScopedGuard {
        test: "fixture_windows",
        active_on: &[Os::Windows],
        legs: &["windows-latest"],
    }];
    assert!(os_scope_violations(&scopes, &allowlist, workflows).is_empty());
    assert!(!os_scope_violations(&scopes, &[], workflows).is_empty());
    let wrong = [OsScopedGuard {
        test: "fixture_windows",
        active_on: &[Os::Linux],
        legs: &["ubuntu-22.04"],
    }];
    assert!(!os_scope_violations(&scopes, &wrong, workflows).is_empty());
    let unknown_leg = [OsScopedGuard {
        test: "fixture_windows",
        active_on: &[Os::Windows],
        legs: &["windows-2019"],
    }];
    assert!(!os_scope_violations(&scopes, &unknown_leg, workflows).is_empty());
    let no_leg = [OsScopedGuard {
        test: "fixture_windows",
        active_on: &[Os::Windows],
        legs: &[],
    }];
    assert!(!os_scope_violations(&scopes, &no_leg, workflows).is_empty());
    let stale = [OsScopedGuard {
        test: "fixture_all",
        active_on: &[Os::Linux],
        legs: &["ubuntu-22.04"],
    }];
    assert!(!os_scope_violations(&scopes, &stale, workflows).is_empty());
}

#[test]
fn arch_scope_allowlist_must_match_the_cfg_predicate() {
    let scopes = BTreeMap::from([
        ("fixture_x86".to_owned(), BTreeSet::from([Arch::X86_64])),
        ("fixture_all".to_owned(), BTreeSet::from(Arch::ALL)),
    ]);
    let workflows = "runs-on: ubuntu-22.04";
    let allowlist = [ArchScopedGuard {
        test: "fixture_x86",
        arch: &[Arch::X86_64],
        legs: &["ubuntu-22.04"],
    }];
    assert!(arch_scope_violations(&scopes, &allowlist, workflows).is_empty());
    assert!(!arch_scope_violations(&scopes, &[], workflows).is_empty());
    let wrong = [ArchScopedGuard {
        test: "fixture_x86",
        arch: &[Arch::Aarch64],
        legs: &["ubuntu-22.04"],
    }];
    assert!(!arch_scope_violations(&scopes, &wrong, workflows).is_empty());
    let unknown_leg = [ArchScopedGuard {
        test: "fixture_x86",
        arch: &[Arch::X86_64],
        legs: &["windows-2019"],
    }];
    assert!(!arch_scope_violations(&scopes, &unknown_leg, workflows).is_empty());
    let stale = [ArchScopedGuard {
        test: "fixture_all",
        arch: &[Arch::X86_64],
        legs: &["ubuntu-22.04"],
    }];
    assert!(!arch_scope_violations(&scopes, &stale, workflows).is_empty());
}

#[test]
fn id_sequence_accepts_set_order_but_rejects_gaps() {
    check_id_sequence(&BTreeSet::from([
        "local/002".to_owned(),
        "local/001".to_owned(),
    ]));
}

#[test]
#[should_panic(expected = "contiguous")]
fn id_sequence_rejects_gaps() {
    check_id_sequence(&BTreeSet::from([
        "local/001".to_owned(),
        "local/003".to_owned(),
    ]));
}

#[test]
fn ignored_guard_allowlist_requires_a_reason_and_a_workflow_step() {
    let ignored = BTreeSet::from(["fixture_ignored".to_owned()]);
    let workflows = "cargo test -- --ignored fixture_ignored";
    let good = [IgnoredGuard {
        test: "fixture_ignored",
        reason: "fixture",
        ci_step: "fixture_ignored",
    }];
    assert!(ignored_guard_violations(&ignored, &good, workflows).is_empty());
    assert!(!ignored_guard_violations(&ignored, &[], workflows).is_empty());
    let no_step = [IgnoredGuard {
        test: "fixture_ignored",
        reason: "fixture",
        ci_step: "fixture_other",
    }];
    assert!(!ignored_guard_violations(&ignored, &no_step, workflows).is_empty());
}

#[test]
#[should_panic(expected = "defined as a test 2 times")]
fn merged_definitions_are_rejected_instead_of_their_scopes_unioned() {
    let text = "\
#[test]
fn fixture_merged() {}

#[cfg(windows)]
#[test]
fn fixture_merged() {}
";
    let sources = vec![Source {
        path: PathBuf::from("fixture.rs"),
        text: text.to_owned(),
    }];
    let definitions = index_definitions(&sources);
    let _ = single_test_definition(&definitions, "local/999", "fixture_merged");
}

#[test]
fn nextest_listing_must_name_every_mapped_test_active_on_this_host() {
    let mapped = BTreeSet::from(["fixture_listed".to_owned(), "fixture_missing".to_owned()]);
    let scopes = BTreeMap::from([
        ("fixture_listed".to_owned(), BTreeSet::from([Os::Linux])),
        ("fixture_missing".to_owned(), BTreeSet::from([Os::Linux])),
    ]);
    let arch_scopes = BTreeMap::from([
        ("fixture_listed".to_owned(), BTreeSet::from([Arch::X86_64])),
        ("fixture_missing".to_owned(), BTreeSet::from([Arch::X86_64])),
    ]);
    let listing = "probe tests::fixture_listed\nprobe tests::other\n";
    let violations = listing_violations(
        &mapped,
        &scopes,
        &arch_scopes,
        Os::Linux,
        Arch::X86_64,
        listing,
    );
    assert_eq!(violations.len(), 1);
    assert!(violations[0].contains("fixture_missing"));

    // A test gated to another host is not expected in this listing.
    let windows_only =
        BTreeMap::from([("fixture_missing".to_owned(), BTreeSet::from([Os::Windows]))]);
    assert!(
        listing_violations(
            &mapped,
            &windows_only,
            &arch_scopes,
            Os::Linux,
            Arch::X86_64,
            listing,
        )
        .is_empty()
    );
}

/// GitHub Actions sets `CARGO_TERM_COLOR=always`, so nextest's listing is
/// wrapped in ANSI escape sequences; the parser must see through them.
#[test]
fn nextest_listing_parses_with_ansi_color_codes() {
    let mapped = BTreeSet::from(["fixture_listed".to_owned()]);
    let scopes = BTreeMap::from([("fixture_listed".to_owned(), BTreeSet::from(Os::ALL))]);
    let arch_scopes = BTreeMap::from([("fixture_listed".to_owned(), BTreeSet::from(Arch::ALL))]);
    let listing = "\u{1b}[32mprobe\u{1b}[0m \u{1b}[1mtests::fixture_listed\u{1b}[0m\n";
    assert!(
        listing_violations(
            &mapped,
            &scopes,
            &arch_scopes,
            Os::Windows,
            Arch::X86_64,
            listing,
        )
        .is_empty(),
        "ANSI color codes must not hide a listed test"
    );
}
