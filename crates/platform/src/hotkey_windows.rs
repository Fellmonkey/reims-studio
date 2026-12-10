//! Windows `RegisterHotKey` service: a dedicated thread owning a
//! message-only window, registering the app's active chord and
//! translating `WM_HOTKEY` into [`HotkeyEvent`]s.
//!
//! A message-only window (`HWND_MESSAGE`) is used rather than a null
//! handle so the registration is tied to an explicit window the thread
//! creates and destroys itself; the thread pumps its queue with
//! `PeekMessageW` plus a short sleep, which also lets it apply
//! activate/deactivate requests handed over through shared state
//! (the Go host's LL-hook timer did the same 50 ms reconciliation).
//! Only the thread that called `RegisterHotKey` unregisters it.
//! `MOD_NOREPEAT` keeps a held chord from auto-repeating toggles.

use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, HWND_MESSAGE, MSG, PM_REMOVE,
    PeekMessageW, RegisterClassW, SW_HIDE, ShowWindow, WM_HOTKEY, WNDCLASSW,
};

use super::{HotkeyChord, HotkeyEvent};

/// `MOD_ALT`.
const MOD_ALT: u32 = 0x0001;
/// `MOD_CONTROL`.
const MOD_CONTROL: u32 = 0x0002;
/// `MOD_SHIFT`.
const MOD_SHIFT: u32 = 0x0004;
/// `MOD_WIN`.
const MOD_WIN: u32 = 0x0008;
/// `MOD_NOREPEAT`: a held chord fires once, not per auto-repeat.
const MOD_NOREPEAT: u32 = 0x4000;

/// The single registration id this service owns.
const HOTKEY_ID: i32 = 1;

/// Message-class name of the service window (unique per process).
const WINDOW_CLASS: &str = "ReimsStudioFullscreenHotkey";

/// Shared desired state handed from the UI thread to the service
/// thread; the thread reconciles its registration against it.
struct Shared {
    /// `(modifier mask, vk)` to have registered, or `None` for inactive.
    desired: Option<(u32, u32)>,
    /// Set by `Drop` to end the thread loop.
    shutdown: bool,
}

/// Locks the shared state, recovering the inner value from a poisoned
/// lock (the fields are plain data; a panicking writer cannot leave
/// them inconsistent beyond what recovery can safely reuse).
fn shared_lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    shared
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The `RegisterHotKey` modifier mask for a chord.
fn modifiers_of(chord: &HotkeyChord) -> u32 {
    let mut mask = MOD_NOREPEAT;
    if chord.ctrl {
        mask |= MOD_CONTROL;
    }
    if chord.shift {
        mask |= MOD_SHIFT;
    }
    if chord.alt {
        mask |= MOD_ALT;
    }
    if chord.win {
        mask |= MOD_WIN;
    }
    mask
}

/// The service: thread handle plus the command/event channels.
pub(super) struct Service {
    /// Desired-state cell shared with the service thread.
    shared: Arc<Mutex<Shared>>,
    /// Events queued by the service thread, drained by `poll_events`.
    events: Receiver<HotkeyEvent>,
    /// The service thread, joined on drop.
    join: Option<std::thread::JoinHandle<()>>,
}

impl Service {
    pub(super) fn new() -> Result<Self, String> {
        let (sender, receiver) = channel();
        let shared = Arc::new(Mutex::new(Shared {
            desired: None,
            shutdown: false,
        }));
        let thread_shared = shared.clone();
        let join = std::thread::Builder::new()
            .name(String::from("reims-fullscreen-hotkey"))
            .spawn(move || run(thread_shared, sender))
            .map_err(|error| error.to_string())?;
        Ok(Self {
            shared,
            events: receiver,
            join: Some(join),
        })
    }

    pub(super) fn set_active(&self, chord: &HotkeyChord) {
        shared_lock(&self.shared).desired = Some((modifiers_of(chord), chord.vk));
    }

    pub(super) fn set_inactive(&self) {
        shared_lock(&self.shared).desired = None;
    }

    pub(super) fn poll_events(&self) -> Vec<HotkeyEvent> {
        let mut events = Vec::new();
        while let Ok(event) = self.events.try_recv() {
            events.push(event);
        }
        events
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        shared_lock(&self.shared).shutdown = true;
        if let Some(join) = self.join.take() {
            // A panicked service thread (should not happen: the loop
            // only touches Win32 and the channel) must not take the
            // app down with it on drop.
            let _ = join.join();
        }
    }
}

/// Default window procedure: everything but `WM_HOTKEY` (handled in the
/// pump) goes to the system default.
// SAFETY: matches the `WNDPROC` signature the class registration
// expects; it forwards to `DefWindowProcW` with the same arguments.
unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    w_param: WPARAM,
    l_param: LPARAM,
) -> LRESULT {
    // SAFETY: forwarding the OS-supplied proc arguments to
    // `DefWindowProcW` is the documented default-procedure contract.
    unsafe { DefWindowProcW(hwnd, message, w_param, l_param) }
}

