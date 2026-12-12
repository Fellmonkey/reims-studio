// Resident clipboard/bridge overlay panel for the Reims guest agent (O1).
//
// A single compact NSPanel (nonactivating, borderless, status-bar level)
// with an NSVisualEffectView (.hudWindow) that follows the guest's
// light/dark appearance. It shows, from the agent's state snapshot:
// the bridge/agent health dot, the in-flight transfer (file name,
// byte progress bar, smoothed speed, working Cancel), the latest
// clipboard events (direction, kind, name, size, age, outcome, stage,
// destination) in a scrollable journal of the last 50
// and the guest-to-host file counters plus the cached clipboard
// policy. Byte progress is exact for host-to-guest downloads (the
// agent stats the .part file); guest-to-host uploads show an
// indeterminate bar because sent bytes are not observable.
//
// Channel (agent -> helper): the agent publishes
// ~/.local/share/reims/overlay-state.json atomically (.tmp + mv) every
// tick; this helper polls it every 250 ms (the wingeom cadence) and
// decodes it defensively, so a torn or older snapshot only ever shows
// stale/empty fields, never a crash. Channel (helper -> agent): user
// actions that need the agent are written as a single token to
// ~/.local/share/reims/overlay-action.txt (atomically); the agent
// consumes the file once per tick. "Open ReimsShare" and "Hide" are
// helper-local and need no round trip.
//
// Lifecycle mirrors wingeom exactly (see maybe_start_overlay in the
// guest agent): the agent spawns us directly with REIMS_AGENT_PID set
// to the main agent's pid, and we exit as soon as the agent is
// gone — reparented to pid 1, or kill(agentPid, 0) failing. No TCC
// grant is needed to create windows or read JSON files in the home
// directory, just as wingeom needs none for CGWindowList.
//
// Built like wingeom: prebuilt x86_64 in CI (see build-overlay.yml),
// ad-hoc codesigned, embedded into the launcher and served from
// /files/overlayd; there is no guest-side swiftc fallback. Target
// macos14: only APIs available there are used.
//
// Configuration (O4): ~/.local/share/reims/overlay.conf, key=value
// lines ("#" comments and blank lines ignored), read at startup and
// re-read whenever its mtime changes — no helper restart needed:
//   position=top-right|top-left|bottom-right|bottom-left
//   autohide_secs=<seconds after a finished transfer; 0 = never hide>
//   clickthrough=0|1 (see updateClickthrough for the exact rules)
//   show_on_start=0|1 (evaluated when the helper starts; 0 starts
//     hidden and only appears on a transfer or a new clipboard event)
// Booleans also accept true/false/yes/no/on/off. Unknown keys and
// invalid values fall back to the defaults (top-right, 6, 0, 1) for
// that key only; a missing or unreadable file means all defaults.
// The agent creates the file with these defaults on first start and
// never overwrites an existing one.
//
// Placement (O4): the panel sits on the screen containing the centre
// of the frontmost app's first layer-0 window (the same CGWindowList
// wingeom reads), not necessarily NSScreen.main; re-evaluated on
// every show and every poll while visible, so a frontmost-screen
// change moves the panel. With no usable window list it falls back
// to NSScreen.main. The macOS Reduce Motion setting (NSWorkspace
// accessibilityDisplayOptions containing .reduceMotion) disables the
// fade-in/fade-out of the panel and the indeterminate progress spin:
// showing and hiding are then instant.

import AppKit
import CoreGraphics
import Darwin
import Foundation

// overlay.conf contents (see the file header for the full grammar).
// The defaults are the long-standing behaviour: top-right corner,
// hide 6 s after a finished transfer, fully interactive, visible
// from the moment the helper starts.
struct OverlayConf {
    var position = "top-right"
    var autohideSecs = 6.0
    var clickthrough = false
    var showOnStart = true
}

// A borderless nonactivating panel still has to be able to become key
// so its buttons receive clicks, without ever becoming main (the
// guest's frontmost app keeps focus and key window).
final class OverlayPanel: NSPanel {
    override var canBecomeKey: Bool { true }
    override var canBecomeMain: Bool { false }
}

final class OverlayController: NSObject {
    let statePath = NSHomeDirectory() + "/.local/share/reims/overlay-state.json"
    let actionPath = NSHomeDirectory() + "/.local/share/reims/overlay-action.txt"
    let confPath = NSHomeDirectory() + "/.local/share/reims/overlay.conf"
    let agentPid = pid_t(ProcessInfo.processInfo.environment["REIMS_AGENT_PID"] ?? "") ?? 0

