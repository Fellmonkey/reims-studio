//! Command-line parsing: pure `argv` → [`ParsedArgs`] canonicalization.

/// Help text printed by `--help`/`-h` and on usage errors.
pub(crate) const USAGE: &str = "\
reims-clip-tool — bundled clipboard helper (native X11, and XWayland under Wayland; pure Wayland delegates to wl-copy/wl-paste)

USAGE:
  reims-clip-tool -selection clipboard -t <mime>            write stdin as the clipboard selection
  reims-clip-tool -o -selection clipboard -t <mime>        read the clipboard selection to stdout
  reims-clip-tool -o -selection clipboard -t TARGETS       list the selection's targets
  reims-clip-tool --type <mime>                            wl-style write
  reims-clip-tool -t <mime>                                wl-style read/write (paste-named: read)
  reims-clip-tool --list-types                             wl-style targets listing

OPTIONS:
  -t, --type, --target <mime>   MIME target (default text/plain; TARGETS lists targets on reads)
  -o                            read mode (xclip spelling)
  -i                            write mode (xclip spelling)
  -selection, --selection <s>   selection name, case-insensitive (default CLIPBOARD)
  --primary                     PRIMARY selection (wl spelling)
  --clipboard                   CLIPBOARD selection (wl spelling)
  --list-types                  targets listing (wl spelling)
  --version                     print version
  -h, --help                    print this help

Payloads pass through stdin/stdout as raw bytes. Writes daemonize: the
process exits 0 once a detached child owns the selection and serves it
until replaced. Exit codes: 0 ok, 1 runtime failure, 2 usage error.

Precedence and values starting with '-':
  -o wins over -i when both are given, and --list-types wins over both.
  The value options (-t/--type/--target, -selection/--selection) consume
  the next argument as their value even when it starts with '-'; a value
  such as '--type=<mime>' may be spelled with '=' instead.";

/// What the invocation asks for. Pure data, decided by [`parse_args`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Mode {
    /// stdin payload → own the selection under `mime`.
    Write,
    /// selection `mime` → stdout.
    Read,
    /// selection targets → stdout, one per line.
    ListTargets,
    /// `--help` / `-h`.
    Help,
    /// `--version`.
    Version,
}

/// A parsed, canonicalized invocation: selection is upper-cased
/// (`CLIPBOARD`/`PRIMARY`/…), `mime` is the target as given (or the
/// documented default for the mode).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedArgs {
    pub(crate) mode: Mode,
    pub(crate) selection: String,
    pub(crate) mime: String,
}

/// Canonicalizes a selection name: trimmed and upper-cased so
/// `clipboard`, `CLIPBOARD` and `Clipboard` all intern the same atom.
fn normalize_selection(raw: &str) -> String {
    raw.trim().to_ascii_uppercase()
}

/// Parses `args` (without argv\[0\]) for the program named `program`
/// (basename only matters: a `…paste…` name defaults to read mode,
/// like `wl-paste`; everything else defaults to write, like
/// `wl-copy`/`xclip`). Pure — no environment or filesystem access.
pub(crate) fn parse_args(program: &str, args: &[String]) -> Result<ParsedArgs, String> {
    let basename = program
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(program)
        .to_ascii_lowercase();
    let default_read = basename.contains("paste");

    let mut output = false;
    let mut input = false;
    let mut list_types = false;
    let mut selection = "CLIPBOARD".to_string();
    let mut mime: Option<String> = None;

    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        // `--name=value` spellings for the value options.
        if let Some(value) = arg
            .strip_prefix("--type=")
            .or_else(|| arg.strip_prefix("--target="))
        {
            mime = Some(value.to_string());
            index += 1;
            continue;
        }
        if let Some(value) = arg.strip_prefix("--selection=") {
            selection = normalize_selection(value);
            index += 1;
            continue;
        }
        match arg.as_str() {
            "-h" | "--help" => {
                return Ok(ParsedArgs {
                    mode: Mode::Help,
                    selection,
                    mime: String::new(),
                });
            }
            "--version" => {
                return Ok(ParsedArgs {
                    mode: Mode::Version,
                    selection,
                    mime: String::new(),
                });
            }
            "-o" => output = true,
            "-i" => input = true,
            "--list-types" => list_types = true,
            "--primary" => selection = "PRIMARY".to_string(),
            "--clipboard" => selection = "CLIPBOARD".to_string(),
            "-t" | "--type" | "--target" => {
                let Some(value) = args.get(index + 1) else {
                    return Err(format!("option `{arg}` needs a value"));
                };
                mime = Some(value.clone());
                index += 1;
            }
            "-selection" | "--selection" => {
                let Some(value) = args.get(index + 1) else {
                    return Err(format!("option `{arg}` needs a value"));
                };
                selection = normalize_selection(value);
                index += 1;
            }
            other if other.starts_with('-') && other.len() > 1 => {
                return Err(format!("unknown option `{other}`"));
            }
            other => {
                return Err(format!(
                    "unexpected positional argument `{other}` (payloads go through stdin)"
                ));
            }
        }
        index += 1;
    }

    if selection.is_empty() {
        return Err("empty selection name".to_string());
    }

    // `-o` wins over `-i`; `--list-types` wins over both (see USAGE).
    let mode = if list_types {
        Mode::ListTargets
    } else if output {
        Mode::Read
    } else if input {
        Mode::Write
    } else if default_read {
        Mode::Read
    } else {
        Mode::Write
    };

    let mime = mime.unwrap_or_else(|| "text/plain".to_string());
    if mime.trim().is_empty() {
        return Err("empty MIME target".to_string());
    }
    if mode == Mode::Write && mime.eq_ignore_ascii_case("TARGETS") {
        return Err("TARGETS is a read-only listing target, not a write type".to_string());
    }
    let (mode, mime) = if mode == Mode::Read && mime.eq_ignore_ascii_case("TARGETS") {
        (Mode::ListTargets, "TARGETS".to_string())
    } else {
        (mode, mime)
    };

    Ok(ParsedArgs {
        mode,
        selection,
        mime,
    })
}

