//! Crash-signature catalog (`signatures.json`).

use std::fmt;

use regex::Regex;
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
    fn compile(&self) -> Result<CompiledSignature, ContractError> {
        let pattern = compile_pattern(&self.id, &self.pattern)?;
        let excludes = self
            .excludes
            .iter()
            .map(|exclude| compile_pattern(&self.id, exclude))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(CompiledSignature {
            signature: self.clone(),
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

impl Validate for CrashSignature {
    fn validate(&self) -> Result<(), ContractError> {
        ContractError::require_name("id", &self.id, "unsafe identifier")?;
        ContractError::require(!self.advice.is_empty(), "advice", "must not be empty")?;
        self.compile().map(|_| ())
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
    /// # Errors
    ///
    /// Returns [`ContractError::Pattern`] when a regular expression is invalid.
    pub fn compile(&self) -> Result<CompiledCatalog, ContractError> {
        let entries = self
            .signatures
            .iter()
            .map(CrashSignature::compile)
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
    signature: CrashSignature,
    pattern: Regex,
    excludes: Vec<Regex>,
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
    #[must_use]
    pub fn matches(&self, text: &str) -> bool {
        self.pattern.is_match(text) && !self.excludes.iter().any(|exclude| exclude.is_match(text))
    }

    /// Byte offset of the first pattern match in `text`, if any.
    #[must_use]
    pub fn find(&self, text: &str) -> Option<usize> {
        self.pattern.find(text).map(|found| found.start())
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::Scope;
    use crate::contracts::{
        CrashSignature, SIGNATURES_SCHEMA_VERSION, Severity, SignatureCatalog, Validate, parse_json,
    };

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
            signatures: vec![signature("device_lost", "VK_DEVICE_LOST")],
        };
        let raw = serde_json::to_string(&catalog).expect("serialize catalog");
        let parsed: SignatureCatalog =
            parse_json(&raw, Path::new("signatures.json")).expect("parse catalog");
        assert_eq!(parsed, catalog);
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
    fn compile_rejects_an_invalid_exclusion() {
        let mut broken = signature("broken", "ok");
        broken.excludes = vec![String::from("(")];
        let catalog = SignatureCatalog {
            schema_version: SIGNATURES_SCHEMA_VERSION,
            signatures: vec![broken],
        };
        assert!(catalog.compile().is_err());
    }
}
