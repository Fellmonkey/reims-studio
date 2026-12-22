//! Windows `WH_KEYBOARD_LL` hook thread plus the coalescer worker.
//!
//! The hook lives on a dedicated message-pump thread (both
//! `SetWindowsHookExW` and its matching `UnhookWindowsHookEx` run
//! there, as the API requires), mirroring Reims-Go's
//! `ime_hook_windows.go`. The callback (`hook_proc`) inspects only
//! `VK_PACKET` events — synthesized unicode keystrokes
//! (`SendInput(KEYEVENTF_UNICODE)`, e.g. a Windows IME commit, emoji
//! panel or voice dictation aimed at the guest window). Everything
//! else, including all physical typing, returns through
//! `CallNextHookEx` immediately, untouched.
//!
//! Order of checks in the callback is load-bearing: `HC_ACTION` →
//! `vkCode == VK_PACKET` (before `scanCode` is ever read) → gates
//! (installed/enabled/agent for text) → foreground-pid match →
//! queue the `scanCode` unit on keydown only and suppress both
//! keydown and keyup by returning 1.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Sender, SyncSender, sync_channel};
use std::sync::{Mutex, OnceLock};

use windows_sys::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetMessageW, GetWindowThreadProcessId, MSG, PM_NOREMOVE, PeekMessageW,
    PostThreadMessageW, SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_KEYDOWN,
    WM_QUIT, WM_SYSKEYDOWN,
};

use super::{
    ImeHookEvent, ImeProbeCounters, UNIT_CHANNEL_CAPACITY, coalesce_loop, foreground_match,
};
use crate::proc::lock_unpoisoned;

/// `VK_PACKET`: virtual key for synthesized unicode keystrokes.
const VK_PACKET: u32 = 0xE7;

/// `HC_ACTION` (0): the hook is invoked to process the event.
const HC_ACTION: i32 = 0;

/// `KBDLLHOOKSTRUCT` — the `lParam` payload of a low-level keyboard
/// hook event. Only `vk_code` and (after a match) `scan_code` are
/// read; the remaining fields exist so the layout matches the OS.
#[repr(C)]
struct KbdLlHookStruct {
    vk_code: u32,
    scan_code: u32,
    flags: u32,
    time: u32,
    dw_extra_info: usize,
}

/// Process-wide hook state the callback reads. One instance lives
/// for the process (behind a `OnceLock`); each start resets the
/// gates and installs a fresh unit channel, so restarts never race
/// a stale sender.
struct State {
    /// Interception on/off (the app also unloads the hook entirely
    /// when the setting goes off; this is the per-tick gate).
    enabled: AtomicBool,
    /// QEMU pid to match the foreground window against (0 = none).
    target_pid: AtomicU32,
    /// Guest agent proven active; while false `VK_PACKET` text is
    /// a pure pass-through (input it cannot deliver is never
    /// swallowed).
    agent_active: AtomicBool,
    /// The hook is installed on its thread.
    installed: AtomicBool,
    /// Event sender for the current coalescer worker (code units);
    /// `None` between stop and start.
    tx: Mutex<Option<SyncSender<ImeHookEvent>>>,
    /// Probe counters (process-lifetime, cumulative across restarts).
    probe: Arc<ImeProbeCounters>,
}

fn active_state() -> &'static Arc<State> {
    static ACTIVE: OnceLock<Arc<State>> = OnceLock::new();
    ACTIVE.get_or_init(|| {
        Arc::new(State {
            enabled: AtomicBool::new(false),
            target_pid: AtomicU32::new(0),
            agent_active: AtomicBool::new(false),
            installed: AtomicBool::new(false),
            tx: Mutex::new(None),
            probe: Arc::new(ImeProbeCounters::new()),
        })
    })
}

