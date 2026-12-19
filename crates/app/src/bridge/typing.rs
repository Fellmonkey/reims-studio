//! QMP typing into the guest and the bootstrap-delivery state machine.
//!
//! The bootstrap typer never types blind. A fresh-install guest sits on the
//! Setup Assistant, the login window or an authorization sheet for minutes,
//! and the first focused field there is a password box: typing the setup
//! command into it both fails and submits garbage credentials. So the typer
//! reads the guest screen first (`screendump`), waits for the macOS desktop,
//! and proves each UI step before it types into it: Spotlight must visibly
//! open before "Terminal" is typed, and a launched window must replace most
//! of the screen before the command is typed. Anything else is a logged
//! give-up; copying the command by hand stays the fallback.
//!
//! No Swift helper: running any guest helper first requires getting code into
//! the guest, which is exactly the unsafe step (a Swift toolchain is not on a
//! stock macOS either). Once Terminal is proven, the short curl line is typed
//! directly; a helper would only add another guest artifact and a build step
//! without removing a keystroke into an unknown field.

use std::path::Path;
use std::time::Duration;

use crate::qmp::{SessionKey, with_qmp_session};
use crate::screen::RgbaFrame;

/// QMP send-key qcodes for one character (the shared table in
/// crate::qmp::char_qcodes), with the typer's error text.
fn key_combos(character: char) -> Result<Vec<&'static str>, String> {
    crate::qmp::char_qcodes(character)
        .ok_or_else(|| format!("cannot type character {character:?} via QMP"))
}

/// Presses one key combination in the guest over QMP.
pub(crate) fn press_keys(
    reader: &mut std::io::BufReader<crate::qmp::QmpStream>,
    keys: &[&str],
) -> Result<(), String> {
    // An empty chord is QEMU's release-all-keys: the typer uses it to
    // clear any modifier a previous run left stuck in the guest.
    let label = if keys.is_empty() {
        String::from("release-all")
    } else {
        keys.join("+")
    };
    crate::qmp::send(reader, &crate::qmp::send_key_command(keys))
        .and_then(|()| crate::qmp::expect_success(crate::qmp::read_reply(reader)?))
        .map_err(|error| format!("send-key {label} failed: {error}"))
}

/// Clicks the absolute tablet point `(x, y)` (device units, `0..=32767`)
/// in the guest over QMP: move, press, release as separate commands (the
/// USB tablet polls, so a bundled press could come and go between polls —
/// the same command construction the CLI `click` command uses).
/// Used by the host-drop flow to focus the guest app at the drop point
/// just before the paste chord.
pub(crate) fn click_at(
    reader: &mut std::io::BufReader<crate::qmp::QmpStream>,
    x: u32,
    y: u32,
) -> Result<(), String> {
    for command in crate::cli_cmd::pointer_commands(u64::from(x), u64::from(y), true) {
        crate::qmp::send(reader, &command)
            .and_then(|()| crate::qmp::expect_success(crate::qmp::read_reply(reader)?))
            .map_err(|error| format!("click at ({x}, {y}) failed: {error}"))?;
    }
    Ok(())
}

/// Types `text` into the guest keystroke by keystroke.
///
/// Releases every key before the first character and after the last:
/// a modifier left stuck by an earlier chord (a lost hold-time
/// release) would otherwise corrupt the whole run — observed live
/// as an endless `?` flood when Shift stayed down into a `/`.
pub(crate) fn type_text(
    reader: &mut std::io::BufReader<crate::qmp::QmpStream>,
    text: &str,
) -> Result<(), String> {
    press_keys(reader, &[])?;
    for character in text.chars() {
        let keys = key_combos(character)?;
        press_keys(reader, &keys)?;
        std::thread::sleep(crate::qmp::KEY_PACE);
    }
    press_keys(reader, &[])
}

/// Spotlight's chord spellings, tried in order. The shared chord parser
/// spells Cmd as `meta_l` (the only bare-meta spelling QEMU accepts; its
/// QKeyCode enum has meta_l/meta_r, no "meta"), with the right-side and F4
/// fallbacks for builds whose keyboard device answers only those. A
/// rejected combo presses nothing. The mods-only pipeline is deliberate:
/// key bindings must never affect guest-setup typing.
const SPOTLIGHT_CHORDS: [&str; 3] = ["cmd+spc", "meta_r+spc", "f4"];

