//! Physical-monitor enumeration and guest-resolution advice.
//!
//! The launcher needs the host's real pixel dimensions before it chooses a
//! guest framebuffer size: the virtual display rectangle is in logical
//! coordinates, so a 150%-scaled 3840x2160 panel reports a smaller logical
//! size than its native mode. This module reports the physical mode (via
//! the current display settings), the work area, and the effective scaling
//! percentage, plus a pure model that caps a recommended guest resolution
//! at 3840x2160 while preserving aspect.
//!
//! Linux prefers `xrandr --query` when the tool is present (real
//! positions and primary flag), and falls back to the kernel DRM sysfs
//! tree (`/sys/class/drm`) when it is not. On X11 sessions `xrdb -query`
//! supplies the `Xft.dpi` scale and `xprop -root _NET_WORKAREA` the
//! usable work area when those tools are on `PATH`; when `xrdb` yields
//! no usable `Xft.dpi`, Xfce `xfconf-query` (`/Xft/DPI`, then
//! `/Gdk/WindowScalingFactor`) supplies the scale next, and only then
//! GNOME `gsettings` scaling; without any of them scaling stays 100 and
//! the work area equals the full mode. This file is
//! deliberately allowlisted in the architecture spawn ratchet for those
//! X11 tool invocations; the sysfs path spawns nothing. Sysfs gives
//! connector name/status/preferred mode but not position, primary, or
//! scaling, so those are approximated and documented on
//! [`enumerate_monitors`]. Headless hosts (WSL, containers) have neither
//! a usable `xrandr` answering nor connectors, and simply yield an empty
//! list.

/// One physical monitor as reported by the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorInfo {
    /// Device name, for example `\\.\DISPLAY1` on Windows.
    pub name: String,
    /// Physical mode width in pixels.
    pub width: u32,
    /// Physical mode height in pixels.
    pub height: u32,
    /// Effective scaling percentage (100 is unscaled, 150 is 1.5x).
    pub scale_percent: u32,
    /// Whether this is the primary monitor.
    pub primary: bool,
    /// Horizontal origin of the monitor rectangle in virtual-screen coordinates.
    pub x: i32,
    /// Vertical origin of the monitor rectangle in virtual-screen coordinates.
    pub y: i32,
    /// Work-area width in pixels (the monitor rectangle minus taskbar/docked bars).
    pub work_width: u32,
    /// Work-area height in pixels (the monitor rectangle minus taskbar/docked bars).
    pub work_height: u32,
}

/// A recommended guest resolution for a monitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolutionAdvice {
    /// Recommended width in pixels.
    pub width: u32,
    /// Recommended height in pixels.
    pub height: u32,
    /// Whether the host scaling is at or above 175%, where a 2x guest
    /// framebuffer is a reasonable default.
    pub hidpi_two_x: bool,
}

/// Enumerates the host's physical monitors.
///
/// On Windows this uses `EnumDisplayMonitors` plus `GetMonitorInfoW` for
/// the device name and rectangles, `EnumDisplaySettingsW` with
/// `ENUM_CURRENT_SETTINGS` for the physical mode size, and
/// `GetDpiForMonitor` (effective DPI) for `scale_percent`
/// (`dpi * 100 / 96`).
///
/// On Linux it first tries `xrandr --query` when `xrandr` is on `PATH`
/// (real name/primary/position/mode from `parse_xrandr_output`), with
/// `scale_percent` from `Xft.dpi` in `xrdb -query`, falling back to
/// Xfce `xfconf-query` scaling, then GNOME `gsettings` scaling, when
/// earlier sources are absent or report no usable value, and to 100
/// when no source yields one. When `xrandr` is absent,
/// fails, or parses to nothing, it reads `/sys/class/drm` (see
/// `enumerate_from_sysfs_root`): connectors with `status ==
/// "connected"` and a parseable `modes` file, first valid mode line =
/// kernel-preferred mode. Sysfs does not report position, primary,
/// work area, or scaling, so the first connector (sorted by name) is
/// marked primary at `(0, 0)`, the rest are stacked to its right by
/// width, the work area equals the full mode, and `scale_percent` is
/// 100. Both Linux paths replace the work area with desktop 0's
/// `_NET_WORKAREA` (clipped to each monitor) when `xprop` is on `PATH`
/// and reports it. On other platforms it returns an empty vector.
pub fn enumerate_monitors() -> Vec<MonitorInfo> {
    #[cfg(windows)]
    {
        windows_impl::enumerate_monitors()
    }
    #[cfg(target_os = "linux")]
    {
        linux_impl::enumerate_monitors()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        Vec::new()
    }
}

