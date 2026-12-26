//! `guest-agent` — the production guest agent binary plus the
//! phase-1 validation modes.
//!
//! * `--agent` — the agent tick loop (legacy text sync plus typed
//!   files/image sync in both directions, share sync/mounts under
//!   flock, helper supervision). Configuration comes from the
//!   environment (`REIMS_BRIDGE_TOKEN` required, host/port/max-bytes
//!   optional), set by the LaunchAgent plist. Since phase 4 the
//!   launcher embeds this binary and the guest install runs it as the
//!   clipboard agent.
//!
//! Hidden validation modes for the orchestrator's live-VM checks:
//!
//! * `--dns-proxy` — the host-DNS proxy daemon on 127.0.0.1:53
//!   (see [`reims_guest_agent::dns_proxy`]; supervised by its own
//!   LaunchDaemon, never by the clipboard agent).
//! * `--probe-once` — one pasteboard probe as `key=value` lines:
//!   backend, change count, every advertised type, file paths from
//!   both the `NSFilenamesPboardType` and the NSURL source (plus the
//!   preferred combined view), and both image lengths. Exits 0.
//! * `--selftest` — overwrites the general pasteboard (on a VM this
//!   is the throwaway guest clipboard): write/read-back round-trips
//!   for text, files and image, one `selftest_<stage>=ok|failed`
//!   line each, a final `selftest=ok|failed`, exit 0 only when every
//!   stage passed. On non-macOS the fake in-memory backend runs the
//!   same round-trips (`backend=fake-memory` says so).
//! * `--version` / `--help` — smoke and usage. Anything else is a
//!   usage error (exit 2).

use std::path::PathBuf;
#[cfg(target_os = "macos")]
use std::process::Stdio;
use std::time::{Duration, Instant};

use reims_guest_agent::dns_proxy::{DnsProxyConfig, run as run_dns_proxy_srv};
use reims_guest_agent::update::{UpdateOutcome, Updater};
use reims_guest_agent::{
    Agent, AgentConfig, BridgeClient, Pasteboard, SAMPLE_PNG_1X1, has_png_signature,
    system_pasteboard,
};

const USAGE: &str = "\
guest-agent (Reims guest clipboard agent)

USAGE:
  guest-agent --dns-proxy    run the guest DNS proxy on 127.0.0.1:53 (root daemon)
  guest-agent --tools-daemon run the root guest-tools daemon (install/update the user agent)
  guest-agent --agent        run the agent tick loop (typed sync)
  guest-agent --probe-once   print one pasteboard probe (key=value lines)
  guest-agent --selftest     text/files/image write+read-back round-trips
  guest-agent --version      print the version
  guest-agent --help         print this usage

Unknown modes are usage errors.
";

/// The self-updater for this install, or `None` when the running
/// executable path cannot be resolved (the agent then runs without
/// updating rather than failing to start).
fn updater_from(config: &AgentConfig) -> Option<Updater> {
    let install_path = match std::env::current_exe() {
        Ok(path) => path,
        Err(error) => {
            eprintln!(
                "guest-agent: self-update unavailable: cannot resolve the executable path: {error}"
            );
            return None;
        }
    };
    // Resolve a symlinked launch path to the real binary so the atomic
    // rename replaces the file launchd will exec, not the link.
    let install_path = std::fs::canonicalize(&install_path).unwrap_or(install_path);
    Some(
        Updater::new(
            BridgeClient::new(config.bridge_authority(), config.bridge_token()),
            config.state_dir().to_path_buf(),
            install_path,
            env!("CARGO_PKG_VERSION"),
        )
        .with_home_dir(config.home_dir()),
    )
}

/// Whether this process was started by launchd, whose background copy has
/// no Local Network permission on current macOS; a copy launched from
/// Terminal inherits the Terminal's permission instead.
#[cfg(target_os = "macos")]
fn launched_by_launchd() -> bool {
    #[expect(
        unsafe_code,
        reason = "getppid reads the parent pid without spawning a subprocess"
    )]
    unsafe extern "C" {
        fn getppid() -> i32;
    }
    #[expect(
        unsafe_code,
        reason = "getppid has no preconditions and only reads the parent pid"
    )]
    unsafe {
        getppid() == 1
    }
}

