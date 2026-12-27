//! Bridge, GPU, Doctor, metrics, theme, locale, update and tray UI sub-states.

use super::bridge_state::{BridgeSession, BridgeStop, VmBridgeSession};
use crate::gpu_probe;
use crate::host_setup;
use crate::i18n::{Locale, Translator};
use crate::update_check;
use iced::Theme;
use reims_core::prelude::Channel;
use reims_core::prelude::EngineRelease;
use reims_platform::Finding;
use reims_platform::HostMetrics;
use reims_platform::PreflightReport;
use shadcn_iced::prelude::Mode;
use shadcn_iced::theme::Accent;
use shadcn_iced::theme::BaseColor;
use shadcn_iced::theme::Radius;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU64;

/// One in-flight "send incoming files to the guest frontmost app" action:
/// the files were written to the host clipboard, and the paste chord is
/// owed to the guest once the capture contour proves (by stamping
/// `expected_fingerprint` as the posted fingerprint) that the bridge
/// published them. `sending` marks the chord press itself in flight, so
/// the tick presses exactly once.
#[derive(Debug, Clone)]
pub(crate) struct PendingFrontmostPaste {
    /// Files put on the host clipboard for this send.
    pub(crate) files: Vec<std::path::PathBuf>,
    /// Fingerprint the capture contour stamps when it posts these files.
    pub(crate) expected_fingerprint: String,
    /// When the host clipboard write landed and this pending was armed.
    pub(crate) started_at: std::time::Instant,
    /// When the tick first saw the capture contour stamp this send's
    /// fingerprint as posted (the agent needs its own moment after
    /// publication to apply the files before Cmd+V).
    pub(crate) published_at: Option<std::time::Instant>,
    /// Whether the Cmd+V press task is already in flight.
    pub(crate) sending: bool,
    /// How this send's files reached the host clipboard: an explicit
    /// dashboard/picker send puts them on the clipboard as `copy`, like a
    /// capture. The capture contour stamps it onto the bridge payload when
    /// the posted fingerprint matches this send's, so the guest overlay
    /// can label the batch.
    pub(crate) method: reims_guest_bridge::ClipboardMethod,
}

