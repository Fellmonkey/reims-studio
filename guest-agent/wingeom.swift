// Resident window-geometry reporter for the Reims guest agent.
//
// Default / --v1 (legacy, kept for old agents): prints one JSON line every
// 250 ms listing the on-screen windows (id, owner pid, app, bounds in Quartz
// points), plus frontmost pid and main display size.
//
// --v2 (current): NDJSON stream consumed by the agent's `POST /windows`.
// Every line is one compact JSON object + "\n" (<= 120 KiB), flushed:
//   hello  {"v":2,"type":"hello","inst":"<8 hex>","seq":0,"t":<ms>,
//           "arch":"x86_64","sr":false,"disp":[w,h],"scale":2.0}
//   snap   {"v":2,"type":"snap", ..., "front_pid":pid|null, "sr":bool,
//           "menubar":{...}, "windows":[WindowEntry...]}
//   delta  {"v":2,"type":"delta", ..., "put":[...], "del":[id...],
//           "order":[id...]?}
//   hb     {"v":2,"type":"hb","inst":"...","seq":N,"t":<ms>}
//   activate|launch|terminate {"v":2,"type":"...","pid":P,"bundle":"...","app":"..."}
//   space  {"v":2,"type":"space","space_id":N}
// `seq` starts at 0 for hello and increments for every emitted line.
//
// When Accessibility is trusted (`AXIsProcessTrusted()`), --v2 also emits a
// separate menu bar feed line (omitted entirely while untrusted):
//   menubar {"v":1,"type":"menubar","inst":"<same 8 hex>","seq":M,"t":<ms>,
//            "pid":P,"bundle":"...","app":"...","menus":[{"title":"...",
//            "enabled":true,"items":[{"title":"...","enabled":true,
//            "shortcut":"⇧⌘N"?,"children":[...]?}]}]}
// Menu `seq` starts at 1 and is independent of the window `seq`/tracking.
// Limits: <=32 menus, <=512 item nodes (excluding top-level menus), item
// depth <=4, titles <=128 UTF-8 bytes (empty allowed), shortcuts <=32 bytes;
// encoded menu lines are trimmed to <=64 KiB. The front app menu bar is
// polled about twice a second with bounded extraction; content changes emit
// immediately, unchanged content refreshes at least every 2 s, and a front
// app/pid/menu change reemits.
//
// Cadence: NSWorkspace notifications emit their event immediately and
// trigger an immediate poll; otherwise poll runs at 20 Hz for 2 s after any
// poll-result change or event, then drops to 4 Hz. Deltas are computed
// against the last *sent* snapshot; no-change polls emit nothing except a
// 1 Hz heartbeat; a full snap is forced after hello and at least every 30 s.
//
// No TCC grant is required for windows: CGWindowList gives id/pid/layer/
// bounds/alpha without Screen Recording; app names come from
// NSRunningApplication (or the owner-name window key), bundle identifiers
// from NSRunningApplication.bundleIdentifier. Window titles (kCGWindowName)
// are only present with Screen Recording (sr), otherwise the optional
// `title` field is omitted. `minimized` uses Accessibility (kAXMinimized)
// only when AXIsProcessTrusted() is true and the window matches by bounds;
// otherwise false (hidden/minimized windows still carry on_screen=false).

import AppKit
import ApplicationServices
import CoreGraphics
import Darwin
import Foundation

// MARK: - Shared helpers

func jsonEscape(_ s: String) -> String {
    var out = ""
    for ch in s {
        switch ch {
        case "\\": out += "\\\\"
        case "\"": out += "\\\""
        case "\n": out += "\\n"
        case "\r": out += "\\r"
        case "\t": out += "\\t"
        default:
            if ch.unicodeScalars.allSatisfy({ $0.value >= 0x20 }) {
                out.append(ch)
            }
        }
    }
    return out
}

/// Removes control characters (Rust's `char::is_control`: C0, DEL, C1) and
/// truncates to at most `maxBytes` UTF-8 bytes on a Character boundary.
func cleanString(_ raw: String?, maxBytes: Int) -> String {
    guard let raw = raw else { return "" }
    var output = ""
    var used = 0
    for character in raw {
        var isControl = false
        for scalar in character.unicodeScalars {
            let value = scalar.value
            if value < 0x20 || value == 0x7F || (value >= 0x80 && value <= 0x9F) {
                isControl = true
                break
            }
        }
        if isControl { continue }
        let piece = String(character)
        let size = piece.utf8.count
        if used + size > maxBytes { break }
        output.append(character)
        used += size
    }
    return output
}

func nowMs() -> Int {
    return Int((Date().timeIntervalSince1970 * 1000.0).rounded())
}

func currentTime() -> TimeInterval {
    return ProcessInfo.processInfo.systemUptime
}

func encodeObject(_ object: [String: Any]) -> Data? {
    if !JSONSerialization.isValidJSONObject(object) { return nil }
    return try? JSONSerialization.data(withJSONObject: object, options: [])
}

