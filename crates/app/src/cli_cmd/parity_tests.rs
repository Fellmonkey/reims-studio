//! CLI/pipe parity ratchet.
//!
//! [`ROWS`] is the one declaration of every command the `execute`
//! dispatcher serves: its path, a minimal argument list, the flags of that
//! invocation, whether HELP lists it, and whether dispatch keeps it local or
//! prefers the running GUI instance over the pipe. The three tests pin the
//! table against the dispatcher's own match arms, against `help_outcome`'s
//! JSON command list and against the live routing decision, so a new arm, a
//! missing HELP entry or a moved local-only command fails here until the
//! table is updated deliberately.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::{Flags, dispatch_for_cli, is_local_only, parse_cli};

/// How long one row's dispatch may take before the route probe gives up.
const PROBE_TIMEOUT: Duration = Duration::from_secs(30);

/// Where dispatch sends one command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Route {
    /// Executes in-process; never sent over the single-instance pipe.
    Local,
    /// Prefers the running GUI instance (falls back to local when none answers).
    Served,
}

/// One command of the CLI surface.
struct Row {
    /// Command words as `parse_cli` splits them (`&[]` is the bare invocation).
    path: &'static [&'static str],
    /// Minimal trailing arguments. The route probe executes local rows, so
    /// their arguments must stay side-effect free.
    args: &'static [&'static str],
    /// Flags of the minimal invocation.
    flags: fn() -> Flags,
    /// Whether `help_outcome`'s JSON command list names this command.
    documented: bool,
    /// Where dispatch sends it.
    route: Route,
}

/// Builds one table row, so [`ROWS`] stays one line per command.
const fn row(
    path: &'static [&'static str],
    args: &'static [&'static str],
    flags: fn() -> Flags,
    documented: bool,
    route: Route,
) -> Row {
    Row {
        path,
        args,
        flags,
        documented,
        route,
    }
}

/// The default flag set.
fn plain() -> Flags {
    Flags::default()
}

/// `--yes` for a destructive command.
fn confirmed() -> Flags {
    Flags {
        yes: true,
        ..Flags::default()
    }
}