/// In-process guest bridge and clipboard sync.
pub(crate) struct BridgeUiState {
    /// Every running VM's in-process bridge, keyed by VM name. The active
    /// VM's fields below mirror its entry for the dashboard/clipboard loop.
    pub(crate) vms: std::collections::HashMap<String, VmBridgeSession>,
    /// Monotonic generation for every bridge session (active and inactive),
    /// so an exit message can never collide with a session of another VM.
    pub(crate) session_generation: u64,
    /// Identity of the bridge session this state describes, stamped by
    /// every start: an exit carrying another identity is stale and must
    /// not clear the live session's stop token, health or install pair.
    pub(crate) session: BridgeSession,
    /// Boot-minted bridge token for VMs that have no `bridge.token` file
    /// yet (new VMs) and the fallback when that file cannot be read. The
    /// running bridge authenticates with the VM's `bridge.token` instead,
    /// and `install_secret` identifies the token it actually serves. A
    /// bridge start never overwrites this (VM creation reads it).
    pub(crate) token: String,
    /// `(VM name, /bootstrap secret)` for the running bridge, stamped at
    /// start and cleared at stop: the UI renders the install command from
    /// it instead of assuming the shared `token` field is the served one.
    pub(crate) install_secret: Option<(String, String)>,
    /// Primary loopback port the running bridge actually bound, stamped at
    /// start and cleared at stop so a saved port change is never rendered
    /// as a bootstrap command the live bridge would reject.
    pub(crate) served_port: Option<u16>,
    /// SLIRP host of the running bridge, so a pending network-mode change
    /// does not render a bootstrap URL the live bridge cannot reach.
    pub(crate) served_bootstrap_host: Option<&'static str>,
    /// Token the running bridge actually authenticates, so a host edit of
    /// `bridge.token` mid-session cannot make the staged conf disagree with
    /// the live bridge.
    pub(crate) served_token: Option<String>,
    /// Shared guest-tools switch of the running bridge, for live toggling.
    pub(crate) guest_tools_handle: Option<std::sync::Arc<std::sync::RwLock<bool>>>,
    /// Trigger that stops the active VM's in-process bridge (a clone of its
    /// registry entry's [`BridgeStop`]).
    pub(crate) stop: Option<BridgeStop>,
    /// Whether the bridge answered its last loopback health probe.
    pub(crate) healthy: bool,
    /// One health probe at a time.
    pub(crate) health_pending: bool,
    /// Consecutive failed loopback probes: a single lost connect under the
    /// guest agent's connection storm is a Windows ephemeral-port
    /// collision, not an outage, so `healthy` clears only once the
    /// threshold is reached (a success resets the count).
    pub(crate) health_failures: u32,
    /// Last host clipboard text pushed to the bridge (the host-origin
    /// side of the echo guard). The sync worker currently writes this and
    /// [`clipboard_remote`] together from the same value — the two fields
    /// name the two directions of the echo guard (what we sent to the
    /// guest vs what we applied from it), but today they converge on one
    /// "last text seen in either direction" value.
    pub(crate) clipboard_local: String,
    /// Last bridge clipboard text pulled to the host (the guest-origin
    /// side of the echo guard). Written together with [`clipboard_local`]
    /// from the same value in the sync worker; the host capture contour
    /// compares a re-read against both so it neither reposts the host
    /// text nor re-applies the guest text it just wrote.
    pub(crate) clipboard_remote: String,
    /// One host-capture round at a time (iced text read → typed capture
    /// → typed/text post); prevents a read/write feedback loop on the
    /// host-to-guest contour. The guest-to-host contour runs on its own
    /// longpoll below and never shares this slot.
    pub(crate) clipboard_capture_pending: bool,
    /// One guest-to-host longpoll is in flight (`GET /clipboard.json`
    /// with `wait=5`); the tick restarts it only when this is clear, and
    /// a `304` answer restarts it immediately from the handler.
    pub(crate) clipboard_guest_pending: bool,
    /// Payload id the next guest longpoll waits from: the last id this
    /// host consumed (applied, echoed, or skipped as policy-forbidden).
    /// Fed to the worker's `since` longpoll position, and half of the
    /// causal seen-stamp host posts declare (`clipboard_seen_id`).
    pub(crate) clipboard_guest_since: u64,
    /// Windows-only gate: the clipboard sequence the tick last probed.
    /// An unchanged sequence skips the whole capture round (the iced
    /// text read included); 0 means "not probed yet".
    pub(crate) clipboard_probe_sequence: u32,
    /// The running bridge's live clipboard-policy handle, kept across a
    /// bridge stop so a restart re-installs into the same slot; `None`
    /// until the first bridge start.
    pub(crate) clipboard_policy_handle:
        Option<std::sync::Arc<std::sync::RwLock<reims_core::prelude::ClipboardPolicy>>>,
    /// The running bridge's live DNS-policy handle, kept across a
    /// bridge stop like the clipboard one; `None` until the first
    /// bridge start.
    pub(crate) dns_policy_handle:
        Option<std::sync::Arc<std::sync::RwLock<reims_core::contracts::DnsConfig>>>,
    /// The DoH endpoint draft as typed in the dashboard Network editor,
    /// seeded from the saved config at boot (and re-synced when the
    /// mode segment is clicked); saved only on an explicit save.
    pub(crate) dns_endpoint_draft: String,
    /// One dashboard DNS test lookup is in flight.
    pub(crate) dns_test_pending: bool,
    /// Last bridge clipboard counters (`GET /clipboard/stats`), for the
    /// dashboard Guest Tools summary.
    pub(crate) clipboard_stats: Option<reims_guest_bridge::ClipboardStats>,
    /// One clipboard-stats read at a time.
    pub(crate) clipboard_stats_pending: bool,
    /// Last host clipboard sequence the typed (files/image) capture saw;
    /// unchanged sequences are not re-read, whatever the payload.
    pub(crate) clipboard_sequence: u32,
    /// Fingerprint (`name:size,…`) of the last typed payload this host
    /// posted. The same payload coming back from the guest is our own echo
    /// and is not re-applied to the host clipboard.
    pub(crate) clipboard_posted_fingerprint: String,
    /// The last payload id this host settled (applied, or consumed as an
    /// echo/retry-exhausted id), half of the causal seen-stamp host posts
    /// declare (`clipboard_seen_id`).
    pub(crate) clipboard_applied_id: u64,
    /// Failed host OS writes of one guest text payload: `(payload id,
    /// attempts)`. The payload is retried a bounded number of times, then
    /// consumed so a permanently failing write cannot block the next one.
    pub(crate) clipboard_text_retry: Option<(u64, u32)>,
    /// Host text read in the same tick as a typed capture; the text
    /// decision is deferred until the capture answers.
    pub(crate) clipboard_pending_text: Option<String>,
    /// Host capture round generation: stale read/capture/post answers are ignored.
    pub(crate) clipboard_capture_generation: u64,
    /// Guest-write sequence probe generation: stale probe answers are ignored.
    pub(crate) clipboard_probe_generation: u64,
    /// Sequence probe after our own guest-write is in flight (holds host capture).
    pub(crate) clipboard_probe_pending: bool,
    /// Guest text OS write is in flight (holds host capture and guest longpoll).
    pub(crate) clipboard_guest_write_pending: bool,
    /// Host text POST in flight: optimistic echo guard for the guest longpoll.
    pub(crate) clipboard_expected_host_text: Option<String>,
    /// Failed guest files/image apply attempts `(payload id, attempts)`.
    pub(crate) clipboard_guest_typed_retry: Option<(u64, u32)>,
    /// Consecutive guest longpoll transport failures.
    pub(crate) clipboard_guest_failures: u32,
    /// Tick before which no new guest longpoll may start (0 = now).
    pub(crate) clipboard_guest_retry_tick: u64,
    /// Consecutive host post failures (including status 409).
    pub(crate) clipboard_host_failures: u32,
    /// Tick before which no new host capture round may start (0 = now).
    pub(crate) clipboard_host_retry_tick: u64,
    /// Consecutive host text-read failures (log once per streak).
    pub(crate) clipboard_capture_failures: u32,
    /// Guest payload skipped as policy-forbidden `(id, kind)`, re-polled when allowed.
    pub(crate) clipboard_forbidden_skip: Option<(u64, reims_core::prelude::ClipKind)>,
    /// Last clipboard policy seen by the host capture gates.
    pub(crate) clipboard_host_policy_seen: reims_core::prelude::ClipboardPolicy,
    /// Whether the guest agent proved itself by pushing clipboard text that
    /// originated in the guest. Until then clipboard sync is not proven to
    /// work, whatever the bridge badge says.
    pub(crate) agent_active: bool,
    /// The Windows IME hook, installed while the setting is on and a
    /// bridge session runs; `None` on other platforms and while the
    /// bridge is unloaded. Dropping it unhooks and joins its threads.
    pub(crate) ime_hook: Option<reims_platform::ImeHookHandle>,
    /// Probe counters shared with the hook and the dispatcher.
    pub(crate) ime_probe: Option<Arc<reims_platform::ImeProbeCounters>>,
    /// Bridge-health mirror for the IME dispatcher thread, synced
    /// from `healthy` by the tick and by start/stop.
    pub(crate) ime_healthy_flag: Arc<AtomicBool>,
    /// Dispatcher stop flag (the worker also exits on channel
    /// disconnect when the hook drops).
    pub(crate) ime_dispatcher_stop: Option<Arc<AtomicBool>>,
    /// Dispatcher worker join handle; detached (not joined) on
    /// unload so the UI thread never waits behind a slow POST.
    pub(crate) ime_dispatcher_join: Option<std::thread::JoinHandle<()>>,
    /// Drop notices from the dispatcher, drained by the tick into
    /// the log (counts only, never typed text).
    pub(crate) ime_log_rx: Option<std::sync::mpsc::Receiver<crate::bridge::ImeNotice>>,
    /// The guest agent's last network report (its interface addresses and default
    /// gateway, as text lines), when it has reported one.
    pub(crate) network_report: Option<String>,
    /// One network-report read at a time.
    pub(crate) network_pending: bool,
    /// One active-window report read at a time.
    pub(crate) active_window_pending: bool,
    /// The guest agent's latest parsed active-window report (frontmost
    /// app and window count), when it has reported one.
    pub(crate) guest_activity: Option<crate::bridge::GuestActivity>,
    /// A staged-paste poll is in flight.
    pub(crate) paste_fetch_pending: bool,
    /// Paste chord is being sent for this sequence.
    pub(crate) paste_sending: bool,
    /// Last staged-paste sequence this host already pressed the chord for.
    pub(crate) paste_handled_seq: u64,
    /// Retained claim for the in-progress staged paste:
    /// `(seq, claim token, pressed)`. The token is minted once per
    /// sequence and reused across retries so a retry after a post-claim
    /// failure can reclaim idempotently; `pressed` records that the
    /// chord already went out, so a confirm-only retry never presses twice.
    pub(crate) paste_claim: Option<(u64, String, bool)>,
    /// A frontmost-app file send waiting for its files to reach the guest
    /// clipboard (see [`PendingFrontmostPaste`]).
    pub(crate) frontmost_paste: Option<PendingFrontmostPaste>,
    /// The host-clipboard write for a frontmost send is in flight (the
    /// pending is armed only when it lands; this flag closes the
    /// double-click window between the click and that answer).
    pub(crate) frontmost_write_pending: bool,
    /// The method the in-flight frontmost write will arm its pending
    /// with (`copy`): stashed here because the write's answer message
    /// carries no origin, and read by the capture contour if it posts
    /// before the pending is armed (see `method_for_capture`).
    pub(crate) frontmost_write_method: reims_guest_bridge::ClipboardMethod,
    /// The custom-forward form's host port, as typed.
    pub(crate) forward_draft_host: String,
    /// The custom-forward form's guest port, as typed.
    pub(crate) forward_draft_guest: String,
    /// The custom-forward form speaks UDP.
    pub(crate) forward_draft_udp: bool,
    /// The custom-forward form binds every host interface.
    pub(crate) forward_draft_all: bool,
    /// A fix that succeeded needs a restart; the user must confirm it.
    pub(crate) restart_pending: bool,
    /// Second click on Restart PC, so a restart is never a single accident.
    pub(crate) restart_confirm: bool,
}