/// Picks a target monitor from an enumerated list.
///
/// - `None`, an empty string, `"primary"`, or `"auto"` (case-insensitive)
///   selects the primary monitor, or the first monitor when none is
///   flagged primary.
/// - Any other value selects the monitor whose `name` matches exactly.
/// - A named target that matches nothing falls back to the primary
///   monitor (or the first monitor when there is no primary).
///
/// Returns `None` only when `monitors` is empty.
pub fn pick_target_monitor(monitors: &[MonitorInfo], target: Option<&str>) -> Option<MonitorInfo> {
    let first = monitors.first()?;
    let primary_or_first = || {
        monitors
            .iter()
            .find(|monitor| monitor.primary)
            .unwrap_or(first)
            .clone()
    };
    let Some(target) = target else {
        return Some(primary_or_first());
    };
    let lowered = target.trim().to_ascii_lowercase();
    if lowered.is_empty() || lowered == "primary" || lowered == "auto" {
        return Some(primary_or_first());
    }
    Some(
        monitors
            .iter()
            .find(|monitor| monitor.name == target)
            .map_or_else(primary_or_first, Clone::clone),
    )
}

/// `dimension * scale` as a pixel count. Callers pass a `scale` in
/// `0.0..=1.0` with a positive dimension, so the product stays within
/// `0..=dimension` and fits `u32`.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "scale is min(1.0, positive ratios) and dimension > 0, so the f64 product is in 0..=dimension <= u32::MAX"
)]
fn scaled_dimension(dimension: u32, scale: f64) -> u32 {
    (f64::from(dimension) * scale) as u32
}

/// Recommends a guest resolution for `monitor`.
///
/// Pure model: the physical resolution is the monitor's native mode capped
/// at 3840x2160 while preserving aspect, rounded down to even numbers
/// (even dimensions are friendlier to video encoders). `hidpi_two_x` is
/// true when `scale_percent >= 175`. A monitor with a zero width or height
/// yields the safe default of 1920x1080 with `hidpi_two_x == false`.
pub fn recommend_resolution(monitor: &MonitorInfo) -> ResolutionAdvice {
    if monitor.width == 0 || monitor.height == 0 {
        return ResolutionAdvice {
            width: 1920,
            height: 1080,
            hidpi_two_x: false,
        };
    }
    let hidpi_two_x = monitor.scale_percent >= 175;
    let scale = f64::min(
        1.0,
        f64::min(
            3840.0 / f64::from(monitor.width),
            2160.0 / f64::from(monitor.height),
        ),
    );
    let capped_width = scaled_dimension(monitor.width, scale);
    let capped_height = scaled_dimension(monitor.height, scale);
    ResolutionAdvice {
        width: even_down(capped_width),
        height: even_down(capped_height),
        hidpi_two_x,
    }
}

/// Rounds a dimension down to an even number, keeping at least 2.
fn even_down(value: u32) -> u32 {
    let even = value & !1;
    if even == 0 { 2 } else { even }
}

/// Zero or positive `right - left` / `bottom - top` spans as `u32`.
///
/// Negative or zero spans clamp to 0; the saturating subtraction keeps
/// extreme origins (for example `i32::MIN` to `i32::MAX`) from
/// overflowing.
#[cfg(any(windows, test))]
fn span(start: i32, end: i32) -> u32 {
    u32::try_from(end.saturating_sub(start).max(0)).unwrap_or(0)
}

/// Scale percentage for an effective DPI-x: `round(dpi_x * 100 / 96)`
/// (halves round up), saturating so an extreme DPI cannot wrap, and
/// 100% for a zero/unknown DPI. 96 DPI -> 100%, 110 DPI -> 115%,
/// 144 DPI -> 150%. This is the one rounding rule for both OS paths:
/// the Linux `Xft.dpi` conversion rounds the same way, so a given DPI
/// reports the same scale whichever host enumerated the monitor.
#[cfg(any(windows, test))]
fn scale_percent_from_dpi_x(dpi_x: u32) -> u32 {
    if dpi_x == 0 {
        100
    } else {
        dpi_x.saturating_mul(100).saturating_add(48) / 96
    }
}

/// Pure field mapping behind the Windows monitor description: turns the
/// raw device-name units, monitor/work rectangles, primary flag,
/// effective DPI-x and the current-mode size (when the OS reported one)
/// into a [`MonitorInfo`].
///
/// This is the exact mapping `windows_impl::describe_monitor` applies,
/// extracted so it is unit-tested on every host. Semantics preserved
/// from the Windows probe: the name stops at the first NUL unit
/// (lossy UTF-16); a reported current mode wins over the monitor-rect
/// span, which is the fallback; origins (`x`, `y`) are kept verbatim,
/// including negative ones; zero/negative spans become 0 (see [`span`]);
/// and the scale is [`scale_percent_from_dpi_x`] — so a zero/unknown
/// DPI reports 100% and 144 DPI reports 150%. The Windows caller
/// passes `dpi_x = 0` when `GetDpiForMonitor` fails, which lands on
/// the same 100% fallback.
#[cfg(any(windows, test))]
fn monitor_info_from_fields(
    device_name: &[u16],
    monitor_rect: (i32, i32, i32, i32),
    work_rect: (i32, i32, i32, i32),
    primary: bool,
    dpi_x: u32,
    current_mode: Option<(u32, u32)>,
) -> MonitorInfo {
    let name = crate::wide::utf16z_lossy(device_name);
    let (left, top, right, bottom) = monitor_rect;
    let (work_left, work_top, work_right, work_bottom) = work_rect;
    let (width, height) = current_mode.unwrap_or((span(left, right), span(top, bottom)));
    let scale_percent = scale_percent_from_dpi_x(dpi_x);
    MonitorInfo {
        name,
        width,
        height,
        scale_percent,
        primary,
        x: left,
        y: top,
        work_width: span(work_left, work_right),
        work_height: span(work_top, work_bottom),
    }
}