/// Every command the `execute` dispatcher serves, in arm order.
///
/// `documented` mirrors `help_outcome`'s JSON command list exactly (a row
/// missing from HELP must be listed in [`NOT_LISTED`] with a reason), and
/// `route` mirrors `is_local_only` (checked live by
/// [`served_and_local_commands_take_their_declared_routes`]).
const ROWS: &[Row] = &[
    // Help surface: the bare invocation and its three aliases.
    row(&[], &[], plain, false, Route::Served),
    row(&["help"], &[], plain, false, Route::Served),
    row(&["--help"], &[], plain, false, Route::Served),
    row(&["-h"], &[], plain, false, Route::Served),
    row(&["version"], &[], plain, true, Route::Served),
    row(&["doctor"], &[], plain, true, Route::Served),
    row(&["diagnostics", "export"], &[], plain, true, Route::Served),
    row(&["runtime", "list"], &[], plain, true, Route::Served),
    row(&["runtime", "check"], &[], plain, true, Route::Served),
    row(&["vm", "list"], &[], plain, true, Route::Local),
    row(&["vm", "status"], &[], plain, true, Route::Served),
    row(&["vm", "start"], &[], plain, true, Route::Served),
    row(&["vm", "stop"], &[], plain, true, Route::Served),
    row(&["vm", "force-stop"], &[], plain, true, Route::Served),
    row(&["vm", "restart"], &[], plain, true, Route::Served),
    row(&["vm", "delete"], &[], confirmed, true, Route::Served),
    row(&["vm", "clone"], &[], plain, true, Route::Local),
    row(&["vm", "create"], &[], plain, true, Route::Served),
    row(&["vm", "import"], &[], plain, true, Route::Served),
    row(&["vm", "set"], &[], plain, true, Route::Served),
    row(
        &["vm", "provision"],
        &["--status"],
        plain,
        true,
        Route::Served,
    ),
    row(
        &["stream", "start"],
        &["app_windows"],
        plain,
        true,
        Route::Served,
    ),
    row(&["stream", "status"], &[], plain, true, Route::Served),
    row(
        &["stream", "view"],
        &["mac_mode"],
        plain,
        true,
        Route::Served,
    ),
    row(&["stream", "pause"], &[], plain, true, Route::Served),
    row(&["stream", "resume"], &[], plain, true, Route::Served),
    row(&["guest", "status"], &[], plain, true, Route::Served),
    row(&["guest", "reinstall"], &[], plain, true, Route::Served),
    row(&["guest", "enable"], &[], plain, true, Route::Served),
    row(&["guest", "disable"], &[], plain, true, Route::Served),
    row(&["vm", "suspend"], &[], plain, true, Route::Served),
    row(&["vm", "resume"], &[], plain, true, Route::Served),
    row(&["vm", "discard-suspend"], &[], plain, true, Route::Served),
    row(&["vm", "fullscreen"], &[], plain, true, Route::Served),
    row(
        &["vm", "autoinstall"],
        &["status"],
        plain,
        true,
        Route::Served,
    ),
    row(&["installer", "eject"], &[], plain, true, Route::Served),
    row(&["installer", "attach"], &[], plain, true, Route::Served),
    row(
        &["installer", "remove"],
        &[],
        confirmed,
        true,
        Route::Served,
    ),
    row(&["snapshot", "list"], &[], plain, true, Route::Served),
    row(&["snapshot", "create"], &[], plain, true, Route::Served),
    row(
        &["snapshot", "restore"],
        &["probe"],
        confirmed,
        true,
        Route::Served,
    ),
    row(
        &["snapshot", "delete"],
        &["probe"],
        confirmed,
        true,
        Route::Served,
    ),
    row(&["host", "raw-disks"], &[], plain, true, Route::Served),
    row(
        &["host", "integration"],
        &["list"],
        plain,
        true,
        Route::Local,
    ),
    row(&["app", "list"], &[], plain, true, Route::Local),
    row(
        &["app", "install"],
        &["probe.dmg"],
        plain,
        true,
        Route::Served,
    ),
    row(
        &["app", "open"],
        &["com.apple.Safari"],
        plain,
        true,
        Route::Served,
    ),
    row(
        &["app", "remove"],
        &["com.apple.Safari"],
        confirmed,
        true,
        Route::Served,
    ),
    row(&["app", "sync"], &[], plain, true, Route::Served),
    row(&["windows", "list"], &[], plain, true, Route::Local),
    row(&["data", "migrate"], &[], plain, true, Route::Local),
    row(&["compact"], &[], plain, true, Route::Served),
    row(&["disk", "compact"], &[], plain, true, Route::Served),
    row(&["vm", "resize"], &[], plain, true, Route::Served),
    row(&["disk", "resize"], &[], plain, true, Route::Served),
    row(&["shot"], &["probe.png"], plain, true, Route::Served),
    row(
        &["qmp"],
        &["{\"execute\":\"query-status\"}"],
        plain,
        true,
        Route::Served,
    ),
    row(&["key"], &["esc"], plain, true, Route::Served),
    row(&["key-down"], &["esc"], plain, false, Route::Served),
    row(&["key-up"], &["esc"], plain, false, Route::Served),
    row(&["button-down"], &["left"], plain, false, Route::Served),
    row(&["button-up"], &["left"], plain, false, Route::Served),
    row(&["release"], &[], plain, false, Route::Served),
    row(&["type"], &["probe"], plain, true, Route::Served),
    row(&["click"], &["1", "2"], plain, true, Route::Served),
    row(&["mouse"], &["1", "2"], plain, true, Route::Served),
    row(&["drag"], &["1", "2", "3", "4"], plain, true, Route::Served),
    row(&["update", "check"], &[], plain, true, Route::Served),
    row(&["focus"], &[], plain, true, Route::Served),
];