    var panel: OverlayPanel!
    var rootStack: NSStackView!
    var dotLabel: NSTextField!
    var bridgeLabel: NSTextField!
    var transferBox: NSStackView!
    var transferNameLabel: NSTextField!
    var transferMetaLabel: NSTextField!
    var transferProgress: NSProgressIndicator!
    var eventsStack: NSStackView!
    var eventsScroll: NSScrollView!
    var eventsHeight: NSLayoutConstraint!
    var emptyEventsLabel: NSTextField!
    var countersLabel: NSTextField!
    var policyLabel: NSTextField!
    var lastErrorLabel: NSTextField!
    var cancelButton: NSButton!
    // Stored (not buildUI locals) so the clickthrough hit carve-out
    // can test the mouse against their screen rects.
    var openButton: NSButton!
    var hideButton: NSButton!

    // Current overlay.conf contents plus the mtime they were read at;
    // reloadConfIfChanged is the only writer after start().
    var conf = OverlayConf()
    var confMtime: Date?
    var confLoaded = false
    // Bumped by every show/hide so a fade-out completion block from
    // an earlier hide cannot order out a panel shown again since.
    var hideGeneration = 0

    var pollTimer: Timer?
    var firstPollDone = false
    var lastEventSig = ""
    var lastEventChange = Date()
    var dismissed = false
    var lastRenderSig = ""
    // Transfer-speed smoothing: the agent publishes raw bytes; the
    // helper derives bytes/sec from consecutive snapshots (EMA), so
    // the value cannot jitter with the stat cadence.
    var transferActive = false
    var transferIdentity = ""
    var transferPrevBytes = 0
    var transferPrevDate: Date?
    var transferSpeed = 0.0

    override init() {
        super.init()
        buildUI()
    }

    func start() {
        NSApp.setActivationPolicy(.accessory)
        // First overlay.conf read (missing file = all defaults);
        // show_on_start is only ever evaluated here, at helper start.
        _ = reloadConfIfChanged()
        // Clickthrough carve-out tracking: while the panel ignores
        // mouse events the guest app below receives them, so a
        // global monitor sees the moves; once the cursor is over a
        // button the panel stops ignoring and the moves become local
        // events of this app. Watch both, forever (process lifetime).
        _ = NSEvent.addGlobalMonitorForEvents(matching: .mouseMoved) {
            [weak self] _ in
            self?.updateClickthrough()
        }
        _ = NSEvent.addLocalMonitorForEvents(matching: .mouseMoved) {
            [weak self] event in
            self?.updateClickthrough()
            return event
        }
        pollTimer = Timer.scheduledTimer(
            timeInterval: 0.25, target: self, selector: #selector(poll),
            userInfo: nil, repeats: true)
        if conf.showOnStart {
            showPanel()
        }
        poll()
    }

    // MARK: - UI construction

    func makeLabel(_ text: String, font: NSFont, color: NSColor, lines: Int = 1) -> NSTextField {
        let label = NSTextField(labelWithString: text)
        label.font = font
        label.textColor = color
        label.lineBreakMode = .byTruncatingTail
        label.maximumNumberOfLines = lines
        return label
    }

    func sectionTitle(_ text: String) -> NSTextField {
        makeLabel(
            text, font: .systemFont(ofSize: 10.5, weight: .semibold),
            color: .secondaryLabelColor)
    }

    func separator() -> NSBox {
        let box = NSBox()
        box.boxType = .separator
        return box
    }

    func buildUI() {
        let panel = OverlayPanel(
            contentRect: NSRect(x: 0, y: 0, width: 320, height: 220),
            styleMask: [.nonactivatingPanel, .borderless],
            backing: .buffered, defer: false)
        panel.level = .statusBar
        panel.isOpaque = false
        panel.backgroundColor = .clear
        panel.hasShadow = true
        panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary]
        self.panel = panel

        let effectView = NSVisualEffectView()
        effectView.material = .hudWindow
        effectView.blendingMode = .behindWindow
        effectView.state = .active
        effectView.wantsLayer = true
        effectView.layer?.cornerRadius = 12
        effectView.layer?.masksToBounds = true
        panel.contentView = effectView

        let root = NSStackView()
        root.orientation = .vertical
        root.spacing = 7
        root.edgeInsets = NSEdgeInsets(top: 12, left: 14, bottom: 12, right: 14)
        root.translatesAutoresizingMaskIntoConstraints = false
        effectView.addSubview(root)
        NSLayoutConstraint.activate([
            root.topAnchor.constraint(equalTo: effectView.topAnchor),
            root.bottomAnchor.constraint(equalTo: effectView.bottomAnchor),
            root.leadingAnchor.constraint(equalTo: effectView.leadingAnchor),
            root.trailingAnchor.constraint(equalTo: effectView.trailingAnchor),
        ])
        self.rootStack = root