/// Parses a DRM `modes` file, returning the first valid `WIDTHxHEIGHT`
/// line (the kernel lists the preferred mode first). Zero dimensions and
/// unparseable lines are skipped; `None` when no line is a usable mode.
#[cfg(any(target_os = "linux", test))]
fn parse_sysfs_modes(text: &str) -> Option<(u32, u32)> {
    for line in text.lines() {
        let Some((width, height)) = line.trim().split_once('x') else {
            continue;
        };
        let (Ok(width), Ok(height)) = (width.trim().parse::<u32>(), height.trim().parse::<u32>())
        else {
            continue;
        };
        if width > 0 && height > 0 {
            return Some((width, height));
        }
    }
    None
}

/// Connector name from a `/sys/class/drm` entry name: strips the card
/// prefix up to the first `-` (`card0-HDMI-A-1` -> `HDMI-A-1`). Entries
/// without a `-` (the card itself, `version`, render nodes) yield `None`.
#[cfg(any(target_os = "linux", test))]
fn connector_name(dir_name: &str) -> Option<String> {
    let (_, suffix) = dir_name.split_once('-')?;
    if suffix.is_empty() {
        None
    } else {
        Some(suffix.to_owned())
    }
}

/// Builds monitor rows from connected `(name, mode)` pairs: sorted by
/// name (sysfs enumeration order is unspecified), de-duplicated by name,
/// first row primary at `(0, 0)`, later rows stacked right by width.
/// Scaling is not recorded in sysfs, so every row carries the caller's
/// resolved `scale_percent` (the Xft.dpi/xfconf/gsettings chain, 100
/// when no source yields one) and the work area as the full mode.
#[cfg(any(target_os = "linux", test))]
fn monitors_from_connected(
    mut connected: Vec<(String, (u32, u32))>,
    scale_percent: u32,
) -> Vec<MonitorInfo> {
    connected.sort_by(|left, right| left.0.cmp(&right.0));
    connected.dedup_by(|next, previous| next.0 == previous.0);
    let mut monitors = Vec::with_capacity(connected.len());
    let mut x: i32 = 0;
    for (index, (name, (width, height))) in connected.into_iter().enumerate() {
        monitors.push(MonitorInfo {
            name,
            width,
            height,
            scale_percent,
            primary: index == 0,
            x,
            y: 0,
            work_width: width,
            work_height: height,
        });
        x = x.saturating_add(i32::try_from(width).unwrap_or(i32::MAX));
    }
    monitors
}

/// Enumerates connected DRM connectors under `root` (normally
/// `/sys/class/drm`) from `status`/`modes` files. Missing or unreadable
/// entries are skipped, never fatal: a headless host yields an empty
/// vector. Pure file reads — no external tool is spawned.
#[cfg(any(target_os = "linux", test))]
fn enumerate_from_sysfs_root(root: &std::path::Path, scale_percent: u32) -> Vec<MonitorInfo> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut connected = Vec::new();
    for entry in entries.flatten() {
        let Some(dir_name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Some(name) = connector_name(&dir_name) else {
            continue;
        };
        let path = entry.path();
        let Ok(status) = std::fs::read_to_string(path.join("status")) else {
            continue;
        };
        if status.trim() != "connected" {
            continue;
        }
        let Ok(modes) = std::fs::read_to_string(path.join("modes")) else {
            continue;
        };
        if let Some(size) = parse_sysfs_modes(&modes) {
            connected.push((name, size));
        }
    }
    monitors_from_connected(connected, scale_percent)
}

/// Parses one `WIDTHxHEIGHT` mode token.
#[cfg(any(target_os = "linux", test))]
fn parse_mode_size(token: &str) -> Option<(u32, u32)> {
    let (width, height) = token.split_once('x')?;
    let width = width.trim().parse::<u32>().ok()?;
    let height = height.trim().parse::<u32>().ok()?;
    (width > 0 && height > 0).then_some((width, height))
}

/// Parses an xrandr geometry token (`1920x1080+0+0`, offsets may be
/// negative as `+-1920`) into `(width, height, x, y)`.
#[cfg(any(target_os = "linux", test))]
fn parse_xrandr_geometry(token: &str) -> Option<(u32, u32, i32, i32)> {
    let (size, offset) = token.split_once('+')?;
    let (width, height) = parse_mode_size(size)?;
    let (x, y) = offset.split_once('+')?;
    Some((width, height, x.parse().ok()?, y.parse().ok()?))
}