/// Creates the message-only service window on the calling (service)
/// thread, or `None` when the class/window cannot be created — the
/// loop then reports activation failures instead of registering.
fn create_message_window() -> Option<HWND> {
    // SAFETY: `window_proc` matches WNDPROC; the class name is a
    // NUL-terminated wide string built below and alive for the call.
    // A failed registration (already registered in this process) is
    // fine: `CreateWindowExW` below decides.
    unsafe {
        let class_name: Vec<u16> = WINDOW_CLASS.encode_utf16().chain([0]).collect();
        let instance = GetModuleHandleW(core::ptr::null());
        let class = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(window_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: instance,
            hIcon: core::ptr::null_mut(),
            hCursor: core::ptr::null_mut(),
            hbrBackground: core::ptr::null_mut(),
            lpszMenuName: core::ptr::null(),
            lpszClassName: class_name.as_ptr(),
        };
        RegisterClassW(&raw const class);
        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            class_name.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            core::ptr::null_mut(),
            instance,
            core::ptr::null(),
        );
        (!hwnd.is_null()).then_some(hwnd)
    }
}

/// The service thread loop: own the window, reconcile the registration
/// against the shared desired state, pump `WM_HOTKEY` to the channel.
fn run(shared: Arc<Mutex<Shared>>, events: Sender<HotkeyEvent>) {
    let hwnd = create_message_window();
    // Create this thread's message queue up front (a `PeekMessageW`
    // a la the Go hook), so `WM_HOTKEY` delivery has somewhere to go:
    // the flag 0 (`PM_NOREMOVE`) only peeks and creates the queue.
    let mut queue_probe = MSG::default();
    // SAFETY: `queue_probe` is a valid mutable MSG; a null filter
    // peeks this thread's queue, creating it.
    unsafe {
        PeekMessageW(&mut queue_probe, core::ptr::null_mut(), 0, 0, 0);
    }
    // What is actually registered, and the last desired value an
    // attempt was made for (so a failed registration reports once per
    // activation instead of retrying — and reporting — every loop).
    let mut registered: Option<(u32, u32)> = None;
    let mut attempted: Option<(u32, u32)> = None;
    let mut message = MSG::default();
    'outer: loop {
        let (desired, shutdown) = {
            let state = shared_lock(&shared);
            (state.desired, state.shutdown)
        };
        if shutdown {
            break;
        }
        if desired != attempted {
            attempted = desired;
            if let Some(wanted) = desired {
                if registered.is_some() {
                    // Re-registration under a new chord: drop the old
                    // one first (same thread that registered it).
                    if let Some(h) = hwnd {
                        // SAFETY: `h` is this thread's live message
                        // window; `HOTKEY_ID` is the id registered
                        // below on this same thread.
                        unsafe {
                            UnregisterHotKey(h, HOTKEY_ID);
                        }
                    }
                    registered = None;
                }
                let ok = match hwnd {
                    Some(h) => {
                        // SAFETY: `h` is this thread's live message
                        // window; `wanted` is a modifier mask plus a
                        // virtual-key code from a validated chord.
                        unsafe { RegisterHotKey(h, HOTKEY_ID, wanted.0, wanted.1) != 0 }
                    }
                    None => false,
                };
                if ok {
                    registered = Some(wanted);
                } else {
                    let _ = events.send(HotkeyEvent::RegisterFailed);
                }
            } else if registered.is_some() {
                if let Some(h) = hwnd {
                    // SAFETY: as above — this thread's window and id.
                    unsafe {
                        UnregisterHotKey(h, HOTKEY_ID);
                    }
                }
                registered = None;
            }
        }
        // Pump: dispatch queued messages (incl. WM_HOTKEY for the
        // registered chord) without blocking the desired-state check.
        // SAFETY: `message` is a valid mutable MSG alive for the call;
        // a null filter covers this thread's whole queue.
        let pumped =
            unsafe { PeekMessageW(&mut message, core::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 };
        if pumped {
            if message.message == WM_HOTKEY {
                let _ = events.send(HotkeyEvent::Pressed);
            } else {
                // SAFETY: `message` was just filled by PeekMessageW on
                // this thread; dispatching it is the standard pump.
                unsafe {
                    DispatchMessageW(&message);
                }
            }
            continue 'outer;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    if registered.is_some()
        && let Some(h) = hwnd
    {
        // SAFETY: `h` is this thread's window and `HOTKEY_ID` the live
        // registration made above on this thread.
        unsafe {
            UnregisterHotKey(h, HOTKEY_ID);
        }
    }
    if let Some(h) = hwnd {
        // SAFETY: `h` was created by `create_message_window` on this
        // thread and is still live; destroying it here unregisters
        // any hotkey on it as a backstop.
        unsafe {
            ShowWindow(h, SW_HIDE);
            DestroyWindow(h);
        }
    }
}