/// Stops the LaunchAgent copy when a Terminal copy starts: the background
/// copy cannot reach the bridge on current macOS, and two agents would share
/// mount and drag-in state.
#[cfg(target_os = "macos")]
fn bootout_launchd_agent() {
    let Ok(output) = std::process::Command::new("id").arg("-u").output() else {
        return;
    };
    let Ok(uid) = String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse::<u32>()
    else {
        return;
    };
    let _ = std::process::Command::new("launchctl")
        .args(["bootout", &format!("gui/{uid}/studio.reims.clip-agent")])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Holds `agent.lock` for the agent's lifetime. A Terminal copy first stops
/// the LaunchAgent copy (its KeepAlive would otherwise race this lock); if
/// another agent still holds the lock, this one exits instead of running a
/// second tick loop, mount supervisor and drag-in worker.
fn acquire_agent_instance(config: &AgentConfig) -> Option<reims_guest_agent::FileLockGuard> {
    #[cfg(target_os = "macos")]
    let from_launchd = launched_by_launchd();
    #[cfg(not(target_os = "macos"))]
    let from_launchd = false;
    #[cfg(target_os = "macos")]
    if !from_launchd {
        bootout_launchd_agent();
    }
    let _ = std::fs::create_dir_all(config.state_dir());
    let path = config.state_dir().join("agent.lock");
    let wait = if from_launchd {
        Duration::from_millis(300)
    } else {
        Duration::from_secs(4)
    };
    let deadline = Instant::now() + wait;
    loop {
        if let Some(lock) = reims_guest_agent::try_acquire_file_lock(&path) {
            return Some(lock);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// `--agent`: build the loop from the environment and run it until
/// Ctrl-C. A missing bridge token is a startup failure (exit 1).
/// Before the loop
/// (and on a slow interval inside it) the agent checks the version the
/// launcher serves and swaps itself in, exiting so launchd's KeepAlive
/// starts the new binary.
fn run_agent() -> i32 {
    let config = match AgentConfig::from_env() {
        Ok(config) => config,
        Err(error) => {
            eprintln!("guest-agent: {error}");
            return 1;
        }
    };
    let Some(_agent_lock) = acquire_agent_instance(&config) else {
        eprintln!("guest-agent: another agent is already running");
        return 0;
    };
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("guest-agent: unable to start the agent runtime: {error}");
            return 1;
        }
    };
    runtime.block_on(async {
        let updater = updater_from(&config);
        if let Some(updater) = &updater {
            let outcome = updater.check().await;
            eprintln!("guest-agent: self-update: {}", outcome.summary());
            if matches!(outcome, UpdateOutcome::Updated { .. }) {
                // launchd KeepAlive restarts us from the new binary; this
                // process still runs the old image.
                return 0;
            }
        }
        let mut agent = Agent::new(config, system_pasteboard());
        if let Some(updater) = updater {
            let shutdown = agent.shutdown_handle();
            tokio::spawn(async move { updater.watch(shutdown).await });
        }
        agent.run().await;
        0
    })
}

/// `--dns-proxy`: run the host-DNS proxy daemon until killed. A bad
/// config (missing/malformed token, unreadable conf file) is a loud
/// startup failure (exit 1) so the LaunchDaemon reports it instead
/// of silently serving nothing.
fn run_dns_proxy() -> i32 {
    let config = match DnsProxyConfig::from_env() {
        Ok(config) => config,
        Err(error) => {
            eprintln!("guest-agent dns-proxy: {error}");
            return 1;
        }
    };
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("guest-agent dns-proxy: unable to start the runtime: {error}");
            return 1;
        }
    };
    match runtime.block_on(run_dns_proxy_srv(config)) {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("guest-agent dns-proxy: {error}");
            1
        }
    }
}

/// `--tools-daemon`: the root LaunchDaemon that keeps the console user's
/// agent installed and loaded. It reads its root-only conf for the bridge
/// address, runs until killed, and exits after replacing its own binary or
/// reconciling its root-only conf from the host-served
/// `guest-tools-daemon.conf` (launchd `KeepAlive` restarts it with a fresh
/// `BridgeTransport`). A missing or incomplete conf is a loud startup
/// failure so the daemon's log shows it.
fn run_tools_daemon() -> i32 {
    use reims_guest_agent::tools_daemon::{
        BridgeTransport, DaemonConf, DaemonConfig, DaemonPaths, SystemHost, ToolsDaemon,
    };
    let paths = DaemonPaths::production();
    let conf = match DaemonConf::load(&paths.conf) {
        Ok(Some(conf)) => conf,
        Ok(None) => {
            eprintln!(
                "guest-agent tools-daemon: {} is missing",
                paths.conf.display()
            );
            return 1;
        }
        Err(error) => {
            eprintln!("guest-agent tools-daemon: {error}");
            return 1;
        }
    };
    let (Some(host), Some(port), Some(token)) = (conf.host, conf.port, conf.token) else {
        eprintln!(
            "guest-agent tools-daemon: {} needs host, port and token",
            paths.conf.display()
        );
        return 1;
    };
    let transport = match BridgeTransport::new(
        format!("{host}:{port}"),
        token.clone(),
        std::env::temp_dir(),
    ) {
        Ok(transport) => transport.with_fallback_authorities(
            ["10.0.2.2", "10.222.0.2"]
                .into_iter()
                .map(|fallback| format!("{fallback}:{port}")),
            &token,
        ),
        Err(error) => {
            eprintln!("guest-agent tools-daemon: {error}");
            return 1;
        }
    };
    let mut daemon = ToolsDaemon::new(
        SystemHost,
        transport,
        DaemonConfig {
            paths,
            ..DaemonConfig::default()
        },
    );
    daemon.run();
    0
}