/// Parses `xrandr --query` output into monitor rows.
///
/// Connected outputs take their size/position from the geometry token on
/// the output line (`NAME connected [primary] WxH+X+Y ...`), or — when
/// the line carries no geometry — from the first indented mode line
/// marked current (`*`). Disconnected outputs and outputs that never
/// report a size are dropped. When no output is flagged `primary`, the
/// first retained output is marked primary (matching the sysfs path's
/// approximation). Every row carries `scale_percent` as given (the
/// caller passes the `Xft.dpi` scale, 100 when unknown); the work area
/// starts as the full mode and is replaced by `apply_work_area` when
/// `_NET_WORKAREA` is available.
///
/// Called by the Linux enumeration path with `xrandr --query` output
/// when the tool is on `PATH`; sysfs is the fallback source.
#[cfg(any(target_os = "linux", test))]
fn parse_xrandr_output(text: &str, scale_percent: u32) -> Vec<MonitorInfo> {
    let mut monitors: Vec<MonitorInfo> = Vec::new();
    let mut pending: Option<usize> = None;
    for line in text.lines() {
        if line.starts_with(|character: char| character.is_whitespace()) {
            if let (Some(index), true) = (pending, line.contains('*'))
                && let Some((width, height)) =
                    line.split_whitespace().next().and_then(parse_mode_size)
                && let Some(monitor) = monitors.get_mut(index)
                && monitor.width == 0
            {
                monitor.width = width;
                monitor.height = height;
                monitor.work_width = width;
                monitor.work_height = height;
            }
            continue;
        }
        pending = None;
        let mut tokens = line.split_whitespace();
        let Some(name) = tokens.next() else {
            continue;
        };
        let rest: Vec<&str> = tokens.collect();
        if rest.first() != Some(&"connected") {
            continue;
        }
        let mut info = MonitorInfo {
            name: name.to_owned(),
            width: 0,
            height: 0,
            scale_percent,
            primary: rest.contains(&"primary"),
            x: 0,
            y: 0,
            work_width: 0,
            work_height: 0,
        };
        for token in &rest {
            if let Some((width, height, x, y)) = parse_xrandr_geometry(token) {
                info.width = width;
                info.height = height;
                info.x = x;
                info.y = y;
                info.work_width = width;
                info.work_height = height;
                break;
            }
        }
        monitors.push(info);
        pending = Some(monitors.len() - 1);
    }
    monitors.retain(|monitor| monitor.width > 0 && monitor.height > 0);
    if !monitors.is_empty() && !monitors.iter().any(|monitor| monitor.primary) {
        monitors[0].primary = true;
    }
    monitors
}

/// Lowest `Xft.dpi` accepted: below the 96-DPI baseline the scale would
/// shrink the guest, so it is clamped to the unscaled default.
#[cfg(any(target_os = "linux", test))]
const XFT_DPI_MIN: f64 = 96.0;

/// Highest `Xft.dpi` accepted: 384 DPI is 400%, past any real panel.
#[cfg(any(target_os = "linux", test))]
const XFT_DPI_MAX: f64 = 384.0;

/// Converts a DPI value to a scale percentage: clamped to `96..=384`
/// (100%..400%), then `round(dpi * 100 / 96)`. Shared by the `xrdb`
/// `Xft.dpi` parser and the `xfconf-query` `/Xft/DPI` parser so both
/// clamp identically. `None` for a non-finite value.
#[cfg(any(target_os = "linux", test))]
fn dpi_to_scale_percent(dpi: f64) -> Option<u32> {
    if !dpi.is_finite() {
        return None;
    }
    let dpi = dpi.clamp(XFT_DPI_MIN, XFT_DPI_MAX);
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "clamped to 96..=384, so the rounded percentage is a small positive integer"
    )]
    Some((dpi * 100.0 / 96.0).round() as u32)
}

/// Parses `xrdb -query` output for `Xft.dpi` and converts it to a scale
/// percentage: `round(dpi * 100 / 96)`, so 96 -> 100, 144 -> 150 and
/// 192 -> 200. The DPI is clamped to `96..=384` (100%..400%). `Some`
/// only when a usable `Xft.dpi` was present, so the Linux scale resolution can tell
/// "xrdb said 100%" apart from "xrdb said nothing" and try the next
/// fallback (`xfconf`, then `gsettings`) in the latter case.
#[cfg(any(target_os = "linux", test))]
fn parse_xft_dpi_scale_opt(text: &str) -> Option<u32> {
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        if key.trim() != "Xft.dpi" {
            continue;
        }
        let Ok(dpi) = value.trim().parse::<f64>() else {
            continue;
        };
        if let Some(percent) = dpi_to_scale_percent(dpi) {
            return Some(percent);
        }
    }
    None
}

/// Parses `xfconf-query -c xsettings -p /Xft/DPI` output: plain numeric
/// text (`96` on the live-verified Xubuntu VM) through the same
/// `96..=384` clamp and `round(dpi * 100 / 96)` mapping as `Xft.dpi`
/// (see `dpi_to_scale_percent`). `None` for empty, garbage, or
/// non-finite text — never an invented scale.
#[cfg(any(target_os = "linux", test))]
fn parse_xfconf_dpi_scale(text: &str) -> Option<u32> {
    dpi_to_scale_percent(text.trim().parse::<f64>().ok()?)
}