/// Records one intercepted `VK_PACKET` on the probe: atomics only,
/// because this runs inside the low-level hook callback, which must
/// return well inside the hook timeout (the coalescer thread owns the
/// probe-line file I/O).
fn note_packet(state: &State) {
    state.probe.vk_packet_seen.fetch_add(1, Ordering::Relaxed);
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

/// The low-level keyboard callback. See the module docs for the
/// check order; the password/browser point belongs there too: this
/// proc never reads what the user physically typed beyond the
/// `vkCode` comparison — typed keys carry ordinary virtual-key
/// codes, and only a `VK_PACKET` match ever leads to `scanCode`.
/// Every other key (modifiers, Space, Win included) forwards
/// through `CallNextHookEx` untouched: never tracked, never
/// suppressed.
// SAFETY: matches the `HOOKPROC` signature `SetWindowsHookExW`
// expects; the pointer reads and the `CallNextHookEx` forward follow
// the documented low-level-hook contract (see the body).
unsafe extern "system" fn hook_proc(n_code: i32, w_param: WPARAM, l_param: LPARAM) -> LRESULT {
    // SAFETY: for `nCode == HC_ACTION` the OS guarantees `lParam`
    // points at a valid `KBDLLHOOKSTRUCT` for the duration of the
    // callback; the null check covers every other path. `vk_code`
    // is read first and `scan_code` is read only after the match
    // below, preserving the load-bearing order.
    unsafe {
        if n_code == HC_ACTION {
            let kbd = l_param as *const KbdLlHookStruct;
            if !kbd.is_null() {
                let vk = (*kbd).vk_code;
                if vk == VK_PACKET {
                    let state = active_state();
                    if state.installed.load(Ordering::Relaxed) {
                        // Atomics only: the callback must never take a
                        // lock or touch the filesystem. The coalescer
                        // thread writes the probe line.
                        note_packet(state);
                        if state.enabled.load(Ordering::Relaxed)
                            && state.agent_active.load(Ordering::Relaxed)
                        {
                            let target = state.target_pid.load(Ordering::Relaxed);
                            if foreground_match(target, foreground_pid()) {
                                state.probe.foreground_match.fetch_add(1, Ordering::Relaxed);
                                #[expect(
                                    clippy::cast_possible_truncation,
                                    reason = "WM_KEYDOWN/WM_SYSKEYDOWN fit in u32; WPARAM truncates to the message id"
                                )]
                                let message = w_param as u32;
                                if message == WM_KEYDOWN || message == WM_SYSKEYDOWN {
                                    #[expect(
                                        clippy::cast_possible_truncation,
                                        reason = "a VK_PACKET scanCode carries exactly one UTF-16 code unit"
                                    )]
                                    let unit = (*kbd).scan_code as u16;
                                    // The lock is held only to clone the
                                    // sender (an atomic refcount bump);
                                    // try_send never blocks, so the
                                    // callback stays far inside the hook
                                    // timeout. A full channel drops the
                                    // unit, but the keystroke is still
                                    // suppressed below — the guest never
                                    // sees it twice.
                                    let sender = lock_unpoisoned(&state.tx).clone();
                                    if let Some(sender) = sender {
                                        let _ = sender.try_send(ImeHookEvent::Unit(target, unit));
                                    }
                                }
                                state.probe.suppressed.fetch_add(1, Ordering::Relaxed);
                                // Suppress keydown and keyup alike: the
                                // text now travels the coalescer →
                                // dispatcher → guest-agent path instead.
                                return 1;
                            }
                        }
                    }
                }
            }
        }
        // SAFETY: forwarding the OS-supplied proc arguments to
        // `CallNextHookEx` is the documented chain contract; a null
        // hook handle is valid for forwarding.
        windows_sys::Win32::UI::WindowsAndMessaging::CallNextHookEx(
            core::ptr::null_mut(),
            n_code,
            w_param,
            l_param,
        )
    }
}

