//! Crash-signature catalog (`signatures.json`).

use std::fmt;
use std::sync::Arc;

use regex::{Regex, RegexSet};
use serde::{Deserialize, Serialize};

use super::SIGNATURES_SCHEMA_VERSION;
use super::io::{ContractError, Validate, check_schema};

/// How strongly a crash signature should be presented to the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    /// Informational note.
    Info,
    /// Recoverable problem with a workaround.
    Warning,
    /// Fatal failure that stops the VM.
    Critical,
}

impl fmt::Display for Severity {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Info => formatter.write_str("info"),
            Self::Warning => formatter.write_str("warning"),
            Self::Critical => formatter.write_str("critical"),
        }
    }
}

/// Where a signature's [`CrashSignature::pattern`] is matched.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    /// The whole log body, so anchors may pair across lines.
    #[default]
    Body,
    /// Each line on its own.
    Line,
}

impl Scope {
    fn is_body(&self) -> bool {
        matches!(self, Self::Body)
    }
}

/// One entry of the external crash-signature dictionary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct CrashSignature {
    /// Stable identifier, for example `vk_device_lost`.
    pub id: String,
    /// Regular expression matched against an engine log line.
    pub pattern: String,
    /// Advice shown to the user.
    pub advice: String,
    /// Presentation severity.
    pub severity: Severity,
    /// Regular expressions that suppress a match of [`Self::pattern`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excludes: Vec<String>,
    /// Where [`Self::pattern`] is matched.
    #[serde(default, skip_serializing_if = "Scope::is_body")]
    pub scope: Scope,
}

impl CrashSignature {
    /// Compiles the entry's regular expressions, sharing the entry itself
    /// instead of copying its strings.
    fn compile(signature: Arc<Self>) -> Result<CompiledSignature, ContractError> {
        let pattern = compile_pattern(&signature.id, &signature.pattern)?;
        let excludes = compile_excludes(&signature.id, &signature.excludes)?;
        Ok(CompiledSignature {
            signature,
            pattern,
            excludes,
        })
    }
}

fn compile_pattern(id: &str, pattern: &str) -> Result<Regex, ContractError> {
    Regex::new(pattern).map_err(|source| ContractError::Pattern {
        id: id.to_owned(),
        source,
    })
}

/// A signature's compiled exclusions.
///
/// Normally one [`RegexSet`] automaton; when the combined set exceeds the
/// regex size limit (every expression still compiles on its own) the
/// individually compiled expressions are kept instead, so a catalog that
/// loaded before the set optimization keeps working.
#[derive(Debug)]
enum Excludes {
    Set(RegexSet),
    Each(Vec<Regex>),
}

impl Excludes {
    fn is_match(&self, text: &str) -> bool {
        match self {
            Self::Set(set) => set.is_match(text),
            Self::Each(regexes) => regexes.iter().any(|regex| regex.is_match(text)),
        }
    }
}

/// Compiles every exclusion into one [`RegexSet`], falling back to the
/// individually compiled expressions on a set-only failure.
///
/// On failure the exclusions are retried one by one so a syntax error is
/// attributed to its exact pattern, as the former per-pattern compile did;
/// when all of them compile, the set failed only on its combined size.
fn compile_excludes(id: &str, excludes: &[String]) -> Result<Excludes, ContractError> {
    compile_excludes_with(id, excludes, |excludes| RegexSet::new(excludes))
}

/// [`compile_excludes`] with an injectable set builder, so a test can force
/// the size-limit failure without a multi-megabyte catalog.
fn compile_excludes_with(
    id: &str,
    excludes: &[String],
    build_set: impl FnOnce(&[String]) -> Result<RegexSet, regex::Error>,
) -> Result<Excludes, ContractError> {
    match build_set(excludes) {
        Ok(set) => Ok(Excludes::Set(set)),
        Err(_set_error) => {
            let regexes = excludes
                .iter()
                .map(|exclude| compile_pattern(id, exclude))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(Excludes::Each(regexes))
        }
    }
}

