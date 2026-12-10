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
/// and the scale is `dpi_x * 100 / 96` (saturating, truncating) for
/// `dpi_x > 0`, else 100% — so a zero/unknown DPI reports 100% and
/// 144 DPI reports 150%. The Windows caller passes `dpi_x = 0` when
/// `GetDpiForMonitor` fails, which lands on the same 100% fallback.
#[cfg(any(windows, test))]
fn monitor_info_from_fields(
    device_name: &[u16],
    monitor_rect: (i32, i32, i32, i32),
    work_rect: (i32, i32, i32, i32),
    primary: bool,
    dpi_x: u32,
    current_mode: Option<(u32, u32)>,
) -> MonitorInfo {
    let name_end = device_name
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(device_name.len());
    let name = String::from_utf16_lossy(&device_name[..name_end]);
    let (left, top, right, bottom) = monitor_rect;
    let (work_left, work_top, work_right, work_bottom) = work_rect;
    let (width, height) = current_mode.unwrap_or((span(left, right), span(top, bottom)));
    let scale_percent = if dpi_x > 0 {
        dpi_x.saturating_mul(100) / 96
    } else {
        100
    };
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
/// Scaling is unknown from sysfs, so it is reported as 100 and the work
/// area as the full mode.
#[cfg(any(target_os = "linux", test))]
fn monitors_from_connected(mut connected: Vec<(String, (u32, u32))>) -> Vec<MonitorInfo> {
    connected.sort_by(|left, right| left.0.cmp(&right.0));
    connected.dedup_by(|next, previous| next.0 == previous.0);
    let mut monitors = Vec::with_capacity(connected.len());
    let mut x: i32 = 0;
    for (index, (name, (width, height))) in connected.into_iter().enumerate() {
        monitors.push(MonitorInfo {
            name,
            width,
            height,
            scale_percent: 100,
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
fn enumerate_from_sysfs_root(root: &std::path::Path) -> Vec<MonitorInfo> {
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
    monitors_from_connected(connected)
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
/// 192 -> 200. The DPI is clamped to `96..=384` (100%..400%) and a
/// missing or unparseable value yields the 100% fallback.
#[cfg(any(target_os = "linux", test))]
#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "linux path uses parse_xft_dpi_scale_opt, tested everywhere"
    )
)]
fn parse_xft_dpi_scale(text: &str) -> u32 {
    parse_xft_dpi_scale_opt(text).unwrap_or(100)
}

/// [`parse_xft_dpi_scale`] without the fallback: `Some` only when a
/// usable `Xft.dpi` was present, so the Linux scale resolution can tell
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

/// Parses one `gsettings get` scaling output into a scale percentage:
/// `scaling-factor` integer text (`2`, `uint32 2`) and
/// `text-scaling-factor` float text (`1.25`) both convert through a
/// single factor (`factor * 100` rounded), so `2` -> 200 and
/// `1.25` -> 125. `None` for unusable text; the caller then keeps its
/// fallback. The Linux path combines both keys with
/// [`parse_gsettings_scaling_pair`] instead of calling this twice, so
/// rounding happens once on the combined factor.
#[cfg(any(target_os = "linux", test))]
#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "linux path uses parse_gsettings_scaling_pair, tested everywhere"
    )
)]
fn parse_gsettings_scaling(text: &str) -> Option<u32> {
    gsettings_scale_percent(parse_gsettings_factor(text)?, 1.0)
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
    /// wins; `Xft.dpi`/`xfconf`/`gsettings` scaling is applied inside
    /// the xrandr path only, so the sysfs rows keep their 100% last
    /// fallback.
    pub(super) fn enumerate_monitors() -> Vec<MonitorInfo> {
        let work_area = work_area_via_xprop();
        if let Some(mut monitors) = monitors_via_xrandr()
            && !monitors.is_empty()
        {
            super::apply_work_area(&mut monitors, work_area);
            return monitors;
        }
        let mut monitors = super::enumerate_from_sysfs_root(Path::new("/sys/class/drm"));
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
mod tests {
    use super::{
        MonitorInfo, apply_work_area, clipped_work_area, connector_name, enumerate_from_sysfs_root,
        enumerate_monitors, monitor_info_from_fields, monitors_from_connected,
        parse_gsettings_scaling, parse_gsettings_scaling_pair, parse_net_workarea,
        parse_sysfs_modes, parse_xfconf_dpi_scale, parse_xfconf_scaling,
        parse_xfconf_window_scaling_factor, parse_xft_dpi_scale, parse_xft_dpi_scale_opt,
        parse_xrandr_output, pick_target_monitor, recommend_resolution,
    };

    use proptest::prelude::*;

    fn monitor(
        name: &str,
        width: u32,
        height: u32,
        scale_percent: u32,
        primary: bool,
    ) -> MonitorInfo {
        MonitorInfo {
            name: name.to_owned(),
            width,
            height,
            scale_percent,
            primary,
            x: 0,
            y: 0,
            work_width: width,
            work_height: height,
        }
    }

    #[test]
    fn enumerate_never_panics() {
        // On non-Windows CI this is empty; on a Windows host at least the
        // call itself must succeed. Either way the vector is well-formed.
        for found in enumerate_monitors() {
            assert!(!found.name.is_empty() || found.width == 0);
        }
    }

    #[test]
    fn pick_empty_list_is_none() {
        assert!(pick_target_monitor(&[], None).is_none());
        assert!(pick_target_monitor(&[], Some("primary")).is_none());
        assert!(pick_target_monitor(&[], Some("anything")).is_none());
    }

    #[test]
    fn pick_defaults_to_primary() {
        let monitors = vec![
            monitor("DISPLAY2", 1920, 1080, 100, false),
            monitor("DISPLAY1", 2560, 1440, 100, true),
        ];
        assert_eq!(
            pick_target_monitor(&monitors, None).map(|m| m.name),
            Some(String::from("DISPLAY1"))
        );
        assert_eq!(
            pick_target_monitor(&monitors, Some("primary")).map(|m| m.name),
            Some(String::from("DISPLAY1"))
        );
        assert_eq!(
            pick_target_monitor(&monitors, Some("PRIMARY")).map(|m| m.name),
            Some(String::from("DISPLAY1"))
        );
        assert_eq!(
            pick_target_monitor(&monitors, Some("Auto")).map(|m| m.name),
            Some(String::from("DISPLAY1"))
        );
        assert_eq!(
            pick_target_monitor(&monitors, Some("")).map(|m| m.name),
            Some(String::from("DISPLAY1"))
        );
    }

    #[test]
    fn pick_without_primary_falls_back_to_first() {
        let monitors = vec![
            monitor("DISPLAY2", 1920, 1080, 100, false),
            monitor("DISPLAY3", 1920, 1080, 100, false),
        ];
        assert_eq!(
            pick_target_monitor(&monitors, None).map(|m| m.name),
            Some(String::from("DISPLAY2"))
        );
    }

    #[test]
    fn pick_named_target_matches_exactly_and_falls_back() {
        let monitors = vec![
            monitor("DISPLAY1", 1920, 1080, 100, true),
            monitor("DISPLAY2", 1920, 1080, 100, false),
        ];
        assert_eq!(
            pick_target_monitor(&monitors, Some("DISPLAY2")).map(|m| m.name),
            Some(String::from("DISPLAY2"))
        );
        // Missing name falls back to the primary, documented behaviour.
        assert_eq!(
            pick_target_monitor(&monitors, Some("DISPLAY9")).map(|m| m.name),
            Some(String::from("DISPLAY1"))
        );
        // Case differs: not an exact match, so primary fallback applies.
        assert_eq!(
            pick_target_monitor(&monitors, Some("display2")).map(|m| m.name),
            Some(String::from("DISPLAY1"))
        );
    }

    #[test]
    fn recommend_caps_at_3840x2160_preserving_aspect() {
        let advice = recommend_resolution(&monitor("M", 5120, 2880, 100, true));
        assert_eq!((advice.width, advice.height), (3840, 2160));
        let ultrawide = recommend_resolution(&monitor("M", 5120, 1440, 100, true));
        assert_eq!((ultrawide.width, ultrawide.height), (3840, 1080));
        let small = recommend_resolution(&monitor("M", 1920, 1080, 100, true));
        assert_eq!((small.width, small.height), (1920, 1080));
    }

    #[test]
    fn recommend_rounds_down_to_even() {
        let advice = recommend_resolution(&monitor("M", 1921, 1081, 100, true));
        assert_eq!((advice.width, advice.height), (1920, 1080));
    }

    #[test]
    fn recommend_hidpi_threshold_boundary() {
        assert!(!recommend_resolution(&monitor("M", 1920, 1080, 174, true)).hidpi_two_x);
        assert!(recommend_resolution(&monitor("M", 1920, 1080, 175, true)).hidpi_two_x);
        assert!(recommend_resolution(&monitor("M", 1920, 1080, 200, true)).hidpi_two_x);
    }

    #[test]
    fn recommend_zero_size_defaults() {
        let advice = recommend_resolution(&monitor("M", 0, 0, 250, true));
        assert_eq!((advice.width, advice.height), (1920, 1080));
        assert!(!advice.hidpi_two_x);
        let zero_height = recommend_resolution(&monitor("M", 1920, 0, 100, true));
        assert_eq!((zero_height.width, zero_height.height), (1920, 1080));
    }

    #[test]
    fn sysfs_modes_first_valid_line_wins() {
        assert_eq!(
            parse_sysfs_modes("1920x1080\n1280x720\n"),
            Some((1920, 1080))
        );
        // Preferred-mode garbage ahead of a real mode is skipped.
        assert_eq!(
            parse_sysfs_modes("bogus\n0x0\n2560x1440\n"),
            Some((2560, 1440))
        );
        assert_eq!(parse_sysfs_modes(" 3840x2160 \n"), Some((3840, 2160)));
        assert_eq!(parse_sysfs_modes(""), None);
        assert_eq!(parse_sysfs_modes("no modes here\n"), None);
        assert_eq!(parse_sysfs_modes("0x1080\n"), None);
    }

    #[test]
    fn connector_name_strips_card_prefix() {
        assert_eq!(
            connector_name("card0-HDMI-A-1").as_deref(),
            Some("HDMI-A-1")
        );
        assert_eq!(connector_name("card1-eDP-1").as_deref(), Some("eDP-1"));
        assert_eq!(connector_name("card0"), None);
        assert_eq!(connector_name("version"), None);
        assert_eq!(connector_name("card0-"), None);
    }

    #[test]
    fn monitors_from_connected_sorts_stacks_and_marks_primary() {
        let monitors = monitors_from_connected(vec![
            (String::from("eDP-1"), (1920, 1080)),
            (String::from("DP-1"), (2560, 1440)),
            (String::from("DP-1"), (800, 600)),
        ]);
        assert_eq!(monitors.len(), 2, "duplicate names collapse");
        assert_eq!(monitors[0].name, "DP-1");
        assert!(monitors[0].primary);
        assert_eq!((monitors[0].x, monitors[0].y), (0, 0));
        assert_eq!(
            (monitors[0].work_width, monitors[0].work_height),
            (2560, 1440)
        );
        assert_eq!(monitors[0].scale_percent, 100);
        assert_eq!(monitors[1].name, "eDP-1");
        assert!(!monitors[1].primary);
        assert_eq!(monitors[1].x, 2560);
        assert!(monitors_from_connected(Vec::new()).is_empty());
    }

    #[test]
    fn sysfs_fake_tree_enumerates_connected_only() {
        // No tempfile dev-dependency in this crate (Cargo.toml is owned
        // elsewhere), so the fixture tree is built by hand under the
        // shared temp dir and removed afterwards.
        let root = std::env::temp_dir().join(format!(
            "reims-platform-monitors-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let make = |connector: &str, status: &str, modes: &str| {
            let dir = root.join(format!("card0-{connector}"));
            std::fs::create_dir_all(&dir).expect("connector dir");
            std::fs::write(dir.join("status"), status).expect("status file");
            std::fs::write(dir.join("modes"), modes).expect("modes file");
        };
        make("eDP-1", "connected\n", "1920x1080\n1280x720\n");
        make("HDMI-A-1", "disconnected\n", "2560x1440\n");
        make("DP-1", "connected\n", "bogus\n2560x1440\n");
        std::fs::create_dir_all(root.join("card0")).expect("card dir");
        std::fs::write(root.join("version"), "1").expect("version file");

        let monitors = enumerate_from_sysfs_root(&root);
        let _ = std::fs::remove_dir_all(&root);

        assert_eq!(monitors.len(), 2);
        assert_eq!(monitors[0].name, "DP-1");
        assert!(monitors[0].primary);
        assert_eq!((monitors[0].width, monitors[0].height), (2560, 1440));
        assert_eq!(monitors[0].x, 0);
        assert_eq!(monitors[1].name, "eDP-1");
        assert_eq!((monitors[1].width, monitors[1].height), (1920, 1080));
        assert_eq!(monitors[1].x, 2560);
    }

    #[test]
    fn sysfs_missing_root_is_empty_not_panic() {
        let missing = std::env::temp_dir().join("reims-platform-no-such-drm-tree");
        assert!(enumerate_from_sysfs_root(&missing).is_empty());
    }

    #[test]
    fn xrandr_parser_handles_geometry_mode_lines_and_disconnected() {
        // Raw string: the leading spaces of the mode lines are load-bearing.
        let text = r#"Screen 0: minimum 320 x 200, current 3840 x 1080, maximum 16384 x 16384
eDP-1 connected primary 1920x1080+0+0 (normal left inverted right x axis y axis) 344mm x 193mm
   1920x1080     60.00*+  59.93
   1280x720      60.00
HDMI-1 connected 1920x1080+1920+0 (normal left inverted right x axis y axis) 527mm x 296mm
   1920x1080     59.96*+
DP-1 disconnected (normal left inverted right x axis y axis)
USB-C-1 connected (normal left inverted right x axis y axis)
   1600x900      60.00*
"#;
        let monitors = parse_xrandr_output(text, 100);
        assert_eq!(monitors.len(), 3);
        assert_eq!(monitors[0].name, "eDP-1");
        assert!(monitors[0].primary);
        assert_eq!((monitors[0].width, monitors[0].height), (1920, 1080));
        assert_eq!((monitors[0].x, monitors[0].y), (0, 0));
        assert_eq!(monitors[1].name, "HDMI-1");
        assert!(!monitors[1].primary);
        assert_eq!(monitors[1].x, 1920);
        // No geometry token on the output line: size came from the
        // current (`*`) mode line below it.
        assert_eq!(monitors[2].name, "USB-C-1");
        assert_eq!((monitors[2].width, monitors[2].height), (1600, 900));
        assert_eq!(monitors[2].scale_percent, 100);
    }

    #[test]
    fn xrandr_parser_marks_first_primary_and_rejects_garbage() {
        let monitors = parse_xrandr_output("HDMI-1 connected 800x600+0+0 (normal)\n", 100);
        assert_eq!(monitors.len(), 1);
        assert!(monitors[0].primary);
        assert!(parse_xrandr_output("", 100).is_empty());
        assert!(parse_xrandr_output("not xrandr output\n", 100).is_empty());
        assert!(
            parse_xrandr_output("DP-9 connected (normal)\n", 100).is_empty(),
            "connected without any mode is dropped"
        );
    }

    #[test]
    fn xrandr_parser_applies_the_given_scale() {
        // The caller passes the Xft.dpi-derived scale; every retained row
        // (geometry or mode-line sized) carries it.
        // Raw string: the leading spaces of the mode line are load-bearing.
        let text = r#"eDP-1 connected 1920x1080+0+0 (normal)
USB-C-1 connected (normal)
   1600x900      60.00*
"#;
        let monitors = parse_xrandr_output(text, 150);
        assert_eq!(monitors.len(), 2);
        assert!(monitors.iter().all(|monitor| monitor.scale_percent == 150));
    }

    #[test]
    fn xft_dpi_maps_to_scale_percent() {
        assert_eq!(parse_xft_dpi_scale("Xft.dpi:\t96\n"), 100);
        assert_eq!(parse_xft_dpi_scale("Xft.dpi: 144\n"), 150);
        assert_eq!(parse_xft_dpi_scale("Xft.dpi: 192\n"), 200);
        // Other resources around it do not matter; the first Xft.dpi wins.
        assert_eq!(
            parse_xft_dpi_scale("Xft.antialias: 1\nXft.dpi: 168\nXft.rgba: rgb\n"),
            175
        );
        assert_eq!(parse_xft_dpi_scale("Xft.dpi: 96\nXft.dpi: 192\n"), 100);
    }

    #[test]
    fn xft_dpi_clamps_and_falls_back() {
        // Clamped to 96..=384 DPI (100%..400%).
        assert_eq!(parse_xft_dpi_scale("Xft.dpi: 48\n"), 100);
        assert_eq!(parse_xft_dpi_scale("Xft.dpi: 768\n"), 400);
        // Missing, garbage, or non-finite values keep the 100% fallback.
        assert_eq!(parse_xft_dpi_scale(""), 100);
        assert_eq!(parse_xft_dpi_scale("Xft.antialias: 1\n"), 100);
        assert_eq!(parse_xft_dpi_scale("Xft.dpi: bogus\n"), 100);
        assert_eq!(parse_xft_dpi_scale("Xft.dpi: NaN\n"), 100);
        assert_eq!(parse_xft_dpi_scale("no colon here\n"), 100);
    }

    #[test]
    fn xft_dpi_opt_distinguishes_absent_from_explicit_100() {
        // The gsettings fallback keys off this: an explicit 96 DPI is a
        // real 100% answer, while a missing/garbage value is `None`.
        assert_eq!(parse_xft_dpi_scale_opt("Xft.dpi:\t96\n"), Some(100));
        assert_eq!(parse_xft_dpi_scale_opt("Xft.dpi: 144\n"), Some(150));
        assert_eq!(parse_xft_dpi_scale_opt(""), None);
        assert_eq!(parse_xft_dpi_scale_opt("Xft.antialias: 1\n"), None);
        assert_eq!(parse_xft_dpi_scale_opt("Xft.dpi: bogus\n"), None);
    }

    #[test]
    fn gsettings_scaling_parses_integer_and_uint32_forms() {
        assert_eq!(parse_gsettings_scaling("1"), Some(100));
        assert_eq!(parse_gsettings_scaling("2"), Some(200));
        assert_eq!(parse_gsettings_scaling("3\n"), Some(300));
        assert_eq!(parse_gsettings_scaling("uint32 2"), Some(200));
        assert_eq!(parse_gsettings_scaling(" uint32 2 \n"), Some(200));
        // Past the 400% cap shared with the Xft.dpi path.
        assert_eq!(parse_gsettings_scaling("uint32 8"), Some(400));
    }

    #[test]
    fn gsettings_scaling_parses_text_factor_floats() {
        assert_eq!(parse_gsettings_scaling("1.25"), Some(125));
        assert_eq!(parse_gsettings_scaling("1.0"), Some(100));
        assert_eq!(parse_gsettings_scaling("0.5"), Some(50));
    }

    #[test]
    fn gsettings_scaling_rejects_garbage() {
        assert_eq!(parse_gsettings_scaling(""), None);
        assert_eq!(parse_gsettings_scaling("bogus"), None);
        assert_eq!(parse_gsettings_scaling("uint32"), None);
        assert_eq!(parse_gsettings_scaling("uint32 bogus"), None);
        assert_eq!(parse_gsettings_scaling("0"), None);
        assert_eq!(parse_gsettings_scaling("-1"), None);
        assert_eq!(parse_gsettings_scaling("NaN"), None);
        assert_eq!(parse_gsettings_scaling("inf"), None);
    }

    #[test]
    fn gsettings_scaling_pair_combines_base_and_text_factors() {
        // round(base * text * 100), rounding once on the combined value.
        assert_eq!(
            parse_gsettings_scaling_pair("uint32 2", Some("1.25")),
            Some(250)
        );
        assert_eq!(parse_gsettings_scaling_pair("2", Some("1.25")), Some(250));
        assert_eq!(parse_gsettings_scaling_pair("1", Some("1.333")), Some(133));
        assert_eq!(parse_gsettings_scaling_pair("2", Some("0.5")), Some(100));
    }

    #[test]
    fn gsettings_scaling_pair_defaults_text_factor_and_rejects_bad_base() {
        // Absent/unusable text factor reads as 1.0; an unusable base
        // factor is the caller's keep-100% signal.
        assert_eq!(parse_gsettings_scaling_pair("2", None), Some(200));
        assert_eq!(parse_gsettings_scaling_pair("2", Some("bogus")), Some(200));
        assert_eq!(parse_gsettings_scaling_pair("2", Some("0")), Some(200));
        assert_eq!(parse_gsettings_scaling_pair("bogus", Some("1.25")), None);
        assert_eq!(parse_gsettings_scaling_pair("", None), None);
    }

    #[test]
    fn xfconf_dpi_scale_reuses_xft_clamping() {
        // `96` is the live-verified Xubuntu `/Xft/DPI` value.
        assert_eq!(parse_xfconf_dpi_scale("96\n"), Some(100));
        assert_eq!(parse_xfconf_dpi_scale("144"), Some(150));
        assert_eq!(parse_xfconf_dpi_scale("192\n"), Some(200));
        // Same 96..=384 clamp as the Xft.dpi path (100%..400%).
        assert_eq!(parse_xfconf_dpi_scale("48"), Some(100));
        assert_eq!(parse_xfconf_dpi_scale("768"), Some(400));
        // Empty/garbage/non-finite invent nothing.
        assert_eq!(parse_xfconf_dpi_scale(""), None);
        assert_eq!(parse_xfconf_dpi_scale("bogus"), None);
        assert_eq!(parse_xfconf_dpi_scale("NaN"), None);
        assert_eq!(parse_xfconf_dpi_scale("inf"), None);
    }

    #[test]
    fn xfconf_window_scaling_factor_only_above_one() {
        assert_eq!(parse_xfconf_window_scaling_factor("2"), Some(200));
        assert_eq!(parse_xfconf_window_scaling_factor("2\n"), Some(200));
        assert_eq!(parse_xfconf_window_scaling_factor(" 3 "), Some(300));
        // Capped at 400% like the gsettings path.
        assert_eq!(parse_xfconf_window_scaling_factor("8"), Some(400));
        // Unscaled, zero, negative, and garbage invent nothing; the
        // property is an integer, so a fractional text is not read.
        assert_eq!(parse_xfconf_window_scaling_factor("1"), None);
        assert_eq!(parse_xfconf_window_scaling_factor("0"), None);
        assert_eq!(parse_xfconf_window_scaling_factor("-1"), None);
        assert_eq!(parse_xfconf_window_scaling_factor("1.5"), None);
        assert_eq!(parse_xfconf_window_scaling_factor(""), None);
        assert_eq!(parse_xfconf_window_scaling_factor("bogus"), None);
    }

    #[test]
    fn xfconf_scaling_combines_dpi_and_window_factor() {
        // (dpi text, window-scaling-factor text, expected percent)
        let cases: [(Option<&str>, Option<&str>, Option<u32>); 14] = [
            // Live Xfce sample: baseline DPI 96, factor 2 -> 200.
            (Some("96"), Some("2"), Some(200)),
            // Baseline DPI with no usable >1 factor stands at 100.
            (Some("96"), Some("1"), Some(100)),
            (Some("96"), None, Some(100)),
            (Some("96"), Some("0"), Some(100)),
            // A DPI above 100 wins outright over the factor.
            (Some("144"), Some("2"), Some(150)),
            (Some("192"), Some("1"), Some(200)),
            // Clamped-max DPI wins too.
            (Some("768"), Some("2"), Some(400)),
            // Absent DPI: a >1 factor supplies the scale (capped 400).
            (None, Some("2"), Some(200)),
            (None, Some("8"), Some(400)),
            // Clamped-to-baseline DPI lets the factor override.
            (Some("48"), Some("3"), Some(300)),
            // Garbage DPI reads as absent; the factor still applies.
            (Some("bogus"), Some("2"), Some(200)),
            // Nothing usable invents nothing: keep the next fallback.
            (None, Some("1"), None),
            (None, None, None),
            (Some(""), Some("bogus"), None),
        ];
        for (dpi, factor, expected) in cases {
            assert_eq!(
                parse_xfconf_scaling(dpi, factor),
                expected,
                "case: dpi={dpi:?} factor={factor:?}"
            );
        }
    }

    #[test]
    fn net_workarea_parses_desktop_zero() {
        assert_eq!(
            parse_net_workarea("_NET_WORKAREA(CARDINAL) = 0, 0, 1920, 1040\n"),
            Some((0, 0, 1920, 1040))
        );
        // One quadruple per desktop: only desktop 0 is used.
        assert_eq!(
            parse_net_workarea("_NET_WORKAREA(CARDINAL) = 0, 0, 1920, 1040, 0, 0, 1920, 1040\n"),
            Some((0, 0, 1920, 1040))
        );
        // Negative origins are CARDINALs wrapping a signed coordinate
        // (xprop prints the unsigned value).
        assert_eq!(
            parse_net_workarea("_NET_WORKAREA(CARDINAL) = 4294965376, 0, 1920, 1040\n"),
            Some((-1920, 0, 1920, 1040))
        );
    }

    #[test]
    fn net_workarea_garbage_is_none() {
        assert_eq!(parse_net_workarea(""), None);
        assert_eq!(parse_net_workarea("_NET_WORKAREA:  not found.\n"), None);
        assert_eq!(parse_net_workarea("_NET_WORKAREA(CARDINAL) = 1, 2\n"), None);
        assert_eq!(
            parse_net_workarea("_NET_WORKAREA(CARDINAL) = 1, 2, x, 4\n"),
            None
        );
        assert_eq!(
            parse_net_workarea("_NET_WORKAREA(CARDINAL) = 0, 0, 0, 1040\n"),
            None
        );
    }

    #[test]
    fn work_area_clips_to_the_monitor_mode() {
        let left = monitor("LEFT", 1920, 1080, 100, true);
        let right = MonitorInfo {
            x: 1920,
            ..monitor("RIGHT", 1920, 1080, 100, false)
        };
        // Taskbar at the bottom of a single 1920x1080 screen.
        assert_eq!(clipped_work_area(&left, (0, 0, 1920, 1040)), (1920, 1040));
        // A work area larger than the mode clamps to the mode.
        assert_eq!(clipped_work_area(&left, (0, 0, 3840, 2160)), (1920, 1080));
        // Global work area spanning both screens: each keeps its overlap.
        assert_eq!(clipped_work_area(&right, (0, 0, 3840, 1040)), (1920, 1040));
        assert_eq!(clipped_work_area(&right, (0, 0, 3000, 1040)), (1080, 1040));
        // No overlap keeps the full-mode fallback.
        assert_eq!(clipped_work_area(&right, (0, 0, 1920, 1040)), (1920, 1080));
    }

    #[test]
    fn apply_work_area_replaces_or_keeps_the_full_mode() {
        let mut monitors = vec![
            monitor("LEFT", 1920, 1080, 100, true),
            MonitorInfo {
                x: 1920,
                ..monitor("RIGHT", 1920, 1080, 100, false)
            },
        ];
        apply_work_area(&mut monitors, Some((0, 0, 3840, 1040)));
        assert_eq!(
            (monitors[0].work_width, monitors[0].work_height),
            (1920, 1040)
        );
        assert_eq!(
            (monitors[1].work_width, monitors[1].work_height),
            (1920, 1040)
        );
        // No work area: the full mode stays as parsed.
        apply_work_area(&mut monitors, None);
        assert_eq!(
            (monitors[0].work_width, monitors[0].work_height),
            (1920, 1040)
        );
    }

    /// The pure Windows field mapping (`monitor_info_from_fields`) is
    /// table-tested on every host: device-name NUL handling, current-mode
    /// winning over the rect span, negative origins kept, zero/negative
    /// spans clamped to 0, and the DPI scale (`* 100 / 96`, 0 -> 100%).
    #[test]
    fn windows_monitor_mapping_spans_names_and_scale() {
        let device = |name: &str| name.encode_utf16().collect::<Vec<u16>>();
        let mut nul_terminated = device(r"\\.\DISPLAY1");
        nul_terminated.push(0);
        nul_terminated.extend(device("ignored-after-nul"));
        struct Case {
            label: &'static str,
            device_name: Vec<u16>,
            monitor_rect: (i32, i32, i32, i32),
            work_rect: (i32, i32, i32, i32),
            primary: bool,
            dpi_x: u32,
            current_mode: Option<(u32, u32)>,
            expected: MonitorInfo,
        }
        let cases = [
            Case {
                label: "primary, negative origin, mode wins, 144dpi -> 150%",
                device_name: nul_terminated,
                monitor_rect: (-1920, -1080, 0, 0),
                work_rect: (-1920, -1080, 0, -40),
                primary: true,
                dpi_x: 144,
                current_mode: Some((3840, 2160)),
                expected: MonitorInfo {
                    name: r"\\.\DISPLAY1".to_owned(),
                    width: 3840,
                    height: 2160,
                    scale_percent: 150,
                    primary: true,
                    x: -1920,
                    y: -1080,
                    work_width: 1920,
                    work_height: 1040,
                },
            },
            Case {
                label: "no mode falls back to span, no NUL, dpi 0 -> 100%",
                device_name: device(r"\\.\DISPLAY2"),
                monitor_rect: (1920, 0, 3840, 1080),
                work_rect: (1920, 0, 3840, 1080),
                primary: false,
                dpi_x: 0,
                current_mode: None,
                expected: MonitorInfo {
                    name: r"\\.\DISPLAY2".to_owned(),
                    width: 1920,
                    height: 1080,
                    scale_percent: 100,
                    primary: false,
                    x: 1920,
                    y: 0,
                    work_width: 1920,
                    work_height: 1080,
                },
            },
            Case {
                label: "zero and negative spans clamp to 0, empty name, 96dpi -> 100%",
                device_name: vec![0, u16::from(b'A')],
                monitor_rect: (100, 200, 100, 200),
                work_rect: (500, 500, 400, 300),
                primary: false,
                dpi_x: 96,
                current_mode: None,
                expected: MonitorInfo {
                    name: String::new(),
                    width: 0,
                    height: 0,
                    scale_percent: 100,
                    primary: false,
                    x: 100,
                    y: 200,
                    work_width: 0,
                    work_height: 0,
                },
            },
            Case {
                label: "unicode name survives lossy decode, 100dpi truncates to 104%",
                device_name: device(r"\\.\DISPLAYé😀"),
                monitor_rect: (0, 0, 2560, 1440),
                work_rect: (0, 0, 2560, 1400),
                primary: true,
                dpi_x: 100,
                current_mode: None,
                expected: MonitorInfo {
                    name: r"\\.\DISPLAYé😀".to_owned(),
                    width: 2560,
                    height: 1440,
                    scale_percent: 104,
                    primary: true,
                    x: 0,
                    y: 0,
                    work_width: 2560,
                    work_height: 1400,
                },
            },
            Case {
                label: "saturating dpi scale does not wrap",
                device_name: device(r"\\.\DISPLAY3"),
                monitor_rect: (0, 0, 1920, 1080),
                work_rect: (0, 0, 1920, 1080),
                primary: false,
                dpi_x: u32::MAX,
                current_mode: None,
                expected: MonitorInfo {
                    name: r"\\.\DISPLAY3".to_owned(),
                    width: 1920,
                    height: 1080,
                    scale_percent: u32::MAX / 96,
                    primary: false,
                    x: 0,
                    y: 0,
                    work_width: 1920,
                    work_height: 1080,
                },
            },
        ];
        for case in cases {
            let mapped = monitor_info_from_fields(
                &case.device_name,
                case.monitor_rect,
                case.work_rect,
                case.primary,
                case.dpi_x,
                case.current_mode,
            );
            assert_eq!(mapped, case.expected, "case: {}", case.label);
        }
    }

    // Property test for the pure clipping behind `apply_work_area`
    // (`clipped_work_area` itself): the clipped work area never exceeds
    // the monitor mode, disjoint rectangles keep the full-mode fallback,
    // and a positive overlap yields exactly the overlap size. Rectangles
    // are generated as bounded tuples so negative origins, zero sizes and
    // disjoint layouts all occur.
    proptest! {
        #[test]
        fn clipped_work_area_stays_in_bounds_and_falls_back_when_disjoint(
            (mx, my, mw, mh, wx, wy, ww, wh) in (
                -3000..=3000i32,
                -3000..=3000i32,
                0..=3000u32,
                0..=3000u32,
                -3000..=3000i32,
                -3000..=3000i32,
                0..=3000u32,
                0..=3000u32
            ),
        ) {
            let mon = MonitorInfo {
                name: String::new(),
                width: mw,
                height: mh,
                scale_percent: 100,
                primary: false,
                x: mx,
                y: my,
                work_width: mw,
                work_height: mh,
            };
            let (cw, ch) = clipped_work_area(&mon, (wx, wy, ww, wh));
            prop_assert!(cw <= mw);
            prop_assert!(ch <= mh);
            // Independent overlap computation in i64 (bounded inputs, so
            // every sum fits easily and converts back to u32 below).
            let left = i64::from(mx).max(i64::from(wx));
            let top = i64::from(my).max(i64::from(wy));
            let right = (i64::from(mx) + i64::from(mw)).min(i64::from(wx) + i64::from(ww));
            let bottom = (i64::from(my) + i64::from(mh)).min(i64::from(wy) + i64::from(wh));
            let overlap_w = right.saturating_sub(left).max(0);
            let overlap_h = bottom.saturating_sub(top).max(0);
            if overlap_w == 0 || overlap_h == 0 {
                prop_assert_eq!((cw, ch), (mw, mh));
            } else {
                prop_assert!(cw > 0 && ch > 0);
                prop_assert_eq!(cw, u32::try_from(overlap_w).unwrap_or(u32::MAX));
                prop_assert_eq!(ch, u32::try_from(overlap_h).unwrap_or(u32::MAX));
            }
        }
    }
}
