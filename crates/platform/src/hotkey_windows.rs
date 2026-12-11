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
//!
//! The same thread also owns the temporary `WH_KEYBOARD_LL` Esc hook:
//! while the app reports a verified fullscreen guest
//! ([`Service::set_fullscreen_active`]), the hook is installed on the
//! fullscreen false→true edge and removed on true→false (its callback
//! reads only atomics, so deactivation passes Esc through immediately,
//! before the thread unhooks). An Esc keydown passes
//! [`super::esc_decision`] with the foreground pid; only a guest-window
//! match is suppressed (return 1) and reported as
//! [`HotkeyEvent::FullscreenEsc`], once per physical press — held-Esc
//! auto-repeat keydowns stay suppressed but do not re-fire, and the
//! Esc keyup is observed (to re-arm) but never suppressed.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GetForegroundWindow, GetWindowThreadProcessId, HHOOK, HWND_MESSAGE, MSG, PM_REMOVE,
    PeekMessageW, RegisterClassW, SW_HIDE, SetWindowsHookExW, ShowWindow, UnhookWindowsHookEx,
    WH_KEYBOARD_LL, WM_HOTKEY, WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP, WNDCLASSW,
};

use super::{EscDecision, HotkeyChord, HotkeyEvent, esc_decision};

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

/// `VK_ESCAPE`: the key the Esc-to-exit hook watches for.
const VK_ESCAPE: u32 = 0x1B;

/// `HC_ACTION` (0): the hook is invoked to process the event.
const HC_ACTION: i32 = 0;

/// Shared desired state handed from the UI thread to the service
/// thread; the thread reconciles its registration against it.
struct Shared {
    /// `(modifier mask, vk)` to have registered, or `None` for inactive.
    desired: Option<(u32, u32)>,
    /// Whether a verified fullscreen guest is up (Esc hook armed).
    fullscreen_active: bool,
    /// QEMU pid the Esc foreground gate matches (0 = none).
    fullscreen_target_pid: u32,
    /// Set by `Drop` to end the thread loop.
    shutdown: bool,
}

/// Process-wide state the Esc hook callback reads. One instance lives
/// for the process (behind a `OnceLock`, mirroring the IME hook): the
/// low-level callback must never lock the reconcile mutex, so the
/// gates are atomics the facade updates synchronously and the service
/// thread only mirrors through install/unhook transitions.
struct EscState {
    /// Fullscreen reported and hook installed: the callback's gate.
    active: AtomicBool,
    /// QEMU pid to match the foreground window against (0 = none).
    target_pid: AtomicU32,
    /// Esc currently held (auto-repeat dedupe): set on the first
    /// suppressed keydown, cleared on its keyup and on every
    /// install/unhook transition.
    esc_down: AtomicBool,
    /// Event sender for the current service thread; `None` between
    /// stop and start.
    tx: Mutex<Option<Sender<HotkeyEvent>>>,
}

fn esc_state() -> &'static Arc<EscState> {
    static ACTIVE: OnceLock<Arc<EscState>> = OnceLock::new();
    ACTIVE.get_or_init(|| {
        Arc::new(EscState {
            active: AtomicBool::new(false),
            target_pid: AtomicU32::new(0),
            esc_down: AtomicBool::new(false),
            tx: Mutex::new(None),
        })
    })
}

/// Locks `mutex`, recovering the inner value from a poisoned lock:
/// the guarded data is plain desired state / a channel slot whose
/// invariants a panicking holder cannot break beyond reuse.
fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Locks the shared state via [`lock_unpoisoned`].
fn shared_lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    lock_unpoisoned(shared)
}

/// Pid of the foreground window, or 0 when there is none.
fn foreground_pid() -> u32 {
    // SAFETY: `GetForegroundWindow` takes no arguments; the returned
    // handle is null-checked before `GetWindowThreadProcessId`
    // writes the pid through a valid out-pointer.
    unsafe {
        let foreground = GetForegroundWindow();
        let mut pid: u32 = 0;
        if !foreground.is_null() {
            GetWindowThreadProcessId(foreground, &mut pid);
        }
        pid
    }
}

