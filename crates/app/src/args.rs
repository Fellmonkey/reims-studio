//! Shell-quoted argument strings for `reims-ctl` VM records.
//!
//! The launcher and the bundled `reims-ctl` exchange QEMU arguments as one
//! string in `vm.toml` (`extra_args`), so paths with spaces must survive a
//! split/join round trip. This leaf module owns that quoting once; the
//! suspend/resume flow and the VM-extra-args readers both go through it
//! instead of depending on each other for it.

/// Single-quotes `value` for a POSIX shell script: wrapped in `'...'`,
/// with each embedded `'` spelled `'\''` (close, escaped quote, reopen)
/// — the only character that needs escaping inside single quotes. The
/// one canonical implementation; `vm::shell_quote` and the update
/// installer helpers delegate here.
pub(crate) fn shell_quote_str(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// Splits a shell-quoted argument string, honouring single and double quotes.
///
/// Escaping follows the shell it mimics: outside quotes a backslash escapes
/// the next character; inside double quotes only `$`, `` ` ``, `"`, `\` and
/// newline are escapable (any other backslash stays literal, so a quoted
/// Windows path like `"C:\qemu\share"` keeps its separators); inside single
/// quotes nothing is escaped. A quote opens a token even when it ends up
/// empty, so `""` is one empty argument and survives the round trip.
pub(crate) fn split_args(input: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut started = false;
    let mut characters = input.chars().peekable();
    while let Some(character) = characters.next() {
        if escaped {
            current.push(character);
            escaped = false;
            started = true;
            continue;
        }
        match character {
            '\\' if !in_single => {
                if in_double {
                    match characters.peek() {
                        Some('$' | '`' | '"' | '\\') => {
                            if let Some(escaped_character) = characters.next() {
                                current.push(escaped_character);
                            }
                            started = true;
                        }
                        Some('\n') => {
                            // Backslash-newline is a line continuation.
                            characters.next();
                        }
                        _ => {
                            // Not escapable inside double quotes: literal.
                            current.push(character);
                            started = true;
                        }
                    }
                } else {
                    escaped = true;
                }
            }
            '\'' if !in_double => {
                in_single = !in_single;
                started = true;
            }
            '"' if !in_single => {
                in_double = !in_double;
                started = true;
            }
            character if character.is_whitespace() && !in_single && !in_double => {
                if started {
                    tokens.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            character => {
                current.push(character);
                started = true;
            }
        }
    }
    if started {
        tokens.push(current);
    }
    tokens
}

pub(crate) fn join_args(tokens: &[String]) -> String {
    tokens
        .iter()
        .map(|token| {
            if token.is_empty()
                || token.chars().any(|character| {
                    character.is_whitespace() || matches!(character, '"' | '\'' | '\\')
                })
            {
                format!("\"{}\"", token.replace('\\', "\\\\").replace('"', "\\\""))
            } else {
                token.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Removes `-incoming defer` arguments, leaving every other argument intact.
pub(crate) fn strip_incoming_defer(existing: &str) -> String {
    let tokens = split_args(existing);
    let mut cleaned = Vec::new();
    let mut index = 0;
    while index < tokens.len() {
        if tokens[index] == "-incoming" && tokens.get(index + 1).is_some_and(|next| next == "defer")
        {
            index += 2;
            continue;
        }
        if tokens[index] != "-incoming=defer" {
            cleaned.push(tokens[index].clone());
        }
        index += 1;
    }
    join_args(&cleaned)
}

/// Appends `-incoming defer` to an extra-args string, idempotently.
pub(crate) fn merge_incoming_defer(existing: &str) -> String {
    let base = strip_incoming_defer(existing);
    if base.is_empty() {
        String::from("-incoming defer")
    } else {
        format!("{base} -incoming defer")
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use crate::args::{join_args, merge_incoming_defer, split_args, strip_incoming_defer};

    #[test]
    fn incoming_defer_args_are_merged_idempotently() {
        let once = merge_incoming_defer("-L \"C:/x y/qemu\"");
        assert!(once.ends_with(" -incoming defer"));
        assert_eq!(merge_incoming_defer(&once), once);
        assert_eq!(strip_incoming_defer("-incoming=defer -L x"), "-L x");
        assert_eq!(merge_incoming_defer(""), "-incoming defer");
    }

    #[test]
    fn split_and_join_round_trip_quoted_paths() {
        let joined = join_args(&[
            String::from("-L"),
            String::from("D:/portable macOS/engines/e1/share/qemu"),
        ]);
        assert_eq!(joined, "-L \"D:/portable macOS/engines/e1/share/qemu\"");
        assert_eq!(
            split_args(&joined),
            ["-L", "D:/portable macOS/engines/e1/share/qemu"]
        );
        assert_eq!(split_args("-incoming defer"), ["-incoming", "defer"]);
    }

    /// Inside double quotes only `$`, `` ` ``, `"`, `\` and newline are
    /// escapable: a Windows path keeps its backslashes (the old rule ate
    /// them, permanently corrupting `extra_args` on a provision round trip),
    /// while the shell-escaped forms still decode.
    #[test]
    fn double_quotes_keep_literal_backslashes_and_unescape_only_the_shell_set() {
        assert_eq!(
            split_args(r#"-L "C:\qemu\share" -m 4096"#),
            [r"-L", r"C:\qemu\share", r"-m", r"4096"]
        );
        assert_eq!(
            split_args(r#""C:\Program Files\qemu""#),
            [r"C:\Program Files\qemu"]
        );
        // Escapable inside double quotes.
        assert_eq!(split_args(r#""a\"b""#), [r#"a"b"#]);
        assert_eq!(split_args(r#""a\\b""#), [r"a\b"]);
        assert_eq!(split_args(r#""a\$b""#), [r"a$b"]);
        assert_eq!(split_args(r#""a\`b""#), ["a`b"]);
        // Backslash-newline is a line continuation inside double quotes.
        assert_eq!(split_args("\"a\\\nb\""), ["ab"]);
        // Outside quotes everything is escapable, as before.
        assert_eq!(split_args(r"a\ b"), ["a b"]);
        // Single quotes stay literal.
        assert_eq!(split_args(r"'C:\qemu\share'"), [r"C:\qemu\share"]);
    }

    /// A quote opens a token even when it contributes no characters: `""`
    /// is one empty argument (the old code dropped it, shifting every
    /// later argument on a join/split round trip).
    #[test]
    fn empty_quoted_tokens_survive() {
        assert_eq!(split_args(r#""""#), [""]);
        assert_eq!(split_args("''"), [""]);
        assert_eq!(split_args(r#"a "" b"#), ["a", "", "b"]);
        assert_eq!(split_args(r#"a ""b"#), ["a", "b"]);
        assert_eq!(split_args("   "), Vec::<String>::new());
    }

    proptest! {
        /// Any token list survives join → split, including one empty token:
        /// quoting is exactly the inverse of the splitter's rules.
        #[test]
        fn join_then_split_round_trips_arbitrary_tokens(
            mut tokens in proptest::collection::vec(any::<String>(), 0..6),
        ) {
            tokens.insert(tokens.len() / 2, String::new());
            prop_assert_eq!(split_args(&join_args(&tokens)), tokens);
        }
    }
}