/// The app launched from Spotlight before the bootstrap command is typed.
const TERMINAL_APP: &str = "Terminal";

/// Region a Spotlight panel occupies (upper centre): the frame must change
/// there for the panel to count as open.
const SPOTLIGHT_ROI: (f64, f64, f64, f64) = (0.2, 0.08, 0.8, 0.45);

/// Per-channel step that marks a pixel as changed between two frames.
const CHANGED_CHANNEL_STEP: u8 = 40;

/// Share of the frame that must change after Return before a launched
/// window counts: a Terminal window replaces most of the screen, while a
/// closing Spotlight panel (or a sheet staying up) changes much less.
const TERMINAL_MIN_CHANGED: f64 = 0.5;

/// Poll budgets for one setup run. Production defaults assume the
/// 3-second poll; tests shrink them (zero sleep, a couple of polls).
#[derive(Debug, Clone)]
pub(crate) struct SetupLimits {
    /// Pause between two screen polls.
    pub poll_interval: Duration,
    /// Frames the desktop may take to appear before giving up.
    pub desktop_max_polls: u32,
    /// Frames one UI gesture (Spotlight opening, Terminal launching) gets
    /// to prove itself before giving up.
    pub gesture_max_polls: u32,
    /// Mean per-channel difference that counts as the screen changed.
    pub frame_diff_epsilon: f64,
}

impl Default for SetupLimits {
    fn default() -> Self {
        Self {
            poll_interval: Duration::from_secs(3),
            // Fifteen minutes covers Setup Assistant, the login window and
            // the first-login prompts of a fresh install; past that the
            // manual button is the honest fallback.
            desktop_max_polls: 300,
            gesture_max_polls: 8,
            frame_diff_epsilon: 2.0,
        }
    }
}

/// What the setup typer reads from one guest frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GuestScreen {
    /// Boot, Apple logo, installer: nothing to type into yet.
    Boot,
    /// The first-run Setup Assistant.
    SetupAssistant,
    /// The login window (or any other light window that is not the
    /// desktop): the password field lives here.
    LoginWindow,
    /// An authorization/password sheet is frontmost.
    AuthPrompt,
    /// The macOS desktop: the only screen typing may start from.
    Desktop,
    /// A screen this build does not claim to read.
    Unknown,
}

impl GuestScreen {
    /// Short name for log lines.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Boot => "boot screen",
            Self::SetupAssistant => "Setup Assistant",
            Self::LoginWindow => "login window",
            Self::AuthPrompt => "authorization prompt",
            Self::Desktop => "desktop",
            Self::Unknown => "unrecognized screen",
        }
    }
}

/// Classifies one guest frame for the setup typer. Order is behavior: the
/// blocking screens are recognized before the desktop, because the desktop
/// stays visible behind an authorization sheet.
pub(crate) fn classify_guest_screen(frame: &RgbaFrame) -> GuestScreen {
    use crate::autoinstall::vision::{self, FrameClass};
    if frame.is_blank() {
        return GuestScreen::Boot;
    }
    if vision::looks_like_setup_assistant(frame) {
        return GuestScreen::SetupAssistant;
    }
    if vision::looks_like_auth_prompt(frame) {
        return GuestScreen::AuthPrompt;
    }
    if vision::looks_like_desktop(frame) {
        return GuestScreen::Desktop;
    }
    match vision::classify(frame) {
        FrameClass::Blank | FrameClass::AppleProgress => GuestScreen::Boot,
        FrameClass::LightWindow => GuestScreen::LoginWindow,
        FrameClass::Unknown => GuestScreen::Unknown,
    }
}

/// What the setup typer does next after reading one frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SetupAction {
    /// Capture another frame after the poll interval.
    Poll,
    /// Press Spotlight's chord (the driver tries the accepted spellings).
    OpenSpotlight,
    /// Type "Terminal" and press Return (Spotlight is verified open).
    LaunchTerminal,
    /// Type the bootstrap command and press Return.
    RunCommand,
    /// Stop: the guest never reached a state where typing is safe.
    GiveUp(String),
}

