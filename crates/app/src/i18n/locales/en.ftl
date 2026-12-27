# Reims Studio strings — English source locale.
#
# Every key here must exist in every other locale bundle (enforced by the
# completeness test in `i18n::tests`). Missing keys fall back to this file
# at runtime, so a partial translation still renders — but CI should stay
# green only when bundles are complete. See docs/I18N.md.

# --- App chrome ---

nav-exit = Exit
nav-exit-tooltip = Close Reims Studio
page-setup = Setup
page-dashboard = Virtual machine
page-engine = Engine
page-settings = Settings
page-about = About
page-vms = Machines
vms-summary = { $count } VMs · { $running } running · { $disk } on disk
vms-summary-empty = No VMs scanned yet
vms-loading = Loading…
vms-refresh = Refresh
vms-new-vm = New VM
vms-empty-title = No VMs yet
vms-empty-hint = Create your first VM to get started.
vms-create-first = Create VM
vms-only-active-hint = This is your only VM so far. New machines appear here after setup creates them.
vms-scan-failed-title = Could not scan the VMs folder
vms-scan-failed = Could not scan the VMs folder: { $error }
vms-active = Active
vms-state-broken = Broken
vms-state-missing-config = Missing configuration
vms-running-elsewhere = Running elsewhere
vms-uptime = Uptime { $time }
vms-disk-line = Disk: { $actual } used
vms-disk-line-full = Disk: { $actual } used of { $virtual } · { $count } snapshots
vms-warning-mac = Same MAC address as another VM
vms-warning-port = Host port { $port } is forwarded by another VM too
vms-warning-installer = Installer is attached but installer.img is missing
vms-warning-name-mismatch = Config name does not match this folder
vms-warning-engine-missing = Engine bundle is not installed
vms-warning-engine-garbage = Recorded engine id is invalid
vms-engine-catalog-hint = Engine is in the catalog — install it on the Engine page
vms-suspended-hint = This VM is suspended. Resume it from the Dashboard after switching to it (switching arrives in a later phase).
vms-images = Images
vms-settings = VM settings
vms-more = More actions
vms-open-folder = Open folder
vms-create-snapshot = Create snapshot…
vms-active-delete-note = The active VM is deleted from the Dashboard, not here.
vms-active-manage = Manage the active VM from the Dashboard.
vms-img-system = System disk
vms-img-installer = Installer
vms-img-boot = Boot (OpenCore)
vms-img-firmware = Firmware (OVMF)
vms-img-missing = Missing
vms-img-overlay = overlay
vms-img-meta-only = Details unavailable — showing file sizes only
vms-snapshots = Snapshots
vms-prepare-installer = Prepare installer…
vms-delete-desc = The VM { $name }, its disk and its saved state will be removed permanently. This cannot be undone.
vms-clone = Clone…
vms-clone-title = Clone { $name }
vms-clone-desc = A copy of { $name } will be created as an overlay on its disk. The source disk becomes read-only while the clone exists, so keep the source VM stopped. The clone gets a new MAC address and ports; the guest may ask you to sign in to services again.
vms-clone-action = Clone
vms-clone-name-label = Name for the new VM
vms-clone-installer = Eject the installer before cloning: a VM with the installer attached cannot be cloned.
vms-cloned = VM { $name } cloned from { $source }.
vms-storage-move-action = Move storage…
vms-storage-move-title = Move storage for { $name }
vms-storage-move-desc = Copies the VM's disk and installer image to another folder, verifies them, switches the VM to the new folder and removes the old copies. The VM stays stopped while this runs.
vms-storage-move-current = Current storage: { $path }
vms-storage-move-use-default = Use default
vms-storage-move-target = Files will be copied to { $path }
vms-storage-move-note = Only disk.qcow2 and installer.img move. vm.toml, OpenCore, firmware, tokens and the provisioning image stay in the VM folder; future installer downloads use the new folder's installers cache.
vms-storage-move-start = Move files
vms-storage-move-running = Copying files: { $done } of { $total }
vms-storage-move-cancel = Cancel move
vms-storage-move-cancelling = Cancelling the storage move…
vms-storage-move-cancelled = Storage move cancelled; the VM still uses its old folder.
vms-storage-move-done = Moved { $name } files ({ $bytes }) to { $path }.
vms-storage-move-failed = Storage move failed: { $error }
vms-storage-move-blocked-run = Stop the VM before moving its storage.
vms-storage-move-blocked-suspend = Resume or discard the suspended state before moving storage.
vms-storage-move-blocked-raw = A raw-passthrough VM has no launcher disk image to move.
settings-vm-storage-change = Change storage folder…
settings-vm-storage-note = Moves disk.qcow2 and installer.img to another folder; config and firmware stay in the VM folder.
vms-started = VM { $name } started.
vms-stopped = VM { $name } stopped.
vms-deleted = VM { $name } deleted.
vms-installer-prepared = Installer prepared for { $name }.
vms-not-found = VM { $name } was not found — refresh the list.
vms-already-running = VM { $name } is already running.
vms-conflict = VM { $name } shares a process with the active VM; actions are refused.
vms-not-running = VM { $name } is not running.
vms-start-broken = Cannot start { $name }: { $reason }
vms-start-needs-engine = Cannot start { $name }: its engine bundle is not installed.
vms-start-missing-files = Cannot start { $name }: its system disk or boot image is missing.
vms-start-blocked-installer = Cannot start { $name }: the installer is attached but installer.img is missing. Use Prepare installer… in the Images section.
action-kind-doctor = Host checks
action-kind-catalog = Catalog refresh
action-kind-install = Engine install
action-kind-vm = VM creation
action-kind-launch = VM launch
action-kind-restart = VM restart

# --- Setup wizard frame ---

setup-title = Set up Reims Studio
setup-subtitle = Portable macOS VM
setup-step-of = Step { $current } of { $total }
step-welcome = Welcome
step-doctor = Check this PC
step-engine = Choose an engine
step-configure = Configure guest
step-install = Install macOS
rail-done = Done
rail-in-progress = In progress
rail-pending = Pending
action-back = Back
action-run-checks = Run checks
action-continue = Continue
action-create-vm = Create VM and continue
action-continue-installer = Continue to macOS installer
action-open-dashboard = Open dashboard
action-skip-setup = Skip setup

continue-doctor-running = Host checks are still running.
continue-doctor-first = Run the host checks first.
continue-doctor-blockers = Fix the blocking checks first.
continue-doctor-ack = Acknowledge the advisory findings to continue.
continue-engine-first = Download and install the selected engine first.
continue-vm-creating = Creating the VM...
continue-guest-settings = Finish the guest settings before continuing.
continue-macos-unsupported = macOS { $version } cannot be installed by the bundled installer; the newest supported family is { $newest }.
continue-macos-too-new = macOS { $version } runs only on Apple Silicon Macs, so it cannot run in this Intel VM; the newest supported family is { $newest }.
continue-macos-build-online = Build { $version } can only be installed from an offline installer image; the newest supported family is { $newest }.
continue-installer-preparing = Preparing the macOS installer...
continue-vm-starting = Starting the VM...
continue-installer-failed = Installer failed. Press Retry installer to try again.
continue-qemu-waiting = Waiting for QEMU to start...
continue-vm-failed = The VM failed to start. Press Start VM to try again.

# --- Welcome step and the language picker ---

welcome-title = Welcome to Reims Studio
welcome-greeting = Hello!
welcome-body-lead = Run macOS Tahoe on Windows and Linux without building anything.
welcome-body-detail = The launcher checks your PC, downloads a verified engine, attaches the macOS installer and starts the VM. The only download left to you is macOS itself.
welcome-body-note = Nothing is downloaded until you choose an engine.
language-title = Language
language-subtitle = Choose a language. You can change it later in Settings.
language-search-placeholder = Search languages…
language-system = System
language-follow-system = Use system language
language-system-unsupported = Your system language ({ $tag }) is not available yet.
language-no-match = No languages match “{ $query }”.
language-saved = Language updated.
language-not-saved = Language not saved: { $error }
appearance-not-saved = Appearance not saved: { $error }

# --- Floating update card ---

update-available = Update available
update-pill = Update v{ $version }
update-available-body = Version { $version } is available. You have v{ $current }.
update-download = Download
update-downloading = Downloading v{ $version }
update-progress = { $done } / { $total } · { $rate }/s
update-progress-done = { $done } downloaded · { $rate }/s
update-ready = Update ready
update-ready-body = Version { $version } is downloaded and verified.
update-restart-install = Restart to install
update-failed = Update failed
update-retry = Retry
update-cancel = Cancel
update-collapse = Collapse update card
update-dismiss = Dismiss update
github-star = Star on GitHub
github-starred = Starred ✓
github-star-title = Enjoying Reims Studio?
github-star-body = Star the project on GitHub — it helps others find it.
github-star-later = Later
github-star-dismiss = Dismiss
engine-update-available = Engine update available
engine-update-available-body = Newer { $channel } engine build { $new } is available. This VM uses { $current }.
engine-update-ready-body = { $channel } engine build { $new } is downloaded and ready to apply.
engine-update-install = Update engine
engine-update-apply = Apply update
engine-update-view = View build
engine-update-dismiss = Dismiss engine update
engine-update-collapse = Collapse engine update banner
engine-update-expand = Expand engine update banner
engine-update-meta = Built { $date } · { $size }
engine-update-running-note = The VM is running: download finishes first, applying waits until it is stopped.
engine-update-suspended-note = This VM has a suspended state: resume or discard it before applying the new engine.

# --- Doctor fix help modal ---

help-steps = Steps
help-docs = Official documentation
help-close = Close

# --- Settings: appearance ---

settings-appearance-eyebrow = Preferences
settings-appearance-title = Appearance
appearance-note = Dark and light use the same shadcn tokens, so the layout never shifts.
appearance-light = Light theme
appearance-dark = Dark theme
appearance-system = System theme
appearance-following = Following your system ({ $mode }).
appearance-current = Currently { $mode }.
appearance-mode-light = Light
appearance-mode-dark = Dark
appearance-base-color = Base color
appearance-accent = Accent: { $accent }
appearance-accent-label = Accent
appearance-accent-none = none
appearance-radius = Corner radius
appearance-autoupdate = Check for updates automatically
appearance-autoupdate-note = From GitHub releases; installing restarts the launcher.
appearance-update-channel = Launcher update channel
appearance-update-channel-note = Stable follows published releases; Alpha and Dev follow prereleases from GitHub.
app-update-channel-stable = Stable
app-update-channel-alpha = Alpha
app-update-channel-dev = Dev
engine-updates-title = Engine updates
engine-updates-note = Offer newer engine builds from the selected channels. Only Master is published today; other channels take effect when they publish. Unchecking every channel turns engine update offers off.
engine-channel-master = Master
engine-channel-development = Development
engine-channel-patched = Patched
appearance-tray = Hide to tray when the window closes
appearance-tray-note = Closing the window hides it to the system tray (where true hide is unavailable, it minimizes to the taskbar instead); the launcher keeps running.
cfg-shell-eyebrow = Shell
cfg-shell-title = Tray & startup
cfg-autostart-app = Launch at login (hidden)
cfg-autostart-app-note = Creates a Startup shortcut (Windows) or autostart entry (Linux) that launches Reims Studio with --background, hidden in the tray.
cfg-autostart-app-note-no-tray = Without a tray icon, or where true hide is unavailable, the window stays visible instead of hiding in the tray.
cfg-autostart-vm = Start VM when the app launches
cfg-autostart-vm-note = Once per launch, on the dashboard: starts the VM, or resumes it when suspended.
appearance-on = On
appearance-off = Off
appearance-saved = Appearance saved.

# --- Setup: Doctor step ---

doctor-eyebrow = Diagnostics
doctor-title = Host checks
doctor-meta = Real host probes
doctor-badge-complete = Checks complete
doctor-badge-not-run = Checks not run
doctor-checking = Checking this PC...
doctor-probes-hint = Host probes can take a few seconds.
doctor-not-run-title = Checks have not run yet.
doctor-not-run-hint = Press Run checks on the previous step.
doctor-blockers =
    { $count ->
        [one] { $count } blocker
       *[other] { $count } blockers
    }
doctor-warnings =
    { $count ->
        [one] { $count } warning
       *[other] { $count } warnings
    }
doctor-passed = { $count } passed
doctor-apply-fix = Apply fix: { $title }
doctor-how-to-fix = How to fix this
doctor-restart = Restart PC
doctor-restart-confirm = Click again to confirm restart
doctor-ack-body = Advisory findings need your confirmation to continue.
doctor-ack-label = I understand the advisory findings
doctor-best-effort = Some host facts are best-effort; blockers are always enforced.
doctor-rerun = Re-run checks

# --- Setup: Engine step ---

engine-empty-title = No engine builds yet
engine-empty-hint = Download the published index from GitHub, then pick a build for this host.
engine-empty-action = Download from GitHub
engine-none-channel = No builds published for this channel yet. Refresh from GitHub or pick another channel.
engine-cancel-download = Cancel download
engine-download-failed = Download failed
engine-retry-install = Retry install
engine-installed = Installed
engine-download-install = Download and install
engine-ai-summary = AI summary
engine-no-changelog = No changelog published yet.
engine-meta-line = ABI { $abi } · macOS { $range } · { $size }
kv-channel = Channel
kv-host = Host
kv-built = Built
kv-source-commit = Source commit
kv-qemu-commit = QEMU commit
engine-history = Commit history
engine-copy-url = Copy download URL
engine-open-release = Open release page
engine-select-hint = Select a build to see its details.
engine-eyebrow = Engine selection
engine-title = Choose an engine
engine-meta = GitHub release
engine-refresh = Refresh from GitHub
engine-source-remote = Source: GitHub release
engine-source-cached = Source: local cache
engine-source-none = Source: none
action-copy = Copy
channel-help-master = Pinned upstream revision — the default, conservative channel.
channel-help-development = Newest pinned upstream revisions with the latest WHPX and iGPU fixes (opt-in).
channel-help-patched = Pinned upstream plus maintainer patches from `patches/*.patch` (opt-in).

# --- Setup: Configure step ---