impl BridgeUiState {
    /// Mints a fresh session identity for `vm` without changing which
    /// session the dashboard is bound to (used for non-active VMs too).
    pub(crate) fn fresh_session(&mut self, vm: &str) -> BridgeSession {
        self.session_generation = self.session_generation.wrapping_add(1);
        BridgeSession {
            generation: self.session_generation,
            vm: vm.to_owned(),
        }
    }

    /// The causal seen-id a host post declares (`X-Reims-Seen-Id`): the
    /// newest guest payload this host consumed, from whichever mark
    /// advanced further (the longpoll position moves on skipped payloads,
    /// the applied mark only on settled ones; declaring the latter alone
    /// let a forbidden payload make the bridge refuse the host's copy).
    pub(crate) fn clipboard_seen_id(&self) -> u64 {
        self.clipboard_guest_since.max(self.clipboard_applied_id)
    }
}

/// Vulkan GPU selection for the guest.
pub(crate) struct GpuUiState {
    /// Vulkan GPU handed to the guest, as `VID:DID`, or empty.
    pub(crate) select: String,
    /// GPUs found by the bundled `reims-ctl __vulkan-probe`.
    pub(crate) gpus: Vec<gpu_probe::Gpu>,
    /// Best GPU picked automatically, unless the user overrides it.
    pub(crate) auto_choice: Option<gpu_probe::GpuChoice>,
    /// Whether the ICD probe actually answered.
    pub(crate) probe_ok: bool,
}

/// Last Doctor run: findings, quick fixes and their progress.
pub(crate) struct DoctorUiState {
    pub(crate) report: Option<PreflightReport>,
    pub(crate) warning_signature: Option<String>,
    /// Finding ids of the last completed Doctor run's non-passing
    /// findings, seeded from `ui_settings.toml` at boot and updated
    /// (and re-persisted) by every completed run: the completion
    /// toast diffs against it to call out genuinely new warnings.
    /// `None` means no run has completed yet (first-run semantics).
    pub(crate) previous_finding_ids: Option<Vec<String>>,
    /// Time of the last completed Doctor run, for the Settings card.
    pub(crate) ran_at: Option<std::time::Instant>,
    /// Whether the background host check is running right now.
    pub(crate) busy: bool,
    /// Host fixes probed once by Doctor, never during rendering.
    pub(crate) fixes: Vec<host_setup::HostFix>,
    /// An elevated fix is running off the UI thread.
    pub(crate) fix_busy: bool,
    /// Whether "Fix all" is applying the queue of quick fixes; cleared when the
    /// queue is empty or a restart-required fix stops it.
    pub(crate) fix_all_pending: bool,
    pub(crate) whpx_pending_reboot: bool,
    /// Physical network adapters from the last completed Doctor run
    /// (the bridge uplink pickers' source; Doctor runs on launch, so
    /// the pickers are populated before either is reached).
    pub(crate) network_adapters: Vec<crate::host_facts::NetworkAdapterFact>,
    /// Whether that run found a capture driver (Npcap or TAP-Windows) installed
    /// (bridge mode needs it). `false` before the first run and on
    /// every non-Windows host.
    pub(crate) capture_available: bool,
}

