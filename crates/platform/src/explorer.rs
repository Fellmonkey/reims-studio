//! Direct file destinations for guest-to-host deliveries: the folder of
//! the frontmost File Explorer window (when one is frontmost) and the
//! user's Desktop.
//!
//! The launcher delivers guest files straight into a folder instead of
//! leaving them in a staging pile: whichever Explorer window the user is
//! looking at is the obvious destination, and the Desktop is the
//! fallback every Windows session has. Both probes are best-effort by
//! design: a headless or locked session resolves nothing and the caller
//! keeps its staging fallback.
//!
//! Windows resolves the Explorer folder through the shell's own
//! `IShellWindows` automation collection. Windows 11 Explorer windows
//! have tabs and every tab registers its own collection entry sharing
//! the frame's window handle, so the foreground handle alone cannot pick
//! one. Each entry is correlated with the frame's active tab instead:
//! the entry's top-level `IShellBrowser` window must be the active tab
//! window (the first `ShellTabWindowClass` child in z-order) or one of
//! its ancestors, and only a unique active entry with a location URL is
//! used. A frame without tabs has no tab child, so its entry is active
//! by definition. When a tab is not an `IShellWindows` entry (or a future
//! Explorer renames the tab class) nothing is active and the frontmost
//! hint is refused rather than guessing a tab: the caller then prefers
//! the Desktop. The foreground process is never used to break a tie, for
//! the same reason. [`FrontmostExplorer`] keeps the outcomes apart so the
//! caller can react: a resolved folder, no Explorer window frontmost
//! (the Desktop fallback is expected and silent), or an Explorer window
//! whose active tab could not be resolved (the caller warns the user).
//! The location URL (`file:///C:/...`) is turned back into a local path
//! by [`file_url_to_path`], and the Desktop comes from
//! `SHGetKnownFolderPath`. Every other platform has neither concept
//! wired here (`NoExplorer`), except the Linux Desktop path, which is
//! resolved from the XDG environment when it exists.

use std::path::PathBuf;

/// What resolving the frontmost File Explorer window found: the active
/// tab's folder, no Explorer window frontmost, or an Explorer window whose
/// active tab could not be resolved (see [`frontmost_explorer`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrontmostExplorer {
    /// The active tab of the frontmost Explorer window shows this folder.
    Folder(PathBuf),
    /// No Explorer window is frontmost, or the platform has no Explorer
    /// (every non-Windows build): the Desktop fallback is expected.
    NoExplorer,
    /// An Explorer window may be frontmost but no single folder can be
    /// named: no unique active tab marker, several active markers, an
    /// active entry without a usable location URL, or a failed shell
    /// query. The caller should prefer the Desktop and tell the user.
    Ambiguous,
}

/// Resolves the frontmost File Explorer window to one of the
/// [`FrontmostExplorer`] outcomes.
///
/// On Windows, a tabbed Explorer frame registers one shell window entry
/// per tab and all report the frame's handle; the entry hosting the
/// frame's active tab is the only candidate, and it must be unique and
/// carry a location URL that maps to a local path. Anything less resolves
/// as [`FrontmostExplorer::Ambiguous`] rather than picking a tab. Every
/// non-Windows platform answers [`FrontmostExplorer::NoExplorer`].
#[must_use]
pub fn frontmost_explorer() -> FrontmostExplorer {
    #[cfg(windows)]
    {
        windows_impl::frontmost_explorer()
    }
    #[cfg(not(windows))]
    {
        FrontmostExplorer::NoExplorer
    }
}

/// The folder shown by the frontmost File Explorer window, when one is
/// frontmost and its location resolves: the compatibility wrapper over
/// [`frontmost_explorer`] that collapses `NoExplorer` and `Ambiguous` to
/// `None`.
#[must_use]
pub fn frontmost_explorer_folder() -> Option<PathBuf> {
    match frontmost_explorer() {
        FrontmostExplorer::Folder(path) => Some(path),
        FrontmostExplorer::NoExplorer | FrontmostExplorer::Ambiguous => None,
    }
}

