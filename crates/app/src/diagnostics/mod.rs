//! Redacted diagnostics-export bundle builder.
//!
//! The caller supplies raw log text, an already serialized configuration
//! value, and precomputed diagnostic lines. This facade splits the
//! pipeline into four submodules and re-exports their `pub(crate)`
//! surface so callers keep using `crate::diagnostics::*` unchanged:
//!
//! - `redact`: the privacy pass (path, credential, address, and
//!   identifier redaction), log truncation, and the doctor-findings
//!   line format.
//! - `analyze`: known log-signature detection over log bodies.
//! - `zip`: `crc32`, the deterministic stored `ZIP` writer, and the
//!   fixed-point bundle assembly.
//! - `bundle`: bundle types and entry texts, export IO
//!   (`write_export` / `write_export_detailed`), and on-disk log
//!   discovery / tail reads.
//!
//! Keeping those steps here redacts recognized secrets and paths so
//! the bundle is safer to share, and reproducible for the same input.

mod analyze;
mod bundle;
mod redact;
mod zip;

#[cfg(test)]
mod tests;

// Glob facade (the `vm/mod.rs` precedent): re-exports every `pub(crate)`
// item of the submodules at the `diagnostics::` path, so callers are
// unchanged. Per-item re-exports would warn `unused_imports` for the
// items only consumed inside this module tree or by its tests.
pub(crate) use analyze::*;
pub(crate) use bundle::*;
pub(crate) use redact::*;
// The zip surface is a pinned contract (see the `#[allow(dead_code)]` on
// the builders in zip.rs): production code packs bundles through the
// shared builder internally, so in non-test builds these names are only
// consumed via `diagnostics::` by the diagnostics tests.
#[allow(
    unused_imports,
    reason = "pinned bundle-builder surface consumed via diagnostics:: by tests"
)]
pub(crate) use zip::*;