/// Periodic host/VM resource samples behind the dashboard meters.
pub(crate) struct MetricsState {
    /// Host memory available to VMs, measured by the last Doctor run.
    pub(crate) host_available_mib: Option<u64>,
    /// Logical processors (threads), from the last Doctor run.
    pub(crate) cpu_logical: usize,
    /// Physical CPU cores, from the last Doctor run.
    pub(crate) cpu_physical: usize,
    /// Native desktop resolution, when the last Doctor run could read it.
    pub(crate) screen_native: Option<(u32, u32)>,
    /// Periodic host sample behind the dashboard resource meters.
    pub(crate) host: Option<HostMetrics>,
    /// Whether a host sample is already running.
    pub(crate) busy: bool,
    /// Live sample of the VM's QEMU process (real usage while running).
    pub(crate) vm: Option<reims_platform::VmMetrics>,
    /// Whether a VM process sample is already running.
    pub(crate) vm_busy: bool,
}

/// Interface language: the active locale, its translator and where the
/// choice came from. Mirrors [`ThemeState`]: no stored choice means
/// "follow the system", re-resolved at every launch, and an explicit pick
/// (welcome step or Settings) persists in `ui_settings.toml`.
pub(crate) struct LocaleState {
    /// Locale every migrated string renders in right now.
    pub(crate) active: Locale,
    /// Fluent bundle chain for `active` (English fallback included).
    pub(crate) translator: Translator,
    /// No stored choice yet: `active` tracks the system language.
    pub(crate) follow_system: bool,
    /// Raw OS tag (`"ru-RU"`), shown when the system language is not
    /// shipped yet.
    pub(crate) system_tag: Option<String>,
    /// Shipped locale matching `system_tag`, if any — the picker's
    /// "System" badge target and the follow-system resolution.
    pub(crate) system_locale: Option<Locale>,
    /// Language-picker search text; only rendered once the registry
    /// outgrows a scroll-free list (see the picker component).
    pub(crate) query: String,
}

impl LocaleState {
    /// Resolves the boot locale from the stored preference (if any) and
    /// the OS language, in that priority order.
    pub(crate) fn resolve(stored: Option<Locale>) -> Self {
        let system_tag = crate::i18n::detect_system_tag();
        let (active, system_locale) = crate::i18n::resolve(stored, system_tag.as_deref());
        Self {
            translator: Translator::new(active),
            active,
            follow_system: stored.is_none(),
            system_tag,
            system_locale,
            query: String::new(),
        }
    }

    /// Test seam: renders in `locale` without turning the pick into a
    /// stored choice, so preference-file assertions keep their
    /// follow-the-system shape.
    #[cfg(test)]
    pub(crate) fn pin(&mut self, locale: Locale) {
        self.active = locale;
        self.translator = Translator::new(locale);
    }

    /// Applies an explicit user pick and rebuilds the translator, so the
    /// very next frame renders in the new language.
    pub(crate) fn set_explicit(&mut self, locale: Locale) {
        self.active = locale;
        self.follow_system = false;
        self.translator = Translator::new(locale);
    }

    /// Returns to the system language (or the English fallback when the
    /// system language is not shipped).
    pub(crate) fn set_follow_system(&mut self) {
        self.follow_system = true;
        self.active = self.system_locale.unwrap_or_default();
        self.translator = Translator::new(self.active);
    }

    /// The preference worth persisting: `None` while following the
    /// system, exactly like the theme's `follow_system`.
    pub(crate) fn stored(&self) -> Option<Locale> {
        if self.follow_system {
            None
        } else {
            Some(self.active)
        }
    }

    /// Whether the active locale lays out right-to-left. Frame containers
    /// (rail/sidebar side, footer order) and per-widget rows mirror on
    /// this; text alignment mirrors on [`Self::start_align`]. Text shaping
    /// itself is the renderer's bidi handling.
    pub(crate) fn rtl(&self) -> bool {
        self.active.is_rtl()
    }

    /// The reading-start alignment for the active locale: right in RTL,
    /// left otherwise. Paragraphs and headings align to it.
    pub(crate) fn start_align(&self) -> iced::alignment::Horizontal {
        if self.rtl() {
            iced::alignment::Horizontal::Right
        } else {
            iced::alignment::Horizontal::Left
        }
    }

    /// Rewrites ASCII digits in already-formatted text to the active
    /// locale's numeral system (no-op for ASCII-digit locales). For
    /// strings built outside the translator (step numbers, percents).
    pub(crate) fn digits(&self, text: &str) -> String {
        if self.active.uses_local_digits() {
            crate::i18n::localize_digits(text)
        } else {
            text.to_owned()
        }
    }

    /// Formats one message key in the active locale.
    pub(crate) fn tr(&self, key: &str) -> String {
        self.translator.format(key)
    }

    /// Formats one message key with `{ $arg }` placeables.
    pub(crate) fn tr_args(&self, key: &str, args: &fluent_bundle::FluentArgs<'_>) -> String {
        self.translator.format_args(key, Some(args))
    }