/// Rejects regular-expression text that compiles but can never behave as
/// intended: an empty pattern (it matches every line) and a bare uppercase
/// ASCII literal that is outside a character class while case-insensitive
/// matching is not in effect (log text is lowercased before matching, so it
/// can never match). Escapes are regex syntax, not literals (`\S`, `\D`,
/// `\p{L}`), a class may still match lowercase text (`[^A]`), and an inline
/// `(?i)` flag -- scoped `(?i:...)` included -- makes uppercase meaningful
/// again for exactly the text it covers.
fn validate_pattern_text(field: &'static str, pattern: &str) -> Result<(), ContractError> {
    ContractError::require(!pattern.is_empty(), field, "must not be empty")?;
    let mut characters = pattern.chars().peekable();
    let mut case_insensitive = false;
    // The case-insensitivity in effect when each open group started,
    // restored at its closing `)`.
    let mut saved: Vec<bool> = Vec::new();
    let mut in_class = false;
    while let Some(character) = characters.next() {
        match character {
            '\\' => {
                // Skip the escaped character, and the braced body of a
                // Unicode property (`\p{L}`, `\P{Lu}`) or hex escape
                // (`\x{41}`, `\u{7F}`): those names are not literals.
                if let Some(escaped) = characters.next()
                    && matches!(escaped, 'p' | 'P' | 'x' | 'u')
                    && characters.peek() == Some(&'{')
                {
                    for skipped in characters.by_ref() {
                        if skipped == '}' {
                            break;
                        }
                    }
                }
                continue;
            }
            '[' if !in_class => {
                in_class = true;
                continue;
            }
            ']' if in_class => {
                in_class = false;
                continue;
            }
            _ => {}
        }
        if in_class {
            continue;
        }
        match character {
            '(' => {
                saved.push(case_insensitive);
                if characters.peek() != Some(&'?') {
                    continue;
                }
                characters.next();
                // Named groups carry their name before the body; the name
                // is not matched text, so skip it whole.
                if characters.peek() == Some(&'P') {
                    characters.next();
                }
                if characters.peek() == Some(&'<') {
                    characters.next();
                    if !matches!(characters.peek(), Some('=' | '!')) {
                        for skipped in characters.by_ref() {
                            if skipped == '>' {
                                break;
                            }
                        }
                        continue;
                    }
                }
                let mut flags = String::new();
                while let Some(&next) = characters.peek()
                    && matches!(next, 'i' | 'm' | 's' | 'x' | 'U' | 'u' | '-')
                {
                    flags.push(next);
                    characters.next();
                }
                if flags.is_empty() {
                    continue;
                }
                let (mut enable, mut disable) = (false, false);
                let mut negated = false;
                for flag in flags.chars() {
                    match flag {
                        '-' => negated = true,
                        'i' if negated => disable = true,
                        'i' => enable = true,
                        _ => {}
                    }
                }
                if enable {
                    case_insensitive = true;
                }
                if disable {
                    case_insensitive = false;
                }
                // A bare flag group `(?i)` ends here and applies to the
                // rest of its enclosing group, so its own saved state is
                // dropped; a scoped `(?i:...)` keeps it for its `)`.
                if characters.peek() == Some(&')') {
                    characters.next();
                    saved.pop();
                }
            }
            ')' => {
                if let Some(previous) = saved.pop() {
                    case_insensitive = previous;
                }
            }
            'A'..='Z' if !case_insensitive => {
                return Err(ContractError::Invalid {
                    field,
                    reason: String::from(
                        "must be lowercase (matched against lowercased log text) or use (?i)",
                    ),
                });
            }
            _ => {}
        }
    }
    Ok(())
}

impl Validate for CrashSignature {
    fn validate(&self) -> Result<(), ContractError> {
        ContractError::require_name("id", &self.id, "unsafe identifier")?;
        ContractError::require(!self.advice.is_empty(), "advice", "must not be empty")?;
        validate_pattern_text("pattern", &self.pattern)?;
        for exclude in &self.excludes {
            validate_pattern_text("excludes", exclude)?;
        }
        // Syntax-check every expression but keep nothing: the caller that
        // wants matchers calls `compile`, so validation must not build (or
        // clone) a compiled entry that is immediately dropped.
        compile_pattern(&self.id, &self.pattern)?;
        for exclude in &self.excludes {
            compile_pattern(&self.id, exclude)?;
        }
        Ok(())
    }
}