/// Rows HELP does not list, each with the reason it stays out of the
/// machine list. A row is either documented in HELP or listed here.
const NOT_LISTED: &[(&str, &str)] = &[
    ("", "the bare invocation prints HELP"),
    ("help", "HELP itself"),
    ("--help", "alias of help"),
    ("-h", "alias of help"),
    (
        "key-down",
        "held-input primitive behind key/click, not a user command",
    ),
    (
        "key-up",
        "held-input primitive behind key/click, not a user command",
    ),
    (
        "button-down",
        "held-input primitive behind click, not a user command",
    ),
    (
        "button-up",
        "held-input primitive behind click, not a user command",
    ),
    (
        "release",
        "held-input primitive behind click, not a user command",
    ),
];

/// The held-input verbs are one-word commands: their chord/button must
/// reach the handler as args, not be swallowed into the command path.
/// The CLI used to lose them, so `--cli key-down shift` was unusable
/// while the same call over MCP worked.
/// `--compress` parses on the compact group (combining with `--extended-l2`),
/// defaults off, and both `--compress` and `installer remove` are in HELP.
#[test]
fn compact_compress_flag_and_installer_remove_are_documented() {
    let words =
        |items: &[&str]| -> Vec<String> { items.iter().map(|word| (*word).to_owned()).collect() };
    let (_, path, args, flags) =
        parse_cli(&words(&["disk", "compact", "--compress", "--extended-l2"]));
    assert_eq!(path, ["disk", "compact"]);
    assert!(args.is_empty());
    assert!(flags.options.compress());
    assert_eq!(flags.options.extended_l2(), Some(true));

    let (_, _, _, flags) = parse_cli(&words(&["compact"]));
    assert!(!flags.options.compress());
    assert_eq!(flags.options.extended_l2(), None);

    let directory = tempfile::tempdir().expect("temp dir");
    let outcome = super::execute(directory.path(), &words(&["help"]), &[], &Flags::default());
    assert_eq!(outcome.code, 0, "{}", outcome.human);
    assert!(
        outcome.human.contains("installer remove"),
        "{}",
        outcome.human
    );
    assert!(outcome.human.contains("--compress"), "{}", outcome.human);
    let commands = outcome.data["commands"].as_array().expect("commands");
    assert!(
        commands
            .iter()
            .any(|command| command.as_str() == Some("installer remove")),
        "{commands:?}"
    );
}

#[test]
fn held_input_verbs_keep_their_arguments_out_of_the_command_path() {
    for (words, expected_path, expected_args) in [
        (
            &["key-down", "shift"][..],
            &["key-down"][..],
            &["shift"][..],
        ),
        (&["key-up", "shift"], &["key-up"], &["shift"]),
        (
            &["button-down", "left", "1", "2"],
            &["button-down"],
            &["left", "1", "2"],
        ),
        (&["button-up", "left"], &["button-up"], &["left"]),
        (
            &["release", "shift+a", "left"],
            &["release"],
            &["shift+a", "left"],
        ),
    ] {
        let words: Vec<String> = words.iter().map(|word| (*word).to_owned()).collect();
        let (_, path, args, _) = parse_cli(&words);
        assert_eq!(path, expected_path, "{words:?}");
        assert_eq!(args, expected_args, "{words:?}");
    }
}

/// One pattern of the `execute` dispatch match.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Arm {
    path: Vec<String>,
    wildcard: bool,
}

/// Bracket groups in `text`. CLI patterns contain no brackets inside
/// strings, so plain depth counting is exact there.
fn bracket_groups(text: &str) -> Vec<&str> {
    let mut groups = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (index, byte) in text.bytes().enumerate() {
        match byte {
            b'[' => {
                if depth == 0 {
                    start = index;
                }
                depth += 1;
            }
            b']' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    groups.push(&text[start..=index]);
                }
            }
            _ => {}
        }
    }
    groups
}