        // Header: health dot + title + bridge state at the trailing edge.
        dotLabel = makeLabel(
            "●", font: .systemFont(ofSize: 11), color: .secondaryLabelColor)
        let titleLabel = makeLabel(
            "Reims", font: .systemFont(ofSize: 13, weight: .semibold),
            color: .labelColor)
        bridgeLabel = makeLabel(
            "Waiting for agent", font: .systemFont(ofSize: 11),
            color: .secondaryLabelColor)
        let header = NSStackView()
        header.orientation = .horizontal
        header.spacing = 6
        header.addArrangedSubview(dotLabel)
        header.addArrangedSubview(titleLabel)
        let flexible = NSView()
        flexible.setContentHuggingPriority(.defaultLow, for: .horizontal)
        header.addArrangedSubview(flexible)
        header.addArrangedSubview(bridgeLabel)
        root.addArrangedSubview(header)
        root.addArrangedSubview(separator())

        // Transfer now: visible only while the agent reports an
        // in-flight download/upload (its "transfer" object); hidden
        // otherwise so the idle panel stays compact.
        transferBox = NSStackView()
        transferBox.orientation = .vertical
        transferBox.spacing = 4
        transferBox.addArrangedSubview(sectionTitle("Transfer now"))
        transferNameLabel = makeLabel(
            "", font: .systemFont(ofSize: 12), color: .labelColor)
        transferBox.addArrangedSubview(transferNameLabel)
        transferProgress = NSProgressIndicator()
        transferProgress.minValue = 0
        transferProgress.maxValue = 100
        transferProgress.doubleValue = 0
        transferProgress.controlSize = .small
        transferBox.addArrangedSubview(transferProgress)
        transferMetaLabel = makeLabel(
            "", font: .systemFont(ofSize: 11), color: .secondaryLabelColor)
        transferBox.addArrangedSubview(transferMetaLabel)
        transferBox.addArrangedSubview(separator())
        transferBox.isHidden = true
        root.addArrangedSubview(transferBox)

        // Clipboard events (newest first; rebuilt on change, see poll).
        root.addArrangedSubview(sectionTitle("CLIPBOARD"))
        emptyEventsLabel = makeLabel(
            "No clipboard events yet", font: .systemFont(ofSize: 11.5),
            color: .secondaryLabelColor)
        root.addArrangedSubview(emptyEventsLabel)
        eventsStack = NSStackView()
        eventsStack.orientation = .vertical
        eventsStack.spacing = 3
        // Scrollable journal: the agent embeds the last 50 events
        // in its snapshot; the stack lives in a scroll view whose
        // height renderEvents caps (0 when empty, ~9 rows when
        // full) so the panel stays compact and the rest of the
        // journal is a scroll away.
        let scroll = NSScrollView()
        scroll.borderType = .noBorder
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        scroll.drawsBackground = false
        scroll.documentView = eventsStack
        eventsStack.translatesAutoresizingMaskIntoConstraints = false
        eventsStack.widthAnchor.constraint(
            equalTo: scroll.contentView.widthAnchor).isActive = true
        eventsScroll = scroll
        eventsHeight = scroll.heightAnchor.constraint(equalToConstant: 0)
        eventsHeight.isActive = true
        root.addArrangedSubview(scroll)
        root.addArrangedSubview(separator())

        // Status: guest-to-host counters, policy, last error.
        root.addArrangedSubview(sectionTitle("STATUS"))
        countersLabel = makeLabel(
            "To host: 0 files sent · 0 failed",
            font: .systemFont(ofSize: 12), color: .labelColor)
        root.addArrangedSubview(countersLabel)
        policyLabel = makeLabel(
            "—", font: .systemFont(ofSize: 11.5),
            color: .secondaryLabelColor, lines: 2)
        policyLabel.lineBreakMode = .byWordWrapping
        root.addArrangedSubview(policyLabel)
        lastErrorLabel = makeLabel(
            "Last error: —", font: .systemFont(ofSize: 11.5),
            color: .secondaryLabelColor)
        root.addArrangedSubview(lastErrorLabel)