/// Writes all bytes to stdout; returns false on EPIPE/closed stdout (the
/// caller exits cleanly). SIGPIPE is ignored by the runner.
func writeAll(_ data: Data) -> Bool {
    return data.withUnsafeBytes { (raw: UnsafeRawBufferPointer) -> Bool in
        guard let base = raw.bindMemory(to: UInt8.self).baseAddress else { return true }
        var offset = 0
        let total = raw.count
        while offset < total {
            let written = write(STDOUT_FILENO, base + offset, total - offset)
            if written < 0 {
                if errno == EINTR { continue }
                return false
            }
            if written == 0 { return false }
            offset += written
        }
        return true
    }
}

// MARK: - Accessibility (minimized state)

func axCopyAttribute(_ element: AXUIElement, _ attribute: CFString) -> CFTypeRef? {
    var value: CFTypeRef?
    if AXUIElementCopyAttributeValue(element, attribute, &value) != .success {
        return nil
    }
    return value
}

func axPoint(_ element: AXUIElement, _ attribute: CFString) -> CGPoint? {
    guard let raw = axCopyAttribute(element, attribute) else { return nil }
    if CFGetTypeID(raw) != AXValueGetTypeID() { return nil }
    var point = CGPoint.zero
    if !AXValueGetValue(unsafeBitCast(raw, to: AXValue.self), .cgPoint, &point) {
        return nil
    }
    return point
}

func axSize(_ element: AXUIElement, _ attribute: CFString) -> CGSize? {
    guard let raw = axCopyAttribute(element, attribute) else { return nil }
    if CFGetTypeID(raw) != AXValueGetTypeID() { return nil }
    var size = CGSize.zero
    if !AXValueGetValue(unsafeBitCast(raw, to: AXValue.self), .cgSize, &size) {
        return nil
    }
    return size
}

/// AX `kAXMinimized` for the AX window of `pid` whose position/size matches
/// `bounds`; false when Accessibility is not trusted or no window matches.
func axMinimized(pid: Int32, bounds: CGRect) -> Bool {
    guard AXIsProcessTrusted() else { return false }
    let application = AXUIElementCreateApplication(pid)
    guard let rawWindows = axCopyAttribute(application, kAXWindowsAttribute as CFString),
          let windows = rawWindows as? [AXUIElement] else {
        return false
    }
    for window in windows {
        guard let position = axPoint(window, kAXPositionAttribute as CFString),
              let size = axSize(window, kAXSizeAttribute as CFString) else {
            continue
        }
        if abs(position.x - bounds.minX) <= 2.0 && abs(position.y - bounds.minY) <= 2.0
            && abs(size.width - bounds.width) <= 2.0
            && abs(size.height - bounds.height) <= 2.0 {
            guard let rawMinimized = axCopyAttribute(window, kAXMinimizedAttribute as CFString),
                  let minimized = rawMinimized as? Bool else {
                return false
            }
            return minimized
        }
    }
    return false
}

// MARK: - v2 model

struct WingeomWindow: Equatable {
    let id: UInt32
    let pid: Int32
    let layer: Int32
    var z: Int32
    let bundle: String
    let app: String
    let title: String?
    let x: Int32
    let y: Int32
    let w: Int32
    let h: Int32
    let onScreen: Bool
    let minimized: Bool

    /// Equality of every field except `z` (deltas do not treat reordering
    /// as a window change; the order list handles it).
    func sameContent(_ other: WingeomWindow) -> Bool {
        return id == other.id && pid == other.pid && layer == other.layer
            && bundle == other.bundle && app == other.app && title == other.title
            && x == other.x && y == other.y && w == other.w && h == other.h
            && onScreen == other.onScreen && minimized == other.minimized
    }

    func jsonObject() -> [String: Any] {
        var object: [String: Any] = [
            "id": Int(id),
            "pid": Int(pid),
            "layer": Int(layer),
            "z": Int(z),
            "bundle": bundle,
            "app": app,
            "x": Int(x),
            "y": Int(y),
            "w": Int(w),
            "h": Int(h),
            "on_screen": onScreen,
            "minimized": minimized,
        ]
        if let title = title {
            object["title"] = title
        }
        return object
    }
}

struct WingeomMenuBar: Equatable {
    let h: Int
    let x0: Int
    let x1: Int

    func jsonObject() -> [String: Any] {
        return ["h": h, "x0": x0, "x1": x1]
    }
}

struct WingeomMenuItem: Equatable {
    let title: String
    let enabled: Bool
    let shortcut: String?
    let children: [WingeomMenuItem]

    func jsonObject() -> [String: Any] {
        var object: [String: Any] = ["title": title, "enabled": enabled]
        if let shortcut = shortcut, !shortcut.isEmpty {
            object["shortcut"] = shortcut
        }
        if !children.isEmpty {
            object["children"] = children.map { $0.jsonObject() }
        }
        return object
    }
}

struct WingeomMenu: Equatable {
    let title: String
    let enabled: Bool
    let items: [WingeomMenuItem]

    func jsonObject() -> [String: Any] {
        return [
            "title": title,
            "enabled": enabled,
            "items": items.map { $0.jsonObject() },
        ]
    }
}