/// Parses `xfconf-query -c xsettings -p /Gdk/WindowScalingFactor`
/// output: an integer factor above 1 as `factor * 100`, capped at 400%
/// like the `gsettings` path (`2` -> 200). `1` (unscaled), `0`, and
/// garbage are `None`: only a real >1 factor overrides a 96-DPI
/// baseline, so an unscaled/absent factor invents nothing.
#[cfg(any(target_os = "linux", test))]
fn parse_xfconf_window_scaling_factor(text: &str) -> Option<u32> {
    let factor = text.trim().parse::<u32>().ok()?;
    (factor > 1).then(|| factor.saturating_mul(100).min(400))
}

/// Combines the two `xfconf-query` answers into one scale percentage:
/// a DPI-derived percentage above 100 wins outright; otherwise a
/// `/Gdk/WindowScalingFactor` above 1 supplies the scale (this covers
/// the DPI being absent/unusable or sitting at the 96 baseline — the
/// live Xfce sample `DPI "96"` with factor `"2"` therefore yields 200);
/// otherwise the DPI percentage itself stands (`96` -> 100), and `None`
/// when neither text is usable, keeping the caller's next fallback.
#[cfg(any(target_os = "linux", test))]
fn parse_xfconf_scaling(dpi_text: Option<&str>, factor_text: Option<&str>) -> Option<u32> {
    let dpi_percent = dpi_text.and_then(parse_xfconf_dpi_scale);
    if let Some(percent) = dpi_percent.filter(|percent| *percent > 100) {
        return Some(percent);
    }
    factor_text
        .and_then(parse_xfconf_window_scaling_factor)
        .or(dpi_percent)
}

/// Highest combined GNOME scale accepted, mirroring the `Xft.dpi`
/// cap: 400% is past any real panel.
#[cfg(any(target_os = "linux", test))]
const GSETTINGS_SCALE_MAX_PERCENT: f64 = 400.0;

/// Parses one `gsettings get` numeric output into a scaling factor:
/// trims surrounding whitespace and an optional `uint32 ` type prefix
/// (`gsettings get org.gnome.desktop.interface scaling-factor` prints
/// `uint32 2`), then parses the remainder as a positive finite float —
/// integer factors (`2`) and text factors (`1.25`) both parse here.
/// `None` for empty, non-numeric, non-finite, or non-positive text.
#[cfg(any(target_os = "linux", test))]
fn parse_gsettings_factor(text: &str) -> Option<f64> {
    let trimmed = text.trim();
    let value = trimmed
        .strip_prefix("uint32")
        .map_or(trimmed, str::trim_start);
    let factor = value.trim().parse::<f64>().ok()?;
    (factor.is_finite() && factor > 0.0).then_some(factor)
}

/// Combined scale percentage for a base factor and a text factor:
/// `round(base * text * 100)`, capped at [`GSETTINGS_SCALE_MAX_PERCENT`]
/// like the `Xft.dpi` path. `None` when the rounded percentage is not
/// a usable positive value.
#[cfg(any(target_os = "linux", test))]
fn gsettings_scale_percent(base_factor: f64, text_factor: f64) -> Option<u32> {
    let percent = (base_factor * text_factor * 100.0).round();
    if !percent.is_finite() || percent < 1.0 {
        return None;
    }
    let percent = percent.min(GSETTINGS_SCALE_MAX_PERCENT);
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "percent is rounded, positive, and capped at 400, so it is a small positive integer"
    )]
    Some(percent as u32)
}

/// Combines `scaling-factor` output with `text-scaling-factor` output
/// into one scale percentage: `round(base * text * 100)`, where the
/// text factor defaults to 1.0 when its output is absent or unusable
/// (a missing key must not lose the base scaling). `None` only when
/// the base factor itself is unusable — that is the caller's signal to
/// keep the 100% fallback.
#[cfg(any(target_os = "linux", test))]
fn parse_gsettings_scaling_pair(
    scaling_text: &str,
    text_scaling_text: Option<&str>,
) -> Option<u32> {
    let base_factor = parse_gsettings_factor(scaling_text)?;
    let text_factor = text_scaling_text
        .and_then(parse_gsettings_factor)
        .unwrap_or(1.0);
    gsettings_scale_percent(base_factor, text_factor)
}

/// Parses `xprop -root _NET_WORKAREA` output into desktop 0's
/// `(x, y, width, height)`.
///
/// The property holds four CARDINALs per desktop; only the first
/// quadruple is used (later desktops are ignored). Origins are read as
/// signed 32-bit values because X11 CARDINALs wrap negative coordinates.
/// `None` for a missing property, a malformed line, or a zero-sized
/// work area.
#[cfg(any(target_os = "linux", test))]
fn parse_net_workarea(text: &str) -> Option<(i32, i32, u32, u32)> {
    let (_, values) = text.split_once('=')?;
    let mut words = values.split(',').map(|word| word.trim().parse::<u32>());
    let x = words.next()?.ok()?.cast_signed();
    let y = words.next()?.ok()?.cast_signed();
    let width = words.next()?.ok()?;
    let height = words.next()?.ok()?;
    if width == 0 || height == 0 {
        return None;
    }
    Some((x, y, width, height))
}