        // Actions. Cancel writes the action file the agent consumes
        // while its transfer poll runs (killing the curl); it is
        // enabled only while a transfer is active (see updateTransfer).
        openButton = NSButton(
            title: "Open ReimsShare", target: self, action: #selector(openShare))
        cancelButton = NSButton(
            title: "Cancel", target: self, action: #selector(cancelTransfer))
        cancelButton.isEnabled = false
        cancelButton.toolTip = "Available during a transfer"
        hideButton = NSButton(
            title: "Hide", target: self, action: #selector(dismissPanel))
        let buttons = NSStackView()
        buttons.orientation = .horizontal
        buttons.spacing = 8
        buttons.addArrangedSubview(openButton)
        buttons.addArrangedSubview(cancelButton)
        let buttonSpacer = NSView()
        buttonSpacer.setContentHuggingPriority(.defaultLow, for: .horizontal)
        buttons.addArrangedSubview(buttonSpacer)
        buttons.addArrangedSubview(hideButton)
        root.addArrangedSubview(buttons)
    }

    // MARK: - overlay.conf

    func parseBool(_ value: String) -> Bool? {
        switch value.lowercased() {
        case "1", "true", "yes", "on": return true
        case "0", "false", "no", "off": return false
        default: return nil
        }
    }

    // Parses overlay.conf text over the defaults: an invalid value
    // for a key keeps that key's default (never aborts the helper),
    // unknown keys and malformed lines are ignored.
    func parseConf(_ text: String) -> OverlayConf {
        var parsed = OverlayConf()
        for rawLine in text.components(separatedBy: .newlines) {
            let line = rawLine.trimmingCharacters(in: .whitespaces)
            if line.isEmpty || line.hasPrefix("#") { continue }
            let parts = line.split(
                separator: "=", maxSplits: 1, omittingEmptySubsequences: false)
            guard parts.count == 2 else { continue }
            let key = String(parts[0]).trimmingCharacters(
                in: .whitespaces).lowercased()
            let value = String(parts[1]).trimmingCharacters(in: .whitespaces)
            switch key {
            case "position":
                let candidate = value.lowercased()
                if ["top-right", "top-left", "bottom-right", "bottom-left"]
                    .contains(candidate) {
                    parsed.position = candidate
                }
            case "autohide_secs":
                if let secs = Double(value), secs >= 0, secs.isFinite {
                    parsed.autohideSecs = secs
                }
            case "clickthrough":
                if let flag = parseBool(value) { parsed.clickthrough = flag }
            case "show_on_start":
                if let flag = parseBool(value) { parsed.showOnStart = flag }
            default:
                break
            }
        }
        return parsed
    }

    // Re-reads overlay.conf only when its mtime changed since the
    // last read (a deleted file resets to the defaults). Returns
    // true when the effective contents may have changed.
    func reloadConfIfChanged() -> Bool {
        var mtime: Date?
        if let attrs = try? FileManager.default.attributesOfItem(atPath: confPath) {
            mtime = attrs[.modificationDate] as? Date
        }
        if confLoaded && mtime == confMtime { return false }
        confLoaded = true
        confMtime = mtime
        if let data = try? Data(contentsOf: URL(fileURLWithPath: confPath)),
           let text = String(data: data, encoding: .utf8) {
            conf = parseConf(text)
        } else {
            conf = OverlayConf()
        }
        return true
    }

    // Live-apply a freshly read config: clickthrough takes effect
    // immediately, and a visible panel re-anchors to the new corner.
    // show_on_start is deliberately not re-applied here — it is a
    // start-time preference only (see start()).
    func applyConf() {
        updateClickthrough()
        if panel != nil && panel.isVisible { positionPanel() }
    }

    // MARK: - Panel placement / visibility

    // The user's Reduce Motion preference disables the panel fade
    // and the indeterminate progress spin (instant show/hide).
    func reduceMotionEnabled() -> Bool {
        // NOTE: NSWorkspace has no accessibilityDisplayOptions member
        // in the SDK this builds against; the universal-access
        // preference domain is the supported read.
        UserDefaults(suiteName: "com.apple.universalaccess")?
            .bool(forKey: "reduceMotion") ?? false
    }

    // Screen of the frontmost app's first on-screen layer-0 window
    // (CGWindowList front-to-back order, the same list wingeom
    // reads), so on a multi-display guest the panel follows the
    // display the user is working on instead of NSScreen.main. The
    // window bounds are Quartz coordinates (top-left origin); flip
    // the centre by the main display's height into AppKit
    // coordinates (bottom-left origin) and pick the screen whose
    // frame contains it. Falls back to the first layer-0 window of
    // any app when the frontmost app has none, then NSScreen.main.
    func targetScreen() -> NSScreen? {
        let frontPid = NSWorkspace.shared.frontmostApplication?.processIdentifier
        let ownPid = ProcessInfo.processInfo.processIdentifier
        let options: CGWindowListOption = [.optionOnScreenOnly, .excludeDesktopElements]
        let list = (CGWindowListCopyWindowInfo(options, kCGNullWindowID)
            as? [[CFString: Any]]) ?? []
        var firstLayer0Rect: CGRect?
        var frontmostRect: CGRect?
        for window in list {
            guard let layer = window[kCGWindowLayer] as? Int32, layer == 0,
                  let alpha = window[kCGWindowAlpha] as? Double, alpha > 0.01,
                  let pid = window[kCGWindowOwnerPID] as? pid_t, pid != ownPid,
                  let boundsDict = window[kCGWindowBounds] as? NSDictionary,
                  let rect = CGRect(dictionaryRepresentation: boundsDict),
                  rect.width >= 32, rect.height >= 32
            else { continue }
            if firstLayer0Rect == nil { firstLayer0Rect = rect }
            if let frontPid = frontPid, pid == frontPid {
                frontmostRect = rect
                break
            }
        }
        if let rect = frontmostRect ?? firstLayer0Rect {
            let primaryHeight = CGFloat(CGDisplayBounds(CGMainDisplayID()).height)
            if primaryHeight > 0 {
                let center = NSPoint(x: rect.midX, y: primaryHeight - rect.midY)
                if let screen = NSScreen.screens.first(where: { $0.frame.contains(center) }) {
                    return screen
                }
            }
        }
        return NSScreen.main ?? NSScreen.screens.first
    }

    func positionPanel() {
        guard let screen = targetScreen() else { return }
        let frame = screen.visibleFrame
        let size = panel.frame.size
        let point: NSPoint
        switch conf.position {
        case "top-left":
            point = NSPoint(x: frame.minX + 12, y: frame.maxY - size.height - 12)
        case "bottom-left":
            point = NSPoint(x: frame.minX + 12, y: frame.minY + 12)
        case "bottom-right":
            point = NSPoint(x: frame.maxX - size.width - 12, y: frame.minY + 12)
        default:
            point = NSPoint(x: frame.maxX - size.width - 12, y: frame.maxY - size.height - 12)
        }
        panel.setFrameOrigin(point)
    }

    func showPanel() {
        hideGeneration += 1
        fitHeight()
        positionPanel()
        updateClickthrough()
        if reduceMotionEnabled() {
            panel.alphaValue = 1
            panel.orderFrontRegardless()
        } else {
            panel.alphaValue = 0
            panel.orderFrontRegardless()
            panel.animator().alphaValue = 1
        }
    }

    // Hides the panel: instant under Reduce Motion, a short fade
    // otherwise. The generation guard keeps a fade-out completion
    // from a previous hide from ordering out a panel shown again
    // in the meantime; alpha is restored to 1 for the next show.
    func hidePanel() {
        hideGeneration += 1
        let generation = hideGeneration
        if reduceMotionEnabled() {
            panel.alphaValue = 1
            panel.orderOut(nil)
            return
        }
        panel.animator().alphaValue = 0
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.2) { [weak self] in
            guard let strongSelf = self else { return }
            guard strongSelf.hideGeneration == generation else { return }
            strongSelf.panel.orderOut(nil)
            strongSelf.panel.alphaValue = 1
        }
    }

    // MARK: - Clickthrough

    // True when the cursor is over an enabled, visible action button
    // (Open ReimsShare, Cancel while enabled mid-transfer, Hide).
    // Button rects go view -> window -> screen coordinates.
    func mouseOverClickableButton() -> Bool {
        guard panel.isVisible else { return false }
        let mouse = NSEvent.mouseLocation
        let buttons: [NSButton?] = [openButton, cancelButton, hideButton]
        for candidate in buttons {
            guard let button = candidate, !button.isHidden, button.isEnabled,
                  let window = button.window
            else { continue }
            let windowRect = button.convert(button.bounds, to: nil)
            if window.convertToScreen(windowRect).contains(mouse) {
                return true
            }
        }
        return false
    }

    // Clickthrough decision (documented semantics): with
    // clickthrough=1 the panel background is fully transparent to
    // clicks (panel.ignoresMouseEvents) so guest clicks reach the
    // app underneath — EXCEPT over an action button, where the
    // panel becomes interactive again and the button stays
    // clickable (Hide/Cancel/Open ReimsShare keep working). The
    // mouse position is tracked by the global/local mouseMoved
    // monitors installed in start() plus every 250 ms poll.
    func updateClickthrough() {
        let shouldIgnore = conf.clickthrough && !mouseOverClickableButton()
        if panel.ignoresMouseEvents != shouldIgnore {
            panel.ignoresMouseEvents = shouldIgnore
        }
    }

    func fitHeight() {
        rootStack.layoutSubtreeIfNeeded()
        let height = rootStack.fittingSize.height
        if height > 0 && abs(panel.frame.height - height) > 0.5 {
            panel.setContentSize(NSSize(width: 320, height: height))
        }
    }

    // MARK: - Actions

    @objc func openShare(_ sender: Any?) {
        let url = URL(fileURLWithPath: NSHomeDirectory() + "/ReimsShare")
        NSWorkspace.shared.open(url)
    }

    @objc func cancelTransfer(_ sender: Any?) {
        writeAction("cancel")
    }

    @objc func dismissPanel(_ sender: Any?) {
        dismissed = true
        hidePanel()
    }

    func writeAction(_ token: String) {
        try? (token as NSString).write(
            toFile: actionPath, atomically: true, encoding: String.Encoding.utf8.rawValue)
    }

    // MARK: - Polling

    @objc func poll() {
        // Orphaned by the agent's death (same bound as wingeom): the
        // agent spawns us directly, so getppid() == 1 once launchd
        // reparents us, and kill(agentPid, 0) fails once the recorded
        // agent pid no longer exists.
        if getppid() == 1 { exit(0) }
        if agentPid > 0 && kill(agentPid, 0) != 0 { exit(0) }
        // overlay.conf live reload (mtime-gated, no helper restart)
        // plus the clickthrough mouse-position refresh; the applied
        // position/screen changes take effect in this same poll via
        // the positionPanel() calls in applyState/applyWaitingState.
        if reloadConfIfChanged() {
            applyConf()
        }
        updateClickthrough()
        guard let data = try? Data(contentsOf: URL(fileURLWithPath: statePath)),
              let root = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any]
        else {
            applyWaitingState()
            return
        }
        applyState(root)
    }

