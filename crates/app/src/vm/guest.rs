//! Guest-side provisioning artefacts: the embedded guest
//! binaries, the LaunchAgent/DNS-proxy plists and install
//! scripts rendered from them, and the host-settings/kext
//! helpers applied right after VM creation.
//! Split out of `vm.rs` (now `vm/mod.rs`) by concern.

use crate::AppError;
use crate::AppResult;
use crate::constants;
use reims_core::prelude::NetworkMode;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// Applies the host-side OpenCore settings right after VM creation, off the
/// UI thread. This is the same write [`crate::vm::set_vm_settings`]
/// performs, without needing the app state, so a failure here never
/// fails the VM creation.
pub(crate) fn apply_host_settings_sync(root: &Path, name: &str) -> Result<(), String> {
    super::settings::apply_vm_update(root, name, |config| {
        config.scan_policy = constants::SCAN_POLICY;
    })?;
    Ok(())
}

/// Guest kexts in the order `set.toml` declares them, which is OpenCore's
/// Kernel > Add order. Falls back to alphabetical order for older bundles.
pub(crate) fn kexts_in_order(
    guest: &Path,
    tr: &crate::i18n::Translator,
) -> AppResult<Vec<PathBuf>> {
    let set = guest.join("set.toml");
    let mut names = Vec::new();
    if let Ok(text) = std::fs::read_to_string(&set) {
        for line in text.lines() {
            if let Some(value) = line.trim().strip_prefix("BundlePath = \"")
                && let Some((name, _)) = value.split_once('"')
            {
                names.push(name.to_owned());
            }
        }
    }
    if !names.is_empty() {
        let ordered = names
            .into_iter()
            .map(|name| guest.join(name))
            .filter(|path| path.is_dir())
            .collect::<Vec<_>>();
        if !ordered.is_empty() {
            return Ok(ordered);
        }
    }
    let mut kexts = std::fs::read_dir(guest)
        .map_err(|error| tr.task_error("vm-kexts-list", error))?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_dir() && path.extension().is_some_and(|ext| ext == "kext"))
        .collect::<Vec<_>>();
    kexts.sort();
    Ok(kexts)
}

pub(crate) const GUEST_AGENT_PLIST: &str =
    include_str!("../../../../guest-agent/reims-clip-agent.plist");

/// Prebuilt x86_64 macOS guest binaries, embedded into the launcher at
/// build time from `crates/app/assets-prebuilt/` (staged by `build.rs`).
/// The committed baseline ships them in source and Nix builds by default;
/// the release pipeline overwrites it with freshly built, signed artifacts
/// there before building the launcher, so the launcher binary checksum
/// covers everything. An empty slice means this build was compiled without
/// the baseline or fetched artifacts: `prepare_guest_agent` then refuses
/// with a clear error instead of serving nothing.
pub(crate) const GUEST_AGENT_BIN: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/guest-agent"));
pub(crate) const GUEST_WINGEOM_BIN: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/wingeom"));
pub(crate) const GUEST_OVERLAYD_BIN: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/overlayd"));

/// Version the guest agent is expected to report when it runs the binary
/// embedded in this build: the `guest-agent` crate's own version, stamped
/// into the launcher by `build.rs` from `crates/guest-agent/Cargo.toml`.
/// The agent is embedded as a prebuilt binary, not linked in, so the
/// launcher's `CARGO_PKG_VERSION` is not its version. A report naming any
/// other version (`agent_version=<crate version>`, emitted unconditionally
/// by the Rust agent) means the guest still runs an older install; the
/// agent's self-update reads the same version from the manifest served
/// beside its binary and swaps itself in, and the panel's reinstall command
/// stays the manual fallback.
pub(crate) const GUEST_AGENT_EXPECTED_VERSION: &str = env!("GUEST_AGENT_VERSION");

/// Version manifest served beside the tools at
/// `/tools/guest-agent.version`: the agent's self-update compares
/// `version=` against its own, verifies the agent download against
/// `size=`/`sha256=`, and every further `file=<name> size=<n> sha256=<h>`
/// line covers the helpers, the static LaunchAgent and the served conf, so
/// each one is hash-checked before it is installed.
pub(crate) const GUEST_AGENT_VERSION_FILE: &str = "guest-agent.version";

/// Name of the served guest-tools conf (host, port, token, enabled and the
/// clipboard cap). The static LaunchAgent only names the agent binary, so a
/// changed token/port/cap is a conf rewrite, never a plist reload.
pub(crate) const GUEST_TOOLS_CONF_FILE: &str = "guest-tools.conf";

/// Name of the host-served conf for the root LaunchDaemon. The daemon
/// reconciles its own root-only conf from this manifest-verified file, so
/// network mode, port, token and switch changes propagate automatically.
pub(crate) const DAEMON_CONF_FILE: &str = "guest-tools-daemon.conf";

/// How many previous bridge ports stay reachable while installed agents
/// migrate. Bounded so repeated port changes can never strand a daemon but
/// also cannot grow the listener/guestfwd set without limit.
pub(crate) const MAX_LEGACY_PORTS: usize = 4;

/// Lowest console uid the root daemon treats as a user (mirrors
/// `reims_guest_agent::tools_daemon::DEFAULT_MIN_UID`).
pub(crate) const DAEMON_MIN_UID: u32 = 500;

/// Lowercase hex SHA-256 of `bytes`.
fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut sha256 = String::with_capacity(64);
    for byte in digest {
        sha256.push_str(&format!("{byte:02x}"));
    }
    sha256
}