struct WingeomMenuState: Equatable {
    let pid: Int32
    let bundle: String
    let app: String
    let menus: [WingeomMenu]

    func jsonObject() -> [String: Any] {
        return [
            "pid": Int(pid),
            "bundle": bundle,
            "app": app,
            "menus": menus.map { $0.jsonObject() },
        ]
    }
}

struct WingeomState: Equatable {
    let dispW: Int
    let dispH: Int
    let scale: Double
    let frontPid: Int32?
    let sr: Bool
    let menubar: WingeomMenuBar?
    var windows: [WingeomWindow]
    var truncated: Bool
}

enum DeltaOutcome {
    case sent
    case fallbackSnap
    case skipped
}

// MARK: - Accessibility menu bar

func axMenuCopyAttribute(_ element: AXUIElement, _ attribute: String) -> CFTypeRef? {
    var value: CFTypeRef?
    if AXUIElementCopyAttributeValue(element, attribute as CFString, &value) != .success {
        return nil
    }
    return value
}

func axMenuChildren(_ element: AXUIElement) -> [AXUIElement] {
    guard let raw = axMenuCopyAttribute(element, kAXChildrenAttribute),
          let children = raw as? [AXUIElement] else {
        return []
    }
    return children
}

func axMenuText(_ element: AXUIElement, _ attribute: String, maxBytes: Int) -> String {
    guard let raw = axMenuCopyAttribute(element, attribute),
          let value = raw as? String else {
        return ""
    }
    return cleanString(value, maxBytes: maxBytes)
}

func axMenuBool(_ element: AXUIElement, _ attribute: String) -> Bool? {
    guard let raw = axMenuCopyAttribute(element, attribute) else { return nil }
    if let number = raw as? NSNumber { return number.boolValue }
    if let value = raw as? Bool { return value }
    return nil
}

func axMenuInt(_ element: AXUIElement, _ attribute: String) -> Int? {
    guard let raw = axMenuCopyAttribute(element, attribute) else { return nil }
    if let number = raw as? NSNumber { return number.intValue }
    return nil
}

func menuShortcutDisplay(_ element: AXUIElement) -> String? {
    let rawChar = axMenuText(element, kAXMenuItemCmdCharAttribute, maxBytes: 16)
    if rawChar.isEmpty { return nil }
    let modifiers = axMenuInt(element, kAXMenuItemCmdModifiersAttribute) ?? 0
    var prefix = ""
    if modifiers & 4 != 0 { prefix += "⌃" }
    if modifiers & 2 != 0 { prefix += "⌥" }
    if modifiers & 1 != 0 { prefix += "⇧" }
    if modifiers & 8 == 0 { prefix += "⌘" }
    let display = cleanString(prefix + rawChar.uppercased(), maxBytes: 32)
    return display.isEmpty ? nil : display
}

func menuItemNode(
    _ element: AXUIElement,
    depth: Int,
    budget: inout Int
) -> WingeomMenuItem? {
    if depth > WingeomV2.maxMenuDepth || budget <= 0 { return nil }
    budget -= 1
    let title = axMenuText(element, kAXTitleAttribute, maxBytes: WingeomV2.maxMenuTitleBytes)
    let enabled = axMenuBool(element, kAXEnabledAttribute) ?? true
    let shortcut = menuShortcutDisplay(element)
    var children: [WingeomMenuItem] = []
    if depth < WingeomV2.maxMenuDepth && budget > 0 {
        children = menuItems(in: element, depth: depth + 1, budget: &budget)
    }
    return WingeomMenuItem(
        title: title,
        enabled: enabled,
        shortcut: shortcut,
        children: children
    )
}

func menuItems(
    in element: AXUIElement,
    depth: Int,
    budget: inout Int
) -> [WingeomMenuItem] {
    var result: [WingeomMenuItem] = []
    for child in axMenuChildren(element) {
        if budget <= 0 { break }
        let role = axMenuText(child, kAXRoleAttribute, maxBytes: 64)
        if role == "AXMenu" {
            result.append(contentsOf: menuItems(in: child, depth: depth, budget: &budget))
        } else if role == "AXMenuItem" || role.isEmpty {
            if let item = menuItemNode(child, depth: depth, budget: &budget) {
                result.append(item)
            }
        }
    }
    return result
}

func sampleMenuBar() -> WingeomMenuState? {
    guard let running = NSWorkspace.shared.frontmostApplication else { return nil }
    let pid = running.processIdentifier
    if pid <= 0 { return nil }
    let bundle = cleanString(running.bundleIdentifier, maxBytes: 128)
    var app = cleanString(running.localizedName, maxBytes: 128)
    if app.isEmpty { app = bundle.isEmpty ? "?" : bundle }
    let application = AXUIElementCreateApplication(pid)
    _ = AXUIElementSetMessagingTimeout(application, 0.5)
    guard let rawBar = axMenuCopyAttribute(application, kAXMenuBarAttribute) else { return nil }
    let menuBar = unsafeBitCast(rawBar, to: AXUIElement.self)
    _ = AXUIElementSetMessagingTimeout(menuBar, 0.5)
    var budget = WingeomV2.maxMenuItems
    var menus: [WingeomMenu] = []
    for barItem in axMenuChildren(menuBar) {
        if menus.count >= WingeomV2.maxMenus { break }
        let title = axMenuText(barItem, kAXTitleAttribute, maxBytes: WingeomV2.maxMenuTitleBytes)
        let enabled = axMenuBool(barItem, kAXEnabledAttribute) ?? true
        let items = menuItems(in: barItem, depth: 1, budget: &budget)
        menus.append(WingeomMenu(title: title, enabled: enabled, items: items))
        if budget <= 0 { break }
    }
    return WingeomMenuState(pid: pid, bundle: bundle, app: app, menus: menus)
}

