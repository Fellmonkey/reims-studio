//! Tool capability probes: the `--help` texts and the support bits
//! derived from them.

use std::process::Command;

use reims_engine_mgr::{Tool, tool};

use crate::output::combined;

use super::{CreateFlagSupport, CtlClient};

/// Derives [`CreateFlagSupport`] from a `create --help` text — the exact
/// substring logic the old per-flag probes used (`--graphics` /
/// `--forward` anywhere in the help text, and `WIDTH:HEIGHT` for the
/// shape grammar), pinned field-by-field by the unit tests below.
pub(super) fn flag_support(help_text: &str) -> CreateFlagSupport {
    CreateFlagSupport {
        graphics_supported: help_text.contains("--graphics"),
        forwards_supported: help_text.contains("--forward"),
        shape_supported: help_text.contains("WIDTH:HEIGHT"),
        displays_supported: help_text.contains("--displays"),
        disk_controller_supported: help_text.contains("--disk-controller"),
        // Never derived from the `create --help` text: USB passthrough
        // is applied by the post-register `usb` command, so this bit
        // stays `false` here and `register` fills it from `usb --help`.
        usb_supported: false,
        disk_cache_supported: help_text.contains("--disk-cache"),
        // Likewise never derived here: the `set` fallback bit is filled
        // by `register` from the `set --help` text.
        disk_cache_set_supported: false,
        // Likewise never derived here: stream support is a QEMU fact,
        // probed by `register` from `qemu -netdev help`.
        stream_supported: false,
    }
}

/// Whether a `qemu -netdev help` text advertises the `stream` netdev —
/// the substring logic the other probes use, pinned by the unit tests
/// against a realistic help fixture.
pub(super) fn stream_netdev_supported(help_text: &str) -> bool {
    help_text.contains("stream")
}

impl CtlClient {
    /// The tool's `create --help` text, fetched once: empty when the
    /// binary is missing or the probe cannot run, so every flag reads as
    /// unsupported — exactly the old per-flag probe's answer.
    pub(super) fn create_help_text(&self) -> String {
        if self.ensure_bin().is_err() {
            return String::new();
        }
        self.output(&["create", "--help"])
            .map_or_else(|_| String::new(), |output| combined(&output))
    }

    /// The tool's `set --help` text, probed like [`Self::create_help_text`]
    /// (empty when the binary is missing or the probe cannot run): the
    /// disk-controller support bit is read from it, because the
    /// controller is applied with `set`, not `create`.
    pub(super) fn set_help_text(&self) -> String {
        if self.ensure_bin().is_err() {
            return String::new();
        }
        self.output(&["set", "--help"])
            .map_or_else(|_| String::new(), |output| combined(&output))
    }

    /// The tool's `usb --help` text, probed like [`Self::set_help_text`]
    /// (empty when the binary is missing or the probe cannot run): the
    /// USB-passthrough support bit is read from it, because the devices
    /// are applied with `usb --add`, not with a `create` flag.
    pub(super) fn usb_help_text(&self) -> String {
        if self.ensure_bin().is_err() {
            return String::new();
        }
        self.output(&["usb", "--help"])
            .map_or_else(|_| String::new(), |output| combined(&output))
    }

    /// Whether the installed bundle's `reims-ctl` advertises the
    /// resolution shape grammar in `create --help`: one probe of the
    /// same text [`Self::register`] reads for its flag support.
    pub(crate) fn shape_supported(&self) -> bool {
        flag_support(&self.create_help_text()).shape_supported
    }

    /// The bundled QEMU's `-netdev help` text (empty when the binary is
    /// missing or the probe cannot run, so every netdev reads as
    /// unsupported): the one place the `stream` netdev support bit is
    /// read from, because it is a QEMU fact, not a `reims-ctl` one.
    fn qemu_netdev_help_text(&self) -> String {
        if self.ensure_bin().is_err() {
            return String::new();
        }
        let qemu = tool(&self.root, &self.engine_id, Tool::Qemu);
        if !qemu.is_file() {
            return String::new();
        }
        let mut command = Command::new(&qemu);
        command.args(["-netdev", "help"]);
        crate::host_setup::no_console_window(&mut command);
        command
            .output()
            .map_or_else(|_| String::new(), |output| combined(&output))
    }

    /// Whether the installed bundle's QEMU advertises the `stream`
    /// netdev bridge/off network modes attach through.
    pub(crate) fn stream_supported(&self) -> bool {
        stream_netdev_supported(&self.qemu_netdev_help_text())
    }
}