/// Renders [`GUEST_AGENT_VERSION_FILE`]'s content: the agent's version and
/// exact length plus a hashed entry for every other served tool file. The
/// guest verifies each hash before it installs or runs anything.
fn guest_agent_manifest(plist: &str, conf: &str, daemon_conf: &str) -> String {
    let mut manifest = format!(
        "version={GUEST_AGENT_EXPECTED_VERSION}\nsize={}\nsha256={}\n",
        GUEST_AGENT_BIN.len(),
        sha256_hex(GUEST_AGENT_BIN)
    );
    for (name, bytes) in [
        ("wingeom", GUEST_WINGEOM_BIN),
        ("overlayd", GUEST_OVERLAYD_BIN),
        ("reims-clip-agent.plist", plist.as_bytes()),
        (GUEST_TOOLS_CONF_FILE, conf.as_bytes()),
        (DAEMON_CONF_FILE, daemon_conf.as_bytes()),
    ] {
        manifest.push_str(&format!(
            "file={name} size={} sha256={}\n",
            bytes.len(),
            sha256_hex(bytes)
        ));
    }
    manifest
}

/// Names of the embedded guest binaries that are empty in this build.
pub(crate) fn missing_guest_binaries() -> Vec<&'static str> {
    let mut missing = Vec::new();
    if GUEST_AGENT_BIN.is_empty() {
        missing.push("guest-agent");
    }
    if GUEST_WINGEOM_BIN.is_empty() {
        missing.push("wingeom");
    }
    if GUEST_OVERLAYD_BIN.is_empty() {
        missing.push("overlayd");
    }
    missing
}

/// Single-quotes `value` for a POSIX shell script; delegates to the
/// canonical [`crate::args::shell_quote_str`] so the quoting idiom
/// exists exactly once.
pub(crate) fn shell_quote(value: &str) -> String {
    crate::args::shell_quote_str(value)
}

/// Renders the LaunchAgent plist for the guest. It is static: it names the
/// agent binary and `--agent` only, and the agent reads the bridge host,
/// port, token, enabled switch and clipboard cap from
/// [`GUEST_TOOLS_CONF_FILE`]. A changed token or port therefore rewrites one
/// small conf file instead of reloading the plist.
///
/// The `ProgramArguments` binary path keeps the
/// `/usr/local/bin/guest-agent` placeholder: the guest home is unknown on
/// the host, so the install script rewrites it to the absolute
/// `$HOME/.local/share/reims/guest-agent` with `sed`.
pub(crate) fn render_guest_plist() -> String {
    GUEST_AGENT_PLIST.replace("\r\n", "\n").replace('\r', "\n")
}

/// Directory under the guest user's home that holds the agent binaries
/// and its config. The guest install script spells the same path as
/// `$HOME/.local/share/reims`; the provision payload uses it to render a
/// LaunchAgent whose `ProgramArguments` already name the final path.
pub(crate) const GUEST_AGENT_HOME_DIR: &str = ".local/share/reims";

/// [`render_guest_plist`] with the LaunchAgent pointing at `binary_path`
/// instead of the `/usr/local/bin/guest-agent` placeholder the guest
/// install script rewrites with `sed`.
///
/// The provision image knows the guest account before first boot, so it
/// renders the final `/Users/<account>/.local/share/reims/guest-agent`
/// path directly: no placeholder rewrite has to happen inside the guest.
pub(crate) fn render_guest_plist_at(binary_path: &str) -> String {
    render_guest_plist().replace("/usr/local/bin/guest-agent", binary_path)
}

/// Renders [`GUEST_TOOLS_CONF_FILE`]: the one mutable input of the installed
/// tools. Values are written one per line as `key=value`; any control
/// character in a value is dropped so a hostile token or host string cannot
/// inject a second key (`enabled=false`).
pub(crate) fn guest_tools_conf(
    token: &str,
    bridge_host: &str,
    bridge_port: u16,
    clipboard_text_max_bytes: u64,
    enabled: bool,
) -> String {
    let value = |text: &str| -> String {
        text.chars()
            .filter(|character| !character.is_control())
            .collect()
    };
    format!(
        "host={}\nport={bridge_port}\ntoken={}\nenabled={}\nclipboard_max_bytes={clipboard_text_max_bytes}\n",
        value(bridge_host.trim()),
        value(token.trim()),
        if enabled { "true" } else { "false" }
    )
}

/// Renders the root LaunchDaemon's only conf (`guest-tools-daemon.conf`).
///
/// It deliberately carries no `enabled=` line: the bridge's 403 enforces the
/// guest-tools switch and the root daemon reconciles later changes from the
/// `/tools` manifest. `pkg_helper=1` turns on the root `/apps/root/*` poll
/// loop for `.pkg` installs; `pkg_helper=0` keeps it dark (opt-in default).
pub(crate) fn root_daemon_conf(
    host: &str,
    port: u16,
    token: &str,
    legacy_lines: &str,
    pkg_helper: bool,
) -> String {
    format!(
        "host={host}\nport={port}\ntoken={token}\nmin_uid={DAEMON_MIN_UID}\npkg_helper={}\n{legacy_lines}",
        if pkg_helper { 1 } else { 0 }
    )
}