func menuBarObject(_ state: WingeomMenuState, inst: String, seq: UInt64) -> [String: Any] {
    var object = state.jsonObject()
    object["v"] = 1
    object["type"] = "menubar"
    object["inst"] = inst
    object["seq"] = Int(seq)
    object["t"] = nowMs()
    return object
}

func removeLastMenuItem(from items: inout [WingeomMenuItem]) -> Bool {
    guard !items.isEmpty else { return false }
    let last = items[items.count - 1]
    if !last.children.isEmpty {
        var children = last.children
        if removeLastMenuItem(from: &children) {
            items[items.count - 1] = WingeomMenuItem(
                title: last.title,
                enabled: last.enabled,
                shortcut: last.shortcut,
                children: children
            )
            return true
        }
    }
    items.removeLast()
    return true
}

func trimLastMenuItem(in menus: inout [WingeomMenu]) -> Bool {
    guard !menus.isEmpty else { return false }
    for index in stride(from: menus.count - 1, through: 0, by: -1) {
        if menus[index].items.isEmpty { continue }
        var items = menus[index].items
        if removeLastMenuItem(from: &items) {
            menus[index] = WingeomMenu(
                title: menus[index].title,
                enabled: menus[index].enabled,
                items: items
            )
            return true
        }
    }
    return false
}

func fitMenuState(
    _ state: WingeomMenuState,
    inst: String,
    seq: UInt64
) -> WingeomMenuState? {
    var menus = state.menus
    while true {
        let candidate = WingeomMenuState(
            pid: state.pid,
            bundle: state.bundle,
            app: state.app,
            menus: menus
        )
        if let body = encodeObject(menuBarObject(candidate, inst: inst, seq: seq)),
           body.count + 1 <= WingeomV2.menuLineLimit - 32 {
            return candidate
        }
        if !trimLastMenuItem(in: &menus) {
            if menus.isEmpty { return nil }
            menus.removeLast()
        }
    }
}

// MARK: - v2 engine

final class WingeomV2: @unchecked Sendable {
    static let lineLimit = 120 * 1024
    static let deltaLimit = 96 * 1024
    static let activeWindow: TimeInterval = 2.0
    static let activeInterval: TimeInterval = 0.05
    static let idleInterval: TimeInterval = 0.25
    static let snapInterval: TimeInterval = 30.0
    static let heartbeatInterval: TimeInterval = 1.0
    static let maxWindows = 256
    static let menuPollInterval: TimeInterval = 0.5
    static let menuRefreshInterval: TimeInterval = 2.0
    static let maxMenus = 32
    static let maxMenuItems = 512
    static let maxMenuDepth = 4
    static let maxMenuTitleBytes = 128
    static let maxMenuShortcutBytes = 32
    static let menuLineLimit = 64 * 1024

    let inst: String
    let agentPid: pid_t
    var seq: UInt64 = 0
    var lastSent: WingeomState?
    var lastPollState: WingeomState?
    var lastChangeAt: TimeInterval = 0
    var lastEmitAt: TimeInterval = 0
    var lastSnapAt: TimeInterval = 0
    var knownIds: Set<UInt32> = []
    var timer: Timer?
    var lastDisp: (w: Int, h: Int) = (1, 1)
    var appCache: [Int32: (bundle: String, app: String)] = [:]
    var menuSeq: UInt64 = 1
    var lastMenuState: WingeomMenuState?
    var lastMenuEmitAt: TimeInterval = 0
    var lastMenuPollAt: TimeInterval = 0

    init(agentPid: pid_t) {
        self.agentPid = agentPid
        let value = UInt32.random(in: 0...UInt32.max)
        let hex = String(value, radix: 16)
        let pad = String(repeating: "0", count: max(0, 8 - hex.count))
        self.inst = pad + hex
    }

    func orphaned() -> Bool {
        if getppid() == 1 { return true }
        if agentPid > 0 && kill(agentPid, 0) != 0 { return true }
        return false
    }

    func start() {
        registerObservers()
        let now = currentTime()
        lastChangeAt = now
        lastEmitAt = now
        lastSnapAt = 0
        sendHello()
        scheduleNext(after: 0.0)
    }