/// The hook thread body: create the message queue, install the
/// hook, report readiness (with the thread id) and pump until
/// `WM_QUIT`.
fn hook_thread(ready: Sender<Result<u32, String>>) {
    // SAFETY: `GetCurrentThreadId` takes no arguments.
    let thread_id = unsafe { GetCurrentThreadId() };
    let mut msg = MSG::default();
    // SAFETY: `msg` is a valid mutable MSG alive for the call; a
    // null filter peeks this thread's queue, creating it — done
    // before install so a later `PostThreadMessageW(WM_QUIT)` from
    // Drop can never race a missing queue.
    unsafe {
        PeekMessageW(&mut msg, core::ptr::null_mut(), 0, 0, PM_NOREMOVE);
    }
    // SAFETY: a null module name asks for this process's own module
    // handle, the documented `hMod` for a process-wide LL hook.
    let hmod = unsafe { GetModuleHandleW(core::ptr::null()) };
    // SAFETY: `hook_proc` matches `HOOKPROC`; `hmod` is this
    // process's module; thread id 0 installs system-wide.
    let hhook = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), hmod, 0) };
    if hhook.is_null() {
        let _ = ready.send(Err(String::from(
            "SetWindowsHookExW(WH_KEYBOARD_LL) failed",
        )));
        return;
    }
    let _ = ready.send(Ok(thread_id));
    loop {
        // SAFETY: `msg` is a valid mutable MSG alive for the call;
        // a null window filter receives this thread's messages.
        let ret = unsafe { GetMessageW(&mut msg, core::ptr::null_mut(), 0, 0) };
        if ret <= 0 {
            break;
        }
    }
    // SAFETY: `hhook` came from the `SetWindowsHookExW` above on
    // this thread and is still installed.
    unsafe {
        UnhookWindowsHookEx(hhook);
    }
}

/// The process-wide hook slot: the keyboard callback has no instance
/// parameter, so exactly one `PlatformHook` may own the shared state.
static HOOK_SLOT: AtomicBool = AtomicBool::new(false);

/// The Windows hook: thread-plus-worker owner (see the facade in
/// `ime_hook.rs` for the shared API).
pub(super) struct PlatformHook {
    state: Arc<State>,
    hook_join: Option<std::thread::JoinHandle<()>>,
    coalescer_join: Option<std::thread::JoinHandle<()>>,
    thread_id: u32,
    /// Holds the process-wide hook slot until this hook is dropped.
    _instance: crate::proc::SingleInstance,
}

/// Stops the coalescer after the hook thread failed to start: clearing
/// the shared sender disconnects the channel, and joining waits for the
/// worker's drain plus final flush. Returns the spawn error text so the
/// caller can report it unchanged.
fn abandon_coalescer(
    state: &State,
    coalescer: std::thread::JoinHandle<()>,
    error: std::io::Error,
) -> String {
    *lock_unpoisoned(&state.tx) = None;
    let _ = coalescer.join();
    error.to_string()
}