/// The `curl` options every guest bridge download shares: bounded
/// connect/total time plus a short retry, so a wedged bridge fails
/// loudly instead of hanging the guest-side script.
pub(crate) const GUEST_CURL_OPTS: &str =
    "--connect-timeout 5 --max-time 30 --retry 2 --retry-delay 1";

/// The shared head of every token-carrying guest script: shebang,
/// `set -eu`, the bridge `base=` URL and the single-quoted bearer
/// `token=` line. `guest_install_script` and
/// [`guest_dns_apply_script`] both open with exactly these lines.
fn guest_script_header(token: &str, bridge_port: u16, mode: NetworkMode) -> String {
    format!(
        "#!/bin/sh\n\
         set -eu\n\
         base=http://{}:{bridge_port}\n\
         token={}\n",
        constants::bridge_host(mode),
        shell_quote(token)
    )
}

/// The `--version` smoke gate both token-carrying guest scripts run on a
/// freshly downloaded guest-agent binary before touching the installed
/// one: `binary` is the already-quoted tmp path, `message` the full
/// `error: ...` line (its suffix names what the abort protects).
fn guest_smoke_block(binary: &str, message: &str) -> String {
    format!(
        "if ! {binary} --version >/dev/null 2>&1; then\n\
         echo \"{message}\" >&2\n\
         exit 1\n\
         fi\n"
    )
}

/// Builds the guest-side install script served as `/bootstrap`
/// (`install.sh` in the tools directory).
/// It downloads the embedded binaries, the static plist and the conf from
/// the bridge `/tools/` channel into `.tmp` siblings, smoke-checks the
/// agent binary with `--version` (a failure aborts the install with a
/// visible error before the running agent is touched), only then unloads
/// the old job, renames everything into place, rewrites the plist binary
/// path (guarded: a missing placeholder before the `sed`, or one left
/// behind after it, aborts loudly instead of silently loading a
/// LaunchAgent pointing at a nonexistent path), removes the stale
/// shell-era script and lock files, and loads the new LaunchAgent.
/// There is no shell or `swiftc` fallback: a
/// missing binary fails the download/`curl -f` steps loudly.
pub(crate) fn guest_install_script(token: &str, bridge_port: u16, mode: NetworkMode) -> String {
    let header = guest_script_header(token, bridge_port, mode);
    let curl_opts = GUEST_CURL_OPTS;
    let smoke = guest_smoke_block(
        "\"$HOME/.local/share/reims/guest-agent.tmp\"",
        "error: downloaded guest-agent binary failed its --version smoke check; installation aborted",
    );
    format!(
        "{header}mkdir -p \"$HOME/Library/LaunchAgents\" \"$HOME/.local/bin\" \"$HOME/.local/share/reims\"\n\
         curl -fsS {curl_opts} -H \"Authorization: Bearer $token\" \"$base/tools/guest-agent\" -o \"$HOME/.local/share/reims/guest-agent.tmp\"\n\
         curl -fsS {curl_opts} -H \"Authorization: Bearer $token\" \"$base/tools/wingeom\" -o \"$HOME/.local/share/reims/wingeom.tmp\"\n\
         curl -fsS {curl_opts} -H \"Authorization: Bearer $token\" \"$base/tools/overlayd\" -o \"$HOME/.local/share/reims/overlayd.tmp\"\n\
         curl -fsS {curl_opts} -H \"Authorization: Bearer $token\" \"$base/tools/reims-clip-agent.plist\" -o \"$HOME/Library/LaunchAgents/reims-clip-agent.plist.tmp\"\n\
         curl -fsS {curl_opts} -H \"Authorization: Bearer $token\" \"$base/tools/{GUEST_TOOLS_CONF_FILE}\" -o \"$HOME/.local/share/reims/{GUEST_TOOLS_CONF_FILE}.tmp\"\n\
         chmod +x \"$HOME/.local/share/reims/guest-agent.tmp\" \"$HOME/.local/share/reims/wingeom.tmp\" \"$HOME/.local/share/reims/overlayd.tmp\"\n\
         {smoke}launchctl unload \"$HOME/Library/LaunchAgents/reims-clip-agent.plist\" 2>/dev/null || true\n\
         mv \"$HOME/.local/share/reims/guest-agent.tmp\" \"$HOME/.local/share/reims/guest-agent\"\n\
         mv \"$HOME/.local/share/reims/wingeom.tmp\" \"$HOME/.local/share/reims/wingeom\"\n\
         mv \"$HOME/.local/share/reims/overlayd.tmp\" \"$HOME/.local/share/reims/overlayd\"\n\
         chmod 600 \"$HOME/.local/share/reims/{GUEST_TOOLS_CONF_FILE}.tmp\"\n\
         mv \"$HOME/.local/share/reims/{GUEST_TOOLS_CONF_FILE}.tmp\" \"$HOME/.local/share/reims/{GUEST_TOOLS_CONF_FILE}\"\n\
         mv \"$HOME/Library/LaunchAgents/reims-clip-agent.plist.tmp\" \"$HOME/Library/LaunchAgents/reims-clip-agent.plist\"\n\
         agent_bin=\"$HOME/.local/share/reims/guest-agent\"\n\
         agent_bin_escaped=$(printf '%s' \"$agent_bin\" | sed -e 's/\\\\/\\\\\\\\/g' -e 's/&/\\\\&/g' -e 's/|/\\\\|/g')\n\
         if ! grep -qF '/usr/local/bin/guest-agent' \"$HOME/Library/LaunchAgents/reims-clip-agent.plist\"; then\n\
         echo \"error: downloaded plist is missing the /usr/local/bin/guest-agent placeholder; installation aborted\" >&2\n\
         exit 1\n\
         fi\n\
         sed -i '' \"s|/usr/local/bin/guest-agent|$agent_bin_escaped|\" \"$HOME/Library/LaunchAgents/reims-clip-agent.plist\"\n\
         if grep -qF '/usr/local/bin/guest-agent' \"$HOME/Library/LaunchAgents/reims-clip-agent.plist\"; then\n\
         echo \"error: failed to rewrite the /usr/local/bin/guest-agent placeholder in the plist; installation aborted\" >&2\n\
         exit 1\n\
         fi\n\
         rm -f \"$HOME/.local/bin/reims-clip-agent.sh\" \"$HOME/.local/bin/reims-clip-agent.sh.tmp\"\n\
         rm -f \"$HOME/.local/share/reims/sync.lock\" \"$HOME/.local/share/reims/mount.lock\" \"$HOME/.local/share/reims/sync.lock.trash-\"* \"$HOME/.local/share/reims/mount.lock.trash-\"* \"$HOME/.local/share/reims/sync.lock.reltrash-\"* \"$HOME/.local/share/reims/mount.lock.reltrash-\"*\n\
         rm -rf \"$HOME/.local/share/reims/sync.lock.mutex\" \"$HOME/.local/share/reims/mount.lock.mutex\"\n\
         [ -f \"$HOME/.local/share/reims/overlay.conf\" ] || printf 'position=top-right\\nautohide_secs=6\\nclickthrough=0\\nshow_on_start=1\\n' > \"$HOME/.local/share/reims/overlay.conf\" || true\n\
         if curl -fsS {curl_opts} -H \"Authorization: Bearer $token\" \"$base/files/ssh-pubkey.txt\" -o \"$HOME/.local/share/reims/ssh-pubkey.txt\" 2>/dev/null && [ -s \"$HOME/.local/share/reims/ssh-pubkey.txt\" ]; then\n\
         mkdir -p \"$HOME/.ssh\" && chmod 700 \"$HOME/.ssh\"\n\
         touch \"$HOME/.ssh/authorized_keys\" && chmod 600 \"$HOME/.ssh/authorized_keys\"\n\
         while IFS= read -r sshkey || [ -n \"$sshkey\" ]; do case \"$sshkey\" in ''|'#'*) continue;; esac; grep -qxF \"$sshkey\" \"$HOME/.ssh/authorized_keys\" 2>/dev/null || printf '%s\\n' \"$sshkey\" >> \"$HOME/.ssh/authorized_keys\"; done < \"$HOME/.local/share/reims/ssh-pubkey.txt\"\n\
         fi\n\
         launchctl load \"$HOME/Library/LaunchAgents/reims-clip-agent.plist\"\n\
         echo 'Reims clipboard agent installed.'\n"
    )
}

