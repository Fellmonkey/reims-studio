//! Pure selection-target resolution: which MIME types a payload is
//! advertised under, and how a request for a named target is answered.
//!
//! The serving loop is Linux-only, so these items are gated
//! `#[cfg(any(target_os = "linux", test))]` rather than silenced as
//! dead code: on other platforms they are compiled only for the
//! unit tests below.

#[cfg(any(target_os = "linux", test))]
use std::collections::HashMap;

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

/// Atom -> resolution table for the serving request path, built once
/// at startup from the interned atom ids: every advertised target
/// (in `TARGETS` reply order) plus the synthesized `TIMESTAMP`.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn serving_target_map(
    mime: &str,
    advertised_atoms: &[u32],
    timestamp_atom: u32,
) -> HashMap<u32, ResolvedTarget> {
    let mut table = HashMap::with_capacity(advertised_atoms.len() + 1);
    for (name, &atom) in targets_for(mime).iter().zip(advertised_atoms) {
        table.insert(atom, resolve_requested_target(name, mime));
    }
    table.insert(timestamp_atom, ResolvedTarget::Timestamp);
    table
}

/// Resolves one requested target atom: a table hit answers directly,
/// while an atom the table does not know (a differently-cased spelling
/// interns as its own atom) falls back to the server's name and the
/// pure case-insensitive resolver - exactly the pre-table behaviour.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn resolve_target_atom(
    table: &HashMap<u32, ResolvedTarget>,
    atom: u32,
    name_of: impl FnOnce(u32) -> Option<String>,
    payload_mime: &str,
) -> ResolvedTarget {
    match table.get(&atom) {
        Some(&resolved) => resolved,
        None => resolve_requested_target(&name_of(atom).unwrap_or_default(), payload_mime),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ResolvedTarget, TEXT_ALIASES, is_text_mime, resolve_requested_target, resolve_target_atom,
        serving_target_map, targets_for,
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
    fn atom_table_answers_known_targets_without_name_round_trips() {
        use std::cell::Cell;
        use std::collections::HashMap;

        // Minimal fake X server: atom ids are assigned in intern
        // order and GetAtomName round trips are counted.
        struct FakeServer {
            names: HashMap<u32, String>,
            next_atom: u32,
            name_round_trips: Cell<usize>,
        }
        impl FakeServer {
            fn new() -> Self {
                Self {
                    names: HashMap::new(),
                    next_atom: 1,
                    name_round_trips: Cell::new(0),
                }
            }
            fn intern(&mut self, name: &str) -> u32 {
                let atom = self.next_atom;
                self.next_atom += 1;
                self.names.insert(atom, name.to_string());
                atom
            }
            fn atom_name(&self, atom: u32) -> Option<String> {
                self.name_round_trips.set(self.name_round_trips.get() + 1);
                self.names.get(&atom).cloned()
            }
        }

        let mime = "text/uri-list";
        let mut server = FakeServer::new();
        let target_names = targets_for(mime);
        let target_atoms: Vec<u32> = target_names
            .iter()
            .map(|name| server.intern(name))
            .collect();
        let timestamp_atom = server.intern("TIMESTAMP");
        let table = serving_target_map(mime, &target_atoms, timestamp_atom);

        // Requests: advertised targets, TIMESTAMP, repeats, and one
        // odd spelling that interns as its own atom.
        let odd = server.intern("utf8_string");
        let mut requests = target_atoms.clone();
        requests.push(timestamp_atom);
        requests.extend(target_atoms.iter().copied());
        requests.push(odd);

        // Before: every request asks the server for the atom's name.
        let before: Vec<ResolvedTarget> = requests
            .iter()
            .map(|&atom| {
                let name = server.atom_name(atom).unwrap_or_default();
                resolve_requested_target(&name, mime)
            })
            .collect();
        let round_trips_before = server.name_round_trips.get();

        // After: table lookup; only the unknown spelling needs a name.
        server.name_round_trips.set(0);
        let after: Vec<ResolvedTarget> = requests
            .iter()
            .map(|&atom| resolve_target_atom(&table, atom, |a| server.atom_name(a), mime))
            .collect();
        let round_trips_after = server.name_round_trips.get();

        println!(
            "target resolution, {} requests: before {round_trips_before} GetAtomName round trips; \
             after {round_trips_after} (only atoms missing from the {}-entry table)",
            requests.len(),
            table.len(),
        );
        assert_eq!(
            before, after,
            "atom lookup must resolve exactly like name resolution"
        );
        assert_eq!(round_trips_before, requests.len());
        assert_eq!(
            round_trips_after, 1,
            "only the odd spelling misses the table"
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