/// Parses one `["vm", "create", ..]` pattern.
fn parse_arm(group: &str) -> Arm {
    let mut arm = Arm {
        path: Vec::new(),
        wildcard: false,
    };
    for token in group[1..group.len() - 1].split(',') {
        let token = token.trim();
        if token == ".." {
            arm.wildcard = true;
        } else if let Some(word) = token
            .strip_prefix('"')
            .and_then(|rest| rest.strip_suffix('"'))
        {
            arm.path.push(word.to_owned());
        }
    }
    arm
}

/// Whether `arm` serves the command path.
fn arm_covers(arm: &Arm, command: &[String]) -> bool {
    arm.path.len() <= command.len()
        && arm.path.iter().zip(command).all(|(arm, word)| arm == word)
        && (arm.wildcard || arm.path.len() == command.len())
}

/// Every pattern of the `execute` dispatch match, read from its source.
///
/// The match is the region from `match cmd.as_slice() {` to the `_`
/// fallback; arm patterns are the lines at the match's own indentation.
fn execute_arms(source: &str) -> Vec<Arm> {
    let mut arms = Vec::new();
    let mut in_dispatch = false;
    for line in source.lines() {
        let trimmed = line.trim_start();
        if !in_dispatch {
            if trimmed.starts_with("match cmd.as_slice()") {
                in_dispatch = true;
            }
            continue;
        }
        if trimmed.starts_with("_ =>") {
            break;
        }
        if line.len() - trimmed.len() != 8 || !trimmed.contains("=>") {
            continue;
        }
        let pattern = trimmed.split("=>").next().unwrap_or("");
        for group in bracket_groups(pattern) {
            arms.push(parse_arm(group));
        }
    }
    assert!(in_dispatch, "the execute dispatch match was not found");
    arms
}

/// The command paths of the `"commands"` array in `help_outcome`.
fn help_commands(source: &str) -> Vec<String> {
    let mut commands = Vec::new();
    let mut inside = false;
    for line in source.lines() {
        if !inside {
            inside = line.contains("\"commands\": [");
            continue;
        }
        if line.trim_start().starts_with(']') {
            break;
        }
        let mut parts = line.split('"');
        parts.next();
        while let Some(literal) = parts.next() {
            commands.push(literal.to_owned());
            parts.next();
        }
    }
    commands
}

/// The row's command words as owned strings.
fn row_path(row: &Row) -> Vec<String> {
    row.path.iter().map(|word| (*word).to_owned()).collect()
}

/// The row's command for assertion messages.
fn display(row: &Row) -> String {
    if row.path.is_empty() {
        String::from("<bare>")
    } else {
        row.path.join(" ")
    }
}

#[test]
fn every_execute_arm_is_in_the_parity_table() {
    let arms = execute_arms(include_str!("../cli_cmd.rs"));
    assert!(!arms.is_empty(), "no dispatch arms parsed from cli_cmd.rs");
    for (index, row) in ROWS.iter().enumerate() {
        assert!(
            !ROWS[..index].iter().any(|earlier| earlier.path == row.path),
            "duplicate ROWS entry for {}",
            display(row)
        );
    }
    // Every arm pattern has a row to drive it.
    for arm in &arms {
        assert!(
            ROWS.iter().any(|row| arm_covers(arm, &row_path(row))),
            "execute arm {arm:?} has no ROWS entry (declare its minimal invocation)"
        );
    }
    // Every row is served by exactly one arm: a deleted arm leaves its row
    // unserved, and an ambiguous row would depend on match order.
    for row in ROWS {
        let path = row_path(row);
        let serving: Vec<&Arm> = arms.iter().filter(|arm| arm_covers(arm, &path)).collect();
        assert_eq!(
            serving.len(),
            1,
            "{} must be served by exactly one execute arm, found {}: {serving:?}",
            display(row),
            serving.len()
        );
    }
}