/// Directory inside the guest holding the host-DNS proxy daemon, its
/// config/status files and the pre-apply DNS snapshot.
pub(crate) const GUEST_DNS_DIR: &str = "/private/etc/reims-host-dns";
/// LaunchDaemon label for the guest DNS proxy.
pub(crate) const GUEST_DNS_LABEL: &str = "studio.reims.dns-proxy";

/// Renders the DNS proxy's LaunchDaemon plist (`reims-dns-proxy.plist`
/// in the share): root binary at [`GUEST_DNS_DIR`]`/guest-agent`,
/// `KeepAlive`, and only the conf path + bridge host in the
/// environment — the bearer token never rides the plist, it lives in
/// the mode-0600 conf file the apply script writes.
pub(crate) fn guest_dns_plist(mode: NetworkMode) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <dict>\n\
         \t<key>Label</key>\n\
         \t<string>{GUEST_DNS_LABEL}</string>\n\
         \t<key>ProgramArguments</key>\n\
         \t<array>\n\
         \t\t<string>{GUEST_DNS_DIR}/guest-agent</string>\n\
         \t\t<string>--dns-proxy</string>\n\
         \t</array>\n\
         \t<key>RunAtLoad</key>\n\
         \t<true/>\n\
         \t<key>KeepAlive</key>\n\
         \t<true/>\n\
         \t<key>ThrottleInterval</key>\n\
         \t<integer>10</integer>\n\
         \t<key>EnvironmentVariables</key>\n\
         \t<dict>\n\
         \t\t<key>REIMS_DNS_PROXY_CONF</key>\n\
         \t\t<string>{GUEST_DNS_DIR}/dns-proxy.conf</string>\n\
         \t\t<key>REIMS_BRIDGE_HOST</key>\n\
         \t\t<string>{}</string>\n\
         \t</dict>\n\
         \t<key>StandardOutPath</key>\n\
         \t<string>{GUEST_DNS_DIR}/dns-proxy.log</string>\n\
         \t<key>StandardErrorPath</key>\n\
         \t<string>{GUEST_DNS_DIR}/dns-proxy.log</string>\n\
         </dict>\n\
         </plist>\n",
        constants::bridge_host(mode)
    )
}