/// The current user's Desktop folder, when it exists: the direct
/// destination fallback when no Explorer window is frontmost.
#[must_use]
pub fn desktop_folder() -> Option<PathBuf> {
    #[cfg(windows)]
    let desktop = windows_impl::desktop_folder();
    #[cfg(target_os = "linux")]
    let desktop = linux_desktop_folder(
        std::env::var_os("XDG_DESKTOP_DIR").map(PathBuf::from),
        std::env::var_os("HOME").map(PathBuf::from),
    );
    #[cfg(not(any(windows, target_os = "linux")))]
    let desktop: Option<PathBuf> = None;
    desktop.filter(|path| path.is_dir())
}

/// The Linux Desktop: the XDG user-dir override when set, else
/// `$HOME/Desktop`. The caller filters on existence; this just picks the
/// candidate (pure, so the precedence is testable).
#[cfg_attr(
    not(any(target_os = "linux", test)),
    expect(
        dead_code,
        reason = "the XDG Desktop precedence is Linux-only in production but stays unit-tested on every host"
    )
)]
fn linux_desktop_folder(xdg: Option<PathBuf>, home: Option<PathBuf>) -> Option<PathBuf> {
    xdg.filter(|path| !path.as_os_str().is_empty())
        .or_else(|| home.map(|home| home.join("Desktop")))
}

/// The index of the one shell window entry that is the active tab of the
/// foreground frame, from `(frame hwnd, location URL, active tab)` entries.
///
/// A tabbed Explorer frame registers one entry per tab and all of them
/// report the frame's handle, so the handle alone cannot choose a tab.
/// Only an entry the shell marks active may win, and only when exactly
/// one does; the URL itself is read by the caller, so an active entry
/// without one still selects its index and is then refused instead of
/// borrowing a background tab's URL. `None` when no entry belongs to
/// `foreground`, when none is active, or when several claim to be: the
/// caller then prefers the Desktop over guessing.
#[cfg_attr(
    not(any(windows, test)),
    expect(
        dead_code,
        reason = "only the Windows Explorer resolver calls this in production; it stays unit-tested on every host"
    )
)]
fn select_active_explorer_entry<T>(
    foreground: isize,
    entries: &[(isize, Option<T>, bool)],
) -> Option<usize> {
    let mut active = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.0 == foreground && entry.2)
        .map(|(index, _)| index);
    let index = active.next()?;
    active.next().is_none().then_some(index)
}

/// Parses one Explorer location URL into a local path. Explorer reports
/// `file:///C:/Users/me/Downloads` (percent-encoded where needed); a
/// plain path (some shell items report no URL scheme) passes through.
/// `None` for a non-`file:` URL or an empty location.
#[must_use]
#[cfg_attr(
    not(any(windows, test)),
    expect(
        dead_code,
        reason = "only the Windows Explorer resolver calls this in production; it stays unit-tested on every host"
    )
)]
fn file_url_to_path(url: &str) -> Option<PathBuf> {
    if url.is_empty() {
        return None;
    }
    let Some(rest) = url.strip_prefix("file://") else {
        // No scheme at all: Explorer sometimes reports a bare path.
        return (!url.contains("://")).then(|| PathBuf::from(url));
    };
    let rest = percent_decode(rest);
    // `file:///C:/dir` keeps a leading slash before the drive; a UNC
    // location is `file://server/share` and becomes `\\server\share`.
    let text = if let Some(without_slash) = rest.strip_prefix('/') {
        if without_slash.as_bytes().get(1) == Some(&b':') {
            without_slash.to_owned()
        } else {
            rest
        }
    } else {
        format!(r"\\{rest}")
    };
    let path = PathBuf::from(text.replace('/', "\\"));
    (!path.as_os_str().is_empty()).then_some(path)
}

/// Standard percent-decoding of a URL component: non-UTF-8 escapes read as
/// `?`-style lossy text (Explorer locations are valid UTF-8 paths in
/// practice, and a wrong folder must never panic the delivery).
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && let Some(hex) = bytes.get(index + 1..index + 3)
            && let Ok(hex) = std::str::from_utf8(hex)
            && let Ok(byte) = u8::from_str_radix(hex, 16)
        {
            decoded.push(byte);
            index += 3;
            continue;
        }
        decoded.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

#[cfg(windows)]
#[expect(
    unsafe_code,
    reason = "reading the foreground window and the shell's Explorer collection is Win32/COM FFI; every call documents its preconditions"
)]
mod windows_impl {
    use std::path::PathBuf;