    func registerObservers() {
        let center = NSWorkspace.shared.notificationCenter
        _ = center.addObserver(
            forName: NSWorkspace.didActivateApplicationNotification,
            object: nil,
            queue: OperationQueue.main
        ) { [weak self] note in
            autoreleasepool { self?.handleActivate(note) }
        }
        _ = center.addObserver(
            forName: NSWorkspace.didLaunchApplicationNotification,
            object: nil,
            queue: OperationQueue.main
        ) { [weak self] note in
            autoreleasepool { self?.handleLaunch(note) }
        }
        _ = center.addObserver(
            forName: NSWorkspace.didTerminateApplicationNotification,
            object: nil,
            queue: OperationQueue.main
        ) { [weak self] note in
            autoreleasepool { self?.handleTerminate(note) }
        }
        _ = center.addObserver(
            forName: NSWorkspace.activeSpaceDidChangeNotification,
            object: nil,
            queue: OperationQueue.main
        ) { [weak self] note in
            autoreleasepool { self?.handleSpace(note) }
        }
    }

    func scheduleNext(after delay: TimeInterval) {
        timer?.invalidate()
        let fire = Date(timeIntervalSinceNow: max(0.0, delay))
        let next = Timer(fire: fire, interval: 0.1, repeats: false) { [weak self] _ in
            self?.onTimer()
        }
        RunLoop.main.add(next, forMode: .common)
        timer = next
    }

    func onTimer() {
        timer = nil
        autoreleasepool {
            if orphaned() { exit(0) }
            tick()
        }
    }

    func tick() {
        let state = pollState()
        let pollFinished = currentTime()
        if let previous = lastPollState, previous != state {
            lastChangeAt = pollFinished
        }
        lastPollState = state

        let now = currentTime()
        let forceSnap = lastSent == nil || (now - lastSnapAt >= WingeomV2.snapInterval)
        if forceSnap {
            if let emitted = sendSnap(state) {
                lastSent = emitted
                lastSnapAt = currentTime()
            }
        } else if let last = lastSent {
            if last == state {
                if currentTime() - lastEmitAt >= WingeomV2.heartbeatInterval {
                    sendHeartbeat()
                }
            } else {
                switch sendDelta(from: last, to: state) {
                case .sent:
                    lastSent = state
                case .fallbackSnap:
                    if let emitted = sendSnap(state) {
                        lastSent = emitted
                        lastSnapAt = currentTime()
                    }
                case .skipped:
                    break
                }
            }
        }
        let menuNow = currentTime()
        if menuNow - lastMenuPollAt >= WingeomV2.menuPollInterval {
            lastMenuPollAt = menuNow
            pollMenuBar(now: menuNow)
        }
        let active = currentTime() - lastChangeAt < WingeomV2.activeWindow
        scheduleNext(after: active ? WingeomV2.activeInterval : WingeomV2.idleInterval)
    }

    // MARK: Menu bar feed

    func pollMenuBar(now: TimeInterval) {
        guard AXIsProcessTrusted() else {
            lastMenuState = nil
            return
        }
        guard let state = sampleMenuBar(),
              let fitted = fitMenuState(state, inst: inst, seq: menuSeq) else {
            lastMenuState = nil
            return
        }
        if lastMenuState != fitted || now - lastMenuEmitAt >= WingeomV2.menuRefreshInterval {
            if sendMenubar(fitted) {
                lastMenuState = fitted
                lastMenuEmitAt = now
            }
        }
    }

    func sendMenubar(_ state: WingeomMenuState) -> Bool {
        guard let body = encodeObject(menuBarObject(state, inst: inst, seq: menuSeq)) else {
            return false
        }
        var line = body
        line.append(0x0A)
        if line.count > WingeomV2.menuLineLimit { return false }
        if !writeAll(line) { exit(0) }
        menuSeq += 1
        return true
    }

    // MARK: Sampling

    func displayPoints() -> (w: Int, h: Int) {
        let bounds = CGDisplayBounds(CGMainDisplayID())
        var w = Int(bounds.width.rounded())
        var h = Int(bounds.height.rounded())
        if w <= 0 || h <= 0 {
            if let screen = NSScreen.main ?? NSScreen.screens.first {
                w = Int(screen.frame.width.rounded())
                h = Int(screen.frame.height.rounded())
            }
        }
        if w <= 0 || h <= 0 {
            w = lastDisp.w
            h = lastDisp.h
        }
        if w <= 0 { w = 1 }
        if h <= 0 { h = 1 }
        lastDisp = (w, h)
        return (w, h)
    }

    func displayScale() -> Double {
        let raw = Double(NSScreen.main?.backingScaleFactor
            ?? NSScreen.screens.first?.backingScaleFactor ?? 1.0)
        if !raw.isFinite { return 1.0 }
        return min(8.0, max(0.5, raw))
    }

    func currentFrontPid() -> Int32? {
        guard let app = NSWorkspace.shared.frontmostApplication else { return nil }
        let pid = app.processIdentifier
        return pid > 0 ? pid : nil
    }