/// Builds the guest DNS apply script (`apply-dns.sh` in the share),
/// run by hand in the guest with sudo rights: freshens the root
/// `guest-agent` binary and its mode-0600 conf from the bridge,
/// installs and bootstraps the LaunchDaemon, self-tests it with
/// `dig @127.0.0.1`, and only then — the daemon proven — snapshots
/// the current guest DNS servers once (mode 0600) and points the
/// primary service at 127.0.0.1. Every failure before that switch
/// aborts with the guest DNS untouched (the daemon bootout in the
/// self-test failure path is the rollback).
pub(crate) fn guest_dns_apply_script(token: &str, bridge_port: u16, mode: NetworkMode) -> String {
    let header = guest_script_header(token, bridge_port, mode);
    let gateway = constants::bridge_host(mode);
    let curl_opts = GUEST_CURL_OPTS;
    let smoke = guest_smoke_block(
        "\"/tmp/reims-dns-guest-agent.tmp\"",
        "error: downloaded guest-agent binary failed its --version smoke check; DNS unchanged",
    );
    format!(
        "{header}dns_dir={GUEST_DNS_DIR}\n\
         label={GUEST_DNS_LABEL}\n\
         sudo -v\n\
         # Port 53 must be free or already ours (a previous apply's daemon):\n\
         # pointing the guest resolver at 127.0.0.1 under a foreign listener\n\
         # would break every lookup in the guest.\n\
         existing=$(lsof -nP -i :53 2>/dev/null | tail -n +2 || true)\n\
         if [ -n \"$existing\" ] && ! printf '%s\\n' \"$existing\" | grep -qF \"$dns_dir/guest-agent\"; then\n\
         echo \"error: port 53 is already in use by another process; refusing to apply DNS\" >&2\n\
         printf '%s\\n' \"$existing\" >&2\n\
         exit 1\n\
         fi\n\
         sudo install -d -o root -g wheel -m 0755 \"$dns_dir\"\n\
         curl -fsS {curl_opts} -H \"Authorization: Bearer $token\" \"$base/tools/guest-agent\" -o \"/tmp/reims-dns-guest-agent.tmp\"\n\
         chmod +x \"/tmp/reims-dns-guest-agent.tmp\"\n\
         {smoke}sudo install -m 0755 -o root -g wheel \"/tmp/reims-dns-guest-agent.tmp\" \"$dns_dir/guest-agent\"\n\
         printf 'host={gateway}\\nport={bridge_port}\\ntoken=%s\\n' \"$token\" | sudo tee \"$dns_dir/dns-proxy.conf.tmp\" >/dev/null\n\
         sudo chmod 0600 \"$dns_dir/dns-proxy.conf.tmp\"\n\
         sudo mv \"$dns_dir/dns-proxy.conf.tmp\" \"$dns_dir/dns-proxy.conf\"\n\
         curl -fsS {curl_opts} -H \"Authorization: Bearer $token\" \"$base/tools/reims-dns-proxy.plist\" -o \"/tmp/reims-dns-proxy.plist.tmp\"\n\
         sudo install -m 0644 -o root -g wheel \"/tmp/reims-dns-proxy.plist.tmp\" \"/Library/LaunchDaemons/$label.plist\"\n\
         sudo launchctl bootout \"system/$label\" 2>/dev/null || true\n\
         sudo launchctl bootstrap system \"/Library/LaunchDaemons/$label.plist\"\n\
         attempt=0\n\
         while [ \"$attempt\" -lt 10 ]; do\n\
         if dig @127.0.0.1 example.com A +time=2 +tries=1 2>/dev/null | grep -q \"status:\"; then\n\
         break\n\
         fi\n\
         attempt=$((attempt + 1))\n\
         sleep 1\n\
         done\n\
         if [ \"$attempt\" -ge 10 ]; then\n\
         echo \"error: dns proxy did not answer on 127.0.0.1; rolling back, guest DNS unchanged\" >&2\n\
         sudo launchctl bootout \"system/$label\" 2>/dev/null || true\n\
         exit 1\n\
         fi\n\
         iface=$(route -n get default 2>/dev/null | awk '/interface:/{{print $2}}')\n\
         svc=$(networksetup -listallhardwareports | awk -v dev=\"$iface\" '/^Hardware Port:/{{p=$0; sub(/^Hardware Port: /, \"\", p)}} /^Device:/{{if ($2 == dev) print p}}')\n\
         if [ -z \"$svc\" ]; then\n\
         svc=Wi-Fi\n\
         fi\n\
         if [ ! -f \"$dns_dir/previous-dns\" ]; then\n\
         networksetup -getdnsservers \"$svc\" | sudo tee \"$dns_dir/previous-dns.tmp\" >/dev/null\n\
         sudo chmod 0600 \"$dns_dir/previous-dns.tmp\"\n\
         sudo mv \"$dns_dir/previous-dns.tmp\" \"$dns_dir/previous-dns\"\n\
         printf '%s\\n' \"$svc\" | sudo tee \"$dns_dir/previous-dns-service.tmp\" >/dev/null\n\
         sudo chmod 0600 \"$dns_dir/previous-dns-service.tmp\"\n\
         sudo mv \"$dns_dir/previous-dns-service.tmp\" \"$dns_dir/previous-dns-service\"\n\
         fi\n\
         sudo networksetup -setdnsservers \"$svc\" 127.0.0.1\n\
         dscacheutil -flushcache || true\n\
         sudo killall -HUP mDNSResponder 2>/dev/null || true\n\
         echo 'Guest DNS now resolves through the host proxy (127.0.0.1).'\n"
    )
}