/// Crash-signature dictionary published next to `index.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub struct SignatureCatalog {
    /// Schema version of this file.
    pub schema_version: u32,
    /// Signatures ordered by specificity.
    pub signatures: Vec<CrashSignature>,
}

impl Validate for SignatureCatalog {
    fn validate(&self) -> Result<(), ContractError> {
        check_schema(
            self.schema_version,
            SIGNATURES_SCHEMA_VERSION,
            "schema_version",
        )?;
        let mut seen = std::collections::BTreeSet::new();
        for signature in &self.signatures {
            signature.validate()?;
            if !seen.insert(&signature.id) {
                return Err(ContractError::Duplicate {
                    field: "signature.id",
                    value: signature.id.clone(),
                });
            }
        }
        Ok(())
    }
}

impl SignatureCatalog {
    /// Compiles every signature pattern and exclusion once.
    ///
    /// Takes the catalog by value: the compiled entries own their
    /// [`CrashSignature`] behind an [`Arc`], so no entry is copied.
    ///
    /// # Errors
    ///
    /// Returns [`ContractError::Pattern`] when a regular expression is invalid.
    pub fn compile(self) -> Result<CompiledCatalog, ContractError> {
        let entries = self
            .signatures
            .into_iter()
            .map(|signature| CrashSignature::compile(Arc::new(signature)))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(CompiledCatalog { entries })
    }
}

/// A [`SignatureCatalog`] with every regular expression compiled once.
#[derive(Debug)]
pub struct CompiledCatalog {
    entries: Vec<CompiledSignature>,
}

impl CompiledCatalog {
    /// Entries in catalog order.
    pub fn entries(&self) -> impl Iterator<Item = &CompiledSignature> {
        self.entries.iter()
    }
}

/// One [`CrashSignature`] with its compiled regular expressions.
#[derive(Debug)]
pub struct CompiledSignature {
    signature: Arc<CrashSignature>,
    pattern: Regex,
    /// Every exclusion in one automaton: matching runs once, not once per
    /// exclusion (or as individual expressions when the set is too large).
    excludes: Excludes,
}

impl CompiledSignature {
    /// The catalog entry this matcher was compiled from.
    #[must_use]
    pub fn signature(&self) -> &CrashSignature {
        &self.signature
    }

    /// The stable signature identifier (the finding code).
    #[must_use]
    pub fn id(&self) -> &str {
        &self.signature.id
    }

    /// Where the pattern is matched.
    #[must_use]
    pub fn scope(&self) -> Scope {
        self.signature.scope
    }

    /// Whether `text` matches the pattern and no exclusion.
    ///
    /// The pattern is applied exactly as written: a pattern that is
    /// case-sensitive by design expects `text` already lowercased (the
    /// diagnostics scanners lowercase log text before matching, which is
    /// why catalog validation refuses uppercase literals).
    #[must_use]
    pub fn matches(&self, text: &str) -> bool {
        self.pattern.is_match(text) && !self.excludes.is_match(text)
    }