    func applyWaitingState() {
        dotLabel.textColor = .secondaryLabelColor
        bridgeLabel.stringValue = "Waiting for agent"
        setTransferVisible(false)
        fitHeight()
        if panel.isVisible { positionPanel() }
    }

    func setTransferVisible(_ visible: Bool) {
        transferActive = visible
        transferBox.isHidden = !visible
        cancelButton.isEnabled = visible
        if !visible {
            transferIdentity = ""
            transferSpeed = 0
            transferPrevDate = nil
        }
    }

    // Indeterminate-bar spin, suppressed under Reduce Motion (the
    // bar then simply stays static while the meta text updates).
    func setProgressSpinning(_ spinning: Bool) {
        if spinning && !reduceMotionEnabled() {
            transferProgress.startAnimation(nil)
        } else {
            transferProgress.stopAnimation(nil)
        }
    }

    func formatBytes(_ bytes: Int) -> String {
        ByteCountFormatter.string(
            fromByteCount: Int64(max(0, bytes)), countStyle: .file)
    }

    // Renders the agent's "transfer" object (null/absent when idle):
    // a fresh transfer (inactive -> active, or a new file identity)
    // re-shows a dismissed panel, resets the speed smoothing, and
    // enables Cancel; downloads show a determinate byte bar with the
    // smoothed bytes/sec, uploads (sent bytes unobservable) spin.
    func updateTransfer(_ transfer: [String: Any]?) {
        guard let transfer = transfer,
              !stringValue(transfer, "dir").isEmpty || !stringValue(transfer, "kind").isEmpty
        else {
            setTransferVisible(false)
            return
        }
        let dir = stringValue(transfer, "dir")
        let kind = stringValue(transfer, "kind")
        var name = stringValue(transfer, "name")
        if name.isEmpty {
            name = kind == "image" ? "Image" : "Files"
        }
        let index = intValue(transfer, "index")
        let count = intValue(transfer, "count")
        let bytes = max(0, intValue(transfer, "bytes"))
        let total = max(0, intValue(transfer, "total"))
        let identity = "\(dir)|\(kind)|\(name)|\(index)|\(count)"
        let nowDate = Date()
        if identity != transferIdentity {
            if !transferActive {
                // inactive -> active: a brand-new transfer wakes a
                // panel the user hid earlier.
                dismissed = false
            }
            transferIdentity = identity
            transferPrevBytes = bytes
            transferPrevDate = nowDate
            transferSpeed = 0
        } else if let prevDate = transferPrevDate {
            let dt = nowDate.timeIntervalSince(prevDate)
            if dt >= 0.2 && bytes >= transferPrevBytes {
                let instant = Double(bytes - transferPrevBytes) / dt
                transferSpeed = transferSpeed == 0
                    ? instant
                    : transferSpeed * 0.7 + instant * 0.3
                transferPrevBytes = bytes
                transferPrevDate = nowDate
            } else if bytes < transferPrevBytes {
                transferPrevBytes = bytes
                transferPrevDate = nowDate
            }
        }
        setTransferVisible(true)

        let verb = dir == "h2g" ? "Receiving" : "Sending"
        var title = "\(verb) \(name)"
        if count > 1 && index > 0 {
            title += " (\(index)/\(count))"
        }
        transferNameLabel.stringValue = title

        if dir == "h2g" && total > 0 {
            transferProgress.isIndeterminate = false
            transferProgress.stopAnimation(nil)
            transferProgress.doubleValue = min(100, 100.0 * Double(bytes) / Double(total))
            var meta = "\(formatBytes(bytes)) / \(formatBytes(total))"
            if transferSpeed >= 1000 {
                meta += " · \(formatBytes(Int(transferSpeed)))/s"
            }
            transferMetaLabel.stringValue = meta
        } else if dir == "h2g" {
            // Unknown total (older bridge): bytes + speed only, bar
            // spins because no fraction can be computed.
            transferProgress.isIndeterminate = true
            setProgressSpinning(true)
            var meta = formatBytes(bytes)
            if transferSpeed >= 1000 {
                meta += " · \(formatBytes(Int(transferSpeed)))/s"
            }
            transferMetaLabel.stringValue = meta
        } else {
            transferProgress.isIndeterminate = true
            setProgressSpinning(true)
            transferMetaLabel.stringValue = total > 0
                ? "\(formatBytes(total)) total"
                : "In progress…"
        }
    }