    /// Formats `key` with an `{ $error }` argument taken from anything
    /// displayable, so error sites pass the error itself instead of
    /// hand-rolling `make_args([("error", owned_arg(...))])`.
    pub(crate) fn tr_error(&self, key: &str, error: impl std::fmt::Display) -> String {
        self.translator.format_error(key, error)
    }

    /// Formats `key` with a `{ $count }` number argument.
    pub(crate) fn tr_count(&self, key: &str, count: u64) -> String {
        self.translator.format_count(key, count)
    }

    /// [`tr_error`](Self::tr_error) wrapped as [`crate::AppError::Task`],
    /// for fallible helpers returning `AppResult` whose failures are
    /// background-task failures.
    #[expect(
        dead_code,
        reason = "no LocaleState task-error site exists yet; kept for symmetry with tr_error/tr_count"
    )]
    pub(crate) fn tr_task_error(
        &self,
        key: &str,
        error: impl std::fmt::Display,
    ) -> crate::AppError {
        self.translator.task_error(key, error)
    }
}

/// Which dropdown (if any) is expanded in Settings or the setup wizard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Dropdown {
    /// Interface language.
    Language,
    /// Base color preset.
    Base,
    /// Accent color preset.
    Accent,
    /// macOS version suggestions in the Configure step.
    MacOsVersion,
}

/// Appearance chosen in Settings and persisted in `ui_settings.toml`.
pub(crate) struct ThemeState {
    pub(crate) mode: Mode,
    /// Current shadcn theme, cloned into iced's theme closure.
    pub(crate) theme: Theme,
    pub(crate) base: BaseColor,
    /// Accent preset chosen in Settings; `None` follows the base color.
    pub(crate) accent: Option<Accent>,
    /// Corner radius preset chosen in Settings.
    pub(crate) radius: Radius,
    /// Whether the theme follows the OS appearance (no stored choice yet).
    pub(crate) follow_system: bool,
    /// Last known window width in pixels; drives wide/narrow layouts.
    pub(crate) viewport_w: f32,
    /// Currently expanded appearance dropdown, if any.
    pub(crate) open_dropdown: Option<Dropdown>,
}

/// GitHub-release autoupdate shown by the floating update card.
pub(crate) struct UpdateUiState {
    pub(crate) state: update_check::UpdateState,
    /// Whether the floating update card is expanded (versus the pill).
    pub(crate) card_open: bool,
    /// Version the user dismissed; suppressed until a newer one is checked.
    pub(crate) dismissed_version: Option<String>,
    /// When the last update check started, gating the 15-minute re-check.
    pub(crate) last_check: Option<std::time::Instant>,
    /// Whether a release check is already in flight.
    pub(crate) check_pending: bool,
    /// Kill-switch from `ui_settings.toml`: check for updates automatically.
    pub(crate) autoupdate: bool,
    /// Release channel the checks follow (`stable`, `alpha` or `dev`),
    /// from `ui_settings.toml`.
    pub(crate) channel: update_check::UpdateChannel,
    /// Update download progress in bytes, shared with the download task.
    pub(crate) downloaded: Arc<AtomicU64>,
    /// Expected update size in bytes (0 when the release did not say).
    pub(crate) total: Arc<AtomicU64>,
    /// Smoothed update download speed in bytes per second.
    pub(crate) speed: Arc<AtomicU64>,
    /// Set to stop the update download at the next chunk.
    pub(crate) cancel: Arc<AtomicBool>,
}

/// Engine build on offer in the dashboard banner, if any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EngineUpdateState {
    /// No newer subscribed build than the recorded engine.
    Idle,
    /// A newer subscribed build was found; applying it is one click away.
    Available {
        /// Build that can be downloaded/applied.
        candidate: EngineRelease,
        /// Engine id the VM is currently recorded to use.
        current_id: String,
    },
    /// The candidate is downloaded but could not be applied yet because
    /// the VM is running or suspended; applying waits for a stopped VM.
    ReadyToApply {
        /// Downloaded build waiting to be applied.
        candidate: EngineRelease,
    },
}

impl EngineUpdateState {
    /// Build currently on offer, when any variant carries one.
    pub(crate) fn candidate(&self) -> Option<&EngineRelease> {
        match self {
            Self::Idle => None,
            Self::Available { candidate, .. } | Self::ReadyToApply { candidate } => Some(candidate),
        }
    }
}

/// Engine-update prompt state: subscription, fetched extra catalogs and
/// the offer shown on the dashboard, mirroring [`UpdateUiState`] for the
/// launcher itself. Download progress itself stays in `EngineInstallState`.
pub(crate) struct EngineUpdateUiState {
    pub(crate) state: EngineUpdateState,
    /// Whether the dashboard banner is expanded (versus its slim row).
    pub(crate) banner_open: bool,
    /// Engine id the user dismissed; suppressed until a newer build is seen.
    pub(crate) dismissed_engine_id: Option<String>,
    /// Newest incompatible build already logged as skipped, so repeated
    /// catalog evaluations do not repeat the log line for the same build.
    pub(crate) skipped_incompatible_id: Option<String>,
    /// When the last extra-catalog fetch started, gating single-flight.
    pub(crate) last_check: Option<std::time::Instant>,
    /// Whether an extra-catalog fetch is already in flight.
    pub(crate) check_pending: bool,
    /// Channels whose engine updates are offered, from `ui_settings.toml`
    /// (`engine_update_channels`). Absent means Master only.
    pub(crate) subscribed: Vec<Channel>,
    /// Fetched catalogs for subscribed channels other than the studio's
    /// current catalog channel, merged with `Studio.engines` only for
    /// evaluation so the Engine page selection UI is undisturbed.
    pub(crate) catalogs: Vec<EngineRelease>,
    /// Candidate engine id to apply automatically once its download
    /// finishes, set only by the banner's update action.
    pub(crate) pending_apply: Option<String>,
}