/// Readiness phases of the setup typer. Each action names what to do
/// before the next frame is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SetupPhase {
    /// Waiting for the desktop, reading every frame.
    Desktop,
    /// Cmd+Space was pressed: waiting for the Spotlight panel to show.
    Spotlight,
    /// "Terminal" + Return were sent: waiting for its window.
    Terminal,
}

/// The pure sequencing state machine: frames in, actions out. It holds no
/// I/O, so tests drive it with synthetic frames and the QMP driver below
/// executes its actions.
pub(crate) struct SetupMachine {
    phase: SetupPhase,
    /// Frames read in the current phase.
    polls: u32,
    /// The frame the current gesture is judged against (before Spotlight,
    /// then the Spotlight frame).
    reference: Option<RgbaFrame>,
    limits: SetupLimits,
    /// Last classified screen, for give-up reasons.
    last_screen: GuestScreen,
}

impl SetupMachine {
    pub(crate) fn new(limits: SetupLimits) -> Self {
        Self {
            phase: SetupPhase::Desktop,
            polls: 0,
            reference: None,
            limits,
            last_screen: GuestScreen::Unknown,
        }
    }

    /// The action owed after reading `frame`.
    pub(crate) fn observe(&mut self, frame: &RgbaFrame) -> SetupAction {
        match self.phase {
            SetupPhase::Desktop => {
                let screen = classify_guest_screen(frame);
                self.last_screen = screen;
                if screen == GuestScreen::Desktop {
                    self.phase = SetupPhase::Spotlight;
                    self.polls = 0;
                    self.reference = Some(frame.clone());
                    return SetupAction::OpenSpotlight;
                }
                self.polls += 1;
                if self.polls > self.limits.desktop_max_polls {
                    return SetupAction::GiveUp(format!(
                        "the guest desktop never appeared after {} polls (last screen: {}); \
                         dismissing any Setup Assistant, login or authorization screen and \
                         pressing the setup button again retries",
                        self.polls,
                        screen.label()
                    ));
                }
                SetupAction::Poll
            }
            SetupPhase::Spotlight => {
                self.polls += 1;
                // A change in the panel region only counts as Spotlight
                // when no authorization sheet appeared there instead: the
                // sheet's field would take the "Terminal" keystrokes.
                let opened = self.reference.as_ref().is_some_and(|before| {
                    crate::autoinstall::vision::frame_diff_roi(before, frame, SPOTLIGHT_ROI)
                        >= self.limits.frame_diff_epsilon
                        && !crate::autoinstall::vision::looks_like_auth_prompt(frame)
                });
                if opened {
                    self.phase = SetupPhase::Terminal;
                    self.polls = 0;
                    self.reference = Some(frame.clone());
                    return SetupAction::LaunchTerminal;
                }
                if self.polls > self.limits.gesture_max_polls {
                    return SetupAction::GiveUp(format!(
                        "Spotlight did not open after Cmd+Space; a dialog may own the \
                         keyboard (last screen: {})",
                        self.last_screen.label()
                    ));
                }
                SetupAction::Poll
            }
            SetupPhase::Terminal => {
                self.polls += 1;
                let launched = self.reference.as_ref().is_some_and(|before| {
                    crate::autoinstall::vision::changed_fraction(
                        before,
                        frame,
                        CHANGED_CHANNEL_STEP,
                    ) >= TERMINAL_MIN_CHANGED
                        && !crate::autoinstall::vision::looks_like_auth_prompt(frame)
                });
                if launched {
                    return SetupAction::RunCommand;
                }
                if self.polls > self.limits.gesture_max_polls {
                    return SetupAction::GiveUp(String::from(
                        "Terminal did not come up after launching it from Spotlight; \
                         nothing was typed into the guest",
                    ));
                }
                SetupAction::Poll
            }
        }
    }
}

/// Consecutive screendump failures tolerated before the run gives up
/// (QMP may briefly refuse right after a VM start or during a reboot).
const CAPTURE_ERROR_MAX: usize = 5;

/// A unique throwaway screendump path inside the VM folder for one setup
/// run: the opt-in automatic run and a manual press may overlap, and they
/// must never share (and cross-read) the transport file.
pub(crate) fn setup_dump_path(vm_dir: &Path) -> std::path::PathBuf {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    vm_dir.join(format!("setup-typing-{}-{id}.ppm", std::process::id()))
}

