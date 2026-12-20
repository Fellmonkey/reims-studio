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
//! `IShellWindows` automation collection: the item whose window handle is
//! the foreground window reports its location URL (`file:///C:/...`),
//! which [`file_url_to_path`] turns back into a local path. The Desktop
//! comes from `SHGetKnownFolderPath`. Every other platform has neither
//! concept wired here (`None`), except the Linux Desktop path, which is
//! resolved from the XDG environment when it exists.

use std::path::PathBuf;

/// The folder shown by the frontmost File Explorer window, when one is
/// frontmost and its location resolves. `None` when the foreground
/// window is not an Explorer window, the shell collection cannot be
/// read, or the platform has no Explorer (every non-Windows build).
#[must_use]
pub fn frontmost_explorer_folder() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        windows_impl::frontmost_explorer_folder()
    }
    #[cfg(not(windows))]
    {
        None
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

    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
        CoUninitialize,
    };
    use windows::Win32::System::Variant::{VARIANT, VT_I4};
    use windows::Win32::UI::Shell::{
        FOLDERID_Desktop, IShellWindows, IWebBrowser2, KF_FLAG_DEFAULT, SHGetKnownFolderPath,
        ShellWindows,
    };
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    use windows::core::Interface as _;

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

    pub(super) fn frontmost_explorer_folder() -> Option<PathBuf> {
        // SAFETY: GetForegroundWindow is a plain read of global window
        // state with no preconditions; a null handle is checked.
        let foreground: HWND = unsafe { GetForegroundWindow() };
        if foreground.is_invalid() {
            return None;
        }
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
                let Ok(hwnd) = (unsafe { browser.HWND() }) else {
                    continue;
                };
                if hwnd.0 != foreground.0 as isize {
                    continue;
                }
                // SAFETY: same live object; LocationURL only reads its
                // current address (a BSTR the smart type releases).
                let Ok(url) = (unsafe { browser.LocationURL() }) else {
                    return None;
                };
                return super::file_url_to_path(&url.to_string());
            }
            None
        })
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
    use super::{file_url_to_path, linux_desktop_folder, percent_decode};
    use std::path::PathBuf;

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