/// Builds the guest DNS disable script (`disable-dns.sh` in the
/// share): restores the apply-time DNS snapshot only where the
/// service still points at 127.0.0.1 (a later manual change wins),
/// boots the daemon out, flushes caches and removes the daemon
/// files and plist.
pub(crate) fn guest_dns_disable_script() -> String {
    format!(
        "#!/bin/sh\n\
         set -eu\n\
         dns_dir={GUEST_DNS_DIR}\n\
         label={GUEST_DNS_LABEL}\n\
         sudo -v\n\
         svc=$(sudo cat \"$dns_dir/previous-dns-service\" 2>/dev/null || printf 'Wi-Fi')\n\
         if [ -f \"$dns_dir/previous-dns\" ]; then\n\
         current=$(networksetup -getdnsservers \"$svc\" 2>/dev/null || true)\n\
         case \"$current\" in\n\
         *127.0.0.1*)\n\
         saved=$(sudo cat \"$dns_dir/previous-dns\")\n\
         case \"$saved\" in\n\
         *\"There aren't any DNS Servers set\"*)\n\
         sudo networksetup -setdnsservers \"$svc\"\n\
         ;;\n\
         *)\n\
         # Word-splitting is intended: the snapshot is one IP per line.\n\
         sudo networksetup -setdnsservers \"$svc\" $saved\n\
         ;;\n\
         esac\n\
         ;;\n\
         *)\n\
         echo \"guest DNS no longer points at 127.0.0.1; leaving it untouched\"\n\
         ;;\n\
         esac\n\
         fi\n\
         sudo launchctl bootout \"system/$label\" 2>/dev/null || true\n\
         dscacheutil -flushcache || true\n\
         sudo killall -HUP mDNSResponder 2>/dev/null || true\n\
         sudo rm -f \"/Library/LaunchDaemons/$label.plist\"\n\
         sudo rm -rf \"$dns_dir\"\n\
         echo 'Guest host-DNS proxy removed and DNS restored where it was ours.'\n"
    )
}

/// The shared root of all per-VM guest-tools payloads:
/// `<root>/guest-tools`. It sits beside, never inside, `share/` (the guest
/// can write the share), and is owner-only so no DAV share may overlap it.
pub(crate) fn guest_tools_root(root: &Path) -> PathBuf {
    root.join("guest-tools")
}

/// The guest-tools directory of one VM: `<root>/guest-tools/<vm>`.
/// Each running VM's bridge serves exactly its own payload at `/tools/...`,
/// so two simultaneous VMs never share a token, port or conf.
pub(crate) fn guest_tools_dir(root: &Path, vm_name: &str) -> PathBuf {
    guest_tools_root(root).join(vm_name)
}

/// Writes the guest-tools payload into [`guest_tools_dir`]. The guest
/// fetches it over the existing HTTP bridge (the bundled QEMU has no 9p)
/// from the bearer-gated `/tools/` route: the embedded binaries, the static
/// LaunchAgent, the conf carrying host/port/token/cap, the generated
/// install and DNS scripts, and the manifest covering them all.
/// `enabled` mirrors the VM's guest-tools switch into the served conf: off
/// still serves the payload (the guest must see the switch to stop), while
/// the bridge route itself answers 403 when the launcher decides not to
/// serve at all.
/// A build without the embedded binaries (empty `include_bytes!`
/// placeholders from `build.rs`) is refused here with a clear error.
#[expect(
    clippy::too_many_arguments,
    reason = "guest-tools payload carries the bridge conf fields including both switches; callers pass the saved VM values"
)]
pub(crate) fn prepare_guest_agent(
    root: &Path,
    vm_name: &str,
    token: &str,
    bridge_port: &str,
    clipboard_text_max_bytes: u64,
    mode: NetworkMode,
    enabled: bool,
    pkg_helper: bool,
) -> AppResult<()> {
    // The port is interpolated into a shell script and the conf: parse it
    // to the numeric value actually used, never trust the raw text.
    let bridge_port: u16 = bridge_port.trim().parse().map_err(|error| {
        AppError::Invalid(format!("invalid bridge port '{bridge_port}': {error}"))
    })?;
    let token = token.trim();
    let missing = missing_guest_binaries();
    if !missing.is_empty() {
        return Err(AppError::Invalid(format!(
            "guest binaries not bundled in this build: {}. \
             Use a release launcher build (the binaries are embedded at \
             build time), or place them in crates/app/assets-prebuilt/ \
             and rebuild.",
            missing.join(", ")
        )));
    }
    let root_dir = guest_tools_root(root);
    std::fs::create_dir_all(&root_dir).map_err(AppError::io)?;
    let tools = guest_tools_dir(root, vm_name);
    std::fs::create_dir_all(&tools).map_err(AppError::io)?;
    // The tools carry the bridge bearer token in the scripts and the conf:
    // owner-only on Unix, both the root and the per-VM directory and files.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Best effort: a filesystem that refuses chmod (CIFS, some mounts)
        // must not abort VM creation or the bridge start. The token files
        // themselves are created 0600 regardless.
        let _ = std::fs::set_permissions(&root_dir, std::fs::Permissions::from_mode(0o700));
        let _ = std::fs::set_permissions(&tools, std::fs::Permissions::from_mode(0o700));
    }
    let host = constants::bridge_host(mode);
    let plist = render_guest_plist();
    let mut conf = guest_tools_conf(token, host, bridge_port, clipboard_text_max_bytes, enabled);
    // Keep every port an installed agent or root daemon may still dial
    // reachable: the host bridge listens on all of them and the management
    // guestfwd maps them, so back-to-back port changes cannot strand the
    // root daemon even before its next reconcile pass.
    let existing_conf =
        std::fs::read_to_string(tools.join(GUEST_TOOLS_CONF_FILE)).unwrap_or_default();
    let legacy_ports = legacy_agent_ports(root, vm_name, &existing_conf, bridge_port);
    let mut legacy_lines = String::new();
    for port in &legacy_ports {
        legacy_lines.push_str(&format!("legacy_port={port}\n"));
    }
    conf.push_str(&legacy_lines);
    // The root daemon's conf carries no `enabled=` line: the bridge's 403
    // enforces the switch, so turning it on later activates the installed
    // root daemon automatically. `min_uid` stays pinned by the root conf.
    // `pkg_helper` mirrors the VM's opt-in package helper switch; the root
    // daemon polls `/apps/root/*` only while it reads `pkg_helper=1`.
    let daemon_conf = root_daemon_conf(host, bridge_port, token, &legacy_lines, pkg_helper);
    let install = guest_install_script(token, bridge_port, mode);
    let dns_apply = guest_dns_apply_script(token, bridge_port, mode);
    let dns_disable = guest_dns_disable_script();
    let dns_plist = guest_dns_plist(mode);
    for (name, content) in [
        ("reims-clip-agent.plist", plist.as_str()),
        (GUEST_TOOLS_CONF_FILE, conf.as_str()),
        (DAEMON_CONF_FILE, daemon_conf.as_str()),
        ("install.sh", install.as_str()),
        ("apply-dns.sh", dns_apply.as_str()),
        ("disable-dns.sh", dns_disable.as_str()),
        ("reims-dns-proxy.plist", dns_plist.as_str()),
    ] {
        crate::fsutil::write_atomic_private(&tools.join(name), content.as_bytes())
            .map_err(AppError::io)?;
    }
    for (name, bytes) in [
        ("guest-agent", GUEST_AGENT_BIN),
        ("wingeom", GUEST_WINGEOM_BIN),
        ("overlayd", GUEST_OVERLAYD_BIN),
    ] {
        std::fs::write(tools.join(name), bytes).map_err(AppError::io)?;
    }
    // The tools manifest, written last and atomically: it only ever
    // describes files already in place, and the guest's hash check rejects
    // a manifest that raced a rewrite anyway.
    let manifest_tmp = tools.join(format!("{GUEST_AGENT_VERSION_FILE}.tmp"));
    std::fs::write(
        &manifest_tmp,
        guest_agent_manifest(&plist, &conf, &daemon_conf),
    )
    .map_err(AppError::io)?;
    std::fs::rename(&manifest_tmp, tools.join(GUEST_AGENT_VERSION_FILE)).map_err(AppError::io)?;
    Ok(())
}