    use super::FrontmostExplorer;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
        CoUninitialize, IServiceProvider,
    };
    use windows::Win32::System::Variant::{VARIANT, VT_I4};
    use windows::Win32::UI::Shell::{
        FOLDERID_Desktop, IShellBrowser, IShellWindows, IWebBrowser2, KF_FLAG_DEFAULT,
        SHGetKnownFolderPath, ShellWindows,
    };
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowExW, GetForegroundWindow, IsChild};
    use windows::core::{GUID, Interface as _, w};

    /// `SID_STopLevelBrowser`: the service id that yields the top-level
    /// `IShellBrowser` of a shell window (the tab's browser, not the frame).
    const SID_STOP_LEVEL_BROWSER: GUID = GUID::from_u128(0x4c96be40_915c_11cf_99d3_00aa004ae837);

    /// Runs `probe` inside a COM apartment, initializing one only when
    /// this thread has none yet (a worker thread is normally bare). A
    /// `RPC_E_CHANGED_MODE` answer means the thread already lives in
    /// another apartment: the probe still runs, and the uninitialize is
    /// skipped because this call did not initialize.
    fn with_com<T>(probe: impl FnOnce() -> Option<T>) -> Option<T> {
        // SAFETY: a null reservation pointer and an explicit apartment
        // model are the documented CoInitializeEx inputs; the answer is
        // checked before any COM call below relies on it.
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let owned = hr.is_ok();
        let result = probe();
        if owned {
            // SAFETY: this call initialized the apartment above
            // (`owned`), so it uninitializes exactly one of its own.
            unsafe { CoUninitialize() };
        }
        result
    }

    /// The active tab window of `frame`: Windows 11 Explorer keeps one
    /// `ShellTabWindowClass` child per tab and the active tab is the first
    /// in z-order. `None` for a frame without tabs (or a future Explorer
    /// whose tab class changed); the caller then treats the frame's entry
    /// as active, which stays safe because several such entries are
    /// ambiguous and therefore refused.
    fn active_tab_window(frame: HWND) -> Option<HWND> {
        // SAFETY: FindWindowExW walks the child windows of a live handle and
        // only reads the window tree; a missing class is an error result.
        unsafe { FindWindowExW(Some(frame), None, w!("ShellTabWindowClass"), None) }
            .ok()
            .filter(|hwnd| !hwnd.is_invalid())
    }

    /// Whether the shell window behind `browser` hosts `active_tab`: its
    /// top-level `IShellBrowser` window is the tab window itself, or an
    /// ancestor of it (Windows 11 nests the tab window under the browser).
    /// An unresolvable service answers `false`, so the entry is never
    /// mistaken for the active tab.
    fn entry_hosts_tab(browser: &IWebBrowser2, active_tab: HWND) -> bool {
        let Ok(provider) = browser.cast::<IServiceProvider>() else {
            return false;
        };
        // SAFETY: `provider` is a live COM object obtained from the shell
        // window; the service id is the documented top-level browser
        // service and a refused service is an error result.
        let Ok(shell_browser) =
            (unsafe { provider.QueryService::<IShellBrowser>(&SID_STOP_LEVEL_BROWSER) })
        else {
            return false;
        };
        // SAFETY: `shell_browser` is a live IShellBrowser; GetWindow
        // (IOleWindow) only reads the handle of its window.
        let Ok(view) = (unsafe { shell_browser.GetWindow() }) else {
            return false;
        };
        view == active_tab || {
            // SAFETY: both handles come from live shell objects; IsChild
            // only inspects the window tree and never touches either one.
            unsafe { IsChild(view, active_tab) }.as_bool()
        }
    }

    pub(super) fn frontmost_explorer() -> FrontmostExplorer {
        // SAFETY: GetForegroundWindow is a plain read of global window
        // state with no preconditions; a null handle is checked.
        let foreground: HWND = unsafe { GetForegroundWindow() };
        if foreground.is_invalid() {
            return FrontmostExplorer::NoExplorer;
        }
        let active_tab = active_tab_window(foreground);
        with_com(|| {
            // SAFETY: CoCreateInstance with the documented ShellWindows
            // coclass, no outer aggregate and an in-process context; the
            // returned COM pointer is owned by the smart pointer.
            let windows: IShellWindows = unsafe {
                CoCreateInstance(&ShellWindows, None::<&windows::core::IUnknown>, CLSCTX_ALL)
            }
            .ok()?;
            // SAFETY: `windows` is a live IShellWindows; Count only reads
            // its collection size.
            let count = unsafe { windows.Count() }.ok()?;
            let mut entries: Vec<(isize, Option<String>, bool)> = Vec::new();
            for index in 0..count {
                // VARIANT of type VT_I4 carrying the zero-based index,
                // the Item parameter shape.
                let mut variant = VARIANT::default();
                // SAFETY: `variant` is a zeroed VARIANT; the two writes
                // set the discriminant and its i32 member, the union arm
                // the tag names. The explicit deref goes through the
                // ManuallyDrop wrapper without running any destructor.
                unsafe {
                    let value = &mut *variant.Anonymous.Anonymous;
                    value.vt = VT_I4;
                    value.Anonymous.lVal = index;
                }
                // SAFETY: the variant above is a well-formed VT_I4 index
                // and `windows` is live; a refused item is skipped.
                let Ok(dispatch) = (unsafe { windows.Item(&variant) }) else {
                    continue;
                };
                let Ok(browser) = dispatch.cast::<IWebBrowser2>() else {
                    continue;
                };
                // SAFETY: `browser` is a live web-browser automation
                // object; HWND only reads its window handle.
                let Ok(frame) = (unsafe { browser.HWND() }) else {
                    continue;
                };
                // SAFETY: same live object; LocationURL only reads its
                // current address (a BSTR the smart type releases).
                let url = unsafe { browser.LocationURL() }
                    .ok()
                    .map(|url| url.display().to_string());
                // Every tab of a frame reports the frame handle. With tabs,
                // only the entry hosting the active tab may win; without a
                // tab child the entry is the frame's only view.
                let is_active = frame.0 == foreground.0 as isize
                    && active_tab.is_none_or(|tab| entry_hosts_tab(&browser, tab));
                entries.push((frame.0, url, is_active));
            }
            let frame = foreground.0 as isize;
            // No shell window belongs to the foreground handle: the
            // frontmost window is not an Explorer frame at all.
            if !entries.iter().any(|(hwnd, _, _)| *hwnd == frame) {
                return Some(FrontmostExplorer::NoExplorer);
            }
            // An Explorer frame is frontmost: either one unique active tab
            // resolves to a folder, or the hint is refused as ambiguous.
            let folder = super::select_active_explorer_entry(frame, &entries)
                .and_then(|index| entries.get(index))
                .and_then(|entry| entry.1.as_deref())
                .and_then(super::file_url_to_path);
            Some(folder.map_or(FrontmostExplorer::Ambiguous, FrontmostExplorer::Folder))
        })
        // A COM failure cannot prove Explorer is absent, so it reads as
        // ambiguous rather than silently pretending there is no window.
        .unwrap_or(FrontmostExplorer::Ambiguous)
    }

    pub(super) fn desktop_folder() -> Option<PathBuf> {
        // SAFETY: SHGetKnownFolderPath with a static known-folder id, the
        // default flags and no impersonation token writes one
        // caller-owned PWSTR that is freed below exactly once.
        unsafe {
            let path = SHGetKnownFolderPath(&FOLDERID_Desktop, KF_FLAG_DEFAULT, None).ok()?;
            let text = String::from_utf16_lossy(path.as_wide());
            CoTaskMemFree(Some(path.0 as *const core::ffi::c_void));
            Some(PathBuf::from(text))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        file_url_to_path, linux_desktop_folder, percent_decode, select_active_explorer_entry,
    };
    use std::path::PathBuf;

    /// One fake shell window entry: `(frame hwnd, location URL, active tab)`.
    fn entry(hwnd: isize, url: Option<&str>, is_active: bool) -> (isize, Option<&str>, bool) {
        (hwnd, url, is_active)
    }

    #[test]
    fn explorer_selection_prefers_the_unique_active_tab() {
        // A frame without tabs: its single entry is active by definition.
        let single = [entry(10, Some("file:///C:/one"), true)];
        assert_eq!(select_active_explorer_entry(10, &single), Some(0));

        // Four tabs sharing the frame handle: the active one wins even
        // when it is not first in the shell's enumeration order.
        let tabs = [
            entry(10, Some("file:///C:/first"), false),
            entry(10, Some("file:///C:/second"), false),
            entry(10, Some("file:///C:/active"), true),
            entry(10, Some("file:///C:/fourth"), false),
        ];
        assert_eq!(select_active_explorer_entry(10, &tabs), Some(2));

        // An active entry of another frame never wins.
        let other = [
            entry(20, Some("file:///C:/theirs"), true),
            entry(10, Some("file:///C:/mine"), true),
        ];
        assert_eq!(select_active_explorer_entry(10, &other), Some(1));
    }

    #[test]
    fn explorer_selection_refuses_ambiguous_or_missing_tabs() {
        // Tabs with no active marker (the active tab was not a shell
        // window entry): refuse instead of picking one at random.
        let unmarked = [
            entry(10, Some("file:///C:/a"), false),
            entry(10, Some("file:///C:/b"), false),
        ];
        assert_eq!(select_active_explorer_entry(10, &unmarked), None);

        // Two entries claiming to be active is just as ambiguous.
        let two_active = [
            entry(10, Some("file:///C:/a"), true),
            entry(10, Some("file:///C:/b"), true),
        ];
        assert_eq!(select_active_explorer_entry(10, &two_active), None);

        // The active entry without a URL is selected (the caller then
        // refuses it) instead of borrowing a background tab's URL.
        let active_without_url = [
            entry(10, Some("file:///C:/background"), false),
            entry(10, None, true),
        ];
        assert_eq!(
            select_active_explorer_entry(10, &active_without_url),
            Some(1)
        );

        // No entries at all (or none for the foreground frame): nothing.
        assert_eq!(
            select_active_explorer_entry(10, &[] as &[(isize, Option<&str>, bool)]),
            None
        );
        assert_eq!(
            select_active_explorer_entry(10, &[entry(20, Some("file:///C:/x"), true)]),
            None
        );
    }

    #[test]
    fn explorer_file_urls_map_to_local_paths() {
        // Compare the mapped spelling with forward slashes: `PathBuf` parses
        // backslashes as separators only on Windows, and this test runs on
        // every host.
        fn mapped(url: &str) -> Option<String> {
            file_url_to_path(url).map(|path| path.to_string_lossy().replace('\\', "/"))
        }
        assert_eq!(
            mapped("file:///C:/Users/me/Downloads"),
            Some(String::from("C:/Users/me/Downloads"))
        );
        // Percent-encoded names decode before the separator mapping.
        assert_eq!(
            mapped("file:///C:/Users/me/My%20Files/a%20b.txt"),
            Some(String::from("C:/Users/me/My Files/a b.txt"))
        );
        // UNC locations keep their server and share.
        assert_eq!(
            mapped("file://server/share/folder"),
            Some(String::from("//server/share/folder"))
        );
        // Non-Windows POSIX locations keep their leading slash.
        assert_eq!(
            mapped("file:///home/me/docs"),
            Some(String::from("/home/me/docs"))
        );
        // A bare path passes; other schemes and empty locations do not.
        assert_eq!(mapped(r"C:\Users\me"), Some(String::from("C:/Users/me")));
        assert_eq!(file_url_to_path("https://example.com"), None);
        assert_eq!(file_url_to_path(""), None);
    }

    #[test]
    fn percent_decode_is_lossy_never_panicking() {
        assert_eq!(percent_decode("a%20b"), "a b");
        assert_eq!(percent_decode("%2Froot"), "/root");
        // A truncated or non-hex escape stays literal.
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%zz"), "%zz");
        // Invalid UTF-8 decodes lossily instead of failing.
        assert_eq!(percent_decode("%FF"), "\u{fffd}");
        assert!(
            file_url_to_path("file:///C:/x%FF").is_some(),
            "a malformed escape never loses the location"
        );
    }

    #[test]
    fn linux_desktop_prefers_the_xdg_override() {
        assert_eq!(
            linux_desktop_folder(
                Some(PathBuf::from("/xdg/desk")),
                Some(PathBuf::from("/home/me"))
            ),
            Some(PathBuf::from("/xdg/desk"))
        );
        assert_eq!(
            linux_desktop_folder(None, Some(PathBuf::from("/home/me"))),
            Some(PathBuf::from("/home/me").join("Desktop"))
        );
        // An empty override reads as unset.
        assert_eq!(
            linux_desktop_folder(Some(PathBuf::new()), Some(PathBuf::from("/home/me"))),
            Some(PathBuf::from("/home/me/Desktop"))
        );
        assert_eq!(linux_desktop_folder(None, None), None);
    }
}