cfg-eyebrow = Guest
cfg-title = Configure the VM
cfg-meta = Defaults work
cfg-system-title = System
cfg-hardware-title = Hardware
cfg-guest-title = Guest tools and automation
cfg-name = Name
cfg-name-placeholder = vm name
cfg-version-question = Which macOS version will you install?
cfg-installer-source = Installer source
cfg-kind-online = Online
cfg-kind-offline = Offline
cfg-kind-custom = Custom image
cfg-kind-existing = Existing disk
cfg-online-note = Downloads Apple's recovery image (~1 GB). The newest macOS release is downloaded during installation.
cfg-offline-note = Downloads the FULL installer for macOS { $version } (13-20 GB) so the VM installs without a network. The image stays in the portable folder.
cfg-custom-note = Uses an image you already have. Nothing is downloaded: give a DMG or raw image path below.
cfg-existing-note = Uses a disk image you already have (qcow2, raw or VMDK). It is converted to qcow2 in the VM's folder; your original file is left unchanged and nothing is downloaded.
cfg-existing-path = Existing disk path
cfg-existing-path-placeholder = <path>/to/disk.qcow2
cfg-image-path = Image path
cfg-image-path-placeholder = <path>/to/installer.dmg
cfg-storage-label = Storage folder
cfg-storage-placeholder = Default (inside the data folder)
cfg-storage-browse = Choose folder…
cfg-storage-browse-failed = No folder picker is available here; type the folder path into the field instead.
cfg-storage-note = Large VM files (system disk, installer image and installer downloads) go to { $path }. Leave empty to keep them in the data folder.
cfg-created-title = VM created. What to do in macOS Recovery:
recovery-steps = In macOS Recovery: open Disk Utility, erase the largest QEMU HARDDISK Media (~137 GB) as APFS, quit Disk Utility, then choose Reinstall macOS and select the new Macintosh HD.
recovery-note = The locked 2.5 GB macOS Base System is the installer itself, not the install target; the ~134 MB disk is OpenCore. The launcher cannot format the guest disk: macOS is not running yet.
cfg-network-title = Reachable from this PC and your network
cfg-fwd-ssh = SSH on this PC only (127.0.0.1:2222)
cfg-fwd-smb = File sharing on your network (port 1445)
cfg-fwd-screen = Screen Sharing on your network (port 5900)
cfg-keymap-title = Key chords for the CLI key command
cfg-keymap-raw = Raw
cfg-keymap-mac = macOS shortcuts
cfg-keymap-note = macOS shortcuts sends the host Ctrl as Cmd to the guest, so key ctrl+c copies. Per-modifier mapping lives in Settings.
cfg-network-note = Network forwards apply from the next start. A service opened to your network is reachable by every device on it.
cfg-version-placeholder = Select macOS version
cfg-version-label = Version
cfg-version-hint = Type any version the bundled installer can install: a version number (26.4), a marketing name (tahoe), latest, or a build for offline installs.
cfg-version-recommend = 26.4+ recommended for all Apple apps
cfg-version-empty = No matching suggestions - the typed value is kept.
cfg-version-latest = Latest version
cfg-ram = RAM
cfg-gib = { $n } GiB
cfg-ram-hint = Free host memory ≈ { $free } GiB · recommended { $rec } GiB
cfg-disk = System disk
cfg-disk-hint = Free space on the portable volume ≈ { $free } GiB · recommended { $rec } GiB
cfg-disk-low-space = Larger than the free space shown: the thin disk grows as macOS fills it, so keep an eye on free space.
cfg-vcpus = vCPUs
cfg-vcpus-hint = Host: { $logical } logical / { $physical } physical · recommended { $rec }
cfg-resolution-placeholder = Select resolution
cfg-resolution-label = Resolution
cfg-resolution-recommended = { $res } (recommended)
cfg-custom = Custom
cfg-native-hint = Your screen is { $res }; it is marked as recommended.
cfg-default-hint = 1920x1080 is the recommended default.
cfg-recommended-badge = Recommended

# --- Setup: Install step ---

install-eyebrow = Guest setup
install-title = Install macOS
install-meta = Checklist
install-host-applied = Host settings applied automatically
install-host-pending = Host settings pending
install-auto-body = Everything below was done automatically:
install-badge-vm = VM created
install-badge-firmware = Firmware and disk provisioned
install-badge-idle = Installer not started
install-badge-preparing = Preparing installer
install-badge-attached = Installer attached
install-badge-failed = Installer failed
install-error = Installer error: { $error }
install-kind-online = Apple's recovery image is attached as installer.img.
install-kind-offline = The downloaded full installer is attached as installer.img.
install-kind-custom = Your image is attached as installer.img.
install-kind-existing = Your existing disk is imported as disk.qcow2.
install-qemu-running = QEMU running
install-qemu-failed = QEMU did not start
install-vm-not-started = VM not started yet
install-launch-error = Launch error: { $error }
install-running-note = The macOS installer is running in the VM window.
install-auto-start-note = The VM starts automatically once the installer is ready.
install-retry = Retry installer
install-start-vm = Start VM
install-offline-note = Offline installs start with the VM network off; it is restored when you eject the installer.
install-clipboard-note = To enable clipboard sync, once macOS boots, in Terminal:
install-import-running = Importing existing disk
install-import-ready = Disk imported
install-import-progress = Importing disk… { $pct }%
install-import-cancel = Cancel import
install-import-retry = Retry import

# --- Doctor findings (re-rendered from code/variant/params) ---

finding-filesystem-fat = FAT32 cannot hold a VM disk; use NTFS, exFAT, ext4 or APFS.
finding-filesystem-exfat = exFAT needs periodic Compact QCOW2 to reclaim space.
finding-filesystem-unknown = Unrecognized filesystem { $fs }; portability is unverified.
finding-memory-warning = Only { $mib } MiB available; below 4096 MiB the guest may run out of memory.
finding-virtualization-blocker = Enable VT-x or SVM in BIOS or UEFI.
finding-virtualization-warning = Firmware virtualization could not be confirmed; check VT-x or SVM in BIOS or UEFI.
finding-whpx-pending-reboot = Reboot to activate WHPX before starting the VM.
finding-whpx-disabled = Enable Windows Hypervisor Platform in Windows Features, then restart.
finding-whpx-no-hypervisor = WHPX is on but no hypervisor runs: enable VT-x or AMD-V in the PC's firmware.
finding-hyperv-hypervisor-blocker = Enable the Microsoft Hyper-V Hypervisor feature and reboot (dism /online /enable-feature /featurename:Microsoft-Hyper-V-Hypervisor /all).
finding-whpx-reset-warning = This Windows build lacks WHvResetPartition: rebooting macOS restarts the whole VM (cold-reboot workaround).
finding-color-depth-warning = wgpu is disabled below 24-bit color depth.
finding-wgpu-warning = The UI stays on tiny-skia at 16-bit color depth.
finding-kernel-too-old = Linux { $version } is too old: before 7.2 a udmabuf over large pages is malformed and an AMD GPU binds to the wrong guest pages. Install a newer kernel.
finding-kernel-unparseable = Cannot parse the kernel release.
finding-kernel-unknown = Kernel release is unknown.
finding-kvm-blocker = Add the user to the kvm group and check /dev/kvm.
finding-kvm-ignore-msrs-ok = kvm.ignore_msrs=Y: unsupported MSR accesses are ignored, as USB passthrough recommends.
finding-kvm-ignore-msrs-off = kvm.ignore_msrs is N: USB passthrough can fail when the kernel meets an MSR it does not handle. Enable the kvm module parameter (write Y to /sys/module/kvm/parameters/ignore_msrs, or persist options kvm ignore_msrs=Y) to ignore them.
finding-kvm-ignore-msrs-unknown = kvm.ignore_msrs could not be read, so USB passthrough support is unverified.
finding-xkbcommon-x11-ok = libxkbcommon-x11 is present: the GUI can start.
finding-xkbcommon-x11-blocker = libxkbcommon-x11.so.0 is missing: the GUI panics at startup before any window opens. Install libxkbcommon-x11-0 (on Debian/Ubuntu: sudo apt install libxkbcommon-x11-0).
finding-udmabuf-blocker = Grant read and write access to /dev/udmabuf for AMD guests.
finding-udmabuf-group = Grant read and write access to /dev/udmabuf for AMD guests. It belongs to group { $group }.
finding-vulkan-no-loader = No Vulkan loader found; install your GPU driver's Vulkan runtime.
finding-vulkan-no-vulkaninfo = vulkaninfo is not installed: the GPU list could not be checked.
finding-vulkan-no-gpu = No Vulkan GPU found; the guest has nothing to render on.
finding-vulkan-ge-13-below-13 = The GPU offers Vulkan { $version }, below the 1.3 reims-vgpu requires; the VM falls back to VMware SVGA. Update the GPU driver (e.g. Intel Graphics DCH) if the hardware supports it.
finding-vulkan-ge-13-unknown-version = The GPUs' Vulkan version could not be read; reims-vgpu may be unusable.
finding-vm-max-map-count-unreadable = Cannot read /proc/sys/vm/max_map_count.
finding-vm-max-map-count-low = { $count }: on an NVIDIA GPU, past about { $uncopied } MiB of a new VM's { $gib } GiB its buffers are copied, which is slower. Raise it to { $raise } in Host tuning.
finding-lru-gen-min-ttl-ms-guard-on = { $value }: where the kernel cannot keep the pages used in the last { $value } ms in memory it kills a process, which can be QEMU even with RAM free. 0 turns this off; Host tuning applies it.
finding-usb-warning = USB devices other than hubs need upstream's udev rule and kvm group; Host tuning applies them.
finding-bridge-linux-missing = { $count } VM(s) use bridge networking, but Linux TAP bridge prerequisites are missing: { $missing }. NAT and off modes work; apply the bridge-prepare fix or install the missing pieces.
finding-audio-disabled = Audio is disabled; Safari and YouTube may report an error.
finding-audio-no-output = No output device: VMs run without sound.
finding-audio-no-input = No recording device (a microphone): VMs record silence.
finding-desktop-windowed =
    { $count ->
        [one] { $count } VM opens a window but this is no desktop session: start it from one, or make it headless.
       *[other] { $count } VMs open windows but this is no desktop session: start them from one, or make them headless.
    }
finding-desktop-warning = No desktop session; headless VMs still run.
finding-gpu-fallback-layer = Identical GPU IDs or an old loader need vk-gpu-select via VK_ADD_LAYER_PATH.
finding-gpu-blocked-elevation = Run the launcher without elevation: the loader ignores layers under UAC.
finding-gpu-icd-none = The ICD probe found no physical GPU.
finding-engine-not-ready = Engine bundle not ready yet: { $error }
finding-guest-agent-ok = Guest agent reports the current version ({ $version }).
finding-guest-agent-outdated = Guest agent is outdated: guest reports { $reported }, launcher has { $expected }. Reinstall it from Guest tools on the dashboard.
finding-guest-agent-legacy = Guest agent is the legacy shell build, not this launcher's Rust agent ({ $expected }). Reinstall it from Guest tools on the dashboard.
finding-reims-util-no-answer = Bundled, but --version did not answer.
finding-reims-util-missing = Missing: the macOS installer cannot be prepared.
finding-ambrosia-warning = arm64 firmware is not cached; an arm64 VM's first start downloads it.
finding-vm-suspend-ok = Suspend is ready: capture-replay is probed empirically at VM start and kept only where it copies exactly.
finding-vm-suspend-engine = This engine does not advertise vm-suspend; suspend to disk is unavailable.
finding-vm-suspend-opted-out = Suspend is disabled by METAL2VULKAN_CAPTURE_REPLAY=0 in the environment.
finding-vm-suspend-forced = METAL2VULKAN_CAPTURE_REPLAY=1 forces capture-replay without the probe; a divergent driver can corrupt textures.
finding-vm-suspend-gpu-unknown = No probed GPU yet: suspend exactness is decided by the engine's empirical probe at VM start.
finding-vm-memory-warning = VM memory '{ $ram }' is not a number; advice assumes { $default } MiB.
finding-clip-tool-missing-warning = The bundled reims-clip-tool clipboard helper was not found next to the launcher (and no usable REIMS_CLIP_TOOL override is set): clipboard sync then degrades to the staged folder and may not reach the guest desktop until the helper is present. Reinstall the bundle to restore the helper.
finding-usbdk-unverified-warning = A VM configures USB passthrough, but whether WinUSB/UsbDk is installed could not be verified. If a device does not attach, install or update UsbDk (or the WinUSB driver) and retry.
finding-monitors-unknown-warning = Native Wayland session detected (WAYLAND_DISPLAY is set and DISPLAY is not): monitor enumeration is a sysfs approximation, so window placement and target-display choices may be inexact.

# --- Doctor panel chrome ---

doctor-area-host = Host and system
doctor-area-windows = Windows / WHPX
doctor-area-graphics = Graphics
doctor-area-linux = Linux kernel and devices
doctor-area-audio = Audio
doctor-area-other = Other checks
doctor-panel-total = { $total } checks grouped by area; open a section for details.
doctor-area-all-passed =
    { $count ->
        [one] All 1 check passed.
       *[other] All { $count } checks passed.
    }
doctor-area-more-passed = { $count } more checks passed.

# --- Verdict / installer badges (ui/format) ---

verdict-not-run = checks not run
verdict-ready = host ready
verdict-blockers =
    { $count ->
        [one] host has 1 blocker
       *[other] host has { $count } blockers
    }
verdict-ready-warnings =
    { $count ->
        [one] host ready with 1 warning
       *[other] host ready with { $count } warnings
    }
installer-badge-idle = Installer not prepared
installer-badge-failed = Installer: { $error }

# --- Telemetry meters ---

tel-meter-memory = Memory
tel-meter-processor = Processor
tel-meter-storage = Storage
tel-measuring = Measuring the host…
tel-ram-rss = Guest RSS { $rss } · { $res } reserved · { $avail } available
tel-ram-running = Guest { $guest } reserved · { $avail } available to the host
tel-ram-planned = { $avail } available of { $total } · guest planned { $res }
tel-cpu-guest = Guest { $pct }% of a core · host load { $load }% across { $n } logical CPUs
tel-cpu-running = { $vcpus } guest vCPUs · { $load }% total load across { $n } logical CPUs
tel-cpu-planned = { $n } logical CPUs · guest planned { $vcpus } vCPUs
tel-storage-caption = { $guest } guest disk · { $free } free on { $mount }
seg-vm-rss = VM RSS
seg-guest = Guest
seg-system = System
seg-free = Free
seg-vm = VM
seg-busy = Busy
seg-idle = Idle
seg-vm-disk = VM disk
seg-other = Other
tel-eyebrow = Resources
tel-title = Host and guest
tel-meta = Live sample

# --- Dashboard ---