/// The bounded list of previous bridge ports an installed agent or root
/// daemon may still be dialing, in oldest-to-newest order: every port in the
/// current served conf, plus the settings fallback, minus the new port.
fn legacy_agent_ports(root: &Path, vm_name: &str, existing_conf: &str, new_port: u16) -> Vec<u16> {
    let mut candidates = Vec::new();
    if let Some(port) = crate::settings::parse_conf_port(existing_conf) {
        candidates.push(port);
    }
    candidates.extend(crate::settings::parse_conf_legacy_ports(existing_conf));
    candidates.extend(crate::settings::guest_agent_ports_in(root, vm_name));
    let mut legacy = Vec::new();
    for port in candidates {
        if port != new_port && !legacy.contains(&port) {
            legacy.push(port);
        }
        if legacy.len() >= MAX_LEGACY_PORTS {
            break;
        }
    }
    legacy
}

/// The build script's manifest parser and its fixture tests, included only
/// under test: a build script has no test target of its own, so this is
/// where `GUEST_AGENT_VERSION`'s hand parser is actually exercised.
#[cfg(test)]
#[path = "../../build.rs"]
mod build_script;

#[cfg(test)]
mod tests {
    use super::{
        GUEST_AGENT_BIN, GUEST_AGENT_EXPECTED_VERSION, GUEST_AGENT_HOME_DIR, render_guest_plist,
        render_guest_plist_at,
    };
    use reims_core::prelude::NetworkMode;

    /// The prebuilt agent embedded from `assets-prebuilt/` must report the
    /// version this launcher expects: a stale artifact made the Guest tools
    /// panel badge an outdated agent right after a REIMSPROV install. A build
    /// without the baseline (empty embed) has nothing to check.
    #[test]
    fn embedded_guest_agent_reports_the_expected_version() {
        if GUEST_AGENT_BIN.is_empty() {
            return;
        }
        let needle = format!("agent_version={GUEST_AGENT_EXPECTED_VERSION}");
        assert!(
            GUEST_AGENT_BIN
                .windows(needle.len())
                .any(|window| window == needle.as_bytes()),
            "assets-prebuilt/guest-agent is stale: it does not report {needle}"
        );
    }