    func intValue(_ dict: [String: Any], _ key: String) -> Int {
        (dict[key] as? NSNumber)?.intValue ?? 0
    }

    func stringValue(_ dict: [String: Any], _ key: String) -> String {
        dict[key] as? String ?? ""
    }

    func applyState(_ root: [String: Any]) {
        let now = Int(Date().timeIntervalSince1970)
        let stateTs = intValue(root, "ts")
        let age = stateTs > 0 ? max(0, now - stateTs) : 9999
        let lpStatus = stringValue(root, "lp_status")

        // Header dot: stale heartbeat wins over the longpoll status.
        if age > 15 {
            dotLabel.textColor = .systemRed
            bridgeLabel.stringValue = "No heartbeat"
        } else if lpStatus == "200" || lpStatus == "304" {
            dotLabel.textColor = .systemGreen
            bridgeLabel.stringValue = "Bridge OK"
        } else {
            dotLabel.textColor = .systemYellow
            bridgeLabel.stringValue = lpStatus.isEmpty ? "Bridge retrying" : "Bridge \(lpStatus)"
        }

        let counters = root["counters"] as? [String: Any] ?? [:]
        let sent = intValue(counters, "guest_files_uploaded")
        let failed = intValue(counters, "guest_files_failed")
        countersLabel.stringValue = "To host: \(sent) files sent · \(failed) failed"

        let directionText: String
        switch stringValue(root, "clip_direction") {
        case "host_to_guest": directionText = "Host → Guest"
        case "guest_to_host": directionText = "Guest → Host"
        default: directionText = "Both ways"
        }
        func onOff(_ key: String) -> String { intValue(root, key) == 1 ? "on" : "off" }
        policyLabel.stringValue =
            "\(directionText) · files \(onOff("clip_files"))"
            + " · text \(onOff("clip_text")) · images \(onOff("clip_images"))"
            + (intValue(root, "share_mounted") == 1 ? " · ReimsShare mounted" : "")

        let events = root["events"] as? [[String: Any]] ?? []
        var lastError = stringValue(root, "last_error")
        if lastError.isEmpty {
            for event in events.reversed() {
                let err = stringValue(event, "error")
                if !err.isEmpty { lastError = err; break }
            }
        }
        lastErrorLabel.stringValue = "Last error: \(lastError.isEmpty ? "—" : lastError)"
        lastErrorLabel.textColor = lastError.isEmpty ? .secondaryLabelColor : .systemRed

        if age > 15 {
            // Stale snapshot: a transfer frozen in it is not live.
            setTransferVisible(false)
        } else {
            // Defensive decode: a missing/null transfer (older agent)
            // simply hides the section, never crashes.
            updateTransfer(root["transfer"] as? [String: Any])
        }
        if transferActive && !dismissed && !panel.isVisible {
            showPanel()
        }

        renderEvents(events, now: now)
        fitHeight()
        if panel.isVisible { positionPanel() }
        updateAutoHide(events: events)
    }