impl EngineUpdateUiState {
    /// Whether `channel`'s engine updates are currently offered.
    pub(crate) fn subscribes(&self, channel: Channel) -> bool {
        self.subscribed.contains(&channel)
    }

    /// Whether this exact engine id was dismissed by the user.
    pub(crate) fn is_dismissed(&self, engine_id: &str) -> bool {
        self.dismissed_engine_id.as_deref() == Some(engine_id)
    }
}

/// Payload of the post-export diagnostics dialog: the finished export's
/// core outcome plus the Doctor findings worth showing (the non-`Ok`
/// ones, kept as typed [`Finding`]s so the dialog renders them through
/// the same localized-message path as the Doctor panel).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DiagnosticsDialogData {
    /// The finished bundle export (path, entries, summary, log findings).
    pub(crate) outcome: crate::diagnostics::ExportOutcome,
    /// Doctor findings that are not `Ok`, in report order.
    pub(crate) findings: Vec<Finding>,
}

/// View state of the dashboard log panel: selected tab, search/filter,
/// follow mode, pane height, unseen-error badge, pause freeze point, the
/// filtered-index cache (recomputed in handlers, never in view), the two
/// file tails and the large-copy guard.
pub(crate) struct LogUiState {
    /// Active tab.
    pub(crate) tab: crate::log_view::LogTab,
    /// Search text as typed (case-insensitive substring match).
    pub(crate) query: String,
    /// Errors-only filter toggle.
    pub(crate) errors_only: bool,
    /// Follow the newest line (scroll near the end / latest jump).
    pub(crate) follow: bool,
    /// Log pane height in pixels, clamped 120..=520 (persisted).
    pub(crate) height_px: f32,
    /// Whether log ingest display is paused (the App tab freezes at
    /// `frozen_len`; ingest itself never stops).
    pub(crate) paused: bool,
    /// Whether the log panel is expanded. The launcher log starts
    /// collapsed: guest tools own the home screen.
    pub(crate) show_logs: bool,
    /// Error lines appended while the panel was collapsed.
    pub(crate) unseen_errors: usize,
    /// App-tab freeze point while paused: the view shows only the first
    /// this many logical lines. Ingest never drops; only the view freezes.
    pub(crate) frozen_len: Option<usize>,
    /// Indices into the active tab's logical lines surviving the current
    /// query/errors-only filter; recomputed on every relevant update.
    pub(crate) filtered_cache: Vec<usize>,
    /// Inputs [`filtered_cache`](Self::filtered_cache) was built from;
    /// `None` forces the next refresh to refilter.
    pub(crate) filter_key: Option<crate::log_view::LogFilterKey>,
    /// Bumped whenever `filtered_cache` is actually rebuilt; the pane text
    /// cache keys on it.
    pub(crate) filter_revision: u64,
    /// The `vm-launch.log` text shown under the App tab header.
    pub(crate) vm_launch_text: String,
    /// Bumped whenever [`vm_launch_text`](Self::vm_launch_text) is
    /// replaced; part of the pane text cache key.
    pub(crate) vm_launch_revision: u64,
    /// Frame-to-frame cache of the joined pane text. Interior mutability
    /// because the view only ever borrows the studio.
    pub(crate) pane_cache: std::cell::RefCell<crate::log_view::LogPaneCache>,
    /// Match page for the prev/next pager (clamped at render).
    pub(crate) match_page: usize,
    /// File tails: index 0 = QEMU, 1 = serial (`LogTab::file_index`).
    pub(crate) tails: [crate::log_view::FileTail; 2],
    /// Whether each file tail had its initial read (so tab switches do
    /// not re-read a file that is already loaded).
    pub(crate) tails_loaded: [bool; 2],
    /// Text awaiting the large-copy confirmation modal, when shown.
    pub(crate) large_copy_pending: Option<String>,
    /// One diagnostics export in flight; a second export request while
    /// this is set is ignored.
    pub(crate) export_in_flight: bool,
    /// Payload of the post-export diagnostics dialog, when shown.
    pub(crate) diagnostics_dialog: Option<DiagnosticsDialogData>,
    /// One tail read in flight.
    pub(crate) tail_in_flight: bool,
    /// Mint for tail-read generations: bumped per spawn (superseding any
    /// in-flight read) and on VM boot changes, so stale results drop.
    pub(crate) tail_generation: u64,
    /// VM boot generation last seen by the tail gate.
    pub(crate) tail_boot_seen: u64,
    /// Last tail poll instant (the ≥1 s follow gate).
    pub(crate) last_tail_poll: Option<std::time::Instant>,
    /// Resize press seen, awaiting the first move to anchor it.
    pub(crate) resize_pending: bool,
    /// Resize drag anchor: the handle-local Y where the drag started.
    /// Moves resolve against the current height plus this offset, which
    /// is invariant under the handle chasing the cursor as it grows.
    pub(crate) resize_press_y: Option<f32>,
}

impl LogUiState {
    /// Fresh state at the persisted (already clamped) pane height.
    pub(crate) fn new(height_px: f32) -> Self {
        Self {
            tab: crate::log_view::LogTab::App,
            query: String::new(),
            errors_only: false,
            follow: true,
            height_px,
            paused: false,
            show_logs: false,
            unseen_errors: 0,
            frozen_len: None,
            filtered_cache: Vec::new(),
            filter_key: None,
            filter_revision: 0,
            vm_launch_text: String::new(),
            vm_launch_revision: 0,
            pane_cache: std::cell::RefCell::new(crate::log_view::LogPaneCache::default()),
            match_page: 0,
            tails: [
                crate::log_view::FileTail::new(),
                crate::log_view::FileTail::new(),
            ],
            tails_loaded: [false, false],
            large_copy_pending: None,
            export_in_flight: false,
            diagnostics_dialog: None,
            tail_in_flight: false,
            tail_generation: 0,
            tail_boot_seen: 0,
            last_tail_poll: None,
            resize_pending: false,
            resize_press_y: None,
        }
    }