    /// Byte offset of the first pattern match in `text`, if any.
    ///
    /// Pattern-only: the exclusions are not consulted. Use [`Self::matches`]
    /// for the full match decision.
    #[must_use]
    pub fn find(&self, text: &str) -> Option<usize> {
        self.pattern.find(text).map(|found| found.start())
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{Excludes, Scope, compile_excludes_with};
    use crate::contracts::{
        ContractError, CrashSignature, SIGNATURES_SCHEMA_VERSION, Severity, SignatureCatalog,
        Validate, parse_json,
    };

    fn assert_invalid(result: Result<(), ContractError>, field: &str, needle: &str) {
        match result {
            Err(ContractError::Invalid { field: got, reason }) => {
                assert_eq!(got, field);
                assert!(reason.contains(needle), "{reason:?} lacks {needle:?}");
            }
            other => panic!("expected Invalid for {field}, got {other:?}"),
        }
    }

    fn validate_one(entry: CrashSignature) -> Result<(), ContractError> {
        SignatureCatalog {
            schema_version: SIGNATURES_SCHEMA_VERSION,
            signatures: vec![entry],
        }
        .validate()
    }

    /// Whether `text` carries `entry` under the entry's own scope, the same
    /// convention the diagnostics scanner applies: the whole body for
    /// [`Scope::Body`], one line at a time for [`Scope::Line`]. Text is
    /// lowercased first, as the scanners do.
    fn matches_in_scope(entry: CrashSignature, text: &str) -> bool {
        let catalog = SignatureCatalog {
            schema_version: SIGNATURES_SCHEMA_VERSION,
            signatures: vec![entry],
        }
        .compile()
        .expect("compile catalog");
        let compiled = catalog.entries().next().expect("one entry");
        let lower = text.to_lowercase();
        match compiled.scope() {
            Scope::Body => compiled.matches(&lower),
            Scope::Line => lower.lines().any(|line| compiled.matches(line)),
        }
    }

    fn signature(id: &str, pattern: &str) -> CrashSignature {
        CrashSignature {
            id: id.to_owned(),
            pattern: pattern.to_owned(),
            advice: String::from("Check the GPU driver."),
            severity: Severity::Critical,
            excludes: Vec::new(),
            scope: Scope::Body,
        }
    }

    #[test]
    fn catalog_round_trips_through_json() {
        let catalog = SignatureCatalog {
            schema_version: SIGNATURES_SCHEMA_VERSION,
            signatures: vec![signature("device_lost", "vk_device_lost")],
        };
        let raw = serde_json::to_string(&catalog).expect("serialize catalog");
        let parsed: SignatureCatalog =
            parse_json(&raw, Path::new("signatures.json")).expect("parse catalog");
        assert_eq!(parsed, catalog);
    }

    #[test]
    fn scope_serializes_only_when_it_is_line_scope() {
        // Body is the default scope and writes nothing; Line is stored.
        let body = signature("body_scope", "ok");
        let raw = serde_json::to_string(&body).expect("serialize body scope");
        assert!(!raw.contains("\"scope\""), "{raw}");
        let mut line_scope = signature("line_scope", "ok");
        line_scope.scope = Scope::Line;
        let raw = serde_json::to_string(&line_scope).expect("serialize line scope");
        assert!(raw.contains("\"scope\":\"line\""), "{raw}");
        let parsed: CrashSignature = serde_json::from_str(&raw).expect("parse line scope");
        assert_eq!(parsed.scope, Scope::Line);
    }

    #[test]
    fn catalog_rejects_invalid_regex() {
        let catalog = SignatureCatalog {
            schema_version: SIGNATURES_SCHEMA_VERSION,
            signatures: vec![signature("broken", "(")],
        };
        assert!(catalog.validate().is_err());
    }

    #[test]
    fn compiled_catalog_applies_scope_exclusions_and_reports_ids() {
        let mut floor = signature("floor", "below the floor");
        floor.excludes = vec![String::from("precision")];
        floor.scope = Scope::Line;
        let catalog = SignatureCatalog {
            schema_version: SIGNATURES_SCHEMA_VERSION,
            signatures: vec![floor],
        };
        let compiled = catalog.compile().expect("compile catalog");
        let entry = compiled.entries().next().expect("one entry");
        assert_eq!(entry.id(), "floor");
        assert_eq!(entry.scope(), Scope::Line);
        assert_eq!(entry.signature().advice, "Check the GPU driver.");
        assert!(entry.matches("driver below the floor"));
        assert!(!entry.matches("precision: below the floor"));
    }

    #[test]
    fn catalog_rejects_patterns_that_can_never_match() {
        // An empty pattern matches every line: the signature would fire on
        // any log at all.
        assert_invalid(validate_one(signature("empty", "")), "pattern", "empty");
        // An empty exclusion matches everything too, so it would suppress
        // its signature forever.
        let mut suppressed = signature("suppressed", "ok");
        suppressed.excludes = vec![String::new()];
        assert_invalid(validate_one(suppressed), "excludes", "empty");
        // Log text is lowercased before matching: an uppercase literal can
        // never match, so it is rejected instead of silently never firing.
        assert_invalid(
            validate_one(signature("upper", "VK_DEVICE_LOST")),
            "pattern",
            "lowercase",
        );
        // Escaped class shorthands are regex syntax, not uppercase literals.
        validate_one(signature("classes", r"error[\s\S]*failed")).expect("escapes are allowed");
        // An inline case-insensitive flag makes uppercase meaningful again.
        validate_one(signature("folded", "(?i)VK_DEVICE_LOST")).expect("(?i) is allowed");
    }

    /// The uppercase heuristic reads regex structure, not raw characters:
    /// property names, negated classes and flag groups are not uppercase
    /// literals, and a `(?i` inside a class or an escaped `\(\?i` does not
    /// switch matching to case-insensitive.
    #[test]
    fn uppercase_heuristic_reads_structure_not_raw_text() {
        for pattern in [
            r"\p{L}+ error",
            r"\P{Lu}+ error",
            r"\x{4A} error",
            r"error[^A]",
            r"(?i:VK) device",
            r"(?i-m)UPPER",
            r"(?P<MyId>a)",
            r"(?<MyId>a)",
            r"[(?i]letter",
        ] {
            validate_one(signature("structured", pattern))
                .unwrap_or_else(|error| panic!("{pattern:?} should be allowed: {error}"));
        }
        for pattern in [
            // The scoped flag ends with its group.
            r"(?i:VK)DEVICE",
            // "(?i" inside a class is class content, not a flag.
            r"[(?i]B",
            // An escaped "(?i" is literal text.
            r"\(\?i\)B",
            // An escaped backslash does not escape the uppercase after it.
            r"\\A",
        ] {
            assert_invalid(
                validate_one(signature("bare", pattern)),
                "pattern",
                "lowercase",
            );
        }
    }

    #[test]
    fn body_scope_exclusions_suppress_across_lines() {
        let mut entry = signature("paired", r"whpx[\s\S]*failed");
        entry.excludes = vec![String::from("benign")];
        // Body scope: the exclusion sees the whole body, so a guard on one
        // line suppresses a match whose anchors sit on two different lines.
        assert!(matches_in_scope(entry.clone(), "whpx report\nfailed later"));
        assert!(!matches_in_scope(entry, "benign whpx report\nfailed later"));
    }

    #[test]
    fn caret_anchor_is_per_line_under_line_scope_but_body_start_under_body() {
        let mut entry = signature("anchored", "^error");
        // Body scope: `^` is the start of the whole log body.
        entry.scope = Scope::Body;
        assert!(matches_in_scope(entry.clone(), "ERROR at the top"));
        assert!(!matches_in_scope(entry.clone(), "prefix\nERROR below"));
        // Line scope: every line is matched on its own, so `^` anchors each.
        entry.scope = Scope::Line;
        assert!(matches_in_scope(entry.clone(), "prefix\nERROR below"));
        assert!(!matches_in_scope(entry, "prefix ERROR inline"));
    }

    #[test]
    fn any_exclusion_suppresses_a_match() {
        let mut entry = signature("guarded", "device lost");
        entry.excludes = vec![String::from("precision"), String::from("benign")];
        let catalog = SignatureCatalog {
            schema_version: SIGNATURES_SCHEMA_VERSION,
            signatures: vec![entry],
        };
        let compiled = catalog.compile().expect("compile catalog");
        let compiled = compiled.entries().next().expect("one entry");
        assert!(compiled.matches("device lost"));
        assert!(!compiled.matches("precision: device lost"));
        assert!(!compiled.matches("benign device lost"));
    }

    #[test]
    fn compile_rejects_an_invalid_exclusion() {
        let mut broken = signature("broken", "ok");
        broken.excludes = vec![String::from("(")];
        let catalog = SignatureCatalog {
            schema_version: SIGNATURES_SCHEMA_VERSION,
            signatures: vec![broken],
        };
        assert!(catalog.compile().is_err());
    }

    #[test]
    fn a_set_only_size_failure_falls_back_to_individual_excludes() {
        let excludes = vec![String::from("precision"), String::from("benign")];
        // A tiny size limit fails the combined automaton while both
        // expressions still compile on their own: the catalog must keep
        // working instead of rejecting (or lazily panicking on) the set.
        let compiled = compile_excludes_with("guarded", &excludes, |excludes| {
            regex::RegexSetBuilder::new(excludes).size_limit(16).build()
        })
        .expect("a set-only failure must not reject the exclusions");
        assert!(
            matches!(&compiled, Excludes::Each(_)),
            "the per-pattern form must be kept when the set is too large"
        );
        assert!(compiled.is_match("precision: device lost"));
        assert!(!compiled.is_match("device lost"));
    }
}