impl PlatformHook {
    pub(super) fn start(out: Sender<ImeHookEvent>) -> Result<Self, String> {
        // A second hook would overwrite the first's callback state, and the
        // older Drop would then disarm the newer one: refuse instead.
        let instance = crate::proc::SingleInstance::acquire(&HOOK_SLOT)
            .ok_or_else(|| String::from("an IME hook is already running"))?;
        let state = active_state().clone();
        state.enabled.store(false, Ordering::Relaxed);
        state.target_pid.store(0, Ordering::Relaxed);
        state.agent_active.store(false, Ordering::Relaxed);
        state.installed.store(false, Ordering::Relaxed);
        // Keep the probe mirrors in step with the gates above
        // (installed flips again below, once the OS confirms it).
        state.probe.enabled.store(false, Ordering::Relaxed);
        state.probe.target_pid.store(0, Ordering::Relaxed);
        state.probe.agent_active.store(false, Ordering::Relaxed);
        state.probe.installed.store(false, Ordering::Relaxed);
        let (unit_tx, unit_rx) = sync_channel(UNIT_CHANNEL_CAPACITY);
        *lock_unpoisoned(&state.tx) = Some(unit_tx);
        let probe = state.probe.clone();
        let coalescer_join = std::thread::Builder::new()
            .name(String::from("reims-ime-coalescer"))
            .spawn(move || coalesce_loop(unit_rx, out, probe))
            .map_err(|error| error.to_string())?;
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<u32, String>>();
        let hook_join = match std::thread::Builder::new()
            .name(String::from("reims-ime-hook"))
            .spawn(move || hook_thread(ready_tx))
        {
            Ok(join) => join,
            // No hook thread will ever consume the channel: stop the
            // coalescer before reporting, or it would run forever.
            Err(error) => return Err(abandon_coalescer(&state, coalescer_join, error)),
        };
        match ready_rx.recv() {
            Ok(Ok(thread_id)) => {
                state.installed.store(true, Ordering::Relaxed);
                state.probe.installed.store(true, Ordering::Relaxed);
                // First probe line of this install (counters as
                // they stand + installed=1), so the spike file
                // appears even if no VK_PACKET ever follows.
                // Throttled like every other write.
                state.probe.maybe_write();
                Ok(Self {
                    state,
                    hook_join: Some(hook_join),
                    coalescer_join: Some(coalescer_join),
                    thread_id,
                    _instance: instance,
                })
            }
            Ok(Err(error)) => {
                // Install failed: the hook thread already returned;
                // stop the coalescer through its channel instead.
                // Probe line first (installed=0) so a failed spike
                // still explains itself in the file.
                state.probe.maybe_write();
                *lock_unpoisoned(&state.tx) = None;
                let _ = hook_join.join();
                let _ = coalescer_join.join();
                Err(error)
            }
            Err(_) => {
                state.probe.maybe_write();
                *lock_unpoisoned(&state.tx) = None;
                let _ = hook_join.join();
                let _ = coalescer_join.join();
                Err(String::from("IME hook thread died before installing"))
            }
        }
    }

    pub(super) fn set_target(&self, pid: u32) {
        self.state.target_pid.store(pid, Ordering::Relaxed);
        self.state.probe.target_pid.store(pid, Ordering::Relaxed);
    }

    pub(super) fn set_enabled(&self, on: bool) {
        // Both edges write a probe line (throttled to one per 2 s
        // inside maybe_write), so enabled flaps show up in the
        // probe file as enabled=0/enabled=1 lines instead of being
        // invisible; the throttle keeps a flapping gate from
        // flooding it.
        let was = self.state.enabled.swap(on, Ordering::Relaxed);
        self.state.probe.enabled.store(on, Ordering::Relaxed);
        if was != on {
            self.state.probe.maybe_write();
        }
    }

    pub(super) fn set_agent_active(&self, on: bool) {
        self.state.agent_active.store(on, Ordering::Relaxed);
        self.state.probe.agent_active.store(on, Ordering::Relaxed);
    }

    pub(super) fn is_active(&self) -> bool {
        self.state.installed.load(Ordering::Relaxed) && self.state.enabled.load(Ordering::Relaxed)
    }

    pub(super) fn probe(&self) -> Arc<ImeProbeCounters> {
        self.state.probe.clone()
    }
}