    /// The file tail for `tab`, when it is a file tab.
    pub(crate) fn tail(&self, tab: crate::log_view::LogTab) -> Option<&crate::log_view::FileTail> {
        tab.file_index().map(|index| &self.tails[index])
    }

    /// Replaces the vm-launch section text and invalidates the pane cache
    /// (its content is a pane input the filter key does not cover).
    /// Identical text keeps the revision: the section is re-derived on
    /// every refresh, and a bump would rebuild the whole pane for nothing.
    pub(crate) fn set_vm_launch_text(&mut self, text: String) {
        if self.vm_launch_text == text {
            return;
        }
        self.vm_launch_text = text;
        self.vm_launch_revision = self.vm_launch_revision.wrapping_add(1);
    }

    /// Forgets the filter and pane caches after their sources were
    /// released (hidden window): the next refresh refilters from scratch
    /// and the pane cannot serve text whose sources are gone.
    pub(crate) fn invalidate_log_caches(&mut self) {
        self.filter_key = None;
        self.filter_revision = self.filter_revision.wrapping_add(1);
        self.vm_launch_revision = self.vm_launch_revision.wrapping_add(1);
        self.pane_cache.get_mut().clear();
    }
}

/// System-tray presence and preferences.
pub(crate) struct TrayState {
    /// Hide to the tray instead of quitting when the window closes,
    /// from `ui_settings.toml` (`tray_hide`; migrated from the former
    /// `tray_minimize` key). Where true hide is unavailable the window
    /// minimizes to the taskbar instead — the launcher keeps running
    /// either way.
    pub(crate) hide: bool,
    /// Whether the main window is currently true-hidden (in memory
    /// only; a relaunch always starts visible unless `--background`
    /// hides it again). Set only when the platform hide reports
    /// success, cleared when the window is shown again.
    pub(crate) hidden: bool,
    /// Launch-at-login registration on, from `ui_settings.toml`
    /// (`autostart_app`): the Startup shortcut / autostart entry that
    /// starts the app with `--background` exists (or is being healed
    /// at boot).
    pub(crate) autostart_app: bool,
    /// Start/resume the VM once at app launch, from `ui_settings.toml`
    /// (`autostart_vm`).
    pub(crate) autostart_vm: bool,
    /// Signature of the tray render (menu model plus VM status icon
    /// and tooltip) last pushed to the platform tray, so the tick
    /// handler rebuilds the tray only when it changes.
    pub(crate) menu_signature: String,
    /// Whether the platform tray icon was created at boot.
    pub(crate) available: bool,
    /// Ticks until the next tray-init retry while no tray is available
    /// (e.g. a StatusNotifierWatcher that appears after launch); zero
    /// means a retry is due on the next tick.
    pub(crate) init_retry_ticks: u8,
    /// Whether boot already explained a missing/unverified tray host in
    /// the log (Linux watcher absent, or tray unavailable after an
    /// indeterminate probe). Retries stay silent while this holds; the
    /// tick handler clears it when it announces the tray became
    /// available, so the ready line is logged exactly once.
    pub(crate) tray_watcher_absent_logged: bool,
}

/// The single-instance pipe's UI-side state: how many lifecycle operations
/// are in flight, which the liveness watchdog reads.
pub(crate) struct PipeUiState {
    /// Pipe-driven VM lifecycle commands currently executing on workers.
    /// The liveness watchdog must not count the briefly missing QEMU pid
    /// as a crash while our own command has the VM stopped between phases.
    /// A counter, not a flag: a concurrent status request completing (or a
    /// second overlapping lifecycle op) must not clear the suppression
    /// while another lifecycle op still runs.
    pub(crate) op_inflight: usize,
}

/// Fullscreen-hotkey preference mirror and service plumbing.
///
/// `saved_chord` is the last *valid* persisted chord (canonical
/// spelling) — the only value ever written to `ui_settings.toml` or
/// handed to the service. `chord_draft` is the Settings text field as
/// typed; an invalid draft sets `invalid` (the inline note) and is
/// never persisted, so a half-typed chord cannot break the saved
/// preference. The service is created lazily by the tick and dropped
/// (thread joined) when the state goes away.
pub(crate) struct FullscreenHotkeyState {
    /// Whether the hotkey preference is on (persisted).
    pub(crate) enabled: bool,
    /// Settings chord field contents, as typed.
    pub(crate) chord_draft: String,
    /// Last valid persisted chord, canonical spelling.
    pub(crate) saved_chord: String,
    /// Whether the current draft does not parse (Settings shows the
    /// invalid note only while this holds).
    pub(crate) invalid: bool,
    /// The platform registration service, created on first use.
    pub(crate) service: Option<reims_platform::FullscreenHotkeyService>,
    /// Canonical chord whose registration failure was already logged,
    /// so a taken chord reports once per activation, not per tick.
    pub(crate) failure_reported_for: Option<String>,
    /// Whether a service-creation failure was already logged.
    pub(crate) service_failed_reported: bool,
}