/// Presses Spotlight's chord, trying the accepted spellings in order.
fn open_spotlight(key: &SessionKey) -> Result<(), String> {
    let mut last_error = String::new();
    for spelling in SPOTLIGHT_CHORDS {
        let Ok(keys) =
            crate::qmp::parse_key_chord_mods(spelling, &reims_core::prelude::KeymapConfig::raw())
        else {
            continue;
        };
        let refs: Vec<&str> = keys.iter().map(String::as_str).collect();
        match with_qmp_session(key, |reader| press_keys(reader, &refs)) {
            Ok(()) => return Ok(()),
            Err(error) => last_error = format!("{}: {error}", keys.join("+")),
        }
    }
    Err(format!("opening Spotlight (Cmd+Space): {last_error}"))
}

/// Drives one setup run over QMP: read the screen, act, repeat until the
/// machine types the command or gives up. Every QMP operation is a short
/// session call; the sleeps happen between them so the preview and other
/// QMP users are never starved for the whole run.
fn run_setup(
    socket: &Path,
    command: &str,
    dump: &Path,
    limits: &SetupLimits,
) -> Result<(), String> {
    let key = SessionKey::new(Some(socket.to_path_buf()), 0);
    let mut machine = SetupMachine::new(limits.clone());
    let mut capture_failures = 0usize;
    loop {
        let frame = match crate::screen::capture_pixels(Some(socket), 0, dump) {
            Ok((width, height, pixels)) => {
                capture_failures = 0;
                RgbaFrame {
                    width,
                    height,
                    pixels,
                }
            }
            Err(error) => {
                capture_failures += 1;
                if capture_failures >= CAPTURE_ERROR_MAX {
                    return Err(format!("screen capture kept failing: {error}"));
                }
                std::thread::sleep(limits.poll_interval);
                continue;
            }
        };
        match machine.observe(&frame) {
            SetupAction::Poll => std::thread::sleep(limits.poll_interval),
            SetupAction::OpenSpotlight => open_spotlight(&key)?,
            SetupAction::LaunchTerminal => with_qmp_session(&key, |reader| {
                type_text(reader, TERMINAL_APP)?;
                press_keys(reader, &["ret"])
            })?,
            SetupAction::RunCommand => {
                return with_qmp_session(&key, |reader| {
                    type_text(reader, command)?;
                    press_keys(reader, &["ret"])
                });
            }
            SetupAction::GiveUp(reason) => return Err(reason),
        }
    }
}