    func menuBar(dispWidth: Int) -> WingeomMenuBar? {
        guard let screen = NSScreen.main ?? NSScreen.screens.first else { return nil }
        let h = Int((screen.frame.maxY - screen.visibleFrame.maxY).rounded())
        if h <= 0 || h > 4096 { return nil }
        let left = Int((screen.auxiliaryTopLeftArea?.width ?? 0).rounded())
        let right = Int((screen.auxiliaryTopRightArea?.width ?? 0).rounded())
        let x0 = min(max(left, 0), dispWidth)
        let x1 = min(max(dispWidth - right, 0), dispWidth)
        if x0 >= x1 { return nil }
        return WingeomMenuBar(h: h, x0: x0, x1: x1)
    }

    func runningInfo(_ pid: Int32) -> (bundle: String, app: String) {
        if let cached = appCache[pid] { return cached }
        let application = NSRunningApplication(processIdentifier: pid)
        let info = (
            bundle: cleanString(application?.bundleIdentifier, maxBytes: 128),
            app: cleanString(application?.localizedName, maxBytes: 128)
        )
        appCache[pid] = info
        return info
    }

    func windowIdentifier(_ raw: [CFString: Any]) -> UInt32? {
        guard let number = raw[kCGWindowNumber] as? NSNumber else { return nil }
        let identifier = number.uint32Value
        return identifier > 0 ? identifier : nil
    }

    func parseWindow(
        _ raw: [CFString: Any],
        onScreen: Bool,
        requireOwner: Bool
    ) -> WingeomWindow? {
        guard let layerNumber = raw[kCGWindowLayer] as? NSNumber,
              let idNumber = raw[kCGWindowNumber] as? NSNumber,
              let pidNumber = raw[kCGWindowOwnerPID] as? NSNumber,
              let alphaNumber = raw[kCGWindowAlpha] as? NSNumber else {
            return nil
        }
        let layer = layerNumber.int32Value
        let identifier = idNumber.uint32Value
        let pid = pidNumber.int32Value
        let alpha = alphaNumber.doubleValue
        if identifier == 0 || layer < 0 || pid <= 0 || !(alpha > 0.01) {
            return nil
        }
        guard let bounds = raw[kCGWindowBounds] as? NSDictionary,
              let rect = CGRect(dictionaryRepresentation: bounds) else {
            return nil
        }
        if !rect.origin.x.isFinite || !rect.origin.y.isFinite
            || !rect.width.isFinite || !rect.height.isFinite {
            return nil
        }
        if rect.width < 32 || rect.height < 32 { return nil }
        let ownerName = cleanString(raw[kCGWindowOwnerName] as? String, maxBytes: 128)
        let info = runningInfo(pid)
        var app = info.app.isEmpty ? ownerName : info.app
        if requireOwner && app.isEmpty { return nil }
        if app.isEmpty { app = "?" }
        let bundle = info.bundle
        let rawTitle = cleanString(raw[kCGWindowName] as? String, maxBytes: 512)
        let title: String? = rawTitle.isEmpty ? nil : rawTitle
        let x = Int32(clamping: Int(rect.minX.rounded()))
        let y = Int32(clamping: Int(rect.minY.rounded()))
        let w = Int32(clamping: min(65535, max(0, Int(rect.width.rounded()))))
        let h = Int32(clamping: min(65535, max(0, Int(rect.height.rounded()))))
        // On-screen windows are not minimized; only off-screen known windows
        // pay for the Accessibility lookup.
        let minimized = onScreen ? false : axMinimized(pid: pid, bounds: rect)
        return WingeomWindow(
            id: identifier,
            pid: pid,
            layer: layer,
            z: 0,
            bundle: bundle,
            app: app,
            title: title,
            x: x,
            y: y,
            w: w,
            h: h,
            onScreen: onScreen,
            minimized: minimized
        )
    }

    func pollState() -> WingeomState {
        let sr = CGPreflightScreenCaptureAccess()
        let disp = displayPoints()
        let scale = displayScale()
        let front = currentFrontPid()
        let menubar = menuBar(dispWidth: disp.w)
        let onScreenList = (CGWindowListCopyWindowInfo(
            [.optionOnScreenOnly, .excludeDesktopElements],
            kCGNullWindowID
        ) as? [[CFString: Any]]) ?? []
        let allList = (CGWindowListCopyWindowInfo(
            [.optionAll, .excludeDesktopElements],
            kCGNullWindowID
        ) as? [[CFString: Any]]) ?? []
        appCache.removeAll(keepingCapacity: true)

        var windows: [WingeomWindow] = []
        var seen = Set<UInt32>()
        var truncated = false
        // 1) On-screen windows, authoritative CG front-to-back order.
        for raw in onScreenList {
            guard let parsed = parseWindow(raw, onScreen: true, requireOwner: false) else {
                continue
            }
            if windows.count >= WingeomV2.maxWindows {
                truncated = true
                continue
            }
            if seen.insert(parsed.id).inserted {
                windows.append(parsed)
            }
        }
        // 2) Known (previously seen) windows now off-screen: minimized,
        // hidden or on another Space. Appended after all on-screen windows.
        if !knownIds.isEmpty {
            for raw in allList {
                guard let identifier = windowIdentifier(raw),
                      knownIds.contains(identifier),
                      !seen.contains(identifier) else {
                    continue
                }
                if windows.count >= WingeomV2.maxWindows {
                    truncated = true
                    break
                }
                guard let parsed = parseWindow(raw, onScreen: false, requireOwner: true) else {
                    continue
                }
                if seen.insert(parsed.id).inserted {
                    windows.append(parsed)
                }
            }
        }
        for index in windows.indices {
            windows[index].z = Int32(index)
        }
        knownIds = Set(windows.map { $0.id })
        return WingeomState(
            dispW: disp.w,
            dispH: disp.h,
            scale: scale,
            frontPid: front,
            sr: sr,
            menubar: menubar,
            windows: windows,
            truncated: truncated
        )
    }