/// Replaces each monitor's work area with its overlap with `work_area`
/// (desktop 0's global rectangle), clamped to the monitor mode. A `None`
/// work area leaves the full-mode fallback untouched.
#[cfg(any(target_os = "linux", test))]
fn apply_work_area(monitors: &mut [MonitorInfo], work_area: Option<(i32, i32, u32, u32)>) {
    let Some(work) = work_area else {
        return;
    };
    for monitor in monitors {
        let (width, height) = clipped_work_area(monitor, work);
        monitor.work_width = width;
        monitor.work_height = height;
    }
}

/// Overlap of `monitor`'s rectangle with `work`, clamped to the monitor
/// mode; the full mode when the rectangles do not overlap.
#[cfg(any(target_os = "linux", test))]
fn clipped_work_area(monitor: &MonitorInfo, work: (i32, i32, u32, u32)) -> (u32, u32) {
    let (work_x, work_y, work_width, work_height) = work;
    let left = i64::from(monitor.x).max(i64::from(work_x));
    let top = i64::from(monitor.y).max(i64::from(work_y));
    let right = (i64::from(monitor.x) + i64::from(monitor.width))
        .min(i64::from(work_x) + i64::from(work_width));
    let bottom = (i64::from(monitor.y) + i64::from(monitor.height))
        .min(i64::from(work_y) + i64::from(work_height));
    let width = right.saturating_sub(left).max(0);
    let height = bottom.saturating_sub(top).max(0);
    if width == 0 || height == 0 {
        return (monitor.width, monitor.height);
    }
    (
        u32::try_from(width)
            .unwrap_or(monitor.width)
            .min(monitor.width),
        u32::try_from(height)
            .unwrap_or(monitor.height)
            .min(monitor.height),
    )
}

#[cfg(target_os = "linux")]
mod linux_impl {
    use std::path::Path;
    use std::time::Duration;

    use super::MonitorInfo;
    use crate::proc::{find_executable, run_read_bounded};

    /// Per-probe budget shared with the clipboard tools: a healthy
    /// `xrandr` answers in milliseconds, so 10 s only fires on a wedged
    /// XWayland; the caller then keeps its sysfs fallback.
    const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

    /// Per-probe budget for the `gsettings` and `xfconf-query` scaling
    /// fallbacks: a healthy call is a local settings/D-Bus lookup and
    /// answers in milliseconds, so 2 s only fires on a wedged session;
    /// the caller then keeps its next fallback (ultimately 100%).
    const SETTINGS_TIMEOUT: Duration = Duration::from_secs(2);

    /// Linux enumeration: `xrandr` first (real geometry/primary), DRM
    /// sysfs as the fallback. Result of the preferred source wins when
    /// it yields at least one monitor; the sysfs tree missing
    /// (containers, WSL) and `xrandr` absent/failing both degrade
    /// gracefully to whatever the other source has (possibly empty).
    /// `_NET_WORKAREA` is read once and applied to whichever source
    /// wins, and the `Xft.dpi`/`xfconf`/`gsettings` scale chain is
    /// resolved once and applied to both sources — on a native Wayland
    /// session (no usable `xrandr`) the sysfs rows must not silently
    /// report 100% on a scaled desktop.
    pub(super) fn enumerate_monitors() -> Vec<MonitorInfo> {
        let work_area = work_area_via_xprop();
        if let Some(mut monitors) = monitors_via_xrandr()
            && !monitors.is_empty()
        {
            super::apply_work_area(&mut monitors, work_area);
            return monitors;
        }
        let mut monitors =
            super::enumerate_from_sysfs_root(Path::new("/sys/class/drm"), scale_percent());
        super::apply_work_area(&mut monitors, work_area);
        monitors
    }

    /// Runs `xrandr --query` and parses its output, with the resolved
    /// scale applied to every row. `None` when `xrandr` is not on
    /// `PATH`, cannot be spawned, or exits unsuccessfully (Wayland
    /// sessions and headless hosts land here).
    fn monitors_via_xrandr() -> Option<Vec<MonitorInfo>> {
        let tool = find_executable(&["xrandr"])?;
        let stdout = run_read_bounded(&tool, &["--query"], PROBE_TIMEOUT)?;
        let text = String::from_utf8_lossy(&stdout);
        Some(super::parse_xrandr_output(&text, scale_percent()))
    }

    /// Scale resolution for the xrandr path: `Xft.dpi` from `xrdb`
    /// first, then Xfce `xfconf-query`, then the GNOME `gsettings`
    /// fallback only when earlier sources are absent or yield no usable
    /// value, and 100 when no source yields a scale (the documented
    /// last fallback, matching the sysfs rows). `xfconf` sits BEFORE
    /// `gsettings` because on Xfce `xfconf` is authoritative — the
    /// GNOME schema may exist there but is GNOME-mirrored/stale — while
    /// on GNOME `xfconf-query` may exist yet its `xsettings` properties
    /// are absent, which parses to `None` harmlessly and keeps the
    /// chain moving.
    fn scale_percent() -> u32 {
        xrdb_scale_percent()
            .or_else(xfconf_scale_percent)
            .or_else(gsettings_scale_percent)
            .unwrap_or(100)
    }