/// Types the bootstrap command into the guest once the desktop is provably
/// up: waits for the desktop, opens Spotlight, launches Terminal and only
/// then types the command. Runs on a blocking thread.
///
/// # Errors
///
/// Returns why the run gave up: the desktop never appeared (Setup
/// Assistant, login window or an authorization sheet stayed frontmost), a
/// gesture never showed its expected UI, or QMP/capture failed.
pub(crate) fn type_bootstrap_into_guest(
    socket: &Path,
    command: &str,
    dump: &Path,
) -> Result<(), String> {
    run_setup(socket, command, dump, &SetupLimits::default())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{
        GuestScreen, SetupAction, SetupLimits, SetupMachine, classify_guest_screen, run_setup,
    };
    use crate::screen::RgbaFrame;

    fn rgb(r: u8, g: u8, b: u8) -> [u8; 4] {
        [r, g, b, 255]
    }

    fn solid(width: u32, height: u32, color: [u8; 4]) -> RgbaFrame {
        let mut pixels = Vec::with_capacity((width * height * 4) as usize);
        for _ in 0..width * height {
            pixels.extend_from_slice(&color);
        }
        RgbaFrame {
            width,
            height,
            pixels,
        }
    }

    fn rect(frame: &mut RgbaFrame, x0: u32, y0: u32, x1: u32, y1: u32, color: [u8; 4]) {
        for y in y0..y1 {
            for x in x0..x1 {
                let index = ((y * frame.width + x) * 4) as usize;
                frame.pixels[index..index + 4].copy_from_slice(&color);
            }
        }
    }

    /// The desktop: slate wallpaper, menu bar with the Apple glyph and menu
    /// titles, a Dock strip with icon blocks.
    fn desktop() -> RgbaFrame {
        let mut frame = solid(200, 100, rgb(60, 70, 80));
        rect(&mut frame, 0, 0, 200, 3, rgb(230, 230, 230));
        rect(&mut frame, 1, 0, 4, 3, rgb(20, 20, 20));
        for x0 in [40, 70, 110, 150, 180] {
            rect(&mut frame, x0, 0, x0 + 8, 3, rgb(20, 20, 20));
        }
        rect(&mut frame, 60, 93, 140, 99, rgb(210, 210, 210));
        for (index, x0) in [64, 72, 80, 88, 96, 104, 112, 120, 128]
            .into_iter()
            .enumerate()
        {
            let shade = 40 + u8::try_from(index).expect("small icon index") * 20;
            rect(&mut frame, x0, 94, x0 + 6, 98, rgb(shade, 100, 160));
        }
        frame
    }

    /// The desktop with Spotlight's panel open over the upper centre.
    fn spotlight() -> RgbaFrame {
        let mut frame = desktop();
        rect(&mut frame, 40, 8, 160, 45, rgb(180, 190, 200));
        rect(&mut frame, 60, 12, 130, 16, rgb(20, 20, 20));
        rect(&mut frame, 50, 22, 150, 42, rgb(210, 215, 220));
        frame
    }

    /// A Terminal window: a light window filling most of the screen.
    fn terminal() -> RgbaFrame {
        let mut frame = solid(200, 100, rgb(250, 250, 250));
        rect(&mut frame, 0, 0, 200, 6, rgb(210, 210, 210));
        for (index, y) in [14u32, 22, 30].into_iter().enumerate() {
            rect(
                &mut frame,
                10,
                y,
                120 + u32::try_from(index).expect("small line index") * 20,
                y + 3,
                rgb(30, 30, 30),
            );
        }
        frame
    }

    /// The first-run Setup Assistant: blue field, big white card.
    fn setup_assistant() -> RgbaFrame {
        let mut frame = solid(200, 100, rgb(8, 96, 184));
        rect(&mut frame, 40, 15, 160, 85, rgb(245, 245, 245));
        frame
    }

    /// A light authorization card with an accent button over a dimmed field.
    fn auth_sheet() -> RgbaFrame {
        let mut frame = solid(200, 100, rgb(30, 30, 32));
        rect(&mut frame, 60, 18, 140, 62, rgb(236, 236, 236));
        rect(&mut frame, 68, 25, 132, 29, rgb(20, 20, 20));
        rect(&mut frame, 68, 36, 132, 42, rgb(255, 255, 255));
        rect(&mut frame, 118, 52, 136, 58, rgb(0, 122, 255));
        frame
    }

    fn test_limits() -> SetupLimits {
        SetupLimits {
            poll_interval: Duration::ZERO,
            desktop_max_polls: 2,
            gesture_max_polls: 2,
            frame_diff_epsilon: 2.0,
        }
    }

    fn observe_all(machine: &mut SetupMachine, frames: &[RgbaFrame]) -> Vec<SetupAction> {
        frames
            .iter()
            .map(|frame| machine.observe(frame))
            .collect::<Vec<_>>()
    }

    #[test]
    fn classifier_names_the_blocking_screens_and_the_desktop() {
        assert_eq!(classify_guest_screen(&desktop()), GuestScreen::Desktop);
        assert_eq!(
            classify_guest_screen(&setup_assistant()),
            GuestScreen::SetupAssistant
        );
        assert_eq!(
            classify_guest_screen(&auth_sheet()),
            GuestScreen::AuthPrompt
        );
        assert_eq!(
            classify_guest_screen(&solid(64, 64, rgb(0, 0, 0))),
            GuestScreen::Boot
        );
    }

    #[test]
    fn machine_waits_on_an_auth_sheet_and_never_opens_spotlight() {
        let mut machine = SetupMachine::new(test_limits());
        let actions = observe_all(&mut machine, &vec![auth_sheet(); 6]);
        assert!(
            actions
                .iter()
                .take(2)
                .all(|action| *action == SetupAction::Poll),
            "{actions:?}"
        );
        let last = actions.last().expect("actions");
        assert!(
            matches!(last, SetupAction::GiveUp(reason) if reason.contains("authorization prompt")),
            "{last:?}"
        );
        assert!(
            !actions.iter().any(|action| matches!(
                action,
                SetupAction::OpenSpotlight | SetupAction::LaunchTerminal | SetupAction::RunCommand
            )),
            "nothing may be typed while a password sheet is frontmost: {actions:?}"
        );
    }

    #[test]
    fn machine_waits_through_setup_assistant_until_the_timeout() {
        let mut machine = SetupMachine::new(test_limits());
        let actions = observe_all(&mut machine, &vec![setup_assistant(); 4]);
        assert!(matches!(
            actions.last(),
            Some(SetupAction::GiveUp(reason)) if reason.contains("Setup Assistant")
        ));
    }

    #[test]
    fn machine_opens_terminal_then_types_only_after_its_window() {
        let mut machine = SetupMachine::new(test_limits());
        assert_eq!(machine.observe(&desktop()), SetupAction::OpenSpotlight);
        assert_eq!(machine.observe(&spotlight()), SetupAction::LaunchTerminal);
        assert_eq!(machine.observe(&terminal()), SetupAction::RunCommand);
    }

    #[test]
    fn machine_gives_up_when_spotlight_never_opens() {
        let mut machine = SetupMachine::new(test_limits());
        assert_eq!(machine.observe(&desktop()), SetupAction::OpenSpotlight);
        // The panel never appears: the desktop stays byte-identical.
        let actions = observe_all(&mut machine, &vec![desktop(); 4]);
        assert!(matches!(
            actions.last(),
            Some(SetupAction::GiveUp(reason)) if reason.contains("Spotlight")
        ));
        assert!(!actions.iter().any(|action| matches!(
            action,
            SetupAction::LaunchTerminal | SetupAction::RunCommand
        )));
    }

    #[test]
    fn machine_never_types_terminal_when_a_sheet_takes_the_spotlight_region() {
        let mut machine = SetupMachine::new(test_limits());
        assert_eq!(machine.observe(&desktop()), SetupAction::OpenSpotlight);
        // The region changed, but it is an authorization card, not
        // Spotlight: typing "Terminal" there would feed the password field.
        let actions = observe_all(&mut machine, &vec![auth_sheet(); 4]);
        assert!(
            matches!(actions.last(), Some(SetupAction::GiveUp(reason)) if reason.contains("Spotlight")),
            "{actions:?}"
        );
        assert!(
            !actions
                .iter()
                .any(|action| matches!(action, SetupAction::LaunchTerminal)),
            "{actions:?}"
        );
    }

    #[test]
    fn machine_gives_up_when_terminal_never_launches() {
        let mut machine = SetupMachine::new(test_limits());
        assert_eq!(machine.observe(&desktop()), SetupAction::OpenSpotlight);
        assert_eq!(machine.observe(&spotlight()), SetupAction::LaunchTerminal);
        // After Return the screen never becomes a window: the panel just
        // stays (or closes back to the desktop) and nothing is typed.
        let actions = observe_all(&mut machine, &vec![spotlight(); 4]);
        assert!(matches!(
            actions.last(),
            Some(SetupAction::GiveUp(reason)) if reason.contains("Terminal")
        ));
        assert!(
            !actions
                .iter()
                .any(|action| matches!(action, SetupAction::RunCommand))
        );
    }

    // --- fake guest over the real QMP client ---------------------------

    /// The fake guest's screen; keystrokes advance it like a healthy macOS.
    #[derive(Debug, Clone, Copy)]
    enum Screen {
        SetupAssistant,
        AuthSheet,
        Desktop,
        Spotlight,
        Terminal,
    }

    impl Screen {
        fn frame(self) -> RgbaFrame {
            match self {
                Self::SetupAssistant => setup_assistant(),
                Self::AuthSheet => auth_sheet(),
                Self::Desktop => desktop(),
                Self::Spotlight => spotlight(),
                Self::Terminal => terminal(),
            }
        }
    }

    /// Encodes a frame as a binary P6 PPM, what QEMU's screendump writes.
    fn ppm(frame: &RgbaFrame) -> Vec<u8> {
        let mut out = format!("P6\n{} {}\n255\n", frame.width, frame.height).into_bytes();
        for pixel in frame.pixels.as_chunks::<4>().0 {
            out.extend_from_slice(&pixel[..3]);
        }
        out
    }

    fn keys_of(request: &serde_json::Value) -> Vec<String> {
        request["arguments"]["keys"]
            .as_array()
            .expect("keys")
            .iter()
            .map(|frame| frame["data"].as_str().expect("qcode").to_owned())
            .collect()
    }

    /// Runs `run_setup` against a scripted fake guest on a fake QMP socket
    /// and returns every captured QMP request.
    fn run_against_fake_guest(start: Screen) -> (Result<(), String>, Vec<serde_json::Value>) {
        let _session_lock = crate::qmp::lock_for_test();
        let directory = tempfile::tempdir().expect("temp dir");
        let socket = directory.path().join("qmp.sock");
        let listener = crate::qmp::bind_fake_qmp_socket(&socket).expect("fake qmp listener");
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            let mut screen = start;
            crate::qmp::serve_fake_qmp(stream, move |request, _captured| {
                match request["execute"].as_str() {
                    Some("screendump") => {
                        let filename = request["arguments"]["filename"]
                            .as_str()
                            .expect("screendump filename");
                        std::fs::write(filename, ppm(&screen.frame())).expect("write fake dump");
                        crate::qmp::FakeAction::Reply(serde_json::json!({ "return": {} }))
                    }
                    Some("send-key") => {
                        let keys = keys_of(request);
                        let pressed: Vec<&str> = keys.iter().map(String::as_str).collect();
                        screen = match (screen, pressed.as_slice()) {
                            (Screen::Desktop, ["meta_l", "spc"]) => Screen::Spotlight,
                            (Screen::Spotlight, ["ret"]) => Screen::Terminal,
                            _ => screen,
                        };
                        crate::qmp::FakeAction::Reply(serde_json::json!({ "return": {} }))
                    }
                    _ => crate::qmp::FakeAction::AutoReply,
                }
            })
        });
        let dump = directory.path().join("setup.ppm");
        let outcome = run_setup(&socket, "x", &dump, &test_limits());
        crate::qmp::invalidate_qmp_session();
        let captured = server.join().expect("fake guest thread");
        (outcome, captured)
    }

    #[test]
    fn qmp_guest_reaches_terminal_before_the_command_is_typed() {
        let (outcome, captured) = run_against_fake_guest(Screen::Desktop);
        outcome.expect("the command was typed into Terminal");
        let presses: Vec<Vec<String>> = captured
            .iter()
            .filter(|request| request["execute"] == "send-key")
            .map(keys_of)
            .collect();
        assert_eq!(
            presses.first().map(Vec::as_slice),
            Some(["meta_l".to_owned(), "spc".to_owned()].as_slice()),
            "Spotlight must be the first thing pressed: {presses:?}"
        );
        let returns: Vec<usize> = presses
            .iter()
            .enumerate()
            .filter(|(_, keys)| keys.as_slice() == ["ret"])
            .map(|(index, _)| index)
            .collect();
        assert_eq!(
            returns.len(),
            2,
            "one Return launches Terminal, one runs the command: {presses:?}"
        );
        // The Terminal letters sit between the Spotlight chord and the
        // first Return, the command between the second Return and the end.
        assert!(
            presses[..returns[0]].iter().flatten().any(|key| key == "e"),
            "{presses:?}"
        );
        let command_at = presses
            .iter()
            .position(|keys| keys.as_slice() == ["x"])
            .expect("command typed");
        assert!(
            command_at > returns[0] && command_at < returns[1],
            "the command is typed only after Terminal launched, before its Return runs it: {presses:?}"
        );
    }

    #[test]
    fn qmp_guest_on_an_auth_sheet_receives_no_keystroke() {
        let (outcome, captured) = run_against_fake_guest(Screen::AuthSheet);
        let error = outcome.expect_err("the run gives up");
        assert!(error.contains("authorization prompt"), "{error}");
        assert!(
            captured
                .iter()
                .all(|request| request["execute"] != "send-key"),
            "no key may reach a password sheet: {captured:?}"
        );
    }

    #[test]
    fn qmp_guest_at_setup_assistant_receives_no_keystroke() {
        let (outcome, captured) = run_against_fake_guest(Screen::SetupAssistant);
        let error = outcome.expect_err("the run gives up");
        assert!(error.contains("Setup Assistant"), "{error}");
        assert!(
            captured
                .iter()
                .all(|request| request["execute"] != "send-key"),
            "no key may reach the Setup Assistant: {captured:?}"
        );
    }
}