    // MARK: Events

    func application(from note: Notification) -> NSRunningApplication? {
        guard let info = note.userInfo else { return nil }
        for value in info.values {
            if let app = value as? NSRunningApplication { return app }
        }
        return nil
    }

    func noteActivity() {
        lastChangeAt = currentTime()
        scheduleNext(after: 0.0)
    }

    func handleActivate(_ note: Notification) {
        if let app = application(from: note) ?? NSWorkspace.shared.frontmostApplication {
            sendApplicationEvent("activate", app: app)
        }
        noteActivity()
    }

    func handleLaunch(_ note: Notification) {
        if let app = application(from: note) {
            sendApplicationEvent("launch", app: app)
        }
        noteActivity()
    }

    func handleTerminate(_ note: Notification) {
        if let app = application(from: note) {
            sendApplicationEvent("terminate", app: app)
        }
        noteActivity()
    }

    func handleSpace(_ note: Notification) {
        var spaceId: UInt64 = 0
        if let info = note.userInfo {
            for key in ["CGSSpaceID", "NSWorkspaceActiveSpaceID", "space_id"] {
                if let number = info[AnyHashable(key)] as? NSNumber {
                    spaceId = number.uint64Value
                    break
                }
            }
        }
        let object: [String: Any] = [
            "v": 2,
            "type": "space",
            "inst": inst,
            "seq": Int(seq),
            "t": nowMs(),
            "space_id": Int(clamping: spaceId),
        ]
        _ = sendObject(object)
        noteActivity()
    }

    func sendApplicationEvent(_ type: String, app: NSRunningApplication) {
        let bundle = cleanString(app.bundleIdentifier, maxBytes: 128)
        var name = cleanString(app.localizedName, maxBytes: 128)
        if name.isEmpty { name = bundle.isEmpty ? "?" : bundle }
        let object: [String: Any] = [
            "v": 2,
            "type": type,
            "inst": inst,
            "seq": Int(seq),
            "t": nowMs(),
            "pid": Int(app.processIdentifier),
            "bundle": bundle,
            "app": name,
        ]
        _ = sendObject(object)
    }

    // MARK: Emission

    @discardableResult
    func sendObject(_ object: [String: Any]) -> Bool {
        guard let body = encodeObject(object) else { return false }
        var line = body
        line.append(0x0A)
        if line.count > WingeomV2.lineLimit { return false }
        if !writeAll(line) { exit(0) }
        lastEmitAt = currentTime()
        seq += 1
        return true
    }

    func sendHello() {
        let disp = displayPoints()
        let sr = CGPreflightScreenCaptureAccess()
        let object: [String: Any] = [
            "v": 2,
            "type": "hello",
            "inst": inst,
            "seq": Int(seq),
            "t": nowMs(),
            "arch": "x86_64",
            "sr": sr,
            "disp": [disp.w, disp.h],
            "scale": displayScale(),
        ]
        _ = sendObject(object)
    }

    func sendHeartbeat() {
        let object: [String: Any] = [
            "v": 2,
            "type": "hb",
            "inst": inst,
            "seq": Int(seq),
            "t": nowMs(),
        ]
        _ = sendObject(object)
    }

    func headerObject(
        type: String,
        state: WingeomState,
        truncated: Bool,
        includeMenubarNull: Bool
    ) -> [String: Any] {
        var object: [String: Any] = [
            "v": 2,
            "type": type,
            "inst": inst,
            "seq": Int(seq),
            "t": nowMs(),
            "disp": [state.dispW, state.dispH],
            "scale": state.scale,
            "sr": state.sr,
        ]
        if let pid = state.frontPid {
            object["front_pid"] = Int(pid)
        } else {
            object["front_pid"] = NSNull()
        }
        if let menubar = state.menubar {
            object["menubar"] = menubar.jsonObject()
        } else if includeMenubarNull {
            object["menubar"] = NSNull()
        }
        if truncated {
            object["truncated"] = true
        }
        return object
    }