#[test]
fn documented_commands_match_the_execute_arms() {
    let help = help_commands(include_str!("../cli_cmd.rs"));
    assert!(!help.is_empty(), "no commands parsed from help_outcome");
    let mut listed: Vec<String> = ROWS
        .iter()
        .filter(|row| row.documented)
        .map(|row| row.path.join(" "))
        .collect();
    listed.sort();
    let mut documented = help.clone();
    documented.sort();
    assert_eq!(
        listed, documented,
        "ROWS' documented rows and help_outcome's command list disagree"
    );
    for row in ROWS {
        let path = row.path.join(" ");
        assert_eq!(
            row.documented,
            help.iter().any(|command| command == &path),
            "{}: the documented flag disagrees with HELP",
            display(row)
        );
        if !row.documented {
            let reason = NOT_LISTED
                .iter()
                .find(|(entry, _)| *entry == path)
                .map(|(_, reason)| *reason);
            assert!(
                reason.is_some_and(|reason| !reason.trim().is_empty()),
                "{} is not in HELP: document it there or add a NOT_LISTED entry with a reason",
                display(row)
            );
        }
    }
    for (entry, reason) in NOT_LISTED {
        assert!(
            !reason.trim().is_empty(),
            "NOT_LISTED entry {entry:?} needs a written reason"
        );
        assert!(
            ROWS.iter()
                .any(|row| !row.documented && row.path.join(" ") == *entry),
            "NOT_LISTED entry {entry:?} is stale (no undocumented ROWS entry)"
        );
    }
}

#[test]
fn served_and_local_commands_take_their_declared_routes() {
    for row in ROWS {
        assert_eq!(
            is_local_only(&row_path(row)),
            row.route == Route::Local,
            "{}: is_local_only disagrees with the ROWS route",
            display(row)
        );
    }

    // A real pipe instance stands in for the running GUI: a served
    // command's request must reach it, a local command must finish without
    // sending one. The instance side drops each request, so a served row
    // only pays the "closed before answering" failure and never executes
    // anything; local rows run their side-effect-free minimal invocation.
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path().to_path_buf();
    let (requests, mut inbox) = tokio::sync::mpsc::channel(crate::pipe_server::MAX_QUEUED_REQUESTS);
    assert!(
        crate::pipe_server::serve(root.clone(), requests),
        "bind the pipe endpoint"
    );
    for row in ROWS {
        let served = probe_route(&root, &mut inbox, row);
        assert_eq!(
            served,
            row.route == Route::Served,
            "{}: dispatch {} the pipe but ROWS declares {:?}",
            display(row),
            if served { "used" } else { "skipped" },
            row.route
        );
    }
}

/// Dispatches `row` with a pipe instance bound and reports whether the
/// request reached it.
///
/// The request is dropped unanswered, so a served row returns at once with
/// the "closed before answering" error instead of running.
fn probe_route(
    root: &std::path::Path,
    inbox: &mut tokio::sync::mpsc::Receiver<crate::pipe_bridge::PipeRequest>,
    row: &Row,
) -> bool {
    let path = row_path(row);
    let args: Vec<String> = row.args.iter().map(|arg| (*arg).to_owned()).collect();
    let flags = (row.flags)();
    let finished = std::sync::Arc::new(AtomicBool::new(false));
    let worker = {
        let finished = std::sync::Arc::clone(&finished);
        let root = root.to_path_buf();
        std::thread::spawn(move || {
            let outcome = dispatch_for_cli(&root, &path, &args, &flags);
            finished.store(true, Ordering::SeqCst);
            outcome.code
        })
    };
    let deadline = Instant::now() + PROBE_TIMEOUT;
    let mut served = false;
    loop {
        match inbox.try_recv() {
            Ok(request) => {
                drop(request);
                served = true;
                break;
            }
            Err(_) if finished.load(Ordering::SeqCst) => break,
            Err(_) => {}
        }
        assert!(
            Instant::now() < deadline,
            "{}: dispatch neither reached the pipe nor finished",
            display(row)
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let code = worker.join().expect("dispatch thread");
    if served {
        assert_eq!(code, 1, "a dropped request is answered with a failure");
    }
    served
}