dash-state-failed = failed: { $error }
dash-state-running = running
dash-state-suspended = suspended
dash-state-stopped = stopped
dash-uptime-line = Uptime { $time }
dash-uptime-s = { $s }s
dash-uptime-m = { $m }m { $s }s
dash-uptime-h = { $h }h { $m }m
dash-unknown = unknown
snap-age-just-now = just now
snap-age-min = { $n } min ago
snap-age-hours = { $n } h ago
snap-age-yesterday = yesterday
snap-age-days = { $n } d ago
snap-age-months = { $n } mo ago
snap-age-years = { $n } y ago
dash-engine-recorded = { $id } (recorded for this VM)
dash-engine-none = No engine selected — open the Engines page.
dash-engine-channel = { $id }
kv-engine = Engine
dash-kv-display = Display
dash-kv-suspend = Suspend / resume
dash-suspend-supported = supported
dash-suspend-needs = needs vm-suspend engine
dash-suspend-supported-engine = supported by this engine build
dash-suspend-needs-engine = needs a vm-suspend capable engine (Engines page)
dash-machine-eyebrow = Machine
dash-machine-title = macOS guest
dash-installer-callout-title = macOS installer attached
dash-installer-callout-body = This VM will boot the macOS installer (Recovery), not the installed system. Eject the installer to start your Mac.
dash-eject-installer = Eject installer
dash-suspended-title = VM suspended
dash-suspended-body = Saved { $when } · { $size } · { $ram } MiB RAM · { $vcpus } vCPUs · { $res }. Resume to continue, or discard the saved state.
dash-saved-line = Saved { $when } · { $size } · resume to continue where you left off
dash-start-hint = Start the VM to see its live screen.
dash-bridge-healthy = Bridge healthy
dash-bridge-unreachable = Bridge unreachable
act-start-vm = Start VM
act-stop-vm = Stop VM
act-suspend-vm = Suspend VM
act-resume-vm = Resume VM
act-restart-vm = Restart VM
act-fullscreen-vm = Fullscreen VM
act-fullscreen-hotkey-unavailable = The fullscreen hotkey could not be registered (it may already be in use).
act-force-stop-vm = Force stop VM
act-delete-vm = Delete VM
dash-stop = Stop
dash-tip-snapshot = Snapshot (VM must be stopped)
dash-suspend = Suspend
dash-tip-discard = Discard suspend state
dash-tip-qmp = Refresh QMP status
dash-tip-restart = Restart the VM
dash-tip-force-stop = Force stop the VM (powers off now)
dash-tip-prepare-installer = Prepare macOS installer
dash-boot-installer-title = Boot the installer instead of your Mac?
dash-boot-installer-desc = The installer is still attached and your disk already uses { $usage }. Starting now will boot the macOS installer (Recovery), not the installed system.
dash-not-now = Not now
dash-boot-installer-action = Boot installer
dash-already-in-use = already in use
dash-restore-title = Restore snapshot { $name }?
dash-restore-desc = The current disk state will be replaced by this snapshot. Changes made since it was taken will be lost. This cannot be undone.
dash-restore-action = Restore disk
dash-delete-title = Delete snapshot { $name }?
dash-delete-desc = This restore point will be removed permanently. The live disk does not change.
dash-delete-action = Delete snapshot
dash-create-title = Take snapshot { $name }?
dash-create-desc = The current disk state is saved as a restore point. The live disk does not change.
dash-create-action = Take snapshot
dash-delete-vm = Delete VM…
dash-keep-files = Keep disk files
dash-delete-vm-title = Delete this VM?
dash-delete-vm-desc = The VM, its disk and its saved state will be removed permanently. This cannot be undone.
dash-delete-vm-desc-keep = The VM registration and saved state will be removed, but its disk files stay in place. This cannot be undone.
dash-delete-vm-action = Delete VM
dash-force-stop-title = Force-stop this VM?
dash-force-stop-desc = The VM powers off immediately, without a graceful shutdown. Unsaved guest work will be lost.
dash-force-stop-action = Force stop
dash-snap-eyebrow = Snapshots
dash-snap-title = Restore points
dash-snap-intro = Restore replaces the current disk state. Snapshots cover disk.qcow2 only.
dash-snap-not-loaded = Snapshots not loaded
dash-snap-not-loaded-hint = Refresh to list the restore points of this VM.
dash-refresh-list = Refresh list
dash-snap-list-failed = Could not list snapshots
dash-snap-summary =
    { $used } used of { $total } · { $count ->
        [one] { $count } snapshot
       *[other] { $count } snapshots
    } · chain order is creation order (#1 oldest)
dash-snap-none = No snapshots yet.
snap-col-name = Name
snap-col-created = Created
snap-col-age = Age
snap-col-vm-state = VM state
snap-col-actions = Actions
dash-snap-caption = Internal qcow2 snapshots share clusters with the live disk.
dash-snap-latest = Latest
dash-snap-with-state = with VM state · { $size }
dash-snap-disk-only = disk only
dash-restore = Restore
dash-delete = Delete
dash-snap-compact-hint = Delete the snapshots above to compact the disk.
dash-snap-name-ph = optional name (auto by default)
dash-snap-take = Take snapshot
dash-snap-compact = Compact disk
dash-resize-disk = Resize disk
dash-resize-title = Resize disk
dash-resize-current = Current size: { $size }
dash-resize-new-size = New size
dash-resize-warning = Resizing only grows the disk and cannot be undone by shrinking it. Take a snapshot before resizing.
dash-resize-confirm = Resize disk
dash-resize-pending = APFS is not expanded yet: { $before } -> { $after }. Expand it in the guest Terminal, then mark it done.
dash-resize-copy-cmd = Copy expand command
dash-resize-mark-done = Mark guest-expanded
dash-resize-preview = { $current } -> { $new } (+{ $delta })
dash-net-title = Network
dash-net-none = No forwarded ports.
dash-fwd-file-sharing = File sharing
dash-fwd-custom-net = Custom (your network)
dash-fwd-custom-pc = Custom (this PC)
dash-fwd-line = { $label }: { $addr } → guest:{ $port }
dash-scope-pc = This PC only
dash-scope-net = Your network
dash-remove = Remove
dash-add-ssh = Add SSH
dash-add-file-sharing = Add file sharing
dash-add-screen-sharing = Add Screen Sharing
dash-host-port = Host port
dash-guest-port = Guest port
dash-every-interface = Every interface
dash-add-forward = Add forward
dash-net-note = Changes apply at the next start. Forwards on every interface are reachable from any device on your network.
dash-net-firewall-note = Your firewall may ask to allow QEMU on private networks for these. Allow private only — no forward is needed for this host alone to reach the guest, and none is asked while this section holds no every-interface forward.
dash-net-mode-nat = Network: NAT (user networking)
dash-net-mode-bridge = Network: bridged via { $uplink }
dash-net-mode-off = Network: off (management link only)
net-mode-title = Network mode
net-mode-nat = NAT
net-mode-bridge = Bridge
net-mode-off = Off
net-mode-bridge-note = The guest joins this PC's network through the picked adapter and gets its own address on your LAN.
net-mode-off-note = The guest has no network: it cannot reach this PC's network or the internet. Clipboard and file tools still work over the management link.
net-uplink-label = Uplink adapter
net-uplink-pick = Pick an uplink adapter…
net-uplink-required = Pick a wired uplink adapter first — bridge mode cannot start without one.
net-uplink-none = No adapters listed yet. Run the host checks (Doctor) to enumerate this PC's network adapters.
net-capture-missing = Bridge networking needs a capture driver (TAP-Windows or Npcap) to capture frames from the physical adapter, and none is installed. Install the TAP-Windows driver, then run the host checks (Doctor) again.
net-bridge-linux-missing = Linux bridge prerequisites are missing: { $missing }. Install iproute2 and load the tun module if they are named, or apply the bridge-prepare fix in Doctor to create the reimsbr0 bridge. NAT and off modes work.
net-wireless-unsupported = Wi-Fi uplink not supported yet
net-forwards-nat-only = Port forwards work only with NAT networking, so they are off in this mode.
net-bridge-stats = Bridge traffic: { $sent } sent · { $received } received · { $dropped } dropped
net-tap-stats = TAP traffic: { $sent } bytes sent · { $received } bytes received · { $dropped } dropped
act-vm-network-saved = Network mode saved — it applies at the next start.
act-vm-network-saved-log = Network mode saved to vm.toml.
act-vm-network-not-saved = Could not save the network mode: { $error }
dash-dns-title = Host DNS for the guest
dash-dns-mode-off = Off
dash-dns-mode-system = System
dash-dns-mode-doh = DoH
dash-dns-badge-active = DNS active
dash-dns-badge-stale = DNS stale
dash-dns-badge-pending = DNS pending
dash-dns-badge-off = DNS off
dash-dns-badge-still-active = DNS still active
dash-dns-stale-hint = The guest DNS proxy runs, but its binary or config is older than the current apply — re-apply it in the guest.
dash-dns-still-active-hint = Host DNS is off here, but the guest proxy still runs — run the disable command in the guest to stop it.
dash-dns-pending-hint = Host DNS is on, but the guest proxy has not reported active yet — apply it in the guest if you have not.
dash-dns-off-hint = The guest resolves names itself; nothing is asked of this host.
dash-dns-endpoint = DoH endpoint
dash-dns-preset-cloudflare = Cloudflare
dash-dns-preset-google = Google
dash-dns-preset-alidns = AliDNS
dash-dns-preset-custom = Custom
dash-dns-save-endpoint = Save endpoint
dash-dns-test = Test lookup
dash-dns-copy-apply = Copy apply command
dash-dns-copy-disable = Copy disable command
dash-dns-saved = DNS settings saved
dash-dns-saved-log = Host DNS config saved to vm.toml.
dash-dns-not-saved = Could not save DNS settings: { $error }
dash-dns-endpoint-invalid = DNS endpoint not saved: { $error }
dash-dns-test-failed = DNS test lookup failed: { $error }
dash-bridge-running = Bridge running
dash-bridge-starts = Starts with the VM
dash-clip-active = Clipboard sync active
dash-ime-active = IME bridge active
dash-ime-active-hint = Windows IME text goes straight to the guest.
dash-ime-needs-agent = IME bridge on, but the guest agent is not connected yet
dash-ime-hint = Typing in Japanese or Russian with an IME? Enable the IME bridge in Settings (Display).
dash-clip-active-hint = Copy on either side — it appears on the other.
dash-clip-needs-setup = Clipboard needs one-time guest setup
dash-clip-setup-hint = Run the command below once in the guest Terminal. After that, copy/paste syncs automatically both ways.
dash-clip-stopped-hint = Clipboard sync starts with the VM; the one-time guest setup command is below.
dash-clip-off = Clipboard off
dash-agent-outdated = Guest agent outdated: guest reports { $reported }, launcher has { $expected }
dash-agent-legacy = Guest agent is the legacy shell build
dash-agent-reinstall = Reinstall guest agent
dash-clip-summary = Clipboard: { $detail }
dash-tools-intro = Clipboard sync and file transfer over the guest's private network.
dash-tools-clipboard = Clipboard
dash-copy-command = Copy command
dash-guest-network = Guest network
dash-kv-frontmost = Frontmost app
dash-kv-guest-windows = Guest windows
dash-tools-share-title = Shared folder
dash-kv-on-this-pc = On this PC
dash-share-mount-note = Mounted in macOS at ~/ReimsShare.
dash-kv-incoming = Incoming
dash-share-incoming-note = In macOS they appear in ~/ReimsShare/incoming.
dash-open-share = Open shared folder
dash-open-incoming = Open incoming folder
dash-send-to-guest = Send to guest frontmost app
dash-send-to-guest-picker = Choose files to send
dash-kv-guest-url = Guest URL
dash-bridge-portal-note = Bridge portal inside macOS (clipboard and files).
dash-kv-dav = WebDAV address in macOS
dash-dav-note = Shared-folder address inside macOS; the guest agent mounts it automatically.
dash-tools-eyebrow = Guest tools
dash-tools-title = Files and clipboard
dash-insp-no-vm-toml = no vm.toml found
dash-insp-cpu = { $l } logical / { $p } physical
dash-insp-not-sampled = not sampled yet
dash-insp-qmp-no-reply = no reply yet
dash-insp-qmp-not-queried = not queried
act-yes = yes
act-no = no
dash-kv-graphics = Graphics
dash-kv-disk = Disk
dash-kv-cpu = CPU
dash-kv-qmp = QMP
dash-kv-suspended = Suspended
dash-insp-eyebrow = Inspector
dash-insp-title = Session details
dash-log-hide = Hide launcher log
dash-log-show = Show launcher log
dash-log-empty = No entries yet.
dash-log-pause = Pause
dash-log-resume = Resume
dash-log-latest = Latest
dash-log-title = Launcher log
dash-log-tab-app = App
dash-log-tab-qemu = QEMU
dash-log-tab-serial = Serial
dash-log-search-placeholder = Search logs…
dash-log-errors-only = Errors only
dash-log-matches =
    { $count ->
        [one] { $count } match
       *[other] { $count } matches
    }
dash-log-match-prev = Previous match
dash-log-match-next = Next match
dash-log-copy-visible = Copy visible
dash-log-copy-all = Copy all
dash-log-refresh = Refresh
dash-log-export = Export diagnostics
dash-log-empty-app = No log entries yet.
dash-log-empty-qemu = No QEMU log yet.
dash-log-empty-serial = No serial log yet.
dash-log-truncated = Log truncated — older lines were dropped.
dash-log-showing-last = Showing last { $shown } of { $total } lines.
dash-log-vm-launch = VM launch
dash-log-unseen =
    { $count ->
        [one] 1 unseen error
       *[other] { $count } unseen errors
    }
dash-log-large-copy-title = Copy a large log?
dash-log-large-copy-body =
    { $count ->
        [one] This log text is large (1 line). Copying it puts the whole text on the clipboard.
       *[other] This log text is large ({ $count } lines). Copying it puts the whole text on the clipboard.
    }
dash-log-large-copy-anyway = Copy anyway
dash-log-resize-hint = Drag to resize the log pane; double-click for the default height.
diag-export-title = Diagnostics bundle exported
diag-export-running = Exporting diagnostics…
diag-export-host = Host checks (Doctor)
diag-export-log = Log findings
diag-export-files = Included files
diag-export-summary = Summary
diag-export-checklist = Before you send it
diag-export-check-attach = Attach the exported .zip archive as it is.
diag-export-check-steps = Describe the steps that reproduce the problem.
diag-export-check-vmjson = vm.json inside the archive is already redacted.
diag-export-check-secrets = Do not attach settings.toml or tokens separately.
diagfinding-gpu-device-lost-title = Graphics device lost
diagfinding-gpu-device-lost-desc = The graphics device reported a device-lost error and stopped responding. Restarting the VM often clears a one-off device loss.
diagfinding-gpu-vulkan-floor-title = No suitable graphics device
diagfinding-gpu-vulkan-floor-desc = No physical GPU or driver met the minimum Vulkan requirements, so the display could not start properly.
diagfinding-whpx-unavailable-title = Hardware acceleration unavailable
diagfinding-whpx-unavailable-desc = Windows reported the WHPX hypervisor unavailable, so hardware virtualization acceleration cannot be used.
diagfinding-qmp-closed-title = Control channel closed
diagfinding-qmp-closed-desc = The QMP control channel closed while the VM was in use, which can interrupt start, stop, or preview operations.
diagfinding-host-memory-limit-title = Host-memory limit reached
diagfinding-host-memory-limit-desc = An allocation was refused past the VM's host-memory limit, which is derived from the guest RAM. Raising the VM's RAM raises the limit.
diagfinding-low-memory-hint-title = Out of memory in the logs
diagfinding-low-memory-hint-desc = The logs mention out-of-memory or allocation failures. Closing memory-heavy apps on the host or raising the VM's RAM may help.
diag-export-copy-summary = Copy summary
diag-export-copy-path = Copy archive path
diag-export-show-folder = Show reports folder
diag-export-no-log-findings = No known log signatures matched.
diag-export-host-ok = Host checks look fine — no blockers or warnings.
dash-preview-waiting = Waiting for the first live frame…
dash-preview-stopped-tip = VM is stopped
dash-preview-no-frame = No live frame yet
dash-preview-error = Preview unavailable: { $error }
dash-preview-live = Live preview · QMP screendump
dash-preview-last = Last frame · kept while the VM is stopped
dash-preview-starts = Last frame · starts with the VM
dash-preview-title = Live preview

# --- Catalog line ---

catalog-line = { $id } · { $size } · macOS { $range }
engine-built-label = { $name } from { $date }
cfg-image-browse = Browse…
cfg-fwd-ssh-tip = Safe: reachable from this PC only, via 127.0.0.1 — nothing is exposed to your network. SSH into the guest from the host.
cfg-fwd-smb-tip = Lets other devices on your network use the shared ReimsShare folders (file sharing).
cfg-fwd-screen-tip = Lets other devices on your network view and control the guest screen (Screen Sharing).
doctor-engine-after-choice = Engine bundle: checked again after you pick an engine in the next step — nothing to fix yet on a fresh install.
month-1 = Jan
month-2 = Feb
month-3 = Mar
month-4 = Apr
month-5 = May
month-6 = Jun
month-7 = Jul
month-8 = Aug
month-9 = Sep
month-10 = Oct
month-11 = Nov
month-12 = Dec

# --- Host fixes (localized at display by code/variant/params) ---

fix-whpx-title = Windows Hypervisor Platform
fix-whpx-done = Already enabled. VMs run on WHPX.
fix-whpx-pending = Windows will ask for administrator rights; restart after enabling.
fix-tap-windows-title = TAP-Windows packet driver
fix-tap-windows-done = A capture driver is already installed. Bridge networking can capture frames.
fix-tap-windows-pending = Installs the TAP-Windows driver silently (driver staging, adapter creation, and joining the physical adapter; administrator rights asked once); no installer wizard.
help-tap-windows-title = Install the TAP-Windows packet driver
help-tap-windows-description = Bridge networking captures frames from the physical adapter through a packet driver (Npcap or TAP-Windows). Without one, bridge-mode VMs refuse to start (NAT and off modes are unaffected). The fix installs the TAP-Windows driver silently from the copy bundled with the launcher and joins the adapter to your physical adapter automatically (one administrator prompt at the first bridge-mode start at the latest).
help-tap-windows-step-1 = Press Install TAP-Windows (in the Doctor or the setup wizard's bridge section) and confirm the Windows administrator prompt.
help-tap-windows-step-2 = When it finishes, re-run the checks. Bridge-mode VMs on the TAP adapter then reach the LAN directly at wire speed — measured ≈4× faster install downloads than NAT.
help-tap-windows-doc-1 = TAP-Windows upstream (OpenVPN)
net-tap-install = Install TAP-Windows driver
net-tap-speed-note = Direct TAP measured ≈4× faster macOS install downloads than NAT on the reference host (~210 MB/min vs ~50 MB/min payload growth).
fix-hyperv-hypervisor-title = Microsoft Hyper-V Hypervisor
fix-hyperv-hypervisor-done = Already enabled. WHPX has its hypervisor.
fix-hyperv-hypervisor-pending = Windows will ask for administrator rights; restart after enabling.
fix-udmabuf-title = Load udmabuf
fix-udmabuf-detail = The guest's memory reaches the GPU through /dev/udmabuf; without it the guest can crash at 4K.
fix-kvm-title = Add this user to kvm
fix-kvm-detail = Log in again after this change for /dev/kvm access.
fix-kvm-ignore-msrs-title = Enable kvm.ignore_msrs
fix-kvm-ignore-msrs-detail = kvm.ignore_msrs is off: USB passthrough can fail when the kernel meets an MSR it does not handle. The fix writes Y to the module parameter and persists options kvm ignore_msrs=Y in modprobe.d.
fix-vm-max-map-count-title = Raise vm.max_map_count
fix-vm-max-map-count-detail = Current { $current }, want at least { $want }: on an NVIDIA GPU the guest's views are otherwise copied.
fix-lru-gen-min-ttl-ms-title = Disable MGLRU thrashing guard
fix-lru-gen-min-ttl-ms-detail = min_ttl_ms is { $value }: the kernel can kill QEMU with RAM still free. 0 turns the guard off.
fix-usb-title = USB passthrough rule
fix-usb-detail = Lets QEMU open the host's USB devices without root; relog or replug applies it.
fix-raw-disks-title = Raw disk access rule
fix-raw-disks-detail = Lets QEMU open raw disks without root: adds your account to the disk group and installs a udev rule for disk devices. Log in again after applying it.
fix-bridge-prepare-title = Create bridge reimsbr0
fix-bridge-prepare-detail = Creates the empty kernel bridge reimsbr0 that Linux bridge-mode VMs attach their TAP device to. Starting a bridge VM attaches its chosen uplink to this bridge once. Needs iproute2 (the ip command).
fix-restart-title = Restart PC
fix-restart-detail = Restart so the new host settings take effect.

# --- Toast finish ---

toast-done = { $label } done
toast-failed = { $label } failed
toast-action-review = Review
toast-action-reinstall = Reinstall
toast-dismiss = Dismiss notification
act-completed-in = Completed in { $ms } ms

# --- Tray ---

tray-open = Open Reims Studio
tray-quit = Quit
tray-state-running = Running
tray-state-stopped = Stopped
tray-state-suspended = Suspended
tray-state-busy = Busy
tray-screenshot = Screenshot

# --- Fix-help modal entries ---

help-generic-title = How to fix this finding
help-generic-description = This check needs a change outside the launcher. Follow the description shown with the finding.
help-generic-step-1 = Read the finding text above carefully.
help-generic-step-2 = Apply the recommended change on the host.
help-generic-step-3 = Press Re-run checks in Doctor to verify the result.
help-generic-doc-1 = Upstream installer scripts
help-virtualization-title = Enable hardware virtualization
help-virtualization-description = VT-x (Intel) or AMD-V/SVM must be on in the PC firmware. Reims Studio cannot change firmware settings for you.
help-virtualization-step-1 = Save your work, then restart the PC.
help-virtualization-step-2 = Enter firmware setup with Del, F2, F10 or Esc during the first boot screen.
help-virtualization-step-3 = Find Advanced / CPU Configuration / Northbridge and enable Intel Virtualization Technology (VT-x) or AMD-V / SVM.
help-virtualization-step-4 = Save and exit. Let the PC boot normally.
help-virtualization-step-5 = Open Reims Studio again and press Re-run checks in Doctor.
help-virtualization-doc-1 = Microsoft: enable virtualization
help-virtualization-doc-2 = Intel: VT-x support article
help-virtualization-doc-3 = AMD: AMD-V
help-whpx-title = Enable Windows Hypervisor Platform
help-whpx-description = WHPX is the feature Windows uses to run QEMU VMs. The launcher can enable it, but Windows will ask for administrator rights and a restart is required.
help-whpx-step-1 = Press Apply fix under this finding.
help-whpx-step-2 = Confirm the Windows administrator (UAC) prompt. Reims Studio never elevates silently.
help-whpx-step-3 = When the launcher offers Restart PC, click it twice to confirm, or restart Windows yourself.
help-whpx-step-4 = After the restart, open Reims Studio and press Re-run checks.
help-whpx-doc-1 = Microsoft: WHPX API overview
help-whpx-doc-2 = Microsoft: enable Hyper-V
help-whpx-doc-3 = Upstream install.ps1 (reference)
help-hyperv-hypervisor-title = Enable the Microsoft Hyper-V Hypervisor
help-hyperv-hypervisor-description = WHPX runs on the Microsoft Hyper-V Hypervisor itself, so enabling Windows Hypervisor Platform alone is not enough. The launcher can enable both, but Windows will ask for administrator rights and a restart is required.
help-hyperv-hypervisor-step-1 = Press Apply fix under this finding.
help-hyperv-hypervisor-step-2 = Confirm the Windows administrator (UAC) prompt. Reims Studio never elevates silently.
help-hyperv-hypervisor-step-3 = When the launcher offers Restart PC, click it twice to confirm, or restart Windows yourself.
help-hyperv-hypervisor-step-4 = After the restart, open Reims Studio and press Re-run checks.
help-hyperv-hypervisor-doc-1 = Microsoft: WHPX API overview
help-hyperv-hypervisor-doc-2 = Microsoft: enable Hyper-V
help-vulkan-title = Install a Vulkan-capable GPU driver
help-vulkan-description = The guest renders through your GPU's Vulkan driver. Without it the VM has nothing to draw on.
help-vulkan-step-1 = Install the latest driver from NVIDIA, AMD or Intel for your GPU.
help-vulkan-step-2 = Reboot if the installer asks for it.
help-vulkan-step-3 = Optional: install the Vulkan SDK to get vulkaninfo, which lets Doctor list your GPUs.
help-vulkan-step-4 = Press Re-run checks in Doctor. A missing vulkaninfo tool alone is no longer an error.
help-vulkan-doc-1 = Khronos: Vulkan SDK
help-vulkan-doc-2 = Vulkan hardware database
help-vulkan-doc-3 = Upstream install-ctl.sh (reference)
help-udmabuf-title = Load the udmabuf kernel module
help-udmabuf-description = The guest's memory reaches the GPU through /dev/udmabuf. Without it the guest can crash at 4K resolutions.
help-udmabuf-step-1 = Press Apply fix under this finding.
help-udmabuf-step-2 = If /dev/udmabuf is still missing afterwards, restart the PC and press Re-run checks.
help-kvm-title = Get access to /dev/kvm
help-kvm-description = The kvm group grants access to the hardware virtualization device. Without it the VM refuses to start or runs very slowly.
help-kvm-step-1 = Press Apply fix to add your user to the kvm group.
help-kvm-step-2 = Log out and back in (or restart), then press Re-run checks.
help-vm-max-map-count-title = Raise vm.max_map_count
help-vm-max-map-count-description = The guest's memory mappings need a higher map count, especially on NVIDIA GPUs.
help-vm-max-map-count-step-1 = Press Apply fix: the value is raised now and persisted in /etc/sysctl.d for the next boot.
help-vm-max-map-count-step-2 = Press Re-run checks in Doctor to verify the new value.
help-lru-gen-min-ttl-ms-title = Disable the MGLRU thrashing guard
help-lru-gen-min-ttl-ms-description = A non-zero min_ttl_ms lets the kernel reclaim QEMU memory even while free RAM remains, which can kill the VM.
help-lru-gen-min-ttl-ms-step-1 = Press Apply fix to set it to 0 and persist it with tmpfiles.
help-lru-gen-min-ttl-ms-step-2 = Press Re-run checks in Doctor to verify the change.
help-kvm-ignore-msrs-title = Enable kvm.ignore_msrs
help-kvm-ignore-msrs-description = With kvm.ignore_msrs off, the kernel refuses MSR accesses it does not handle, which can fail USB passthrough.
help-kvm-ignore-msrs-step-1 = Press Apply fix to write Y to /sys/module/kvm/parameters/ignore_msrs and persist options kvm ignore_msrs=Y in /etc/modprobe.d/reims-studio-kvm-ignore-msrs.conf.
help-kvm-ignore-msrs-step-2 = Press Re-run checks in Doctor to verify the change.
help-usb-title = Set up USB passthrough on the host
help-usb-description = On Linux, a udev rule lets QEMU open the host's USB devices without root. On Windows, install UsbDk or bind the device to the WinUSB driver (for example with Zadig); without one of these, QEMU cannot open the device.
help-usb-step-1 = On Linux, press Apply fix to write the udev rule and reload udev. On Windows, install UsbDk or use Zadig to bind the device to WinUSB.
help-usb-step-2 = Replug the device or log in again, then press Re-run checks.
help-raw-disks-title = Open raw disks for passthrough on Linux
help-raw-disks-description = QEMU needs read/write access to the raw disk device. On Linux that access comes from the disk group plus a udev rule; without them the device stays closed and no raw disk can be offered.
help-raw-disks-step-1 = Press Apply fix: your account is added to the disk group and the udev rule for disk devices is installed and reloaded.
help-raw-disks-step-2 = Log in again (or reboot), then press Re-run checks in Doctor.
help-bridge-prepare-title = Prepare Linux bridge networking
help-bridge-prepare-description = Bridge mode on Linux attaches the guest NIC to a kernel TAP device on a host bridge, so the host needs iproute2, /dev/net/tun and a bridge interface. Without them a bridge VM refuses to start (NAT and off still work).
help-bridge-prepare-step-1 = Press Apply fix: the empty bridge reimsbr0 is created and brought up (one elevation prompt).
help-bridge-prepare-step-2 = Then start the bridge VM: its TAP device and the chosen uplink join reimsbr0 automatically on the first start.
help-restart-title = Restart the PC
help-restart-description = Some host changes only take effect after a restart.
help-restart-step-1 = Save your work and close open programs.
help-restart-step-2 = Press Restart PC (twice to confirm), then open Reims Studio again.
guest-window-wayland-unavailable = Guest-window options cannot work in a native Wayland session: Wayland does not expose other applications' windows. Log in with X11 or XWayland to use borderless mode or aspect lock.

# --- About page ---

about-title = macOS on Windows and Linux
about-body = A portable launcher for running macOS in QEMU with OpenCore, a guest clipboard bridge and a live screen preview. No installer, no registry keys: everything lives in the folder next to the executable.
about-install-eyebrow = Installation
about-install-title = This portable folder
about-meta-paths = paths
about-kv-root = Root
about-kv-settings = Settings
about-kv-vm-state = VM state
about-kv-bridge = Bridge
about-bridge-healthy = healthy
about-bridge-unreachable = unreachable
about-bridge-not-running = not running
about-kv-suspend = Suspend
about-suspend-supported = supported by this engine
about-suspend-not-supported = not supported by this engine
about-kv-theme = Theme
about-open-folder = Open portable folder
about-copy-diagnostics = Copy diagnostics
about-export-diagnostics = Export diagnostics bundle
act-export-diagnostics-done = Diagnostics bundle saved to { $path }
act-export-diagnostics-failed = Could not export diagnostics: { $error }
act-drop-too-many = Dropped folder has too many files ({ $limit } at most)
act-drop-too-large = Dropped file is too large to send to the guest: { $path }
act-guest-files-delivered-log = Guest files delivered to { $path }
act-clipboard-files-applied-log =
    Guest clipboard files applied to the host clipboard ({ $count ->
        [one] { $count } file in { $path }
        *[other] { $count } files in { $path }
    })
act-clipboard-files-staged = Guest files saved to { $path }
act-clipboard-files-not-applied = Guest files could not be placed on the host clipboard; they will be retried (saved in { $path })
act-clipboard-text-not-applied = Guest text could not be placed on the host clipboard; it will be retried ({ $error })
act-clipboard-text-skipped = Guest text could not be placed on the host clipboard after { $attempts } attempts; skipping it so the next payload can proceed
act-clipboard-image-applied-log = Guest clipboard image applied to the host clipboard
act-clipboard-image-not-applied = Guest image could not be placed on the host clipboard
act-clipboard-image-staged = Guest image saved to { $path } (placing images on the host clipboard is unavailable here)
settings-display-eyebrow = Display & sharing
settings-display-title = Guest display and clipboard
cfg-display-title = Display and clipboard
cfg-display-lock-aspect = Lock window aspect ratio
cfg-display-lock-aspect-note = Keeps the guest window at the guest resolution's shape in whole steps; it opens at most 1080px high, so a locked 3840x2160 or 2560x1440 opens at 1920x1080; applies from the next start.
cfg-display-lock-aspect-fallback = This resolution's shape needs steps larger than the engine allows, so the lock falls back to snapping the window; the nearest shape that works is { $shape }.
cfg-resolution-shape-note = With Lock window aspect ratio on, the window opens at that shape in whole steps, at most 1080px high - a locked 3840x2160 or 2560x1440 opens at 1920x1080. With the lock off, the chosen size is used exactly.
cfg-display-count = Displays
cfg-display-count-note = Every display uses the same resolution for now; the count applies from the next start.
cfg-display-auto-res = Automatic resolution from the target display
cfg-display-auto-res-note = Sets the guest resolution from the chosen display at every start; the resolution picker stays as the fallback.
cfg-display-borderless = Borderless guest window
cfg-display-borderless-note = Hides the guest window frame while the VM is running; the frame is restored when the VM stops.
cfg-display-host-drop = Send files dragged onto the guest window to the guest
cfg-display-host-drop-note = Files dragged onto the engine window are handed to the guest as a native drag at the pointer; applies from the next start.
cfg-display-host-drop-unsupported = The installed engine does not support host drag-in — update the engine to use this.
cfg-display-ime-bridge = Windows IME bridge
cfg-display-ime-bridge-note = Sends text composed with a Windows IME (CJK, emoji, voice) straight to the guest instead of the QEMU window. Needs the guest agent; a low-level keyboard hook is installed while the VM runs.
cfg-display-ime-bridge-windows-only = Windows only.
cfg-fullscreen-hotkey = Fullscreen hotkey
cfg-fullscreen-hotkey-note = While the guest window is focused, this chord toggles fullscreen (Windows only; on Linux no global hotkey is registered yet). It never sends keys to the guest. Esc also exits fullscreen while the guest window is focused (Windows only), so a fullscreen guest on the only monitor is never a trap.
cfg-fullscreen-hotkey-invalid = That chord is invalid or reserved by Windows (a modifier is required, except for F1-F12).
cfg-fullscreen-hotkey-windows-only = The fullscreen hotkey works on Windows only.
settings-clipboard-eyebrow = Clipboard
settings-clipboard-title = Clipboard sync policy
cfg-clipboard-enabled = Clipboard sync enabled
cfg-clipboard-enabled-note = When off, no clipboard content moves between host and guest in either direction.
cfg-clipboard-direction = Direction
cfg-clipboard-direction-bidirectional = Both directions
cfg-clipboard-direction-host-to-guest = Host to guest
cfg-clipboard-direction-guest-to-host = Guest to host
cfg-clipboard-text = Sync text
cfg-clipboard-text-note = Copies plain text between the host and guest clipboards.
cfg-clipboard-files = Sync files
cfg-clipboard-files-note = Copies files between the host and guest clipboards, not only text.
cfg-clipboard-images = Sync images
cfg-clipboard-images-note = Copies PNG images between the host and guest clipboards, not only text.
settings-shared-title = Additional shared folders
settings-vm-eyebrow = Machine
settings-vm-title = VM sizing and devices
settings-vm-ram = RAM (MiB)
settings-vm-vcpus = vCPUs
settings-vm-save-sizing = Save sizing
settings-vm-disk-controller = Disk controller
cfg-disk-controller-nvme = NVMe
cfg-disk-controller-ahci = SATA (AHCI)
settings-vm-graphics = Graphics
settings-vm-graphics-reims = reims-vgpu (accelerated)
settings-vm-graphics-svga = VMware SVGA (Safe Mode)
settings-vm-graphics-lavapipe = Lavapipe (diagnostic)
settings-vm-graphics-lavapipe-note = Lavapipe is a diagnostic mode stored in vm.toml. It cannot be selected here: reims-ctl has no graphics value for it, so a started VM uses the engine's default device. Choose Reims or Safe Mode to change the saved mode.
settings-vm-resolution = Resolution
settings-vm-audio = Audio (sound devices)
settings-vm-audio-note = Two virtio sound devices: a speaker and a microphone. Applies at the next start.
settings-vm-next-start = Changes apply at the next start. The disk controller can only change while no installer is attached.
settings-shared-default = Only the default ReimsShare folder is shared.
settings-shared-readonly = read-only
act-display-saved = Display settings saved
act-display-saved-log = Display settings saved to vm.toml.
act-ime-hook-started-log = Windows IME bridge hook installed.
act-ime-hook-failed-log = Windows IME bridge hook failed: { $error }
act-ime-dispatch-dropped-log = IME bridge dropped { $count } phrase(s): the guest transport was unavailable.
act-display-not-saved = Could not save display settings: { $error }
act-display-save-failed-log = Saving display settings failed.
act-clipboard-policy-saved = Clipboard policy saved
act-clipboard-policy-saved-log = Clipboard policy saved to vm.toml.
act-clipboard-policy-not-saved = Could not save clipboard policy: { $error }
act-vm-sizing-saved = VM sizing saved — it applies at the next start.
act-vm-sizing-saved-log = VM sizing saved to vm.toml.
act-vm-sizing-not-saved = Could not save VM sizing: { $error }
act-vm-disk-bus-saved = Disk controller saved — it applies at the next start.
act-vm-disk-bus-saved-log = Disk controller saved to vm.toml.
act-vm-disk-bus-not-saved = Could not save the disk controller: { $error }
act-vm-disk-bus-installer = Eject the installer before changing the disk controller.
act-vm-graphics-saved = Graphics mode saved — it applies at the next start.
act-vm-graphics-saved-log = Graphics mode saved to vm.toml.
act-vm-graphics-not-saved = Could not save the graphics mode: { $error }
act-vm-audio-saved = Audio setting saved — it applies at the next start.
act-vm-audio-saved-log = Audio setting saved to vm.toml.
act-vm-audio-not-saved = Could not save the audio setting: { $error }
act-vm-resolution-saved = Resolution saved — it applies at the next start.
act-vm-resolution-saved-log = Resolution saved to vm.toml.
act-vm-resolution-not-saved = Could not save the resolution: { $error }
act-applies-next-start = Applies at the next VM start
act-importing-disk = Importing existing disk…
act-importing-disk-desc = Converting the disk to qcow2 in the VM folder.
act-cancelling-import = Cancelling the disk import…
act-disk-import-failed = Disk import could not finish
act-disk-import-failed-status = Disk import failed: { $error }
act-disk-import-failed-log = Disk import failed: { $error }
act-bridge-agent-prepare-failed-log = Could not refresh the guest agent files: { $error }
act-bridge-folders-log = Could not update the shared-folders manifest for the guest agent: { $error }
about-no-engine = No engine selected
about-diagnostics =
    Reims Studio { $version }
    host: { $host } ({ $arch })
    portable root: { $root }
    engine: { $engine }
    VM: { $vm }
    RAM: { $ram } MiB · vCPUs: { $vcpus }
    suspend capable: { $suspend }
about-hl-eyebrow = What you can do
about-hl-title = Highlights
about-meta-features = features
about-hl-lifecycle = VM lifecycle
about-hl-lifecycle-desc = Start, stop, suspend and resume through the bundled reims-ctl; the launcher never builds its own QEMU command.
about-hl-snapshots = Snapshots
about-hl-snapshots-desc = Internal disk restore points with a dated table, restore confirmation, and in-place QCOW2 compaction.
about-hl-guest-tools = Guest tools
about-hl-guest-tools-desc = Bidirectional clipboard sync and a WebDAV shared folder mounted in macOS at ~/ReimsShare; drop files onto this window to send them.
about-hl-diagnostics = Diagnostics
about-hl-diagnostics-desc = Live QMP screen preview, host checks with guided fixes, and copyable diagnostics for bug reports.
about-hl-portable = Portable
about-hl-portable-desc = No installer and no registry keys: engines, VMs, settings and caches live in this folder and move with it.
about-docs-eyebrow = Documentation
about-docs-title = Guides in this repository
about-meta-docs = docs
about-docs-body = Quick start, architecture, engine builds and troubleshooting — the same pages the other screens link to, in one place.
about-doc-quick-start = Quick start
about-doc-architecture = Architecture
about-doc-engine-builds = Engine builds
about-doc-troubleshooting = Troubleshooting
about-doc-ui-style = UI style
about-doc-changelog = Changelog
about-project-eyebrow = Project
about-project-title = Links and support
about-project-body = Source, release notes and the issue tracker live on GitHub.
about-repository = Repository
about-releases = Releases
about-report-issue = Report an issue
about-credits-eyebrow = Credits
about-credits-title = Built on open source
about-meta-upstream = upstream
about-credits-body = iced and shadcn-iced for the interface, QEMU for the emulator, OpenCore for the boot loader, and the reims-vgpu fork for the virtual GPU.
about-credits-body2 = Engines are built by this repository's CI from steelbrain/reims-vgpu (guest drivers and GPU) and steelbrain/qemu-reims-vgpu (the patched QEMU). The launcher itself never compiles an engine.
about-credit-vgpu = reims-vgpu (drivers)
about-credit-qemu = qemu-reims-vgpu (QEMU fork)
about-credit-pins = Engine pins & build doc
about-trademark = macOS is a trademark of Apple Inc. Reims Studio ships no Apple software.

# --- Engine page ---

ep-summary-title = Active build & provenance
ep-summary-meta = whose build is this?
ep-kv-active = Active for the VM
ep-kv-installed-here = Installed here
ep-kv-catalog = Catalog
ep-no-engine = no engine installed yet
ep-src-remote = GitHub release (fresh)
ep-src-cached = local cache (offline copy)
ep-src-empty = not downloaded yet
ep-summary-body = An engine is a CI-built bundle: the reims-vgpu guest drivers and virtual GPU (steelbrain/reims-vgpu) plus the patched QEMU (steelbrain/qemu-reims-vgpu). This launcher never compiles an engine; it downloads, verifies and selects one.
ep-build-docs = Build documentation
ep-builds-title = Published builds
ep-badge-active = Active
ep-badge-newer = Newer available
ep-row-meta = { $size } · macOS { $range }
ep-undated = undated
ep-none-title = No build selected
ep-detail-empty-title = Nothing to show yet
ep-detail-empty-hint = Refresh the catalog from GitHub, then pick a build on the left.
ep-active-vm = Active for the VM
ep-not-installed = Not installed
ep-ready = Ready to use
ep-use-for-vm = Use for the VM
ep-detail-title = Selected build
ep-detail-meta = Details and release notes
ep-provenance = Provenance — pinned upstream revisions this bundle was built from:
ep-kv-archive = Archive
ep-kv-qemu-fork = QEMU fork
ep-release-page = Release page

# --- Settings: remaining cards ---

set-engine-title = Active build
set-engine-meta = Browse and install on the Engine page
set-engine-none-line = No engine selected yet.
set-ready-vm = Ready for the VM
set-manage-engines = Manage engines
set-checks-meta = Runs automatically on every launch
set-no-report = No report yet.
set-probes-busy = Host probes run in the background; the window stays usable.
set-probes-pending = Host probes run in the background and report here when they finish.
set-last-run = Last run: { $when }
ago-not-run = not run yet
set-checking = Checking…
set-run-checks = Run host checks
set-blockers-note = Blockers are always enforced; warnings are advisory.
set-tuning-eyebrow = Host tuning
set-tuning-title = Optional system changes
set-tuning-meta = Elevation required
set-no-tweaks = No host tweaks were proposed by the last check.
set-fix-all = Fix all possible
set-fix-all-note = Applies each quick fix in turn; your OS asks for administrator rights per step.
set-applied = Applied
set-needs-attention = Needs attention
set-apply-elevation = Apply with elevation
set-ports-eyebrow = Advanced
set-ports-title = Ports and GPU
set-bridge-port = Bridge port
set-qmp-port = QMP port
set-vulkan-gpu = Vulkan GPU
set-gpu-placeholder = 10de:2204 (blank = host default)
set-ports-note = Change ports only when another program already owns the default.
settings-keymap-eyebrow = Guest input
settings-keymap-title = Keyboard shortcuts
settings-keymap-preset = Preset
settings-keymap-preset-raw = Raw
settings-keymap-preset-mac = macOS shortcuts
settings-keymap-preset-custom = Custom
settings-keymap-ctrl = Control
settings-keymap-alt = Alt / Option
settings-keymap-super = Windows / Super key
settings-keymap-shift = Shift
settings-keymap-target-ctrl = Ctrl
settings-keymap-target-alt = Option (Alt)
settings-keymap-target-meta = ⌘ Cmd
settings-keymap-target-none = Ignore
settings-keymap-preview = { $from } → { $to } in the guest
settings-keymap-note = Exact bindings run first, then the modifier rows above. Applies to the CLI key command only — guest setup typing and the QEMU window are unaffected.
settings-keymap-target-shift = Shift
settings-keymap-bindings-vm = Custom bindings — this VM
settings-keymap-bindings-empty-vm = No bindings for this VM yet — add one below.
settings-keymap-binding-host = Host chord
settings-keymap-binding-guest = Guest chord
settings-keymap-binding-add = Add rule
settings-keymap-binding-delete = Delete rule
settings-keymap-binding-error = This chord can't be sent as-is — fix it or delete the row.
settings-keymap-chip-alt-space = Alt+Space → Cmd+Space
settings-keymap-chip-alt-tab = Alt+Tab → Cmd+Tab
set-save-settings = Save settings
set-render-command = Render QEMU command
set-maint-eyebrow = Maintenance
set-maint-title = Setup and folders
set-maint-meta = Rarely needed
set-maint-body = Rerunning setup walks through the wizard again without deleting the VM.
set-rerun-setup = Rerun setup
set-create-arm = Create arm64 VM

# --- Actions: shell / tray / settings form ---

act-setup-incomplete = Setup is not complete yet: the VM must start successfully.
act-setup-complete = Setup complete. You can now use the dashboard.
act-setup-skipped = Setup skipped — existing VMs opened on the dashboard
act-setup-flag-written = setup_done.flag not written: { $error }
act-setup-complete-log = setup complete
act-setup-flag-removed = setup_done.flag not removed: { $error }
act-opened-doc = Opened documentation: { $url }
act-browser-failed = Browser could not start: { $error }
act-copied = Copied to the clipboard.
act-opened-path = Opened { $path }
act-could-not-open = Could not open { $path }: { $error }
act-log-paused = log paused
act-log-resumed = log resumed
act-cancelling-update = Cancelling the update download...
act-window-minimized-log = window close requested; minimized to the system tray instead of exiting
act-tray-hidden-log = window close requested; hidden to the system tray instead of exiting
act-tray-hide-failed-log = true hide unavailable; minimized to the system tray instead of exiting
act-tray-start-hidden-unavailable-log = started with --background but no tray icon is available; the window stays visible
act-tray-hide-on = Closing the window will hide it to the tray (or minimize it where hiding is unavailable).
act-tray-hide-off = Closing the window will quit the launcher.
act-tray-screenshot-copied = Screenshot copied to the clipboard.
act-tray-screenshot-failed = Screenshot failed: { $error }
act-tray-autostart-on = Reims Studio will launch hidden at login.
act-tray-autostart-off = Reims Studio will no longer launch at login.
act-tray-autostart-vm-on = The VM will start when the app launches.
act-tray-autostart-vm-off = The VM will no longer start automatically at launch.
act-tray-autostart-failed = Autostart entry could not be written: { $error }
act-settings-tray-unavailable-hint = No tray host detected on this desktop; the window will minimize to the taskbar instead of hiding to the tray (a StatusNotifier host, e.g. a panel tray plugin or GNOME AppIndicator extension, provides the tray icon).
act-settings-tray-unavailable-hint-generic = No tray icon is available on this system; the window will minimize to the taskbar instead of hiding to the tray.
act-tray-not-saved = Tray setting not saved: { $error }
act-creating-vm = Creating VM
act-writing-vm = Writing { $name } and its OpenCore image
act-vm-not-created = VM not created
act-forward-saved = Forward saved — it applies at the next start.
act-forwards-saved-log = VM forwards saved
act-forward-not-saved = Forward not saved: { $error }
act-forwards-save-failed-log = saving forwards failed: { $error }
act-keymap-saved = Keymap saved — CLI key chords use it from the next command.
act-keymap-saved-log = VM keymap saved
act-keymap-not-saved = Keymap not saved: { $error }
act-keymap-save-failed-log = saving the VM keymap failed: { $error }
act-forward-exists = That forward is already there.
act-remove-forward-log = removed forward { $hostfwd }
act-forward-ports-invalid = A forward's ports are numbers from 1 to 65535.
act-settings-saved-status = Settings saved to settings.toml.
act-settings-saved-log = settings saved
act-settings-saved-title = Settings saved
act-settings-not-saved-status = Settings not saved: { $error }
act-settings-not-saved-title = Settings not saved

# --- Actions: Doctor ---

act-doctor-fresh = Host checks are fresh; no need to re-run.
act-applying-fix = Applying { $title }...
act-fix-queue-restart-left = All quick fixes are applied; restart-required changes stay manual.
act-no-quick-fixes = No quick fixes are pending.
act-fix-applied-status = { $label } applied. { $output }
act-done-word = Done.
act-fix-applied-log = host fix applied: { $label }
act-restart-required-log = a restart is required for the new setting
act-fix-rerunning = Fix applied. Re-running host checks...
act-no-restart-pending = No restart is pending.
act-restart-confirm = Click Restart PC again to confirm the restart.
act-restart-requested = Restart requested. The PC will reboot.
act-all-quick-applied = All quick fixes applied.
act-applying-fix-elevation = Applying { $title } — your OS will ask for administrator rights.
act-checking-title = Checking this PC
act-checking-desc = Probing the host, GPU and installed tools
act-doctor-done-log = Pre-Flight checks completed with host probes
act-doctor-complete = Host checks complete. Review the results below.
act-doctor-new-first =
    { $count ->
        [one] 1 new finding: { $cause }
       *[other] { $count } new findings. First: { $cause }
    }
act-no-autofix-virtualization = Enable VT-x or AMD-V in the PC's firmware (BIOS/UEFI) setup, save and restart. This cannot be changed from the launcher.
act-no-autofix-vulkan = Install your GPU driver's Vulkan runtime (or the Vulkan SDK tools for diagnostics). A GPU is required for the guest's window.
act-no-autofix-generic = This finding has no automatic fix; follow its description.
act-guest-network-not-restored = guest network not restored: { $error }

# --- Actions: catalog & install ---

act-catalog-downloading = Downloading the engine catalog from GitHub...
act-refreshing-engines = Refreshing engines
act-downloading-index = Downloading the release index
act-catalog-refreshed-log = catalog refreshed in background: { $count } build(s)
act-catalog-refresh-failed-log = background catalog refresh failed (keeping cache): { $error }
act-engine-selected = Selected engine { $id }
act-engine-selected-log = selected engine { $id }
act-stop-vm-engine = Stop the VM before changing its engine build.
act-select-engine-first = Select an engine first.
act-no-vm-to-update = No VM to update: { $error }
act-vm-now-uses = VM now uses { $id }
act-vm-reprovisioned-log = VM reprovisioned with { $id }
act-channel-cached = Engine channel: { $channel } (local cache)
act-select-engine-url = Select an engine before copying its URL.
act-opened-release = Opened release page: { $url }
act-no-release-url = This engine has no release page URL.
act-catalog-loaded =
    { $count ->
        [one] Loaded 1 engine build from GitHub release.
       *[other] Loaded { $count } engine builds from GitHub release.
    }
act-catalog-log = catalog: { $count } build(s)
act-offline-cached = Offline — showing cached catalog. { $error }
act-catalog-unavailable = Catalog unavailable: { $error }
act-catalog-refresh-failed = catalog refresh failed: { $error }
act-select-engine-install = Select an engine before installing it.
act-downloading-engine = Downloading { $id }...
act-installing-engine = Installing engine
act-downloading = Downloading { $id }
act-remove-installer-failed = Could not remove the old installer: { $error }
act-vm-registered-starting = VM registered in reims-ctl; starting it...
act-starting-vm = Starting VM
act-restarting-vm = Restarting VM
act-deleting-vm = Deleting VM
act-registering-launching = Registering and launching QEMU
act-installer-failed-status = Installer failed: { $error }
act-installer-failed = Installer failed
act-installer-prep-failed-log = installer preparation failed: { $error }
act-cancelling-download = Cancelling the download...
act-engine-installed-status = Engine downloaded, verified and installed.
act-engine-installed-log = engine installed
act-engine-install-failed = Engine install failed: { $error }
act-engine-install-failed-log = engine install failed: { $error }
act-engine-installed-title = Engine installed
act-engine-install-failed-title = Engine install failed
act-downloading-installer = Downloading the macOS { $version } installer...
act-preparing-installer = Preparing macOS installer
act-starting-download = Starting download...

# --- Actions: VM lifecycle ---

act-vm-saved-log = VM { $name } saved: { $ram } MiB, { $vcpus } vCPUs
act-host-settings-applied-log = host OpenCore settings applied automatically
act-host-settings-failed-log = host OpenCore settings failed: { $error }
act-vm-created-title = VM created
act-vm-created-desc = { $name } · { $ram } MiB, { $vcpus } vCPUs
act-vm-not-created-status = VM not created: { $error }
act-eject-suspended-first = Resume or discard the suspend state before ejecting the installer.
act-installer-ejected = Installer ejected for the next VM start.
act-installer-ejected-log = installer ejected from the VM
act-eject-failed = Could not eject installer: { $error }
act-command-rendered = QEMU command rendered; see logs.
act-command-failed = Command failed: { $error }
act-vm-started-title = VM started
act-qemu-running-installer = QEMU is running with the macOS installer attached.
act-vm-resumed-msg = VM resumed from its saved state
act-vm-did-not-start-status = VM did not start: { $error }
act-vm-did-not-start = VM did not start
act-snap-list-failed-log = snapshot list failed: { $error }
act-suspended-status = VM suspended · { $size } saved
act-suspend-failed = Suspend failed: { $error }
act-resume-failed = Resume failed: { $error }
act-compacted-status = Disk compacted: { $reclaimed } reclaimed ({ $before } -> { $after })
act-compaction-failed = Disk compaction failed: { $error }
act-snap-failed = Snapshot { $verb } failed: { $error }
act-snap-verb-create = created
act-snap-verb-restore = restored
act-snap-verb-delete = deleted
act-snap-working-create = Creating snapshot
act-snap-working-restore = Restoring snapshot
act-snap-working-delete = Deleting snapshot
snap-op-create = snapshot { $tag } created
snap-op-restore = snapshot { $tag } restored
snap-op-delete = snapshot { $tag } deleted
act-snap-name-required = snapshot name is required
act-snap-name-too-long = snapshot name must be 64 characters or fewer
act-snap-name-invalid = snapshot name contains invalid characters
act-arm-created = arm64 VM created; see logs for its status.
ctl-label-stop = VM stop
ctl-label-status = VM status
ctl-label-arm = arm64 VM
ctl-label-force-stop = VM force-stop
ctl-success-stop = VM stopped
ctl-success-status = VM status
ctl-success-arm = arm64 VM
ctl-success-force-stop = VM force-stopped
act-ctl-reply = { $label }: { $reply }
act-ctl-failed = { $label } failed: { $error }
act-arm-needs-host = arm64 VMs need an arm64 Mac or a Linux host.
act-install-engine-first = Install an engine first.
act-no-arm-ctl = This engine bundle has no reims-ctl for arm64 VMs.
act-creating-arm = Creating the arm64 VM with reims-ctl...
act-qemu-not-found = QEMU process not found yet; host tuning skipped
act-host-tuning-failed-log = host tuning failed: { $error }
act-screen-blank-log = screen dump was blank; the last preview frame is kept
act-flag-cleared-log = ui_booting.flag cleared after 3s
act-flag-not-cleared-log = ui_booting.flag not cleared: { $error }
act-qemu-stopped-unexpectedly = QEMU stopped unexpectedly; the preview keeps the last frame.
act-qemu-gone-log = QEMU process is gone; the VM is no longer running
act-vm-adopted-log = Adopted the already-running VM

# --- Actions: snapshots / suspend ---

act-no-engine-snapshots = No engine selected for snapshots.
act-resume-first-snapshots = Resume or discard the suspend state before changing snapshots.
act-stop-vm-snapshots = Stop the VM before changing snapshots.
act-stop-vm-delete = Stop the VM before deleting it.
act-resume-first-restart = Resume or discard the suspend state before restarting.
act-vm-deleted-log = VM deleted
act-delete-vm-failed = Could not delete VM: { $error }
act-suspend-unsupported = This engine build cannot suspend the guest: it does not advertise the vm-suspend capability.
act-suspend-space = Not enough free space to suspend: need about { $need } free, only { $free } available.
act-suspending-vm = Suspending VM
act-saving-guest-state = Saving guest state to disk
act-no-engine-resume = No engine selected to resume the VM.
act-resuming-vm = Resuming VM
act-restoring-state = Restoring saved guest state
act-suspend-discarded = Suspend state discarded.
act-suspend-discarded-log = suspend state discarded
act-discard-failed = Could not discard suspend state: { $error }
act-discard-failed-log = discard suspend failed: { $error }
act-resume-first-compact = Resume or discard the suspend state before compacting the disk.
act-stop-vm-compact = Stop the VM before compacting its disk.
act-no-engine-compact = No engine selected for disk compaction.
act-compacting-disk = Compacting disk
act-compacting-desc = Rebuilding disk.qcow2 without deleted blocks
act-resume-first-resize = Resume or discard the suspend state before resizing the disk.
act-stop-vm-resize = Stop the VM before resizing its disk.
act-no-engine-resize = No engine selected for disk resizing.
act-resizing-disk = Resizing disk
act-resized-status = Disk resized: { $before } -> { $after }
act-resize-expanded-marked = Guest APFS expansion marked done.

# --- Actions: bridge ---

act-bridge-stopped-log = guest bridge service stopped
act-bridge-failed-status = Guest bridge failed: { $error }
act-bridge-failed-log = guest bridge failed: { $error }
act-clipboard-pushed-log = host clipboard pushed to the guest
act-clipboard-push-failed-log = clipboard push failed: { $error }
act-paste-failed-log = guest paste failed: { $error }
act-guest-frontmost-log = guest frontmost app: { $app }
act-clipboard-applied-log = applied { $count } clipboard bytes from the guest
act-guest-agent-reinstall-copied = Guest-agent installer copied to the clipboard. In the guest: focus Terminal, paste (Cmd+V), press Enter — and click Allow on any macOS permission prompts.
act-guest-agent-reinstall-failed = Could not prepare the guest agent files for reinstall: { $error }
act-guest-agent-reinstall-no-port = Bridge port is invalid — set a numeric bridge port in Settings, then try the reinstall again.
act-drop-copy-failed = Could not copy the dropped file: { $error }
act-drop-copy-failed-log = drop copy failed: { $error }
act-drop-stage-partial =
    { $count ->
        [one] 1 dropped file was not delivered
       *[other] { $count } dropped files were not delivered
    }
act-bridge-port-invalid-log = guest bridge not started: bridge port is invalid
act-bridge-port-agent-stale = Guest agent still uses port { $old } until guest tools are reinstalled
act-bridge-started-log = guest bridge service started in the launcher process
act-files-copied =
    { $count ->
        [one] 1 file copied to ReimsShare/incoming
       *[other] { $count } files copied to ReimsShare/incoming
    }
act-drop-gone = { $path } no longer exists
act-drop-create-folder = cannot create the incoming folder: { $error }
act-drop-read = cannot read { $path }: { $error }
act-drop-create = cannot create { $path }: { $error }
act-drop-list = cannot list { $path }: { $error }
act-drop-list-folder = cannot list the dropped folder: { $error }
act-drop-copy = cannot copy { $path }: { $error }
act-frontmost-vm-off = Start the VM first — the files go to the running guest.
act-frontmost-agent-off = The guest agent has not connected yet — run the one-time setup in Guest tools.
act-frontmost-clipboard-off = Clipboard file sync is off for this VM — enable files in the clipboard policy first.
act-frontmost-no-files = No files in the incoming folder yet — put files there or use the picker.
act-frontmost-sending = Sending files to the guest clipboard…
act-frontmost-sent =
    { $count ->
        [one] Sent 1 file to the guest clipboard
       *[other] Sent { $count } files to the guest clipboard
    }
act-frontmost-clip-write-failed = Could not put the files on this PC's clipboard: { $error }
act-frontmost-paste-failed = Could not press Cmd+V in the guest: { $error }
act-frontmost-paste-timeout = The files never reached the guest clipboard — check clipboard sync, then paste with Cmd+V in the guest yourself.
act-frontmost-not-syncable = None of these files fits the guest clipboard size limits — send smaller files instead.
act-frontmost-pick-unavailable = No file picker is available on this system — copy the files into the incoming folder instead.

# --- Actions: self-update ---

act-update-dismissed-log = update v{ $version } was dismissed; staying quiet
act-update-available-log = update available: v{ $version }
act-update-check-none-log = update check: no newer release for this system
act-update-check-failed-log = update check failed: { $error }
act-downloading-update-log = downloading update v{ $version }
act-update-downloaded-log = update v{ $version } downloaded and verified: { $path }
act-update-no-candidate = update download finished without a candidate
act-update-downloaded-status = Update downloaded and verified.
act-update-cancelled-log = update download cancelled
act-update-download-failed-log = update download failed: { $error }
act-update-download-failed-status = Update download failed: { $error }
act-update-staged-log = update staged ({ $script }); restarting to install
act-update-install-failed-status = Update install failed: { $error }
act-update-install-failed-log = update install failed: { $error }
act-autoupdate-on = Automatic update checks on.
act-autoupdate-off = Automatic update checks off.
act-autoupdate-not-saved = Update-check setting not saved: { $error }
act-update-channel = Launcher update channel: { $channel }.
act-update-ready-discarded-log = ready update v{ $version } was discarded after the channel switch
act-engine-update-available-log = engine update available: { $new } (using { $current })
act-engine-update-skipped-incompatible-log = engine update { $id } skipped: incompatible with this launcher version
act-engine-incompatible = Engine is incompatible with this launcher: { $error }
act-engine-update-check-failed-log = engine catalog check failed: { $error }
act-engine-autoupdate-not-saved = Engine-update subscription not saved: { $error }
act-engine-channel-subscribed = Engine updates from { $channel } on.
act-engine-channel-unsubscribed = Engine updates from { $channel } off.

# --- Boot ---

boot-settings-recreated-failed = settings.toml could not be recreated: { $error }
boot-settings-invalid-backup = settings.toml was invalid; backup kept at { $path }
boot-folder-unavailable = portable folder unavailable: { $error }
boot-settings-not-written = settings.toml not written: { $error }
act-boot-started-log = Reims Studio started on { $backend }
act-boot-channel-log = engine channel: { $channel }
act-boot-settings-present-log = default settings.toml is present
act-boot-catalog-count-log = { $count } engine build(s) available locally
act-boot-catalog-unavailable-log = local catalog unavailable: { $error }
act-boot-catalog-loaded = Local engine catalog loaded.
act-boot-no-catalog = No local catalog yet. Choose an engine to download it.
act-boot-language-log = language: { $tag } (system: { $system })
act-boot-pipe-unavailable-log = single-instance pipe unavailable: handoff channel not bound (commands still run direct)
act-boot-tray-watcher-absent-log = No system tray host found (StatusNotifierWatcher absent): the tray icon stays hidden until one appears (e.g. GNOME AppIndicator extension). Closing the window will minimize to the taskbar instead of hiding to the tray.
act-boot-tray-unverified-log = System tray host could not be verified at startup; retrying in the background.
act-boot-tray-ready-log = System tray host appeared; tray icon is now available.

# --- Progress detail ---

act-progress-downloaded = { $done } downloaded
act-progress-line = { $pct }% · { $done } / { $total }

# --- Installer worker errors ---

inst-no-engine = no engine selected for the installer
inst-cannot-run-util = cannot run reims-util: { $error }
inst-cannot-read-progress = cannot read reims-util progress
inst-cannot-read-output = cannot read reims-util output: { $error }
inst-cannot-wait = cannot wait for reims-util: { $error }
inst-exited = reims-util exited with { $status }
inst-no-image = reims-util produced no installer image
inst-no-binary = engine bundle has no reims-util binary
inst-image-not-found = installer image not found: { $path }
inst-convert-cannot = cannot convert the installer: { $error }
inst-convert-failed = installer conversion failed: { $error }
act-vm-start-task-failed = VM start task failed: { $error }
vm-invalid-ram = invalid RAM: { $error }
vm-invalid-disk-size = invalid disk size: { $error }
vm-invalid-vcpus = invalid vCPU count: { $error }
vm-resolution-format = resolution must be WIDTHxHEIGHT
vm-invalid-width = invalid width
vm-invalid-height = invalid height
vm-no-engine-selected = no installed engine selected

# --- Sync worker errors (vm/disk/snapshot/bridge) ---

disk-only-qcow2 = only qcow2 disks can be compacted (found { $format })
disk-unknown-format = unknown format
disk-overlay = cannot compact a linked overlay disk; compact the base VM instead
disk-snapshots-first =
    { $count ->
        [one] delete the { $count } snapshot first; compaction would discard it
       *[other] delete the { $count } snapshots first; compaction would discard them
    }
disk-space = not enough free space to compact safely: need about { $need } free, only { $free } available
disk-img-run = cannot run qemu-img: { $error }
disk-img-info = qemu-img info failed: { $error }
disk-convert-run = cannot run qemu-img convert: { $error }
disk-convert-no-pipe = qemu-img convert gave no stdout pipe
disk-convert-output = qemu-img convert output failed: { $error }
disk-convert-wait = qemu-img convert failed: { $error }
disk-convert-failed = qemu-img convert (compact) failed: { $detail }
disk-check-run = cannot run qemu-img check: { $error }
disk-check-failed = compacted image failed its integrity check: { $detail }
disk-aside = cannot set the original disk aside: { $error }
disk-install = cannot install the compacted disk: { $error }
disk-resize-only-qcow2 = only qcow2 disks can be resized (found { $format })
disk-resize-overlay = cannot resize a linked overlay disk; resize the base VM disk instead
disk-resize-shrink = new size { $new } must be larger than the current size { $current }
disk-resize-too-large = new size exceeds the maximum of 16 TiB
disk-resize-invalid = invalid disk size "{ $value }": expected e.g. 256G or +64G
disk-resize-zero = disk size is reported as zero; cannot resize
disk-resize-run = cannot run qemu-img resize: { $error }
disk-resize-failed = qemu-img resize failed: { $detail }
disk-resize-verify = resized disk size mismatch: expected { $expected }, found { $actual }
disk-import-format = only vmdk, raw or qcow2 disks can be imported (found { $format })
disk-import-raw-device = a raw device cannot be imported; give a disk image file instead
disk-import-backing = cannot import a linked overlay disk; import the base disk instead
disk-import-snapshots = delete the disk's internal snapshots before importing; the import copies only the current state
disk-import-source-is-destination = that is this VM's own disk (or a file inside its folder); choose a disk image elsewhere
disk-import-donor-running = that disk belongs to a running VM; stop it first or choose another disk
disk-import-destination-exists = the VM already has a disk.qcow2; importing would overwrite it
disk-import-missing = source disk not found: { $path }
disk-import-convert-failed = disk import failed: { $detail }
disk-import-check-failed = imported disk failed its integrity check: { $detail }
disk-import-verify = imported disk size mismatch: expected { $expected }, found { $actual }
disk-import-install = cannot install the imported disk: { $error }
disk-import-cancelled = disk import cancelled
img-no-binary = engine bundle has no qemu-img binary
img-no-disk = the VM has no disk.qcow2
vm-start-incoming = start incoming VM failed: { $error }
vm-restore-args = restore VM start arguments failed: { $error }
vm-kexts-list = cannot list guest kexts: { $error }
vm-util-opencore-failed = reims-util opencore failed: { $detail }
vm-firmware-missing = engine bundle is missing firmware/{ $name }
vm-disk-create-run = cannot create system disk: { $error }
vm-disk-create-failed = cannot create system disk: { $detail }
clip-write-failed = bridge clipboard write failed: { $error }
clip-read-failed = bridge clipboard read failed: { $error }
clip-body-failed = bridge clipboard body failed: { $error }
clip-network-read-failed = bridge network read failed: { $error }
clip-network-body-failed = bridge network body failed: { $error }
snap-op-failed = qemu-img snapshot { $flag } failed: { $detail }
# VM settings fields: clipboard limits, shared folders, target
# display, verbose boot, MAC address and USB passthrough.
settings-clipboard-limit-text = Maximum text size (MiB)
settings-clipboard-limit-image = Maximum image size (MiB)
settings-clipboard-limit-files = Maximum files size (MiB)
settings-clipboard-limits-save = Save size limits
settings-clipboard-limits-max = Caps are validated against the stored policy ranges on save (text up to { $text } MiB, images up to { $image } MiB, files up to { $files } MiB) and apply right away.
vm-invalid-clipboard-limit = invalid clipboard size limit: { $error }
vm-invalid-clipboard-limit-overflow = clipboard size limit is too large
settings-shared-id = Folder id
settings-shared-path = Path inside the portable folder
settings-shared-writable = Writable for the guest
settings-shared-add = Add folder
settings-shared-note = Paths are relative to the portable folder and must stay inside it. Changes apply at the next start.
act-vm-shared-saved = Shared folders saved — they apply at the next start.
act-vm-shared-saved-log = Shared folders saved to vm.toml.
act-vm-shared-not-saved = Could not save shared folders: { $error }
settings-display-target = Target display (optional)
settings-display-target-placeholder = Primary display
settings-display-target-save = Save target display
settings-display-target-note = Empty follows the primary display; used with automatic resolution at the next start.
settings-vm-verbose = Verbose boot
settings-vm-verbose-note = Adds -v to the guest boot so early boot messages are visible. Applies at the next start.
act-vm-verbose-saved = Verbose boot setting saved — it applies at the next start.
act-vm-verbose-saved-log = Verbose boot setting saved to vm.toml.
act-vm-verbose-not-saved = Could not save the verbose boot setting: { $error }
settings-vm-mac = MAC address
settings-vm-mac-note = Six hex byte pairs, for example 52:54:00:11:22:33. Applies at the next start.
settings-vm-save-mac = Save MAC address
act-vm-mac-saved = MAC address saved — it applies at the next start.
act-vm-mac-saved-log = MAC address saved to vm.toml.
act-vm-mac-not-saved = Could not save the MAC address: { $error }
settings-vm-usb-title = USB devices (passthrough)
settings-vm-usb-none = No USB devices are passed through.
settings-vm-usb-device = USB device (VID:PID)
settings-vm-usb-add = Add device
settings-vm-usb-note = Vendor and product ids as four hex digits each, for example 1234:5678. Applies at the next start. On Linux, QEMU needs a udev rule to open the device without root; on Windows, install UsbDk or bind the device to WinUSB (for example with Zadig), otherwise QEMU cannot open it.
act-vm-usb-saved = USB devices saved — they apply at the next start.
act-vm-usb-saved-log = USB devices saved to vm.toml.
act-vm-usb-not-saved = Could not save USB devices: { $error }
cfg-disk-extended-l2 = Extended L2 entries
cfg-disk-extended-l2-tip = Faster lookups on large disks; applies when the system disk is created or compacted.
dash-snap-extended-l2 = Enable extended L2 on compact
dash-snap-extended-l2-note = Rewrites the disk with extended L2 entries when compacting.
dash-raw-hint = This VM boots from a raw host disk: snapshots, compaction and resize are unavailable for it.
settings-vm-disk-cache = Disk cache
cfg-disk-cache-default = Default
cfg-disk-cache-writeback = Writeback
cfg-disk-cache-none = None
cfg-disk-cache-unsafe = Unsafe
cfg-disk-cache-note = The cache mode of the system disk. Unsafe skips host-side flushing and can corrupt the guest filesystem if the host loses power; it asks for confirmation. Cached modes may need an engine that supports them.
settings-vm-disk-cache-windows = On Windows with the current engines only Default works — the other cache modes need an engine with win32-native-aio support.
act-vm-disk-cache-saved = Disk cache saved — it applies at the next start.
act-vm-disk-cache-saved-log = Disk cache saved to vm.toml.
act-vm-disk-cache-not-saved = Could not save the disk cache: { $error }
act-vm-disk-cache-unsafe-warn = Unsafe disk cache needs confirmation: host crashes can corrupt the guest filesystem.
dash-disk-cache-unsafe-title = Use the unsafe disk cache?
dash-disk-cache-unsafe-desc = Unsafe caching skips every host-side flush. If this host loses power, the guest filesystem can be corrupted. Use it only when you accept that risk.
dash-disk-cache-unsafe-action = Use unsafe cache
cfg-raw-disk-toggle = Raw disk passthrough
cfg-raw-disk-tip = Boot this VM from a whole host disk or an unmounted partition (for example a Boot Camp APFS volume) instead of importing an image file. The host disk is used in place.
cfg-raw-disk-path = Raw device path
cfg-raw-disk-path-placeholder = <path>/to/device
cfg-raw-disk-probe = Probe raw disks
cfg-raw-disk-select = Available raw disks
cfg-raw-disk-note = System and portable disks, mounted volumes and EFI/MSR/WinRE partitions are never offered. The device path can also be typed by hand.
act-raw-disks-found = Found { $count } raw disk candidate(s).
act-raw-disks-probe-failed = Raw disk probe failed: { $error }
act-raw-disks-probe-failed-log = Raw disk probe failed: { $error }
disk-raw-unsupported = Raw host disks keep no qcow2 image: snapshots, compaction and resize do not apply.
act-compacted-l2-log = Extended L2 entries are enabled on the compacted disk.

# --- Automatic installation (recovery-only) ---
cfg-autoinstall = Install macOS automatically in Recovery
cfg-autoinstall-tip = Reims Studio boots Recovery, erases the disk and starts the installer from the offline terminal, then hands over at Setup Assistant for you to finish by hand.
cfg-autoinstall-sla = I confirm Apple's software license terms for the automatic installation
cfg-autoinstall-sla-tip = Required: the unattended install accepts Apple's license terms on your behalf to run the installer.
cfg-autoinstall-lang = Guest language (Recovery)
cfg-autoinstall-lang-tip = Language tag picked in Recovery (default en-US). Typing into the guest always uses the US keyboard layout, so a non-English install script may mistype.
cfg-provision = Create the guest account offline
cfg-provision-tip = Reims Studio generates a one-boot provisioning image that creates the guest account during installation, then wipes it. The password is never stored.
cfg-provision-note = The account is created offline before Setup Assistant; you pick its name and password here.
cfg-provision-full-name = Full name
cfg-provision-full-name-placeholder = e.g. Alex Smith
cfg-provision-account = Account name
cfg-provision-account-placeholder = e.g. alex (lowercase)
cfg-provision-password = Password
cfg-provision-password-placeholder = Guest password (at least 4 characters)
cfg-provision-appearance = Appearance
cfg-provision-appearance-auto = Auto
cfg-provision-appearance-light = Light
cfg-provision-appearance-dark = Dark
cfg-provision-appearance-tip = The appearance the provision script applies when the account is created.
cfg-provision-sla = I confirm Apple's software license terms for offline account creation
cfg-provision-sla-tip = Required: offline provisioning creates the account under Apple's license terms accepted here.
dash-autoinstall-eyebrow = Automatic installation
dash-autoinstall-title = Automatic installation (Recovery)
dash-autoinstall-not-configured = Automatic installation is not enabled for this VM. Turn it on above (or in the setup wizard) and accept the license terms.
dash-autoinstall-not-started = Not started yet.
dash-autoinstall-stage-label = Stage
dash-autoinstall-updated-label = Updated
dash-autoinstall-pause-reason = Paused: { $reason }
dash-autoinstall-start = Start installation
dash-autoinstall-pause = Pause
dash-autoinstall-resume = Resume
dash-autoinstall-stop = Stop
dash-autoinstall-status-idle = Idle
dash-autoinstall-status-running = Running
dash-autoinstall-status-paused = Paused
dash-autoinstall-status-completed = Completed
dash-autoinstall-status-failed = Failed
dash-autoinstall-status-stopped = Stopped
act-autoinstall-started = Automatic installation started.
act-autoinstall-started-log = Automatic installation worker started for { $name }.
act-autoinstall-paused = Automatic installation paused.
act-autoinstall-resumed = Automatic installation resumed.
act-autoinstall-stopped = Automatic installation stop requested.
act-autoinstall-no-config = Automatic installation is not enabled for this VM.
act-autoinstall-sla-required = Accept Apple's license terms for the automatic installation first.
act-autoinstall-vm-stopped = Start the VM first: the automatic installation drives the running guest.
act-autoinstall-no-worker = No automatic installation worker is running.
act-autoinstall-saved = Automatic installation settings saved.
act-autoinstall-saved-log = Automatic installation settings saved.
act-autoinstall-not-saved = Automatic installation settings were not saved: { $error }
act-autoinstall-already-running = Automatic installation is already running.
act-autoinstall-no-engine = No engine is selected for the automatic installation.
act-autoinstall-suspended = Resume or discard the suspended VM before the automatic installation.
finding-data-paths-stale-warning = Some registration files still point at the previous data folder ({ $count } file(s) affected). Restarting the app repairs them automatically, or run: reims-studio --cli data migrate --repair-only
finding-data-migrate-incomplete-warning = This data folder carries an incomplete-migration marker. A migration into this folder did not finish; resume it or remove the folder.
act-guest-window-fullscreen-unsupported = Fullscreen is not supported in this session (for example, a native Wayland session exposes no window to fullscreen)
act-guest-window-borderless-unsupported = Borderless mode could not be applied in this session (the platform refused to restyle the guest window)
act-boot-data-repaired-log = Data folder paths repaired at startup: { $count } file(s) updated.
act-boot-data-repair-failed-log = Data folder path repair was skipped: { $error }
act-boot-migration-incomplete-log = This folder has an incomplete-migration marker; a migration into it did not finish. The folder is still in use as the data folder.
set-data-eyebrow = Data folder
set-data-title = Data folder location
set-data-meta = Portable root
set-data-current = Current folder: { $path }
set-data-vms = VM folders in this data folder: { $count }
set-data-note = Moving copies the whole portable folder (engines, VMs, caches and settings) to the new location and repairs the stored absolute paths there. Nothing is deleted from the current folder unless you ask for it below.
set-data-dest-label = New folder
set-data-dest-placeholder = Path to the new data folder
set-data-browse = Browse…
set-data-move = Move data folder…
set-data-running = Moving… { $done } of { $total } copied.
set-data-cancel = Cancel move
set-data-delete-old = Delete the old folder's data after a successful move
set-data-delete-old-note = Off by default. When on, the current folder keeps only the executable; its data is removed after the move verifies. This launcher build cannot delete the running executable itself.
set-data-delete-old-confirm = Delete the old folder's data after the move? The copy in the new folder is verified first; this folder's VMs and settings will be removed.
set-data-delete-old-yes = Delete old data
set-data-delete-old-no = Keep old data
set-data-done = Move complete. Close Reims Studio and launch it from the new folder ({ $path }) to continue there.
set-data-done-cleaned = The old folder's data was removed.
set-data-done-warnings = Warnings during the move: { $count }. See the log.
act-data-migrate-no-dest = Choose a destination folder first.
act-data-migrate-vm-running = Stop the running VM before moving the data folder.
act-data-migrate-started-log = Data folder migration started: { $src } → { $dst }
act-data-migrate-done-log = Data folder migration finished: { $files } file(s), { $bytes } byte(s) copied to { $dst }.
act-data-migrate-failed = Data folder move failed: { $error }
act-data-migrate-failed-log = Data folder migration failed: { $error }
act-data-migrate-cancelled = Data folder move cancelled. The destination keeps its incomplete-migration marker and can be resumed.
act-data-migrate-cancelled-log = Data folder migration cancelled.
act-data-migrate-cancelling = Cancelling the data folder move…
# Guest tools switch (per VM)
cfg-guest-tools = Guest tools
cfg-guest-tools-tip = Installs and keeps the clipboard agent and helpers up to date in the guest. Turn it off to stop the automation; files already installed stay.
settings-vm-guest-tools = Guest tools
settings-vm-guest-tools-note = On by default. Off stops serving the tools and their updates; nothing is uninstalled from the guest. Applies at the next start.
act-vm-guest-tools-saved = Guest tools setting saved - it applies at the next start.
act-vm-guest-tools-saved-log = Guest tools setting saved to vm.toml.
act-vm-guest-tools-not-saved = Guest tools setting was not saved: { $error }
dash-guest-tools-off = Guest tools off
dash-guest-tools-off-hint = No tools or updates are served for this VM. The agent already in the guest keeps running; turn guest tools back on to manage it.
act-guest-agent-reinstall-disabled = Guest tools are off for this VM; turn them on before reinstalling the agent.
act-bridge-folder-tools-overlap-log = Shared folder { $id } overlaps the guest-tools directory and was not mounted: the guest must never be able to replace the tools it runs.

act-stream-failed = Stream session failed: { $error }
act-stream-waiting-login = Waiting for macOS login: switch to Mac mode and sign in
act-stream-suspend-refused = Suspend is unavailable while the Stream session is active. Stop the VM first.
# --- Host integration ---

set-host-integration-eyebrow = Host integration
set-host-integration-title = Host-side changes
set-host-integration-meta = Changes recorded outside the portable folder
set-host-integration-note = Host-side changes made by Reims Studio (autostart entries, privileges and similar) are recorded in host-mutations.json so cleanup can remove only what this launcher created.
set-host-integration-refresh = Refresh
set-host-integration-loading = Checking recorded host integration…
set-host-integration-empty = No host integration recorded.
set-host-integration-summary = Removable: { $removable }; skipped: { $skipped }.
set-host-integration-cleanup-action = Clean up all host integration
set-host-integration-running = Cleaning up host integration…
set-host-integration-confirm-note = Remove the recorded host-side changes listed below? Only entries owned by the manifest are removed; this cannot be undone. Stop running VMs before cleaning up.
set-host-integration-confirm-cancel = Cancel
set-host-integration-confirm-apply = Remove recorded changes
set-host-integration-report = Cleanup finished: removed { $removed }, already absent { $already_absent }, skipped { $skipped }, failed { $failed }.
set-host-integration-report-failed = Some entries could not be removed. See the log for details.
set-host-integration-status-applied = Applied
set-host-integration-status-present = Present
set-host-integration-status-missing = Missing
set-host-integration-status-stale = Stale
set-host-integration-status-failed = Failed
set-host-integration-error = Host integration check failed: { $error }
act-host-integration-load-failed = Host integration could not be loaded: { $error }
act-host-integration-load-failed-log = loading host integration failed: { $error }
act-host-integration-clean-failed = Host integration cleanup failed: { $error }
act-host-integration-clean-failed-log = host integration cleanup failed: { $error }
act-host-integration-nothing = Nothing to clean up.
act-host-integration-cleaned = Cleaned up host integration: removed { $removed }, skipped { $skipped }, already absent { $already_absent }.
act-host-integration-cleaned-with-failures = Host integration cleanup finished with failures: removed { $removed }, skipped { $skipped }, failed { $failed }.
act-host-integration-cleaned-log = host integration cleaned up: removed { $removed }, skipped { $skipped }, already absent { $already_absent }
# --- Apps page and Stream views ---
page-apps = Apps
apps-title = App library
apps-subtitle = Install and open apps in this virtual machine.
apps-refresh = Refresh
apps-refresh-tooltip = Reload the app list from the guest
apps-install = Install…
apps-install-tooltip = Install a .dmg, .pkg, or .app bundle into the guest
apps-install-title = Install an app
apps-install-busy = Another app job is running. Try again when it finishes.
apps-install-not-connected = { $file } was selected, but installing apps in the guest is not connected yet. Nothing was sent to the VM.
apps-refresh-not-connected = Reloading apps from the guest is not connected yet.
apps-refresh-failed = Could not refresh apps: { $error }
apps-actions-not-connected = Opening and managing apps becomes available once the guest app service is connected.
apps-count =
    { $count ->
        [one] { $count } app
       *[other] { $count } apps
    }
apps-search-placeholder = Search apps
apps-search-empty = No apps match “{ $query }”.
apps-search-clear = Clear search
apps-empty-title = No apps found
apps-empty-body = No applications were found in /Applications or ~/Applications. Install an app with Install… or check that guest tools are current.
apps-loading = Loading apps from the guest…
apps-badge-running = Running
apps-badge-installing = Installing…
apps-badge-failed = Failed
apps-action-open = Open
apps-action-show = Show
apps-action-uninstall = Uninstall…
apps-tile-window-count =
    { $count ->
        [one] { $count } window
       *[other] { $count } windows
    }
apps-tile-installing-name = Installing { $name }…
apps-tile-removing-name = Removing { $name }…
apps-error-inline = { $error }
apps-dismiss-error = Dismiss
apps-view-label = View
apps-view-window-tooltip = Use the classic engine window for the macOS display
apps-view-app-windows-tooltip = Each guest app window appears as its own host window
apps-view-mac-mode-tooltip = Show the full macOS desktop in one window
apps-gate-no-capability-title = This engine has no app-window support
apps-gate-no-capability-body = The installed engine bundle does not advertise the window-stream capability. Install a newer engine to use App windows.
apps-gate-open-engine = Open Engine
apps-gate-start-stream-title = Start in Stream
apps-gate-start-stream-body = This VM uses the Window profile. Starting it in Stream makes App windows available and remembers Stream as the preferred view.
apps-gate-start-stream = Start in Stream
apps-gate-needs-stream-title = App windows need the Stream display profile
apps-gate-needs-stream-body = This VM is running in the Window profile. Switching to Stream restarts the virtual machine.
apps-gate-switch-stream = Switch to Stream…
apps-gate-vm-stopped-title = The virtual machine is not running
apps-gate-vm-stopped-body = Start the VM in Stream to launch and manage apps.
apps-gate-session-title = App windows are not attached
apps-gate-session-body = This virtual machine is running without an app-window session. Restart it to attach one.
apps-gate-login-title = Waiting for macOS login
apps-gate-login-body = App windows need a signed-in macOS user, and this VM is at the login screen. Switch to Mac mode to sign in once, or provision the VM with automatic login.
apps-gate-login-auto-note = Provisioning enables automatic login; for this VM, sign in once in Mac mode.
apps-gate-stream-failed-title = The display stream is not connected
apps-gate-stream-failed-body = Restart the virtual machine to start the display stream again.
apps-gate-agent-title = Guest agent is not reporting
apps-gate-agent-body = Make sure the VM finished booting, guest tools are on, and the guest agent is current. Then press Refresh.
apps-gate-paused-note = The VM is paused. Opening an app or pressing Refresh wakes it.
apps-gate-mac-mode-note = You are in Mac mode. Switch to App windows to see each app as a separate host window.
view-profile-label = Display profile
view-profile-window = Window
view-profile-stream = Stream
view-preferred-label = Preferred view at start
view-preferred-window = Window
view-preferred-app-windows = App windows
view-preferred-mac-mode = Mac mode
view-pref-saved = Preferred view saved
view-pref-saved-log = Preferred view saved to vm.toml: { $mode }
view-preferred-note-running = Saved. The new display profile applies the next time the VM starts.
view-preferred-restart-now = Restart now…
view-restart-required = Restart the VM to apply the new display profile.
view-switch-restart-title = Restart to switch display profile?
view-switch-restart-body = Switching between Window and Stream restarts the virtual machine. Running apps quit. The disk and files are kept.
view-switch-restart-to-stream = Restart in Stream
view-switch-restart-to-window = Restart in Window
view-mode-switched-app-windows = Switched to App windows
view-mode-switched-mac-mode = Switched to Mac mode
stream-status-session = App windows session
stream-status-stopped = Stopped
stream-status-connecting = Connecting…
stream-status-connected = Connected
stream-status-paused = Paused
stream-status-paused-idle = Paused (idle)
stream-status-waking = Waking…
stream-status-hibernating = Hibernating…
stream-status-hibernated = Hibernated
stream-status-reconnecting = Reconnecting…
stream-status-stale-windows = Window list is stale
stream-status-waiting-login = Waiting for macOS login
stream-status-failed = Display stream failed
stream-status-stopping = Stopping…
stream-status-fps = { $fps } fps
stream-status-windows =
    { $count ->
        [one] { $count } window
       *[other] { $count } windows
    }
stream-step-starting = Starting the VM…
stream-step-connecting = Connecting to the display stream…
stream-step-syncing = Waiting for the first frame…
stream-step-hibernating = Saving VM memory to disk…
stream-step-resuming = Restoring VM memory…
stream-step-waiting-login = Waiting for macOS login…
stream-status-manual-pause = Pause now
stream-status-resume = Resume
stream-pause-tooltip = Pause the guest with QMP stop; it wakes on input
stream-retry = Retry
stream-switch-mac-login = Switch to Mac mode
stream-capability-supported = supported
stream-capability-absent = not supported
stream-notice-no-aqua-session = macOS is at the login screen. App windows need a signed-in user; switch to Mac mode to sign in, or enable automatic login.
stream-notice-aqua-session-ready = Signed in; app windows are available
stream-notice-paused-idle = Paused the VM after it stayed idle with no app windows.
stream-notice-reconnecting = Display stream lost; reconnecting…
stream-notice-reconnected = Display stream reconnected
stream-notice-windows-stale = The guest stopped sending its window list.
stream-notice-windows-fresh = Window list is updating again.
stream-notice-hibernating = Hibernating the VM…
stream-notice-hibernated = VM hibernated
stream-notice-wake-by-input = Click an app window to wake the VM.
stream-notice-resumed = VM resumed
power-paused-idle-hint = Paused after { $minutes } min without app windows
stream-error-no-capability = This engine cannot run the Stream display profile (window-stream capability missing).
stream-error-vnc-auth = The display stream could not authenticate with the VM.
stream-error-vnc-protocol = The display stream protocol failed.
stream-error-vnc-connect = Could not connect to the VM display stream.
stream-error-qmp = The VM monitor connection failed.
stream-error-engine-start = Could not start the VM in Stream mode.
stream-error-timeout = The display stream did not become ready in time.
stream-error-notice = App window stream: { $error }
set-stream-eyebrow = Display
set-stream-title = App windows
set-stream-no-vm = Create a virtual machine to edit its app-window settings.
set-stream-headless-res = Maximum headless resolution
set-stream-headless-res-note = Upper limit for the macOS display in Stream. Higher resolutions use more CPU and memory. Applies at the next start.
set-stream-headless-res-option = { $width } × { $height }
set-stream-capability = Engine capability window-stream: { $state }
act-stream-saved = App window settings saved
act-stream-saved-log = App window settings saved to vm.toml.
act-stream-save-failed = App window settings were not saved: { $error }
set-power-eyebrow = Idle and power
set-power-title = Power
set-power-idle-pause = Pause when idle
set-power-idle-pause-note = Pauses the guest when no app windows are open, no input arrives, and no app job is running. Only applies in App windows view.
set-power-delay = Pause after
set-power-delay-option = { $minutes } min
set-power-wake = Wake on input
set-power-wake-note = Clicking or typing in an app window resumes a paused VM. This is always on.
set-power-scope-note = Idle pause applies only in App windows view; Mac mode never pauses automatically.
set-power-saved = Power settings saved
set-power-saved-log = Power settings saved to vm.toml.
set-power-save-failed = Power settings were not saved: { $error }
act-host-integration-cleaned-with-failures-log = host integration cleanup finished with failures: removed { $removed }, skipped { $skipped }, failed { $failed }
tray-state-attention = Action needed
stream-launch-needs-stream-profile = This VM is running in the Window profile. Switch it to Stream to open apps in host windows.
stream-launch-app-failed = Could not open { $target }: { $error }
stream-launch-app-not-found = App not found in the guest: { $target }
stream-launch-app-not-wired = Opening { $target } will be connected with the app registry.
stream-launch-vm-not-found = No virtual machine named { $vm } was found.
stream-launch-hibernated = { $vm } is hibernated. Resume or discard its saved state in Reims Studio before opening apps.
stream-launch-vm-start-failed = Could not start { $vm } in Stream: { $error }
stream-launch-timeout = The virtual machine did not become ready for apps in time.
stream-launch-busy = Too many app launches are queued. Try again shortly.
stream-launch-invalid-target = Not a valid app bundle ID or .app path: { $target }
tray-notify-launch-failed-title = Reims Studio
tray-notify-launch-failed-body = { $error }
tray-notify-stream-profile-title = App windows need Stream
tray-notify-stream-profile-body = { $vm } is running in the Window profile. Open Reims Studio to switch it.
tray-notify-no-capability-title = App windows need a newer engine
tray-notify-no-capability-body = This engine cannot run the Stream display profile (window-stream capability missing).
tray-notify-login-required-title = Sign in to macOS
tray-notify-login-required-body = { $vm } is waiting at the macOS login screen. Open Reims Studio and switch to Mac mode to sign in.