    func eventSignature(_ events: [[String: Any]]) -> String {
        events.map {
            "\(intValue($0, "ts"))-\(stringValue($0, "dir"))-\(stringValue($0, "kind"))"
                + "-\(stringValue($0, "name"))-\(stringValue($0, "result"))"
                + "-\(stringValue($0, "stage"))-\(stringValue($0, "error"))"
                + "-\(stringValue($0, "dest"))-\(intValue($0, "bytes"))"
        }.joined(separator: "|")
    }

    func renderEvents(_ events: [[String: Any]], now: Int) {
        // Rebuild on a new event, and once per minute so the relative
        // ages ("42 s", "3 m") stay honest without churn per poll.
        let sig = eventSignature(events) + "@\(now / 60)"
        guard sig != lastRenderSig else { return }
        lastRenderSig = sig

        for view in eventsStack.arrangedSubviews {
            eventsStack.removeArrangedSubview(view)
            view.removeFromSuperview()
        }
        emptyEventsLabel.isHidden = !events.isEmpty
        for event in events.reversed() {
            let row = NSStackView()
            row.orientation = .horizontal
            row.spacing = 6
            let arrow = stringValue(event, "dir") == "h2g" ? "↓" : "↑"
            let arrowLabel = makeLabel(
                arrow, font: .systemFont(ofSize: 12), color: .secondaryLabelColor)
            var name = stringValue(event, "name")
            if name.isEmpty {
                switch stringValue(event, "kind") {
                case "image": name = "Image"
                case "files": name = "Files"
                default: name = "Text"
                }
            }
            let nameLabel = makeLabel(
                name, font: .systemFont(ofSize: 12), color: .labelColor)
            nameLabel.setContentHuggingPriority(.defaultLow, for: .horizontal)
            var meta = ""
            let bytes = intValue(event, "bytes")
            if bytes > 0 {
                meta += ByteCountFormatter.string(
                    fromByteCount: Int64(bytes), countStyle: .file) + " · "
            }
            meta += relativeAge(eventTs: intValue(event, "ts"), now: now)
            // The additive v1 "dest" field: where the payload
            // landed (the Finder folder, the frontmost app for a
            // pasteboard delivery, the host clipboard for g2h).
            // Absent/empty on events written before destinations
            // were recorded — those render without it.
            let dest = stringValue(event, "dest")
            if !dest.isEmpty {
                meta += " · → \(dest)"
            }
            // The additive v1 "stage" field: absent on legacy events
            // (treated as the terminal outcome they always were).
            let stage = stringValue(event, "stage")
            let error = stringValue(event, "error")
            if stringValue(event, "result") != "ok" {
                meta += error.isEmpty ? " · failed" : " · \(error)"
            } else if stage == "started" {
                meta += " · starting"
            } else if stage == "progress" {
                meta += " · in progress"
            }
            let metaLabel = makeLabel(
                meta, font: .systemFont(ofSize: 11),
                color: stringValue(event, "result") == "ok"
                    ? .secondaryLabelColor : .systemRed)
            row.addArrangedSubview(arrowLabel)
            row.addArrangedSubview(nameLabel)
            row.addArrangedSubview(metaLabel)
            // The row must span the panel even when its labels are
            // short-lived debug text: pin trailing meta to the width
            // by letting the name absorb the slack (hugging above).
            row.setContentHuggingPriority(.defaultLow, for: .horizontal)
            eventsStack.addArrangedSubview(row)
        }
        // Cap the journal viewport: the rows' own height when few,
        // ~9 rows (165 pt) when full — the rest scrolls under it.
        eventsHeight.constant = events.isEmpty
            ? 0
            : min(165, CGFloat(events.count) * 18)
    }