    /// Runs `xrdb -query` once and converts `Xft.dpi` to a scale
    /// percentage. `None` when `xrdb` is absent, fails, or reports no
    /// usable value — the caller then tries `xfconf`, then `gsettings`.
    fn xrdb_scale_percent() -> Option<u32> {
        let tool = find_executable(&["xrdb"])?;
        let stdout = run_read_bounded(&tool, &["-query"], PROBE_TIMEOUT)?;
        super::parse_xft_dpi_scale_opt(&String::from_utf8_lossy(&stdout))
    }

    /// Xfce scaling from `xfconf-query` (`xsettings` channel):
    /// `/Xft/DPI` combined with `/Gdk/WindowScalingFactor` by
    /// `parse_xfconf_scaling` (a >1 factor overrides an absent/96 DPI;
    /// a DPI above 100 wins outright). `None` when `xfconf-query` is
    /// absent, both property reads fail (absent properties on non-Xfce
    /// desktops), or neither text is usable — the caller then tries
    /// the `gsettings` fallback, so existing behavior is kept whenever
    /// `xfconf` yields nothing.
    fn xfconf_scale_percent() -> Option<u32> {
        let tool = find_executable(&["xfconf-query"])?;
        let dpi = xfconf_get(&tool, "/Xft/DPI");
        let factor = xfconf_get(&tool, "/Gdk/WindowScalingFactor");
        super::parse_xfconf_scaling(dpi.as_deref(), factor.as_deref())
    }

    /// Runs `tool args...` bounded by `timeout` and returns its stdout
    /// as owned lossy text. `None` when the run fails, times out, or
    /// exits unsuccessfully.
    fn get_text(tool: &Path, args: &[&str], timeout: Duration) -> Option<String> {
        let bytes = run_read_bounded(tool, args, timeout)?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// Runs `xfconf-query -c xsettings -p <property>` bounded by
    /// [`SETTINGS_TIMEOUT`] and returns its stdout as text. `None` when
    /// the run fails, times out, or exits unsuccessfully (the property
    /// does not exist off Xfce).
    fn xfconf_get(tool: &Path, property: &str) -> Option<String> {
        get_text(tool, &["-c", "xsettings", "-p", property], SETTINGS_TIMEOUT)
    }

    /// GNOME scaling from `gsettings`: `scaling-factor` combined with
    /// `text-scaling-factor` (which defaults to 1.0 when its read fails
    /// or is unusable). `None` when `gsettings` is absent or the base
    /// scaling-factor read fails — the caller then keeps 100%.
    fn gsettings_scale_percent() -> Option<u32> {
        let tool = find_executable(&["gsettings"])?;
        let scaling = gsettings_get(&tool, "scaling-factor")?;
        let text_scaling = gsettings_get(&tool, "text-scaling-factor");
        super::parse_gsettings_scaling_pair(&scaling, text_scaling.as_deref())
    }

    /// Runs `gsettings get org.gnome.desktop.interface <key>` bounded by
    /// [`SETTINGS_TIMEOUT`] and returns its stdout as text. `None` when
    /// the run fails, times out, or exits unsuccessfully.
    fn gsettings_get(tool: &Path, key: &str) -> Option<String> {
        get_text(
            tool,
            &["get", "org.gnome.desktop.interface", key],
            SETTINGS_TIMEOUT,
        )
    }

    /// Desktop 0's work area from `xprop -root _NET_WORKAREA`, when
    /// `xprop` is present and reports a usable rectangle.
    fn work_area_via_xprop() -> Option<(i32, i32, u32, u32)> {
        let tool = find_executable(&["xprop"])?;
        let stdout = run_read_bounded(&tool, &["-root", "_NET_WORKAREA"], PROBE_TIMEOUT)?;
        super::parse_net_workarea(&String::from_utf8_lossy(&stdout))
    }
}

#[cfg(windows)]
#[expect(
    unsafe_code,
    reason = "Win32 GDI/HiDpi calls are confined to this module; each block carries a SAFETY invariant"
)]
mod windows_impl {
    use windows_sys::Win32::Foundation::{LPARAM, RECT};
    use windows_sys::Win32::Graphics::Gdi::{
        DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplayMonitors, EnumDisplaySettingsW,
        GetMonitorInfoW, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW,
    };
    use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    use windows_sys::core::BOOL;

    use crate::monitors::MonitorInfo;

    /// Primary flag in `MONITORINFO.dwFlags`.
    const MONITORINFOF_PRIMARY: u32 = 1;