    /// `prepare_guest_agent` serves the self-update manifest beside the
    /// agent binary: the version the embedded agent reports, its exact
    /// length and its SHA-256 (the guest verifies all three before it
    /// swaps itself in).
    #[test]
    fn prepare_serves_the_self_update_manifest() {
        if GUEST_AGENT_BIN.is_empty() {
            return;
        }
        let directory = tempfile::tempdir().expect("temp dir");
        super::prepare_guest_agent(
            directory.path(),
            "vm-a",
            "token",
            "8080",
            1_048_576,
            NetworkMode::Nat,
            true,
            false,
        )
        .expect("prepare guest agent");
        let manifest = std::fs::read_to_string(
            directory
                .path()
                .join("guest-tools")
                .join("vm-a")
                .join(super::GUEST_AGENT_VERSION_FILE),
        )
        .expect("version manifest");
        assert!(
            manifest.contains(&format!("version={GUEST_AGENT_EXPECTED_VERSION}\n")),
            "{manifest}"
        );
        assert!(
            manifest.contains(&format!("size={}\n", GUEST_AGENT_BIN.len())),
            "{manifest}"
        );
        let digest = {
            use sha2::Digest as _;
            sha2::Sha256::digest(GUEST_AGENT_BIN)
        };
        let sha256: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
        assert!(
            manifest.contains(&format!("sha256={sha256}\n")),
            "{manifest}"
        );
    }

    /// The panel compares the running agent's `agent_version=` report line
    /// against [`GUEST_AGENT_EXPECTED_VERSION`], and the agent reports its
    /// own crate's version: the expectation must come from the
    /// `guest-agent` manifest, never from the launcher's
    /// `CARGO_PKG_VERSION` (the two version independently).
    #[test]
    fn expected_guest_agent_version_matches_the_agent_crate() {
        let workspace_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let manifest_path = workspace_root.join("guest-agent/Cargo.toml");
        let Ok(text) = std::fs::read_to_string(&manifest_path) else {
            // Not a full workspace checkout (a packaged launcher): the
            // build script stamps the launcher version as its fallback,
            // so there is no agent crate to cross-check.
            return;
        };
        // The real TOML parser, not build.rs's line scan: a stamp that
        // misread the manifest fails here instead of shipping.
        let manifest: toml::Value = toml::from_str(&text)
            .unwrap_or_else(|error| panic!("cannot parse {}: {error}", manifest_path.display()));
        let declared = manifest
            .get("package")
            .and_then(|package| package.get("version"))
            .unwrap_or_else(|| panic!("{} has no [package] version", manifest_path.display()));
        // `version.workspace = true` and `version = { workspace = true }`
        // both parse to a table inheriting [workspace.package].
        let agent_version = match declared {
            toml::Value::String(version) => version.clone(),
            toml::Value::Table(table)
                if table.get("workspace").and_then(toml::Value::as_bool) == Some(true) =>
            {
                let workspace_path = workspace_root.join("Cargo.toml");
                let text = std::fs::read_to_string(&workspace_path).unwrap_or_else(|error| {
                    panic!("cannot read {}: {error}", workspace_path.display())
                });
                let workspace: toml::Value = toml::from_str(&text).unwrap_or_else(|error| {
                    panic!("cannot parse {}: {error}", workspace_path.display())
                });
                workspace
                    .get("workspace")
                    .and_then(|workspace| workspace.get("package"))
                    .and_then(|package| package.get("version"))
                    .and_then(toml::Value::as_str)
                    .unwrap_or_else(|| {
                        panic!(
                            "{} has no [workspace.package] version",
                            workspace_path.display()
                        )
                    })
                    .to_owned()
            }
            other => panic!("unexpected [package] version form: {other:?}"),
        };
        assert_eq!(
            GUEST_AGENT_EXPECTED_VERSION, agent_version,
            "the panel expects the guest-agent crate's version"
        );
    }

    #[test]
    fn plist_at_installs_the_agent_path_without_the_placeholder() {
        let binary = format!("/Users/alex/{GUEST_AGENT_HOME_DIR}/guest-agent");
        let plist = render_guest_plist_at(&binary);
        assert!(
            plist.contains(&format!("<string>{binary}</string>")),
            "{plist}"
        );
        assert!(!plist.contains("/usr/local/bin/guest-agent"), "{plist}");
        // The rest of the template is untouched.
        let base = render_guest_plist();
        assert_eq!(plist, base.replace("/usr/local/bin/guest-agent", &binary));
    }

    /// The tools' scripts and conf carry the bridge bearer token: on
    /// Unix both the tools directory and those files must be owner-only,
    /// otherwise any local user can read the token and drive the bridge.
    #[cfg(unix)]
    #[test]
    fn prepare_writes_token_bearing_tools_files_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        if GUEST_AGENT_BIN.is_empty() {
            return;
        }
        let directory = tempfile::tempdir().expect("temp dir");
        super::prepare_guest_agent(
            directory.path(),
            "vm-a",
            "token",
            "8080",
            1_048_576,
            NetworkMode::Nat,
            true,
            false,
        )
        .expect("prepare guest agent");
        let tools = directory.path().join("guest-tools").join("vm-a");
        assert_eq!(
            std::fs::metadata(&tools)
                .expect("tools dir")
                .permissions()
                .mode()
                & 0o777,
            0o700,
            "the tools directory is owner-only"
        );
        for name in [
            "reims-clip-agent.plist",
            "guest-tools.conf",
            "install.sh",
            "apply-dns.sh",
            "disable-dns.sh",
            "reims-dns-proxy.plist",
        ] {
            assert_eq!(
                std::fs::metadata(tools.join(name))
                    .unwrap_or_else(|error| panic!("{name}: {error}"))
                    .permissions()
                    .mode()
                    & 0o777,
                0o600,
                "{name} carries the token and must be owner-only"
            );
        }
    }
}