fn probe_once(pasteboard: &dyn Pasteboard) -> i32 {
    match pasteboard.probe() {
        Ok(probe) => {
            println!("backend={}", pasteboard.backend_name());
            println!("change_count={}", probe.change_count);
            println!("types_count={}", probe.types.len());
            for ty in &probe.types {
                println!("type={ty}");
            }
            println!("filenames_count={}", probe.filenames.len());
            for path in &probe.filenames {
                println!("filename={path}");
            }
            println!("url_paths_count={}", probe.url_paths.len());
            for path in &probe.url_paths {
                println!("url_path={path}");
            }
            let preferred = probe.file_paths();
            println!("file_paths_count={}", preferred.len());
            for path in preferred {
                println!("file_path={path}");
            }
            println!("image_png_len={}", probe.image_png_len);
            println!("image_tiff_len={}", probe.image_tiff_len);
            match pasteboard.text() {
                Ok(Some(text)) => println!("text_len={}", text.len()),
                Ok(None) => println!("text_len=0"),
                Err(error) => {
                    eprintln!("guest-agent: text read failed: {error}");
                    return 1;
                }
            }
            0
        }
        Err(error) => {
            eprintln!("guest-agent: probe failed: {error}");
            1
        }
    }
}

/// One selftest stage line; returns the stage's verdict so the
/// caller can fold it into the overall result.
fn stage(name: &str, ok: bool, detail: &str) -> bool {
    if ok {
        println!("selftest_{name}=ok {detail}");
    } else {
        println!("selftest_{name}=failed {detail}");
    }
    ok
}

fn selftest(pasteboard: &dyn Pasteboard) -> i32 {
    // The selftest deliberately overwrites the guest pasteboard;
    // say so loudly on stdout for whoever runs it on a live VM.
    println!("backend={}", pasteboard.backend_name());
    println!("warning=selftest overwrites the general pasteboard");
    let mut all_ok = true;

    let text_ok = match pasteboard.write_text("reims-guest-agent selftest", false) {
        Ok(()) => pasteboard
            .text()
            .is_ok_and(|text| text.as_deref() == Some("reims-guest-agent selftest")),
        Err(_) => false,
    };
    all_ok &= stage("text", text_ok, "write_text+text round-trip");

    let file_path: PathBuf = std::env::temp_dir().join("reims-guest-agent-selftest.txt");
    // The file does not need to exist for NSURL pasteboard writes,
    // but creating it keeps the published path pasteable in Finder.
    let _ = std::fs::write(&file_path, b"reims-guest-agent selftest\n");
    let file_text = pasteboard
        .write_files(std::slice::from_ref(&file_path))
        .and_then(|()| pasteboard.probe())
        .is_ok_and(|probe| {
            let expected = file_path.to_string_lossy();
            probe
                .file_paths()
                .iter()
                .any(|path| path == expected.as_ref())
        });
    all_ok &= stage("files", file_text, "write_files+probe round-trip");

    let image_detail = match pasteboard.write_image_png(&SAMPLE_PNG_1X1) {
        Ok(()) => match (pasteboard.image_png(), pasteboard.image_tiff()) {
            (Ok(png), Ok(tiff)) => {
                let png_len = png.as_ref().map_or(0, Vec::len);
                let tiff_len = tiff.as_ref().map_or(0, Vec::len);
                let png_equal = png.as_deref() == Some(SAMPLE_PNG_1X1.as_slice());
                // Success is byte-exact PNG round-trip (`png_equal`),
                // or a TIFF-only pasteboard whose image came back as
                // a valid PNG anyway: on macOS `image_png` re-encodes
                // the same bitmap rep from TIFF (`NSBitmapImageRep`,
                // lossless), so a signature-valid PNG alongside a
                // TIFF flavour means the conversion produced the same
                // pixels in a new container — `tiff_len > 0` alone no
                // longer passes.
                let png_from_tiff = !png_equal
                    && tiff_len > 0
                    && png.as_ref().is_some_and(|bytes| has_png_signature(bytes));
                (
                    png_equal || png_from_tiff,
                    format!(
                        "png_len={png_len} png_equal={png_equal} tiff_len={tiff_len} \
                         png_from_tiff={png_from_tiff}"
                    ),
                )
            }
            _ => (false, String::from("image read-back failed")),
        },
        Err(error) => (false, format!("write_image_png failed: {error}")),
    };
    all_ok &= stage("image", image_detail.0, &image_detail.1);

    if all_ok {
        println!("selftest=ok");
        0
    } else {
        println!("selftest=failed");
        1
    }
}

fn main() {
    let owned: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = owned.iter().map(String::as_str).collect();
    let pasteboard = system_pasteboard();
    let code = match args.as_slice() {
        [] | ["--help"] | ["-h"] => {
            print!("{USAGE}");
            0
        }
        ["--version"] => {
            println!("guest-agent {}", env!("CARGO_PKG_VERSION"));
            0
        }
        ["--agent"] => run_agent(),
        ["--dns-proxy"] => run_dns_proxy(),
        ["--tools-daemon"] => run_tools_daemon(),
        ["--probe-once"] => probe_once(pasteboard.as_ref()),
        ["--selftest"] => selftest(pasteboard.as_ref()),
        _ => {
            eprint!("guest-agent: unknown mode\n\n{USAGE}");
            2
        }
    };
    std::process::exit(code);
}