    /// Collects `HMONITOR` handles through the enumeration callback.
    // SAFETY: matches the `MONITORENUMPROC` signature `EnumDisplayMonitors`
    // expects; the callback runs synchronously on the enumerating thread
    // and only dereferences the live `Vec<HMONITOR>` pointer passed as
    // `data` (checked in the body below).
    unsafe extern "system" fn collect_monitor(
        monitor: HMONITOR,
        _dc: HDC,
        _rect: *mut RECT,
        data: LPARAM,
    ) -> BOOL {
        if monitor.is_null() || data == 0 {
            return 0;
        }
        let handles = data as *mut Vec<HMONITOR>;
        if handles.is_null() {
            return 0;
        }
        // SAFETY: `EnumDisplayMonitors` invokes this callback
        // synchronously on the enumerating thread, and `data` is the
        // `&mut Vec<HMONITOR>` pointer from `enumerate_monitors`
        // (null/0 checked above), alive and unmoved for the whole
        // enumeration; `monitor` is the OS-supplied handle for this
        // callback invocation.
        unsafe {
            (*handles).push(monitor);
        }
        1
    }

    /// Windows monitor enumeration via GDI and the HiDpi scaling API.
    pub(super) fn enumerate_monitors() -> Vec<MonitorInfo> {
        let mut handles: Vec<HMONITOR> = Vec::new();
        // SAFETY: null `HDC`/clip-rect selects the whole virtual
        // screen (documented), `collect_monitor` matches the
        // `MONITORENUMPROC` signature, and the `LPARAM` points at
        // the stack-local `handles` vec, which stays alive and
        // unborrowed elsewhere for this synchronous call.
        let ok = unsafe {
            EnumDisplayMonitors(
                core::ptr::null_mut(),
                core::ptr::null(),
                Some(collect_monitor),
                (&mut handles as *mut Vec<HMONITOR>) as LPARAM,
            )
        };
        if ok == 0 {
            return Vec::new();
        }
        handles
            .iter()
            .filter_map(|monitor| describe_monitor(*monitor))
            .collect()
    }

    /// Describes one monitor handle, or `None` when the OS knows nothing
    /// usable about it.
    fn describe_monitor(monitor: HMONITOR) -> Option<MonitorInfo> {
        if monitor.is_null() {
            return None;
        }
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize =
            u32::try_from(core::mem::size_of::<MONITORINFOEXW>()).unwrap_or(0);
        // SAFETY: `monitor` is non-null (checked at entry) and came
        // from the enumeration above; `info` is a stack-local
        // zeroed `MONITORINFOEXW` whose `cbSize` was just set to the
        // struct size, and its `monitorInfo` field is valid writable
        // storage for the `MONITORINFO` the API fills.
        let ok = unsafe { GetMonitorInfoW(monitor, &mut info.monitorInfo as *mut MONITORINFO) };
        if ok == 0 {
            return None;
        }
        let monitor_rect = info.monitorInfo.rcMonitor;
        let work_rect = info.monitorInfo.rcWork;
        let mode = current_mode(&info);
        let mut dpi_x: u32 = 0;
        let mut dpi_y: u32 = 0;
        // SAFETY: `monitor` is non-null (checked at entry),
        // `MDT_EFFECTIVE_DPI` is a valid monitor-DPI enum, and
        // `dpi_x`/`dpi_y` are valid stack `u32`s alive for the call.
        // The result code is checked below before `dpi_x` is read as
        // a scale; a failed call passes 0, which the pure mapping
        // turns into the 100% fallback (the previous match behaviour).
        let dpi_result =
            unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) };
        let effective_dpi_x = if dpi_result == 0 { dpi_x } else { 0 };
        Some(super::monitor_info_from_fields(
            &info.szDevice,
            (
                monitor_rect.left,
                monitor_rect.top,
                monitor_rect.right,
                monitor_rect.bottom,
            ),
            (
                work_rect.left,
                work_rect.top,
                work_rect.right,
                work_rect.bottom,
            ),
            info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
            effective_dpi_x,
            mode,
        ))
    }

    /// Physical mode size from `EnumDisplaySettingsW` for `ENUM_CURRENT_SETTINGS`.
    fn current_mode(info: &MONITORINFOEXW) -> Option<(u32, u32)> {
        let mut mode = DEVMODEW {
            dmSize: u16::try_from(core::mem::size_of::<DEVMODEW>()).unwrap_or(u16::MAX),
            ..Default::default()
        };
        // SAFETY: `info.szDevice` is the NUL-terminated device array
        // inside the caller's stack `MONITORINFOEXW`, alive for the
        // call; `mode` is a stack `DEVMODEW` with `dmSize` preset to
        // its struct size and valid writable for that many bytes;
        // `ENUM_CURRENT_SETTINGS` is a valid mode index.
        let ok = unsafe {
            EnumDisplaySettingsW(info.szDevice.as_ptr(), ENUM_CURRENT_SETTINGS, &mut mode)
        };
        if ok == 0 || mode.dmPelsWidth == 0 || mode.dmPelsHeight == 0 {
            return None;
        }
        Some((mode.dmPelsWidth, mode.dmPelsHeight))
    }
}

#[cfg(test)]
mod tests;