/// `KBDLLHOOKSTRUCT` — the `lParam` payload of a low-level keyboard
/// hook event. Only `vk_code` is ever read; the remaining fields exist
/// so the layout matches the OS.
#[repr(C)]
struct KbdLlHookStruct {
    vk_code: u32,
    scan_code: u32,
    flags: u32,
    time: u32,
    dw_extra_info: usize,
}

/// The Esc-to-exit low-level keyboard callback. Only `VK_ESCAPE` is
/// inspected: a keydown whose [`esc_decision`] is
/// [`EscDecision::SuppressAndExit`] returns 1 (the guest never sees
/// the key) and emits [`HotkeyEvent::FullscreenEsc`] once per physical
/// press (auto-repeat re-presses while held stay suppressed but do not
/// re-fire); its keyup merely re-arms and forwards. Everything else —
/// including every Esc while fullscreen is inactive or another window
/// is foreground — forwards through `CallNextHookEx` untouched.
// SAFETY: matches the `HOOKPROC` signature `SetWindowsHookExW`
// expects; the pointer read and the `CallNextHookEx` forward follow
// the documented low-level-hook contract (see the body).
unsafe extern "system" fn esc_hook_proc(n_code: i32, w_param: WPARAM, l_param: LPARAM) -> LRESULT {
    // SAFETY: for `nCode == HC_ACTION` the OS guarantees `lParam`
    // points at a valid `KbdLlHookStruct` for the duration of the
    // callback; the null check covers every other path.
    unsafe {
        if n_code == HC_ACTION {
            let kbd = l_param as *const KbdLlHookStruct;
            if !kbd.is_null() && (*kbd).vk_code == VK_ESCAPE {
                let state = esc_state();
                #[expect(
                    clippy::cast_possible_truncation,
                    reason = "WM_KEYDOWN/WM_KEYUP/WM_SYSKEYDOWN/WM_SYSKEYUP fit in u32; WPARAM truncates to the message id"
                )]
                let message = w_param as u32;
                if message == WM_KEYUP || message == WM_SYSKEYUP {
                    // Observed, never suppressed: re-arms the next press.
                    state.esc_down.store(false, Ordering::Relaxed);
                } else if message == WM_KEYDOWN || message == WM_SYSKEYDOWN {
                    let decision = esc_decision(
                        state.active.load(Ordering::Relaxed),
                        foreground_pid(),
                        state.target_pid.load(Ordering::Relaxed),
                    );
                    if decision == EscDecision::SuppressAndExit {
                        // One event per physical press: the swap both
                        // records the hold (auto-repeat keydowns while
                        // held skip the send) and keeps suppressing.
                        if !state.esc_down.swap(true, Ordering::Relaxed) {
                            // The lock is held only to clone the sender
                            // (an atomic refcount bump); `send` on this
                            // unbounded channel never blocks, so the
                            // callback stays far inside the hook timeout.
                            let sender = lock_unpoisoned(&state.tx).clone();
                            if let Some(sender) = sender {
                                let _ = sender.send(HotkeyEvent::FullscreenEsc);
                            }
                        }
                        return 1;
                    }
                }
            }
        }
        // SAFETY: forwarding the OS-supplied proc arguments to
        // `CallNextHookEx` is the documented chain contract; a null
        // hook handle is valid for forwarding.
        CallNextHookEx(core::ptr::null_mut(), n_code, w_param, l_param)
    }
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
    /// Last fullscreen-active value reported through
    /// `set_fullscreen_active`; the swap makes per-tick calls
    /// idempotent — only an edge flips the callback's gate atomics.
    fullscreen_active: AtomicBool,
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
            fullscreen_active: false,
            fullscreen_target_pid: 0,
            shutdown: false,
        }));
        let thread_shared = shared.clone();
        let join = std::thread::Builder::new()
            .name(String::from("reims-fullscreen-hotkey"))
            .spawn(move || run(thread_shared, sender))
            .map_err(|error| error.to_string())?;
        Ok(Self {
            shared,
            fullscreen_active: AtomicBool::new(false),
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

    pub(super) fn set_fullscreen_active(&self, active: bool, target_pid: u32) {
        let target = if active { target_pid } else { 0 };
        {
            let mut state = shared_lock(&self.shared);
            state.fullscreen_active = active;
            state.fullscreen_target_pid = target;
        }
        // The target re-syncs on every call (a pid change
        // mid-fullscreen must not wait for the next edge); the gate
        // atomics flip only on an edge, synchronously, so a
        // deactivation passes Esc through immediately — before the
        // service thread gets to the unhook.
        let state = esc_state();
        state.target_pid.store(target, Ordering::Relaxed);
        if self.fullscreen_active.swap(active, Ordering::Relaxed) != active {
            state.active.store(active, Ordering::Relaxed);
            if !active {
                state.esc_down.store(false, Ordering::Relaxed);
            }
        }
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
/// and the Esc hook against the shared desired state, pump `WM_HOTKEY`
/// to the channel.
fn run(shared: Arc<Mutex<Shared>>, events: Sender<HotkeyEvent>) {
    // Publish this thread's sender for the Esc callback (which can
    // only reach the channel through the process-wide state).
    *lock_unpoisoned(&esc_state().tx) = Some(events.clone());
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
    // The installed Esc hook, and whether an install was already
    // attempted for the current activation (a failed install is not
    // retried every loop — Esc-to-exit is simply unavailable until
    // the next activation, tray/hotkey/CLI exits still work).
    let mut esc_hook: Option<HHOOK> = None;
    let mut esc_attempted = false;
    let mut message = MSG::default();
    'outer: loop {
        let (desired, fullscreen_active, shutdown) = {
            let state = shared_lock(&shared);
            (state.desired, state.fullscreen_active, state.shutdown)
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
        // Esc hook lifecycle, on transitions only: install when a
        // verified fullscreen appears, unhook when it goes away (this
        // thread installed it, so this thread unhooks it). The
        // callback's gate atomics were already flipped synchronously
        // by the facade, so Esc passes through from the deactivation
        // call on, before this unhook runs.
        if fullscreen_active {
            if esc_hook.is_none() && !esc_attempted {
                esc_attempted = true;
                esc_state().esc_down.store(false, Ordering::Relaxed);
                // SAFETY: `esc_hook_proc` matches `HOOKPROC`; a null
                // module name asks for this process's own module
                // handle, the documented `hMod` for a process-wide
                // LL hook; thread id 0 installs system-wide.
                let hhook = unsafe {
                    let hmod = GetModuleHandleW(core::ptr::null());
                    SetWindowsHookExW(WH_KEYBOARD_LL, Some(esc_hook_proc), hmod, 0)
                };
                if !hhook.is_null() {
                    esc_hook = Some(hhook);
                }
            }
        } else {
            esc_attempted = false;
            if let Some(hhook) = esc_hook.take() {
                let state = esc_state();
                state.active.store(false, Ordering::Relaxed);
                state.esc_down.store(false, Ordering::Relaxed);
                // SAFETY: `hhook` came from the `SetWindowsHookExW`
                // above on this thread and is still installed.
                unsafe {
                    UnhookWindowsHookEx(hhook);
                }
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
    if let Some(hhook) = esc_hook.take() {
        let state = esc_state();
        state.active.store(false, Ordering::Relaxed);
        state.esc_down.store(false, Ordering::Relaxed);
        // SAFETY: `hhook` came from the `SetWindowsHookExW` above on
        // this thread and is still installed.
        unsafe {
            UnhookWindowsHookEx(hhook);
        }
    }
    // The callback can no longer fire (unhooked above): withdraw the
    // sender and reset the gates before the window goes away.
    {
        let state = esc_state();
        *lock_unpoisoned(&state.tx) = None;
        state.target_pid.store(0, Ordering::Relaxed);
        state.active.store(false, Ordering::Relaxed);
        state.esc_down.store(false, Ordering::Relaxed);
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

#[cfg(test)]
mod tests {
    #[test]
    fn esc_hook_message_constants_match_the_documented_values() {
        // Pin the imported `windows-sys` constants the callback's
        // keydown/keyup check rests on, plus the local `VK_ESCAPE`:
        // only keydown messages (plain and SYSKEY alike) can suppress
        // and fire; both keyup messages merely re-arm.
        assert_eq!(super::VK_ESCAPE, 0x1B);
        assert_eq!(super::WM_KEYDOWN, 0x0100);
        assert_eq!(super::WM_KEYUP, 0x0101);
        assert_eq!(super::WM_SYSKEYDOWN, 0x0104);
        assert_eq!(super::WM_SYSKEYUP, 0x0105);
        assert_eq!(super::HC_ACTION, 0);
    }
}