/// Settings data-folder move ("Move data folder…"): the destination
/// draft, the in-flight copy's progress/cancel atomics shared with
/// the worker, and the last outcome the card renders. `delete_old`
/// defaults off behind its own confirmation (`delete_old_confirm`
/// shows the inline ask; the flag flips only on confirm).
pub(crate) struct DataMigrateUiState {
    /// Destination path as typed or picked (the text field is the
    /// fallback when the native folder picker is unavailable).
    pub(crate) dest_text: String,
    /// A migration copy is running on a worker.
    pub(crate) running: bool,
    /// Bytes copied so far, written by the copy's progress callback.
    pub(crate) copied: Arc<AtomicU64>,
    /// Total planned bytes, written by the same callback.
    pub(crate) total: Arc<AtomicU64>,
    /// Cancellation flag checked by the copy between chunks.
    pub(crate) cancel: Arc<AtomicBool>,
    /// Remove the old folder's data after a verified move.
    pub(crate) delete_old: bool,
    /// The delete-old confirmation is on screen in the card.
    pub(crate) delete_old_confirm: bool,
    /// The last successful migration's report, for the done panel.
    pub(crate) report: Option<crate::datamigrate::MigrationReport>,
    /// Destination of that successful migration (the done panel names
    /// the folder to relaunch from; the report itself carries no path).
    pub(crate) done_dst: Option<std::path::PathBuf>,
    /// The last failed/cancelled migration's message, when any.
    pub(crate) error: Option<String>,
}

/// Entrance duration of the GitHub-star popup (occasional, rare tier:
/// a short ease-out slide, well under the 300 ms UI ceiling).
pub(crate) const STAR_POPUP_ENTER: std::time::Duration = std::time::Duration::from_millis(250);

/// Exit duration of the star popup: shorter than the entrance, along
/// the same path it entered (downward).
pub(crate) const STAR_POPUP_EXIT: std::time::Duration = std::time::Duration::from_millis(180);

/// Presence phase of the GitHub-star popup.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum GithubStarPhase {
    /// Not on screen.
    #[default]
    Hidden,
    /// Sliding in; `progress` runs 0→1.
    Entering,
    /// Fully shown, waiting for the user.
    Visible,
    /// Sliding out; `progress` runs 1→0.
    Exiting,
}

/// GitHub-star affordance state: the persisted starred flag and popup
/// cooldown stamp (mirrors of `ui_settings.toml`) plus the session-only
/// popup presence machine. The persistent header button reads
/// `starred`; the floating popup reads the phase.
pub(crate) struct GithubStarUiState {
    /// Whether the user already starred the project (persisted).
    pub(crate) starred: bool,
    /// Unix time the popup last showed, refreshed on dismiss
    /// (persisted); `0` means never shown.
    pub(crate) popup_dismissed_unix: u64,
    /// A VM started successfully at least once this session — the
    /// popup's positive-milestone trigger.
    pub(crate) milestone_seen: bool,
    /// Current popup presence phase.
    pub(crate) phase: GithubStarPhase,
    /// Presence amount, 0 (hidden) at 1 (shown); eased only at render.
    pub(crate) progress: f32,
    /// Baseline instant of the last animation advance, so each
    /// animation tick moves progress by its real elapsed time.
    pub(crate) last_tick: Option<std::time::Instant>,
}

impl GithubStarUiState {
    /// Fresh session state from the persisted prefs values.
    pub(crate) fn new(starred: bool, popup_dismissed_unix: u64) -> Self {
        Self {
            starred,
            popup_dismissed_unix,
            milestone_seen: false,
            phase: GithubStarPhase::Hidden,
            progress: 0.0,
            last_tick: None,
        }
    }

    /// Whether the popup is on screen in any phase.
    pub(crate) fn is_showing(&self) -> bool {
        self.phase != GithubStarPhase::Hidden
    }

    /// Whether the popup is moving right now, and therefore wants the
    /// gated ~60 fps animation ticks (never while merely visible).
    pub(crate) fn needs_animation(&self) -> bool {
        matches!(
            self.phase,
            GithubStarPhase::Entering | GithubStarPhase::Exiting
        )
    }

    /// Starts the entrance from hidden. A show request while the popup
    /// is already up (or leaving) is ignored, so the show time that
    /// arms the cooldown is stamped exactly once per appearance.
    pub(crate) fn begin_show(&mut self, now: std::time::Instant) {
        if self.phase == GithubStarPhase::Hidden {
            self.phase = GithubStarPhase::Entering;
            self.progress = 0.0;
            self.last_tick = Some(now);
        }
    }

    /// Starts the exit from the current progress, so dismissing
    /// mid-entrance retargets from where the card is instead of
    /// restarting the motion (a transition, not a keyframe).
    pub(crate) fn begin_exit(&mut self, now: std::time::Instant) {
        if matches!(
            self.phase,
            GithubStarPhase::Entering | GithubStarPhase::Visible
        ) {
            self.phase = GithubStarPhase::Exiting;
            self.last_tick = Some(now);
        }
    }

    /// Advances the entrance/exit by the time since the last advance.
    /// Called from the animation tick only while
    /// [`Self::needs_animation`]; settles into `Visible`/`Hidden`.
    pub(crate) fn advance(&mut self, now: std::time::Instant) {
        let Some(last) = self.last_tick else {
            self.last_tick = Some(now);
            return;
        };
        let elapsed = now.duration_since(last).as_secs_f32();
        self.last_tick = Some(now);
        match self.phase {
            GithubStarPhase::Entering => {
                self.progress += elapsed / STAR_POPUP_ENTER.as_secs_f32();
                if self.progress >= 1.0 {
                    self.progress = 1.0;
                    self.phase = GithubStarPhase::Visible;
                    self.last_tick = None;
                }
            }
            GithubStarPhase::Exiting => {
                self.progress -= elapsed / STAR_POPUP_EXIT.as_secs_f32();
                if self.progress <= 0.0 {
                    self.progress = 0.0;
                    self.phase = GithubStarPhase::Hidden;
                    self.last_tick = None;
                }
            }
            GithubStarPhase::Hidden | GithubStarPhase::Visible => {}
        }
    }
}