impl Drop for PlatformHook {
    fn drop(&mut self) {
        // Pass-through first: from here on the callback forwards
        // every event while the threads wind down.
        self.state.enabled.store(false, Ordering::Relaxed);
        self.state.probe.enabled.store(false, Ordering::Relaxed);
        self.state.agent_active.store(false, Ordering::Relaxed);
        self.state
            .probe
            .agent_active
            .store(false, Ordering::Relaxed);
        self.state.installed.store(false, Ordering::Relaxed);
        self.state.probe.installed.store(false, Ordering::Relaxed);
        // SAFETY: `thread_id` was reported by the hook thread after
        // its queue was created (the ready handshake), and the
        // thread is joined below before this handle is gone.
        unsafe {
            PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0);
        }
        if let Some(join) = self.hook_join.take() {
            let _ = join.join();
        }
        // Dropping the sender disconnects the coalescer, which
        // drains the queued units and final-flushes before exiting.
        *lock_unpoisoned(&self.state.tx) = None;
        self.state.target_pid.store(0, Ordering::Relaxed);
        self.state.probe.target_pid.store(0, Ordering::Relaxed);
        if let Some(join) = self.coalescer_join.take() {
            let _ = join.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::time::{Duration, Instant};

    use super::{State, abandon_coalescer, note_packet};
    use crate::ime_hook::{ImeHookEvent, ImeProbeCounters, coalesce_loop};

    /// A `State` with no installed hook, for the callback and cleanup tests.
    fn test_state(tx: Option<std::sync::mpsc::SyncSender<ImeHookEvent>>) -> State {
        State {
            enabled: AtomicBool::new(true),
            target_pid: AtomicU32::new(0),
            agent_active: AtomicBool::new(true),
            installed: AtomicBool::new(true),
            tx: Mutex::new(tx),
            probe: Arc::new(ImeProbeCounters::new()),
        }
    }

    #[test]
    fn ll_hook_message_constants_match_the_documented_values() {
        // Pin the imported `windows-sys` constants the callback's
        // keydown check rests on: only keydown messages (plain and
        // SYSKEY alike) queue a `VK_PACKET` unit; both keydown and
        // keyup are suppressed. There are no local copies of these
        // constants in this module — only the imports above.
        assert_eq!(super::WM_KEYDOWN, 0x0100);
        assert_eq!(super::WM_SYSKEYDOWN, 0x0104);
    }

    /// The hook callback must stay inside its timeout: it only bumps
    /// atomics. The probe line (mutex + file I/O) belongs to the coalescer
    /// thread, so the callback's counter helper leaves the write throttle
    /// untouched.
    #[cfg(windows)]
    #[test]
    fn the_hook_callback_records_packets_without_writing_the_probe() {
        let state = test_state(None);
        let sentinel = Instant::now();
        *crate::proc::lock_unpoisoned(&state.probe.last_write) = Some(sentinel);
        note_packet(&state);
        assert_eq!(state.probe.vk_packet_seen.load(Ordering::Relaxed), 1);
        assert_eq!(
            *crate::proc::lock_unpoisoned(&state.probe.last_write),
            Some(sentinel),
            "the callback must not write the probe line; the coalescer thread owns that"
        );
    }

    /// A failed hook-thread spawn disconnects the coalescer and joins it:
    /// leaving it running would leak a thread for the whole process.
    #[test]
    fn a_failed_hook_thread_spawn_stops_the_coalescer() {
        let (unit_tx, unit_rx) = std::sync::mpsc::sync_channel(1);
        let (out_tx, _out_rx) = std::sync::mpsc::channel();
        let coalescer = std::thread::spawn(move || {
            coalesce_loop(unit_rx, out_tx, Arc::new(ImeProbeCounters::new()))
        });
        let state = test_state(Some(unit_tx));
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let helper = std::thread::spawn(move || {
            let text = abandon_coalescer(&state, coalescer, std::io::Error::other("spawn failed"));
            let sender_gone = crate::proc::lock_unpoisoned(&state.tx).is_none();
            let _ = done_tx.send((text, sender_gone));
        });
        // Bounded: a regression that left the coalescer connected would
        // block its join forever and fail here instead of hanging.
        let (text, sender_gone) = done_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("the coalescer is stopped and joined");
        assert_eq!(text, "spawn failed");
        assert!(sender_gone, "the shared sender is withdrawn");
        helper.join().expect("cleanup helper");
    }
}
