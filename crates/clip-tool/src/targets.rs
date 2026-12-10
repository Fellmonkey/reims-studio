//! Pure selection-target resolution: which MIME types a payload is
//! advertised under, and how a request for a named target is answered.
//!
//! The serving loop is Linux-only, so these items are gated
//! `#[cfg(any(target_os = "linux", test))]` rather than silenced as
//! dead code: on other platforms they are compiled only for the
//! unit tests below.

/// Whether `mime` is a text type whose payload can also be served as
/// the classic text aliases (`UTF8_STRING`, `STRING`, `text/plain`,
/// `text/plain;charset=utf-8`): every `text/*` type, plus the named
/// text atoms themselves.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn is_text_mime(mime: &str) -> bool {
    let lower = mime.to_ascii_lowercase();
    lower.starts_with("text/")
        || lower == "utf8_string"
        || lower == "string"
        || lower == "compound_text"
}

/// Text alias targets offered alongside a text payload, after the
/// payload's own MIME type.
#[cfg(any(target_os = "linux", test))]
pub(crate) const TEXT_ALIASES: [&str; 4] = [
    "UTF8_STRING",
    "STRING",
    "text/plain",
    "text/plain;charset=utf-8",
];

/// The `TARGETS` listing for a selection owned with payload type
/// `mime`: `TARGETS` first, then the payload MIME (the requested
/// type leads, mirroring `wl-paste --list-types`/`xclip -t TARGETS`
/// listings), then — for text types only — the text aliases.
/// Case-insensitive duplicates are dropped keeping first spelling.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn targets_for(mime: &str) -> Vec<String> {
    fn push_unique(targets: &mut Vec<String>, candidate: &str) {
        if !targets
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(candidate))
        {
            targets.push(candidate.to_string());
        }
    }
    let mut targets = vec!["TARGETS".to_string()];
    push_unique(&mut targets, mime);
    if is_text_mime(mime) {
        for alias in TEXT_ALIASES {
            push_unique(&mut targets, alias);
        }
    }
    targets
}

/// How a `SelectionRequest` for `requested` (atom *name*) is answered
/// when we own the selection with payload type `payload_mime`.
#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ResolvedTarget {
    /// Reply with the format-32 atom list from [`targets_for`].
    Targets,
    /// Reply with the ownership timestamp (format 32, `INTEGER`).
    Timestamp,
    /// Reply with the payload bytes (property type = requested atom).
    Payload,
    /// Refuse: SelectionNotify property `None`.
    Refuse,
}

/// Pure request-target resolution (case-insensitive on names): exact
/// payload MIME and, for text payloads, the text aliases serve the
/// payload; `TARGETS`/`TIMESTAMP` are synthesized; everything else
/// (including text aliases for a non-text payload) is refused.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn resolve_requested_target(requested: &str, payload_mime: &str) -> ResolvedTarget {
    if requested.eq_ignore_ascii_case("TARGETS") {
        ResolvedTarget::Targets
    } else if requested.eq_ignore_ascii_case("TIMESTAMP") {
        ResolvedTarget::Timestamp
    } else if requested.eq_ignore_ascii_case(payload_mime)
        || (is_text_mime(payload_mime)
            && TEXT_ALIASES
                .iter()
                .any(|alias| alias.eq_ignore_ascii_case(requested)))
    {
        ResolvedTarget::Payload
    } else {
        ResolvedTarget::Refuse
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ResolvedTarget, TEXT_ALIASES, is_text_mime, resolve_requested_target, targets_for,
    };

    #[test]
    fn text_aliases_are_the_four_advertised_aliases() {
        assert_eq!(
            TEXT_ALIASES,
            [
                "UTF8_STRING",
                "STRING",
                "text/plain",
                "text/plain;charset=utf-8",
            ]
        );
    }

    #[test]
    fn targets_for_text_types_include_aliases_after_the_payload_mime() {
        assert_eq!(
            targets_for("text/uri-list"),
            vec![
                "TARGETS",
                "text/uri-list",
                "UTF8_STRING",
                "STRING",
                "text/plain",
                "text/plain;charset=utf-8",
            ]
        );
        // The payload mime itself leads even when it is an alias name.
        assert_eq!(
            targets_for("UTF8_STRING"),
            vec![
                "TARGETS",
                "UTF8_STRING",
                "STRING",
                "text/plain",
                "text/plain;charset=utf-8",
            ]
        );
        assert_eq!(
            targets_for("text/plain;charset=utf-8"),
            vec![
                "TARGETS",
                "text/plain;charset=utf-8",
                "UTF8_STRING",
                "STRING",
                "text/plain",
            ]
        );
    }

    #[test]
    fn targets_for_non_text_types_have_no_aliases() {
        assert_eq!(targets_for("image/png"), vec!["TARGETS", "image/png"]);
        assert_eq!(
            targets_for("application/octet-stream"),
            vec!["TARGETS", "application/octet-stream"]
        );
    }

    #[test]
    fn forwarded_request_resolution_covers_payload_aliases_and_refusals() {
        // Exact payload, aliases for text, synthesized targets.
        assert_eq!(
            resolve_requested_target("text/uri-list", "text/uri-list"),
            ResolvedTarget::Payload
        );
        assert_eq!(
            resolve_requested_target("UTF8_STRING", "text/uri-list"),
            ResolvedTarget::Payload
        );
        assert_eq!(
            resolve_requested_target("text/plain", "UTF8_STRING"),
            ResolvedTarget::Payload
        );
        assert_eq!(
            resolve_requested_target("targets", "image/png"),
            ResolvedTarget::Targets
        );
        assert_eq!(
            resolve_requested_target("TIMESTAMP", "image/png"),
            ResolvedTarget::Timestamp
        );
        // Non-text payloads refuse text aliases; unknown types refuse.
        assert_eq!(
            resolve_requested_target("UTF8_STRING", "image/png"),
            ResolvedTarget::Refuse
        );
        assert_eq!(
            resolve_requested_target("image/jpeg", "image/png"),
            ResolvedTarget::Refuse
        );
        assert_eq!(
            resolve_requested_target("MULTIPLE", "text/plain"),
            ResolvedTarget::Refuse,
            "MULTIPLE is not advertised, so it is refused"
        );
    }

    #[test]
    fn is_text_mime_classifies_types_and_named_atoms() {
        assert!(is_text_mime("text/plain"));
        assert!(is_text_mime("text/uri-list"));
        assert!(is_text_mime("TEXT/PLAIN"));
        assert!(is_text_mime("UTF8_STRING"));
        assert!(is_text_mime("STRING"));
        assert!(!is_text_mime("image/png"));
        assert!(!is_text_mime("application/pdf"));
    }
}