    /// Emits a full snap; if the serialized line exceeds the 120 KiB line
    /// cap, trailing windows are dropped (with `truncated: true`) until it
    /// fits. Returns the state actually sent, or nil when nothing was sent.
    func sendSnap(_ state: WingeomState) -> WingeomState? {
        var count = state.windows.count
        while true {
            let subset = Array(state.windows.prefix(count))
            let trimmed = count < state.windows.count
            let truncated = state.truncated || trimmed
            var object = headerObject(
                type: "snap",
                state: state,
                truncated: truncated,
                includeMenubarNull: false
            )
            object["windows"] = subset.map { $0.jsonObject() }
            if let body = encodeObject(object), body.count + 1 <= WingeomV2.lineLimit {
                guard sendObject(object) else { return nil }
                var emitted = state
                emitted.windows = subset
                emitted.truncated = truncated
                return emitted
            }
            if count == 0 { return nil }
            count = max(0, count - max(1, count / 8))
        }
    }

    func sendDelta(from last: WingeomState, to state: WingeomState) -> DeltaOutcome {
        var lastById: [UInt32: WingeomWindow] = [:]
        for window in last.windows {
            lastById[window.id] = window
        }
        var currentIds = Set<UInt32>()
        for window in state.windows {
            currentIds.insert(window.id)
        }
        var put: [[String: Any]] = []
        var hasNew = false
        for window in state.windows {
            if let old = lastById[window.id] {
                if !old.sameContent(window) {
                    put.append(window.jsonObject())
                }
            } else {
                put.append(window.jsonObject())
                hasNew = true
            }
        }
        var del: [Int] = []
        for window in last.windows where !currentIds.contains(window.id) {
            del.append(Int(window.id))
        }
        let oldOrder = last.windows.map { $0.id }
        let newOrder = state.windows.map { $0.id }
        let includeOrder = hasNew || oldOrder != newOrder
        var object = headerObject(
            type: "delta",
            state: state,
            truncated: state.truncated,
            includeMenubarNull: true
        )
        object["put"] = put
        object["del"] = del
        if includeOrder {
            object["order"] = newOrder.map { Int($0) }
        }
        guard let body = encodeObject(object) else { return .fallbackSnap }
        if body.count + 1 > WingeomV2.deltaLimit { return .fallbackSnap }
        if sendObject(object) { return .sent }
        return .skipped
    }
}

// MARK: - Legacy v1 mode

func runV1(agentPid: pid_t) {
    let options: CGWindowListOption = [.optionOnScreenOnly, .excludeDesktopElements]
    var tick = 0
    var screenAccess = CGPreflightScreenCaptureAccess()
    while true {
        if getppid() == 1 { exit(0) }
        if agentPid > 0 && kill(agentPid, 0) != 0 { exit(0) }
        tick += 1
        if tick % 240 == 0 { screenAccess = CGPreflightScreenCaptureAccess() }
        autoreleasepool {
            let frontPid = NSWorkspace.shared.frontmostApplication?.processIdentifier ?? -1
            let display = CGDisplayBounds(CGMainDisplayID())
            var parts: [String] = []
            let list = (CGWindowListCopyWindowInfo(options, kCGNullWindowID)
                as? [[CFString: Any]]) ?? []
            for window in list {
                guard let layer = window[kCGWindowLayer] as? Int32, layer == 0,
                      let alpha = window[kCGWindowAlpha] as? Double, alpha > 0.01,
                      let id = window[kCGWindowNumber] as? CGWindowID,
                      let pid = window[kCGWindowOwnerPID] as? pid_t,
                      let boundsDict = window[kCGWindowBounds] as? NSDictionary,
                      let rect = CGRect(dictionaryRepresentation: boundsDict),
                      rect.width >= 32, rect.height >= 32
                else { continue }
                let name = NSRunningApplication(processIdentifier: pid)?.localizedName
                    ?? (window[kCGWindowOwnerName] as? String) ?? "?"
                parts.append(
                    "{\"id\":\(id),\"pid\":\(pid),\"app\":\"\(jsonEscape(name))\","
                        + "\"x\":\(Int(rect.minX)),\"y\":\(Int(rect.minY)),"
                        + "\"w\":\(Int(rect.width)),\"h\":\(Int(rect.height))}"
                )
            }
            let stamp = Int64(Date().timeIntervalSince1970 * 1000)
            var line = "{\"t\":\(stamp),\"sr\":\(screenAccess),\"front_pid\":\(frontPid),"
            line += "\"disp\":[\(Int(display.width)),\(Int(display.height))],"
            line += "\"wins\":[\(parts.joined(separator: ","))]}\n"
            if let data = line.data(using: .utf8) {
                if !writeAll(data) { exit(0) }
            }
        }
        Thread.sleep(forTimeInterval: 0.25)
    }
}

// MARK: - v2 main loop

func runV2(agentPid: pid_t) {
    let engine = WingeomV2(agentPid: agentPid)
    engine.start()
    while true {
        autoreleasepool {
            _ = RunLoop.main.run(mode: .default, before: Date(timeIntervalSinceNow: 3600))
        }
        if engine.orphaned() { exit(0) }
    }
}

// MARK: - Entry

_ = signal(SIGPIPE, SIG_IGN)
let agentPid = pid_t(ProcessInfo.processInfo.environment["REIMS_AGENT_PID"] ?? "") ?? 0
if CommandLine.arguments.contains("--v2") {
    runV2(agentPid: agentPid)
} else {
    runV1(agentPid: agentPid)
}