    func relativeAge(eventTs: Int, now: Int) -> String {
        let secs = max(0, now - eventTs)
        if secs < 60 { return "\(secs)s" }
        if secs < 3600 { return "\(secs / 60)m" }
        return "\(secs / 3600)h"
    }

    func updateAutoHide(events: [[String: Any]]) {
        let sig = eventSignature(events)
        if !firstPollDone {
            // Baseline: events that predate this helper instance do
            // not count as a fresh terminal event.
            firstPollDone = true
            lastEventSig = sig
            lastEventChange = Date()
            return
        }
        if sig != lastEventSig {
            lastEventSig = sig
            lastEventChange = Date()
            dismissed = false
            if !panel.isVisible { showPanel() }
            return
        }
        // Never autohide mid-transfer, and only a TERMINAL ok event
        // (stage done, or legacy no-stage) starts the countdown —
        // a started/progress event must not hide the panel while the
        // agent is still working. autohide_secs=0 disables autohide
        // entirely (the panel stays until Hide is clicked).
        let newestStage = events.last.map { stringValue($0, "stage") } ?? ""
        guard conf.autohideSecs > 0, !dismissed, !transferActive,
              let newest = events.last,
              stringValue(newest, "result") == "ok",
              newestStage.isEmpty || newestStage == "done",
              Date().timeIntervalSince(lastEventChange) > conf.autohideSecs
        else { return }
        hidePanel()
    }
}

let controller = OverlayController()
controller.start()
NSApplication.shared.run()
