//! Internal control flow, the typed installer lines and the terminal-open outcome.

use reims_core::contracts::{NetworkMode, bridge_host};

/// Internal control flow out of a step: the checkpoint already says why.
pub(super) enum Flow {
    Cancelled,
    Paused,
}

/// The single line typed into the Recovery terminal: fetch the
/// install script from the host bridge portal (public route, same
/// SLIRP trust boundary as `/bootstrap`) and run it, retrying while
/// Recovery networking comes up. The host is the network mode's
/// guest-side bridge alias: NAT reaches the host at the SLIRP gateway
/// (`10.0.2.2`), while bridge/off reach the management NIC's `guestfwd`
/// host (`10.222.0.2`). One short line with only typer-safe
/// characters replaces typing the whole multi-line script keystroke
/// by keystroke — every character is a conflict opportunity removed.
/// The per-attempt `-m 10` cap matters: the first connection after
/// a QEMU start can hang waiting for a response that never comes
/// (a stale `guestfwd` chardev accepted before the bridge portal
/// was reachable, or SLIRP routing not yet up under NAT); without
/// a cap the loop would sit on attempt one forever instead of
/// retrying onto a fresh connection.
#[must_use]
pub(crate) fn install_fetch_line(bridge_port: u16, network_mode: NetworkMode) -> String {
    let host = bridge_host(network_mode);
    format!(
        "for i in $(seq 1 10); do curl -fsS -m 10 -o /tmp/reims-install.sh \
         http://{host}:{bridge_port}/reims-install && sh /tmp/reims-install.sh && break; \
         sleep 3; done"
    )
}

/// The offline-terminal script fetched by [`install_fetch_line`]:
/// find the internal disk, erase it as APFS "Macintosh HD" (GPT),
/// find the Install app on an attached volume, and start
/// `startosinstall` onto the erased volume. Written into the bridge
/// share dir by the worker before the run starts.
#[must_use]
pub(crate) fn install_script() -> String {
    [
        "DISK=$(diskutil list internal physical | awk '/^\\/dev\\/disk[0-9]/{print $1; exit}')",
        "diskutil eraseDisk APFS \"Macintosh HD\" GPT \"$DISK\"",
        "APP=$(ls -d /Volumes/*/Install*.app 2>/dev/null | head -n 1)",
        "\"$APP/Contents/Resources/startosinstall\" --agreetolicense --volume \"/Volumes/Macintosh HD\"",
    ]
    .join("\n")
}

/// How opening the Recovery terminal ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TerminalOpen {
    /// The chord opened the terminal window.
    Opened,
    /// The utilities window never settled within budget.
    SettleTimeout,
    /// The chord did not visibly open a terminal within retries.
    NotOpened,
}
