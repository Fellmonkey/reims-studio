//! Host-facing adapters for Reims Studio.
//!
//! The launcher never links against the engine. [`adapter::EngineAdapter`]
//! maps `manifest.abi_version` to a deterministic QEMU command, so old engines
//! and old VMs keep working after the upstream CLI changes.
//!
//! # Quick start
//!
//! ```no_run
//! use reims_core::contracts::{EngineManifest, HostOs, VmConfig, load_json};
//! use reims_platform::adapter::{EngineAdapter, VmSpec};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let manifest: EngineManifest = load_json(std::path::Path::new("manifest.json"))?;
//! let adapter = EngineAdapter::for_manifest(&manifest)?;
//! let spec = VmSpec {
//!     os: HostOs::Linux,
//!     engine_id: manifest.engine_id.clone(),
//!     manifest,
//!     vm: VmConfig::new("macos-tahoe"),
//!     installer_image: Some(String::from("BaseSystem.img")),
//!     qmp_port: 4444,
//!     bridge_port: 8080,
//!     shader_cache_dir: String::from("../../cache/shaders/linux64"),
//!     disable_video_decode: false,
//!     gpu_select: String::new(),
//!     gpu_ids: None,
//!     gpu_driver_file: None,
//! };
//! let command = adapter.build(&spec)?;
//! println!("{} {}", command.program, command.args.join(" "));
//! # Ok(())
//! # }
//! ```

pub mod adapter;
pub mod autostart;
// `clipboard`, `guest_window` and `monitors` are crate-internal modules:
// external callers use the crate-root re-exports below and no in-workspace
// crate reaches through these module paths, so they stay `pub(crate)`.
pub(crate) mod clipboard;
pub mod cpu;
pub(crate) mod fullscreen;
pub(crate) mod guest_window;
pub(crate) mod hotkey;
pub mod ime_coalesce;
pub(crate) mod ime_hook;
pub mod main_window;
pub mod metrics;
pub(crate) mod monitors;
pub mod preflight;
pub(crate) mod proc;

pub use adapter::{AdapterError, CommandSpec, EngineAdapter, VmSpec};
pub use autostart::apply_autostart;
pub use main_window::{hide_main_window, main_window_hide_supported, show_main_window};
// The pure clipboard codecs (build_hdrop/parse_hdrop/dib_to_png/png_to_dib/
// rgba_to_dib) stay module-internal: nothing outside this crate uses them,
// and a crate-root re-export would be dead surface.
pub use clipboard::{
    clipboard_sequence, read_clipboard_files, read_clipboard_image_png, write_clipboard_files,
    write_clipboard_png,
};
pub use cpu::{AffinityMode, AffinityPlan, CpuTopology, tune_qemu_process};
pub use fullscreen::{FullscreenError, WindowRect};
pub use guest_window::{
    GuestWindowHandle, client_size, find_guest_window, forget_saved_window_style, is_fullscreen,
    resize_preserving_aspect, set_borderless, toggle_fullscreen, window_is_foreground, window_rect,
};
pub use hotkey::{
    DEFAULT_FULLSCREEN_HOTKEY, FullscreenHotkeyService, HotkeyChord, HotkeyEvent,
    parse_hotkey_chord,
};
pub use ime_hook::{
    ImeHookEvent, ImeHookHandle, ImeProbeCounters, ProbeSnapshot, format_probe_line,
};
pub use metrics::{
    HostMetrics, VmMetrics, find_qemu_pid, free_bytes_at, process_created_at,
    qemu_process_is_alive, sample, sample_vm,
};
pub use monitors::{
    MonitorInfo, ResolutionAdvice, enumerate_monitors, pick_target_monitor, recommend_resolution,
};
pub use preflight::{
    AudioInput, Finding, GpuInput, GpuSelection, HostInput, Level, LinuxInput, PreflightDoctor,
    PreflightInput, PreflightReport, VulkanInput, WhpxState, available_memory_mib,
    map_count_target,
};
pub use proc::{find_executable, run_bounded_output};