#[cfg(test)]
mod tests {
    use super::{Mode, ParsedArgs, parse_args};

    fn parse(program: &str, args: &[&str]) -> ParsedArgs {
        let owned: Vec<String> = args.iter().map(|a| (*a).to_string()).collect();
        match parse_args(program, &owned) {
            Ok(parsed) => parsed,
            Err(error) => panic!("expected successful parse, got: {error}"),
        }
    }

    fn parse_err(args: &[&str]) -> String {
        let owned: Vec<String> = args.iter().map(|a| (*a).to_string()).collect();
        match parse_args("reims-clip-tool", &owned) {
            Ok(parsed) => panic!("expected parse error, got: {parsed:?}"),
            Err(error) => error,
        }
    }

    #[test]
    fn parses_xclip_write_read_and_targets_shapes() {
        // The exact shapes reims-platform's Linux path spawns.
        assert_eq!(
            parse(
                "reims-clip-tool",
                &["-selection", "clipboard", "-t", "text/uri-list"]
            ),
            ParsedArgs {
                mode: Mode::Write,
                selection: "CLIPBOARD".to_string(),
                mime: "text/uri-list".to_string(),
            }
        );
        assert_eq!(
            parse(
                "reims-clip-tool",
                &["-o", "-selection", "clipboard", "-t", "image/png"]
            ),
            ParsedArgs {
                mode: Mode::Read,
                selection: "CLIPBOARD".to_string(),
                mime: "image/png".to_string(),
            }
        );
        assert_eq!(
            parse(
                "reims-clip-tool",
                &["-o", "-selection", "clipboard", "-t", "TARGETS"]
            ),
            ParsedArgs {
                mode: Mode::ListTargets,
                selection: "CLIPBOARD".to_string(),
                mime: "TARGETS".to_string(),
            }
        );
    }

    #[test]
    fn parses_wl_style_shapes() {
        assert_eq!(
            parse("reims-clip-tool", &["--type", "image/png"]).mode,
            Mode::Write
        );
        assert_eq!(
            parse("reims-clip-tool", &["--type=image/png"]).mime,
            "image/png"
        );
        assert_eq!(
            parse("wl-copy", &["-t", "text/plain"]).mode,
            Mode::Write,
            "copy-named invocation defaults to write"
        );
        assert_eq!(
            parse("wl-paste", &["-t", "text/plain"]).mode,
            Mode::Read,
            "paste-named invocation defaults to read"
        );
        assert_eq!(
            parse("/usr/bin/wl-paste", &["--list-types"]).mode,
            Mode::ListTargets
        );
        assert_eq!(
            parse("reims-clip-tool", &["--primary", "--type", "text/plain"]).selection,
            "PRIMARY"
        );
    }

    #[test]
    fn selection_names_are_case_insensitive() {
        for spelling in ["clipboard", "CLIPBOARD", "Clipboard"] {
            assert_eq!(
                parse(
                    "reims-clip-tool",
                    &["-selection", spelling, "-t", "text/plain"]
                )
                .selection,
                "CLIPBOARD"
            );
        }
        assert_eq!(
            parse(
                "reims-clip-tool",
                &["-selection", "primary", "-t", "text/plain"]
            )
            .selection,
            "PRIMARY"
        );
    }

    #[test]
    fn defaults_are_documented_and_explicit() {
        let write = parse("reims-clip-tool", &[]);
        assert_eq!(write.mode, Mode::Write);
        assert_eq!(write.mime, "text/plain");
        let read = parse("wl-paste", &[]);
        assert_eq!(read.mode, Mode::Read);
        assert_eq!(read.mime, "text/plain");
        assert_eq!(parse("reims-clip-tool", &["--help"]).mode, Mode::Help);
        assert_eq!(parse("reims-clip-tool", &["--version"]).mode, Mode::Version);
    }

    #[test]
    fn parse_rejects_unknown_options_missing_values_and_positionals() {
        assert!(parse_err(&["--frobnicate"]).contains("unknown option"));
        assert!(parse_err(&["-t"]).contains("needs a value"));
        assert!(parse_err(&["-selection"]).contains("needs a value"));
        assert!(parse_err(&["hello"]).contains("positional"));
        // TARGETS cannot be a write type.
        assert!(parse_err(&["-t", "TARGETS"]).contains("TARGETS"));
        assert!(parse_err(&["-t", ""]).contains("empty"));
    }

    #[test]
    fn output_flag_wins_over_input_flag() {
        // Documented in USAGE: `-o` is checked before `-i`.
        assert_eq!(
            parse("reims-clip-tool", &["-o", "-i", "-t", "text/plain"]).mode,
            Mode::Read
        );
        assert_eq!(
            parse("reims-clip-tool", &["-i", "-o", "-t", "text/plain"]).mode,
            Mode::Read
        );
        assert_eq!(
            parse("reims-clip-tool", &["--list-types", "-o"]).mode,
            Mode::ListTargets,
            "--list-types wins over -o/-i"
        );
    }

    #[test]
    fn dash_prefixed_values_are_consumed_as_values() {
        // Documented in USAGE: the next argv is the value even if it
        // starts with '-'.
        assert_eq!(
            parse("reims-clip-tool", &["-t", "-odd/mime"]).mime,
            "-odd/mime"
        );
    }
}
