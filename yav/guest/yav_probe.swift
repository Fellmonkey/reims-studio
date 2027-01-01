// yav_probe: Gate 0 instrument for macOS guest window capture, accessibility,
// window control and background input.
//
// One-shot CLI; every subcommand prints a single bounded JSON object to
// stdout and exits. Failures print a JSON error object to stdout and exit
// nonzero (2 = usage, 3 = missing TCC permission, 1 = runtime failure).
// No screen-recording video encoding is performed: capture-window asks
// ScreenCaptureKit for raw 32BGRA IOSurface-backed pixel buffers only.
//
// Subcommands:
//   windows           SCShareableContent.current windows/displays compared
//                     with CGWindowListCopyWindowInfo (frame/shadow margins)
//   capture-window    SCStream over SCContentFilter(desktopIndependentWindow:)
//                     with frame statistics plus IOSurface/Metal alias
//                     instrumentation (no encode; optional first-frame raw
//                     BGRA or PPM dump)
//   alias-test        SCStream over the same window with queueDepth=3 raw
//                     32BGRA frames, aliasing up to 3 IOSurface-backed
//                     CVPixelBuffers to MTLTextures via CVMetalTextureCache
//                     (zero-copy; no lock/copy of pixel bytes, no encode)
//   ax-dump           bounded Accessibility tree dump
//   ax-menu           app kAXMenuBarAttribute tree (titles, actions, shortcuts)
//   ax-press          locate an AX element and perform kAXPressAction
//   ax-resize         set an AX window's kAXSizeAttribute / kAXPositionAttribute
//   bg-input          post a CGEvent to one pid via dynamically resolved
//                     SLEventPostToPid (no private headers, no cursor move);
//                     effect is not asserted
//
// Permissions: windows/capture-window/alias-test require Screen Recording;
// ax-* require Accessibility (AXIsProcessTrusted). bg-input reports
// trust/preflight but does not require them to attempt the call. Only public
// APIs plus dlsym of SLEventPostToPid are used.
//
// Build (universal example):
//   swiftc -O -swift-version 5 -target arm64e-apple-macosx14.0 yav_probe.swift -o yav_probe.arm64e
//   swiftc -O -swift-version 5 -target x86_64-apple-macosx14.0 yav_probe.swift -o yav_probe.x86_64
//   lipo -create yav_probe.arm64e yav_probe.x86_64 -output yav_probe
//   codesign --force --sign - yav_probe

import AppKit
import ApplicationServices
import CoreGraphics
import CoreMedia
import CoreVideo
import Darwin
import Dispatch
import Foundation
import IOSurface
import Metal
import ScreenCaptureKit

let probeVersion = "0.1.0"

// MARK: - Shared helpers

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

func roundTo(_ value: Double, _ places: Int) -> Double {
    guard value.isFinite else { return 0.0 }
    let factor = pow(10.0, Double(places))
    let rounded = (value * factor).rounded() / factor
    return rounded.isFinite ? rounded : 0.0
}

func isoNow() -> String {
    let formatter = ISO8601DateFormatter()
    formatter.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
    return formatter.string(from: Date())
}

func hostArch() -> String {
    #if arch(arm64)
    return "arm64"
    #elseif arch(x86_64)
    return "x86_64"
    #else
    return "unknown"
    #endif
}

func fourCharCode(_ value: UInt32) -> String {
    let bytes: [UInt8] = [
        UInt8((value >> 24) & 0xFF),
        UInt8((value >> 16) & 0xFF),
        UInt8((value >> 8) & 0xFF),
        UInt8(value & 0xFF),
    ]
    var out = ""
    for byte in bytes {
        if byte >= 0x20 && byte < 0x7F {
            out.append(Character(UnicodeScalar(byte)))
        } else {
            out += String(format: "\\x%02x", Int(byte))
        }
    }
    return out
}

func rectJSON(_ rect: CGRect) -> [String: Any] {
    return [
        "x": roundTo(Double(rect.origin.x), 3),
        "y": roundTo(Double(rect.origin.y), 3),
        "width": roundTo(Double(rect.width), 3),
        "height": roundTo(Double(rect.height), 3),
    ]
}

func pointJSON(_ point: CGPoint) -> [String: Any] {
    return [
        "x": roundTo(Double(point.x), 3),
        "y": roundTo(Double(point.y), 3),
    ]
}

func sizeJSON(_ size: CGSize) -> [String: Any] {
    return [
        "width": roundTo(Double(size.width), 3),
        "height": roundTo(Double(size.height), 3),
    ]
}

func errorInfo(_ error: Error) -> [String: Any] {
    let ns = error as NSError
    return [
        "domain": cleanString(ns.domain, maxBytes: 128),
        "code": ns.code,
        "description": cleanString(ns.localizedDescription, maxBytes: 512),
    ]
}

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

func emitJSON(_ object: [String: Any]) {
    guard JSONSerialization.isValidJSONObject(object) else {
        let fallback = "{\"ok\":false,\"error\":\"json_encode_failed\",\"message\":\"object was not valid JSON\"}\n"
        _ = writeAll(Data(fallback.utf8))
        return
    }
    do {
        let data = try JSONSerialization.data(withJSONObject: object, options: [.sortedKeys])
        var line = data
        line.append(0x0A)
        if !writeAll(line) { exit(0) }
    } catch {
        let fallback = "{\"ok\":false,\"error\":\"json_encode_failed\"}\n"
        _ = writeAll(Data(fallback.utf8))
    }
}

var currentCommand = "yav_probe"

func fail(_ errorCode: String, _ message: String, exit code: Int32, extra: [String: Any] = [:]) -> Never {
    var object: [String: Any] = [
        "ok": false,
        "command": currentCommand,
        "error": errorCode,
        "message": message,
        "exit_code": Int(code),
        "timestamp_utc": isoNow(),
    ]
    for (key, value) in extra {
        object[key] = value
    }
    emitJSON(object)
    exit(code)
}

func usageFail(_ message: String) -> Never {
    fail("usage_error", message, exit: 2)
}

// MARK: - Argument parsing

struct ParsedArgs {
    var values: [String: String] = [:]
    var flags: Set<String> = []
    var positional: [String] = []
}

func parseOptions(
    _ args: [String],
    valueOptions: Set<String>,
    flagOptions: Set<String>,
    maxPositional: Int
) -> ParsedArgs {
    var parsed = ParsedArgs()
    var index = 0
    var endOfOptions = false
    while index < args.count {
        let arg = args[index]
        if endOfOptions {
            parsed.positional.append(arg)
            index += 1
            continue
        }
        if arg == "--" {
            endOfOptions = true
            index += 1
            continue
        }
        if arg.hasPrefix("--") {
            let body = String(arg.dropFirst(2))
            var name = body
            var inlineValue: String? = nil
            if let eq = body.firstIndex(of: "=") {
                name = String(body[..<eq])
                inlineValue = String(body[body.index(after: eq)...])
            }
            if flagOptions.contains(name) {
                if inlineValue != nil {
                    usageFail("option --\(name) does not take a value")
                }
                parsed.flags.insert(name)
                index += 1
                continue
            }
            if valueOptions.contains(name) {
                if let value = inlineValue {
                    parsed.values[name] = value
                    index += 1
                } else {
                    guard index + 1 < args.count else {
                        usageFail("option --\(name) requires a value")
                    }
                    parsed.values[name] = args[index + 1]
                    index += 2
                }
                continue
            }
            usageFail("unknown option --\(name)")
        }
        if arg.hasPrefix("-") && arg.count > 1 && Int(arg) == nil {
            usageFail("unknown option \(arg)")
        }
        parsed.positional.append(arg)
        index += 1
    }
    if parsed.positional.count > maxPositional {
        usageFail("unexpected argument '\(parsed.positional[maxPositional])'")
    }
    return parsed
}

func intArg(_ parsed: ParsedArgs, _ name: String, min: Int, max: Int, default defaultValue: Int) -> Int {
    guard let raw = parsed.values[name] else { return defaultValue }
    guard let value = Int(raw), value >= min, value <= max else {
        usageFail("--\(name) must be an integer in \(min)...\(max)")
    }
    return value
}

func doubleArg(_ parsed: ParsedArgs, _ name: String, min: Double, max: Double, default defaultValue: Double) -> Double {
    guard let raw = parsed.values[name] else { return defaultValue }
    guard let value = Double(raw), value.isFinite, value >= min, value <= max else {
        usageFail("--\(name) must be a finite number in \(min)...\(max)")
    }
    return value
}

func requiredDoubleArg(_ parsed: ParsedArgs, _ name: String, min: Double, max: Double) -> Double {
    guard parsed.values[name] != nil else {
        usageFail("--\(name) is required")
    }
    return doubleArg(parsed, name, min: min, max: max, default: 0)
}

func optionalDoubleArg(_ parsed: ParsedArgs, _ name: String, min: Double, max: Double) -> Double? {
    guard parsed.values[name] != nil else { return nil }
    return doubleArg(parsed, name, min: min, max: max, default: 0)
}

func pidFromString(_ raw: String, option: String = "--pid") -> pid_t {
    guard let value = Int32(raw), value > 0 else {
        usageFail("\(option) must be a positive integer")
    }
    return value
}

// MARK: - Run-loop-friendly waits and ScreenCaptureKit bridge

// Waits while pumping the current run loop so completion handlers delivered on
// the main queue cannot deadlock a blocking CLI wait.
func waitForSemaphore(_ semaphore: DispatchSemaphore, timeout: TimeInterval) -> Bool {
    let deadline = Date(timeIntervalSinceNow: timeout)
    while true {
        if semaphore.wait(timeout: .now()) == .success {
            return true
        }
        if Date() >= deadline {
            return false
        }
        let slice = min(0.02, max(0.001, deadline.timeIntervalSinceNow))
        let ran = RunLoop.current.run(mode: .default, before: Date(timeIntervalSinceNow: slice))
        if !ran {
            _ = usleep(5_000)
        }
    }
}

func pumpRunLoop(for duration: TimeInterval) {
    let deadline = Date(timeIntervalSinceNow: duration)
    while true {
        let remaining = deadline.timeIntervalSinceNow
        if remaining <= 0 { break }
        let slice = min(0.02, remaining)
        let ran = RunLoop.current.run(mode: .default, before: Date(timeIntervalSinceNow: slice))
        if !ran {
            _ = usleep(5_000)
        }
    }
}

final class ResultBox<T>: @unchecked Sendable {
    private let lock = NSLock()
    private var stored: Result<T, Error>?

    func set(_ result: Result<T, Error>) {
        lock.lock()
        stored = result
        lock.unlock()
    }

    func get() -> Result<T, Error>? {
        lock.lock()
        defer { lock.unlock() }
        return stored
    }
}

func currentShareableContent() -> Result<SCShareableContent, Error> {
    let semaphore = DispatchSemaphore(value: 0)
    let box = ResultBox<SCShareableContent>()
    Task {
        do {
            let content = try await SCShareableContent.current
            box.set(.success(content))
        } catch {
            box.set(.failure(error))
        }
        semaphore.signal()
    }
    _ = waitForSemaphore(semaphore, timeout: 60.0)
    if let result = box.get() {
        return result
    }
    let fallback = NSError(
        domain: "studio.reims.yav_probe",
        code: 1,
        userInfo: [NSLocalizedDescriptionKey: "SCShareableContent.current returned no result"]
    )
    return .failure(fallback)
}

// MARK: - Display / window helpers

func displayScaleFactor(_ displayID: CGDirectDisplayID) -> Double {
    for screen in NSScreen.screens {
        let key = NSDeviceDescriptionKey(rawValue: "NSScreenNumber")
        if let number = screen.deviceDescription[key] as? NSNumber,
           number.uint32Value == displayID {
            let scale = Double(screen.backingScaleFactor)
            return scale.isFinite && scale > 0 ? scale : 1.0
        }
    }
    return 1.0
}

func bestDisplayID(for rect: CGRect, displays: [SCDisplay]) -> CGDirectDisplayID? {
    var best: SCDisplay? = nil
    var bestArea: CGFloat = 0
    for display in displays {
        let intersection = display.frame.intersection(rect)
        if !intersection.isNull && !intersection.isEmpty {
            let area = intersection.width * intersection.height
            if area > bestArea {
                bestArea = area
                best = display
            }
        }
    }
    if best == nil {
        let center = CGPoint(x: rect.midX, y: rect.midY)
        best = displays.first { $0.frame.contains(center) }
    }
    return best?.displayID
}

func scWindowJSON(_ window: SCWindow, displays: [SCDisplay]) -> [String: Any] {
    var entry: [String: Any] = [
        "window_id": Int(window.windowID),
        "pid": Int(window.owningApplication?.processID ?? 0),
        "bundle_id": cleanString(window.owningApplication?.bundleIdentifier, maxBytes: 128),
        "app_name": cleanString(window.owningApplication?.applicationName, maxBytes: 128),
        "frame": rectJSON(window.frame),
        "is_on_screen": window.isOnScreen,
        "layer": Int(window.windowLayer),
    ]
    let title = cleanString(window.title, maxBytes: 512)
    if !title.isEmpty {
        entry["title"] = title
    }
    if let displayID = bestDisplayID(for: window.frame, displays: displays) {
        entry["display_id"] = Int(displayID)
        entry["scale"] = roundTo(displayScaleFactor(displayID), 3)
    } else {
        entry["display_id"] = NSNull()
        entry["scale"] = 1.0
    }
    return entry
}

struct CGWindowRecord {
    let id: UInt32
    let pid: Int32
    let owner: String
    let title: String
    let bounds: CGRect
    let layer: Int
    let alpha: Double
    let onScreen: Bool
}

func readCGWindows() -> [CGWindowRecord] {
    let rawList = (CGWindowListCopyWindowInfo([.optionAll], kCGNullWindowID) as? [[CFString: Any]]) ?? []
    var records: [CGWindowRecord] = []
    for raw in rawList {
        guard let idNumber = raw[kCGWindowNumber] as? NSNumber,
              let boundsDict = raw[kCGWindowBounds] as? NSDictionary,
              let rect = CGRect(dictionaryRepresentation: boundsDict) else {
            continue
        }
        let id = idNumber.uint32Value
        if id == 0 { continue }
        let pid = (raw[kCGWindowOwnerPID] as? NSNumber)?.int32Value ?? 0
        let owner = cleanString(raw[kCGWindowOwnerName] as? String, maxBytes: 128)
        let title = cleanString(raw[kCGWindowName] as? String, maxBytes: 512)
        let layer = (raw[kCGWindowLayer] as? NSNumber)?.intValue ?? 0
        let alpha = (raw[kCGWindowAlpha] as? NSNumber)?.doubleValue ?? 1.0
        let onScreen = (raw[kCGWindowIsOnscreen] as? NSNumber)?.boolValue ?? false
        records.append(CGWindowRecord(
            id: id,
            pid: pid,
            owner: owner,
            title: title,
            bounds: rect,
            layer: layer,
            alpha: alpha.isFinite ? alpha : 0.0,
            onScreen: onScreen
        ))
    }
    return records
}

func cgWindowJSON(_ record: CGWindowRecord) -> [String: Any] {
    var entry: [String: Any] = [
        "window_id": Int(record.id),
        "pid": Int(record.pid),
        "owner": record.owner,
        "bounds": rectJSON(record.bounds),
        "layer": record.layer,
        "alpha": roundTo(record.alpha, 4),
        "is_on_screen": record.onScreen,
    ]
    if !record.title.isEmpty {
        entry["title"] = record.title
    }
    return entry
}

func compareSCWindowWithCG(_ window: SCWindow, cg: CGWindowRecord?) -> [String: Any] {
    var entry: [String: Any] = [
        "window_id": Int(window.windowID),
        "sc_frame": rectJSON(window.frame),
    ]
    guard let cg = cg else {
        entry["cg_match"] = false
        return entry
    }
    entry["cg_match"] = true
    entry["cg_bounds"] = rectJSON(cg.bounds)
    let sc = window.frame
    let cgRect = cg.bounds
    let left = Double(sc.minX - cgRect.minX)
    let top = Double(sc.minY - cgRect.minY)
    let right = Double(cgRect.maxX - sc.maxX)
    let bottom = Double(cgRect.maxY - sc.maxY)
    entry["delta_sc_minus_cg"] = [
        "x": roundTo(Double(sc.minX - cgRect.minX), 3),
        "y": roundTo(Double(sc.minY - cgRect.minY), 3),
        "width": roundTo(Double(sc.width - cgRect.width), 3),
        "height": roundTo(Double(sc.height - cgRect.height), 3),
    ]
    entry["margins_cg_minus_sc"] = [
        "left": roundTo(left, 3),
        "top": roundTo(top, 3),
        "right": roundTo(right, 3),
        "bottom": roundTo(bottom, 3),
    ]
    let cgContains = left >= -0.5 && top >= -0.5 && right >= -0.5 && bottom >= -0.5
    let larger = cgContains && (left > 0.5 || top > 0.5 || right > 0.5 || bottom > 0.5)
    entry["cg_bounds_contain_sc_frame"] = cgContains
    entry["shadow_margin_detected"] = larger
    entry["owner_matches"] = cg.pid == (window.owningApplication?.processID ?? 0)
    entry["cg_layer"] = cg.layer
    entry["sc_layer"] = Int(window.windowLayer)
    return entry
}

// MARK: - windows

func cmdWindows(_ args: [String]) {
    currentCommand = "windows"
    let parsed = parseOptions(args, valueOptions: ["max-windows"], flagOptions: ["json"], maxPositional: 0)
    let maxWindows = intArg(parsed, "max-windows", min: 1, max: 5000, default: 500)
    let cgLimit = 1000
    let preflight = CGPreflightScreenCaptureAccess()
    let axTrusted = AXIsProcessTrusted()

    if !preflight {
        fail(
            "screen_recording_not_granted",
            "Screen Recording permission is not granted (CGPreflightScreenCaptureAccess() == false); SCShareableContent.current cannot be queried",
            exit: 3,
            extra: ["screen_recording_preflight": false, "accessibility_trusted": axTrusted]
        )
    }

    let content: SCShareableContent
    switch currentShareableContent() {
    case .success(let value):
        content = value
    case .failure(let error):
        fail(
            "shareable_content_failed",
            "SCShareableContent.current failed: \(error.localizedDescription)",
            exit: 1,
            extra: [
                "screen_recording_preflight": preflight,
                "accessibility_trusted": axTrusted,
                "underlying_error": errorInfo(error),
            ]
        )
    }

    let notes: [String] = []
    var truncated = false

    var displayEntries: [[String: Any]] = []
    for display in content.displays.sorted(by: { $0.displayID < $1.displayID }) {
        let scale = displayScaleFactor(display.displayID)
        displayEntries.append([
            "display_id": Int(display.displayID),
            "frame": rectJSON(display.frame),
            "sc_width": Int(display.width),
            "sc_height": Int(display.height),
            "scale": roundTo(scale, 3),
            "is_main": display.displayID == CGMainDisplayID(),
        ])
    }

    let allSCWindows = content.windows.sorted { $0.windowID < $1.windowID }
    let scWindowTotal = allSCWindows.count
    var scWindows = allSCWindows
    if scWindows.count > maxWindows {
        scWindows = Array(scWindows.prefix(maxWindows))
        truncated = true
    }

    var scEntries: [[String: Any]] = []
    var comparisonEntries: [[String: Any]] = []
    let cgRecords = readCGWindows()
    var cgById: [UInt32: CGWindowRecord] = [:]
    for record in cgRecords where cgById[record.id] == nil {
        cgById[record.id] = record
    }
    let cgTotal = cgById.count
    for window in scWindows {
        scEntries.append(scWindowJSON(window, displays: content.displays))
        comparisonEntries.append(compareSCWindowWithCG(window, cg: cgById[window.windowID]))
    }
    let allSCIds = Set(allSCWindows.map { $0.windowID })
    let cgOnlyCount = cgById.keys.filter { !allSCIds.contains($0) }.count

    var cgEntries: [[String: Any]] = []
    for (order, record) in cgRecords.enumerated() {
        if cgEntries.count >= cgLimit {
            truncated = true
            break
        }
        var entry = cgWindowJSON(record)
        entry["order"] = order
        cgEntries.append(entry)
    }

    var matchedCount = 0
    for item in comparisonEntries {
        if (item["cg_match"] as? Bool) == true { matchedCount += 1 }
    }

    let output: [String: Any] = [
        "ok": true,
        "command": "windows",
        "timestamp_utc": isoNow(),
        "macos_version": cleanString(ProcessInfo.processInfo.operatingSystemVersionString, maxBytes: 128),
        "host_arch": hostArch(),
        "content_source": "SCShareableContent.current",
        "screen_recording_preflight": preflight,
        "accessibility_trusted": axTrusted,
        "displays": displayEntries,
        "windows": scEntries,
        "cg_windows": cgEntries,
        "comparison": comparisonEntries,
        "counts": [
            "sc_windows_total": scWindowTotal,
            "sc_windows_reported": scEntries.count,
            "displays": displayEntries.count,
            "cg_windows_total": cgTotal,
            "cg_windows_reported": cgEntries.count,
            "cg_only_count": cgOnlyCount,
            "matched": matchedCount,
            "unmatched_sc": comparisonEntries.count - matchedCount,
        ],
        "truncated": truncated,
        "notes": notes,
    ]
    emitJSON(output)
    exit(0)
}

// MARK: - IOSurface / Metal alias instrumentation

func metalStorageModeName(_ mode: MTLStorageMode) -> String {
    switch mode {
    case .shared: return "shared"
    case .managed: return "managed"
    case .private: return "private"
    default: return "other(\(mode.rawValue))"
    }
}

func metalPixelFormatName(_ format: MTLPixelFormat) -> String {
    if format == .bgra8Unorm { return "bgra8Unorm" }
    return "other(\(format.rawValue))"
}

// Aliases ScreenCaptureKit CVPixelBuffers to MTLTextures through a
// CVMetalTextureCache without locking the base address or copying pixel bytes.
// Only CVPixelBuffer/IOSurface metadata is read. The alias ring keeps at most
// `poolDepth` CVMetalTexture handles (queueDepth=3), replacing the oldest, and
// the cache is flushed once when capture stops.
final class MetalAliasTracker {
    private struct RingEntry {
        let cvTexture: CVMetalTexture
        let surfaceID: UInt32
    }

    private let poolDepthTarget: Int
    private let maxAliasSamples: Int
    private let maxSampleRecords: Int
    private let maxUniqueSurfaceIDs = 16

    private let lock = NSLock()
    private let device: MTLDevice?
    private let textureCache: CVMetalTextureCache?
    private let deviceName: String
    private let cacheCreateStatus: CVReturn?
    private let cacheCreated: Bool

    private var sampledCount = 0
    private var surfacesPresent = 0
    private var surfacesAbsent = 0
    private var aliasOKCount = 0
    private var aliasFailedCount = 0
    private var sameIOSurfaceOKCount = 0
    private var sameIOSurfaceMismatchCount = 0
    private var textureIOSurfaceUnavailableCount = 0
    private var propertyMismatchCount = 0
    private var aliasCapReached = false
    private var uniqueSurfaceIDs: [UInt32] = []
    private var uniqueSurfaceIDSet = Set<UInt32>()
    private var uniqueSurfaceIDsTruncated = false
    private var failureReasons: [String: Int] = [:]
    private var lastAliasCVReturn: Int?
    private var sampleRecords: [[String: Any]] = []
    private var ring: [RingEntry] = []
    private var ringSurfaceIDsAtFinish: [Int] = []
    private var ringEvictions = 0
    private var maxLiveAliasTextures = 0
    private var cacheFlushed = false
    private var finished = false

    init(poolDepth: Int = 3, maxSamples: Int = 240, maxSampleRecords: Int = 8) {
        self.poolDepthTarget = max(1, poolDepth)
        self.maxAliasSamples = max(1, maxSamples)
        self.maxSampleRecords = max(0, maxSampleRecords)
        let createdDevice = MTLCreateSystemDefaultDevice()
        self.device = createdDevice
        if let createdDevice = createdDevice {
            self.deviceName = cleanString(createdDevice.name, maxBytes: 128)
            var createdCache: CVMetalTextureCache?
            let status = CVMetalTextureCacheCreate(kCFAllocatorDefault, nil, createdDevice, nil, &createdCache)
            self.cacheCreateStatus = status
            if status == kCVReturnSuccess, let cache = createdCache {
                self.textureCache = cache
                self.cacheCreated = true
            } else {
                self.textureCache = nil
                self.cacheCreated = false
            }
        } else {
            self.deviceName = ""
            self.cacheCreateStatus = nil
            self.textureCache = nil
            self.cacheCreated = false
        }
    }

    private func noteFailureLocked(_ reason: String) {
        failureReasons[reason, default: 0] += 1
    }

    private func appendSampleRecordLocked(_ record: [String: Any]) {
        if sampleRecords.count < maxSampleRecords {
            sampleRecords.append(record)
        }
    }

    func record(pixelBuffer: CVPixelBuffer) {
        lock.lock()
        defer { lock.unlock() }
        if sampledCount >= maxAliasSamples {
            aliasCapReached = true
            return
        }
        sampledCount += 1
        let sampleIndex = sampledCount - 1

        let width = CVPixelBufferGetWidth(pixelBuffer)
        let height = CVPixelBufferGetHeight(pixelBuffer)
        let bytesPerRow = CVPixelBufferGetBytesPerRow(pixelBuffer)
        let pixelFormat = CVPixelBufferGetPixelFormatType(pixelBuffer)
        let cvPlaneCount = CVPixelBufferGetPlaneCount(pixelBuffer)

        var sampleRecord: [String: Any] = [
            "sample_index": sampleIndex,
            "width": width,
            "height": height,
            "bytes_per_row": bytesPerRow,
            "pixel_format_code": Int(pixelFormat),
            "pixel_format": fourCharCode(pixelFormat),
            "cv_plane_count": cvPlaneCount,
        ]

        guard let unmanagedSurface = CVPixelBufferGetIOSurface(pixelBuffer) else {
            surfacesAbsent += 1
            aliasFailedCount += 1
            noteFailureLocked("iosurface_absent")
            sampleRecord["surface_present"] = false
            sampleRecord["alias_attempted"] = false
            sampleRecord["alias_ok"] = false
            sampleRecord["alias_error"] = "iosurface_absent"
            sampleRecord["ring_live_textures"] = ring.count
            appendSampleRecordLocked(sampleRecord)
            return
        }

        let surface = unmanagedSurface.takeUnretainedValue()
        surfacesPresent += 1
        let surfaceID = IOSurfaceGetID(surface)
        let surfaceSeed = IOSurfaceGetSeed(surface)
        let surfaceWidth = IOSurfaceGetWidth(surface)
        let surfaceHeight = IOSurfaceGetHeight(surface)
        let surfaceBytesPerRow = IOSurfaceGetBytesPerRow(surface)
        let surfacePixelFormat = IOSurfaceGetPixelFormat(surface)
        let surfacePlaneCount = IOSurfaceGetPlaneCount(surface)
        if uniqueSurfaceIDSet.insert(surfaceID).inserted {
            if uniqueSurfaceIDs.count < maxUniqueSurfaceIDs {
                uniqueSurfaceIDs.append(surfaceID)
            } else {
                uniqueSurfaceIDsTruncated = true
            }
        }
        sampleRecord["surface_present"] = true
        sampleRecord["surface_id"] = Int(surfaceID)
        sampleRecord["surface_seed"] = Int(surfaceSeed)
        sampleRecord["surface_width"] = surfaceWidth
        sampleRecord["surface_height"] = surfaceHeight
        sampleRecord["surface_bytes_per_row"] = surfaceBytesPerRow
        sampleRecord["surface_pixel_format_code"] = Int(surfacePixelFormat)
        sampleRecord["surface_pixel_format"] = fourCharCode(surfacePixelFormat)
        sampleRecord["surface_plane_count"] = surfacePlaneCount

        var aliasAttempted = false
        var aliasError: String? = nil
        var textureRecord: [String: Any] = [:]

        if pixelFormat != kCVPixelFormatType_32BGRA {
            aliasError = "pixel_format_not_32bgra"
        } else if device == nil {
            aliasError = "metal_unavailable"
        } else if !cacheCreated || textureCache == nil {
            aliasError = "texture_cache_unavailable"
        } else if width <= 0 || height <= 0 {
            aliasError = "invalid_dimensions"
        } else if let cache = textureCache {
            aliasAttempted = true
            var cvTexture: CVMetalTexture?
            let attributes: [String: Any] = [
                kCVMetalTextureUsage as String: NSNumber(value: MTLTextureUsage.shaderRead.rawValue)
            ]
            let status = CVMetalTextureCacheCreateTextureFromImage(
                kCFAllocatorDefault,
                cache,
                pixelBuffer,
                attributes as CFDictionary,
                .bgra8Unorm,
                width,
                height,
                0,
                &cvTexture
            )
            lastAliasCVReturn = Int(status)
            if status != kCVReturnSuccess {
                aliasError = "create_texture_from_image_failed"
            } else if let cvTexture = cvTexture {
                if let texture = CVMetalTextureGetTexture(cvTexture) {
                    let textureWidth = texture.width
                    let textureHeight = texture.height
                    let textureFormat = texture.pixelFormat
                    let textureStorageMode = texture.storageMode
                    let textureUsage = texture.usage
                    var textureSurfaceID: UInt32? = nil
                    if let textureSurface = texture.iosurface {
                        textureSurfaceID = IOSurfaceGetID(textureSurface)
                    }
                    let sameSurface: Bool
                    if let textureSurfaceID = textureSurfaceID {
                        sameSurface = textureSurfaceID == surfaceID
                    } else {
                        sameSurface = false
                    }
                    textureRecord = [
                        "texture_width": textureWidth,
                        "texture_height": textureHeight,
                        "texture_pixel_format": metalPixelFormatName(textureFormat),
                        "texture_pixel_format_code": Int(textureFormat.rawValue),
                        "texture_storage_mode": metalStorageModeName(textureStorageMode),
                        "texture_usage_shader_read": textureUsage.contains(.shaderRead),
                        "texture_iosurface_matches": sameSurface,
                    ]
                    if let textureSurfaceID = textureSurfaceID {
                        textureRecord["texture_iosurface_id"] = Int(textureSurfaceID)
                    } else {
                        textureRecord["texture_iosurface_id"] = NSNull()
                    }
                    if textureWidth != width || textureHeight != height || textureFormat != .bgra8Unorm || !textureUsage.contains(.shaderRead) {
                        propertyMismatchCount += 1
                        aliasError = "texture_property_mismatch"
                    } else if let textureSurfaceID = textureSurfaceID {
                        if textureSurfaceID != surfaceID {
                            sameIOSurfaceMismatchCount += 1
                            aliasError = "texture_iosurface_mismatch"
                        } else {
                            sameIOSurfaceOKCount += 1
                            aliasOKCount += 1
                            if ring.count >= poolDepthTarget {
                                ring.removeFirst()
                                ringEvictions += 1
                            }
                            ring.append(RingEntry(cvTexture: cvTexture, surfaceID: surfaceID))
                            if ring.count > maxLiveAliasTextures {
                                maxLiveAliasTextures = ring.count
                            }
                        }
                    } else {
                        textureIOSurfaceUnavailableCount += 1
                        aliasError = "texture_iosurface_unavailable"
                    }
                } else {
                    aliasError = "texture_nil"
                }
            } else {
                aliasError = "cvmetal_texture_nil"
            }
        } else {
            aliasError = "texture_cache_unavailable"
        }

        if let aliasError = aliasError {
            aliasFailedCount += 1
            noteFailureLocked(aliasError)
            sampleRecord["alias_ok"] = false
            sampleRecord["alias_error"] = aliasError
        } else {
            sampleRecord["alias_ok"] = true
            sampleRecord["alias_error"] = NSNull()
        }
        sampleRecord["alias_attempted"] = aliasAttempted
        for (key, value) in textureRecord {
            sampleRecord[key] = value
        }
        sampleRecord["ring_live_textures"] = ring.count
        appendSampleRecordLocked(sampleRecord)
    }

    func finish() {
        lock.lock()
        defer { lock.unlock() }
        if finished { return }
        finished = true
        ringSurfaceIDsAtFinish = ring.map { Int($0.surfaceID) }
        ring.removeAll(keepingCapacity: false)
        if let cache = textureCache {
            CVMetalTextureCacheFlush(cache, 0)
            cacheFlushed = true
        }
    }

    private func primaryErrorLocked() -> String? {
        if sampledCount == 0 { return "no_frames" }
        if surfacesPresent == 0 { return "iosurface_absent" }
        if device == nil { return "metal_unavailable" }
        if !cacheCreated { return "texture_cache_unavailable" }
        if aliasFailedCount > 0 {
            if failureReasons.count == 1 {
                return failureReasons.keys.first
            }
            return "alias_failed"
        }
        if aliasOKCount == 0 { return "alias_failed" }
        return nil
    }

    private func passedLocked() -> Bool {
        return device != nil && cacheCreated && sampledCount > 0
            && surfacesPresent == sampledCount && aliasFailedCount == 0
            && aliasOKCount == sampledCount && sameIOSurfaceOKCount == aliasOKCount
            && propertyMismatchCount == 0
    }

    func errorCode() -> String? {
        lock.lock()
        defer { lock.unlock() }
        return primaryErrorLocked()
    }

    func passed() -> Bool {
        lock.lock()
        defer { lock.unlock() }
        return passedLocked()
    }

    func summary() -> [String: Any] {
        lock.lock()
        defer { lock.unlock() }
        let primaryError = primaryErrorLocked()
        var output: [String: Any] = [
            "ok": passedLocked(),
            "metal_available": device != nil,
            "device_name": deviceName,
            "cache_created": cacheCreated,
            "samples": sampledCount,
            "surfaces_present": surfacesPresent,
            "surfaces_absent": surfacesAbsent,
            "alias_ok": aliasOKCount,
            "alias_failed": aliasFailedCount,
            "unique_surfaces": uniqueSurfaceIDSet.count,
            "unique_surface_ids": uniqueSurfaceIDs.map { Int($0) },
            "unique_surface_ids_truncated": uniqueSurfaceIDsTruncated,
            "pool_depth_target": poolDepthTarget,
            "ring_capacity": poolDepthTarget,
            "ring_evictions": ringEvictions,
            "ring_surface_ids": ringSurfaceIDsAtFinish,
            "max_concurrent_alias_textures": maxLiveAliasTextures,
            "distinct_aliases": aliasOKCount,
            "same_iosurface_ok": sameIOSurfaceOKCount,
            "same_iosurface_mismatch": sameIOSurfaceMismatchCount,
            "same_iosurface_unavailable": textureIOSurfaceUnavailableCount,
            "texture_property_mismatches": propertyMismatchCount,
            "alias_samples_capped": aliasCapReached,
            "alias_sample_limit": maxAliasSamples,
            "cpu_copy_performed": false,
            "cache_flushed": cacheFlushed,
            "failure_reasons": failureReasons,
            "sample_records": sampleRecords,
        ]
        if let status = cacheCreateStatus {
            output["cache_create_status"] = Int(status)
        } else {
            output["cache_create_status"] = NSNull()
        }
        if let cvReturn = lastAliasCVReturn {
            output["last_alias_cv_return"] = cvReturn
        } else {
            output["last_alias_cv_return"] = NSNull()
        }
        if let primaryError = primaryError {
            output["primary_error"] = primaryError
        } else {
            output["primary_error"] = NSNull()
        }
        return output
    }
}

// MARK: - capture-window

typealias SLEventPostToPidFn = @convention(c) (pid_t, CGEvent) -> Void

func frameIntervalCMTime(fps: Double) -> CMTime {
    let rounded = fps.rounded()
    if abs(fps - rounded) < 1e-9 && rounded >= 1 && rounded <= 1000 {
        return CMTime(value: 1, timescale: CMTimeScale(rounded))
    }
    return CMTime(seconds: 1.0 / fps, preferredTimescale: 600_000_000)
}

func percentile(_ sorted: [Double], _ fraction: Double) -> Double {
    if sorted.isEmpty { return 0.0 }
    let rawIndex = Double(sorted.count - 1) * fraction
    let index = min(sorted.count - 1, max(0, Int(rawIndex.rounded())))
    return sorted[index]
}

func captureConfigInfo(
    width: Int,
    height: Int,
    derivedWidth: Int,
    derivedHeight: Int,
    widthOverridden: Bool,
    heightOverridden: Bool,
    fps: Double
) -> [String: Any] {
    return [
        "width": width,
        "height": height,
        "derived_width": derivedWidth,
        "derived_height": derivedHeight,
        "width_overridden": widthOverridden,
        "height_overridden": heightOverridden,
        "pixel_format": "32BGRA",
        "pixel_format_code": Int(kCVPixelFormatType_32BGRA),
        "shows_cursor": false,
        "ignore_shadows_single_window": true,
        "queue_depth": 3,
        "captures_audio": false,
        "fps": roundTo(fps, 3),
        "minimum_frame_interval_ms": roundTo(1000.0 / fps, 3),
        "iosurface_metal_alias": true,
        "alias_pool_depth": 3,
    ]
}

final class CaptureCollector: NSObject, SCStreamOutput, SCStreamDelegate {
    private let lock = NSLock()
    private let startWall: Double
    private let outputPath: String?
    private let outputFormat: String
    private let gapThresholdMs: Double
    private let aliasTracker: MetalAliasTracker
    private let maxStoredIntervals = 50_000
    private let maxGapRecords = 64
    private let maxDistinctChecksums = 256
    private let sampleColumns = 64
    private let sampleRows = 64

    private var sampleCount = 0
    private var frameCount = 0
    private var emptySampleCount = 0

    private var firstPtsMs: Double?
    private var lastPtsMs: Double?
    private var firstWallMs: Double?
    private var lastWallMs: Double?
    private var lastFrameWallMs: Double?

    private var ptsIntervals: [Double] = []
    private var ptsIntervalCount = 0
    private var ptsIntervalMin: Double?
    private var ptsIntervalMax: Double?
    private var ptsIntervalSum = 0.0

    private var wallIntervals: [Double] = []
    private var wallIntervalCount = 0
    private var wallIntervalMin: Double?
    private var wallIntervalMax: Double?
    private var wallIntervalSum = 0.0

    private var gapCount = 0
    private var gapRecords: [[String: Any]] = []

    private var observedPixelFormat: UInt32?
    private var observedWidth = 0
    private var observedHeight = 0
    private var observedBytesPerRow = 0

    private var firstChecksum: UInt64?
    private var lastChecksum: UInt64?
    private var firstMean: Double?
    private var firstVariance: Double?
    private var lastMean: Double?
    private var lastVariance: Double?
    private var distinctChecksums = Set<UInt64>()
    private var checksumTrackingCapped = false

    private var wroteOutput = false
    private var outputInfo: [String: Any]?
    private var writeError: String?
    private var streamStopError: String?

    init(
        startWall: Double,
        outputPath: String?,
        outputFormat: String,
        expectedIntervalMs: Double,
        aliasTracker: MetalAliasTracker
    ) {
        self.startWall = startWall
        self.outputPath = outputPath
        self.outputFormat = outputFormat
        self.gapThresholdMs = max(2.0 * expectedIntervalMs, 100.0)
        self.aliasTracker = aliasTracker
        super.init()
    }

    func stream(_ stream: SCStream, didOutputSampleBuffer sampleBuffer: CMSampleBuffer, of type: SCStreamOutputType) {
        guard type == .screen else { return }
        let wallMs = (ProcessInfo.processInfo.systemUptime - startWall) * 1000.0
        let ptsTime = CMSampleBufferGetPresentationTimeStamp(sampleBuffer)
        let ptsSeconds = CMTimeGetSeconds(ptsTime)
        let rawPtsMs = ptsSeconds.isFinite ? ptsSeconds * 1000.0 : wallMs

        lock.lock()
        defer { lock.unlock() }

        sampleCount += 1
        guard let pixelBuffer = CMSampleBufferGetImageBuffer(sampleBuffer) else {
            emptySampleCount += 1
            return
        }
        frameCount += 1

        if firstWallMs == nil {
            firstWallMs = wallMs
            firstPtsMs = rawPtsMs
        }
        if let previousWall = lastFrameWallMs, let previousPts = lastPtsMs {
            let wallDelta = wallMs - previousWall
            if wallDelta >= 0 {
                wallIntervalCount += 1
                wallIntervalSum += wallDelta
                wallIntervalMin = min(wallIntervalMin ?? wallDelta, wallDelta)
                wallIntervalMax = max(wallIntervalMax ?? wallDelta, wallDelta)
                if wallIntervals.count < maxStoredIntervals {
                    wallIntervals.append(wallDelta)
                }
                if wallDelta >= gapThresholdMs {
                    gapCount += 1
                    if gapRecords.count < maxGapRecords {
                        gapRecords.append([
                            "start_wall_ms": roundTo(previousWall, 3),
                            "end_wall_ms": roundTo(wallMs, 3),
                            "gap_ms": roundTo(wallDelta, 3),
                        ])
                    }
                }
            }
            let ptsDelta = rawPtsMs - previousPts
            if ptsDelta >= 0 {
                ptsIntervalCount += 1
                ptsIntervalSum += ptsDelta
                ptsIntervalMin = min(ptsIntervalMin ?? ptsDelta, ptsDelta)
                ptsIntervalMax = max(ptsIntervalMax ?? ptsDelta, ptsDelta)
                if ptsIntervals.count < maxStoredIntervals {
                    ptsIntervals.append(ptsDelta)
                }
            }
        }
        lastWallMs = wallMs
        lastPtsMs = rawPtsMs
        lastFrameWallMs = wallMs
        aliasTracker.record(pixelBuffer: pixelBuffer)
        inspectPixelsLocked(pixelBuffer)
    }

    func stream(_ stream: SCStream, didStopWithError error: Error) {
        lock.lock()
        let ns = error as NSError
        streamStopError = "\(cleanString(error.localizedDescription, maxBytes: 256)) (domain=\(ns.domain), code=\(ns.code))"
        lock.unlock()
    }

    private func inspectPixelsLocked(_ pixelBuffer: CVPixelBuffer) {
        let width = CVPixelBufferGetWidth(pixelBuffer)
        let height = CVPixelBufferGetHeight(pixelBuffer)
        let bytesPerRow = CVPixelBufferGetBytesPerRow(pixelBuffer)
        let format = CVPixelBufferGetPixelFormatType(pixelBuffer)
        if observedPixelFormat == nil {
            observedPixelFormat = format
            observedWidth = width
            observedHeight = height
            observedBytesPerRow = bytesPerRow
        }

        guard width > 0, height > 0, format == kCVPixelFormatType_32BGRA, bytesPerRow >= width * 4 else {
            if !wroteOutput && outputPath != nil {
                wroteOutput = true
                writeError = "first frame pixel format \(fourCharCode(format)) is not 32BGRA; output not written"
            }
            return
        }

        _ = CVPixelBufferLockBaseAddress(pixelBuffer, .readOnly)
        defer { _ = CVPixelBufferUnlockBaseAddress(pixelBuffer, .readOnly) }
        guard let base = CVPixelBufferGetBaseAddress(pixelBuffer) else {
            if !wroteOutput && outputPath != nil {
                wroteOutput = true
                writeError = "CVPixelBufferGetBaseAddress returned nil; output not written"
            }
            return
        }
        let bytes = base.assumingMemoryBound(to: UInt8.self)

        if !wroteOutput && outputPath != nil {
            wroteOutput = true
            writeFirstFrameLocked(bytes: bytes, width: width, height: height, bytesPerRow: bytesPerRow)
        }

        var hash: UInt64 = 0xcbf29ce484222325
        hash ^= UInt64(width); hash = hash &* 0x100000001b3
        hash ^= UInt64(height); hash = hash &* 0x100000001b3
        let cols = min(sampleColumns, width)
        let rows = min(sampleRows, height)
        let stepX = max(1, width / cols)
        let stepY = max(1, height / rows)
        var sumLuma = 0.0
        var sumSqLuma = 0.0
        var sampled = 0
        var y = 0
        while y < height {
            let row = bytes + y * bytesPerRow
            var x = 0
            while x < width {
                let pixel = row + x * 4
                let b = pixel[0]
                let g = pixel[1]
                let r = pixel[2]
                let a = pixel[3]
                hash ^= UInt64(b); hash = hash &* 0x100000001b3
                hash ^= UInt64(g); hash = hash &* 0x100000001b3
                hash ^= UInt64(r); hash = hash &* 0x100000001b3
                hash ^= UInt64(a); hash = hash &* 0x100000001b3
                let luma = 0.114 * Double(b) + 0.587 * Double(g) + 0.299 * Double(r)
                sumLuma += luma
                sumSqLuma += luma * luma
                sampled += 1
                x += stepX
            }
            y += stepY
        }
        let mean = sampled > 0 ? sumLuma / Double(sampled) : 0.0
        let variance = sampled > 0 ? max(0.0, sumSqLuma / Double(sampled) - mean * mean) : 0.0
        if firstChecksum == nil {
            firstChecksum = hash
            firstMean = mean
            firstVariance = variance
        }
        lastChecksum = hash
        lastMean = mean
        lastVariance = variance
        if distinctChecksums.contains(hash) {
            // already counted
        } else if distinctChecksums.count < maxDistinctChecksums {
            distinctChecksums.insert(hash)
        } else {
            checksumTrackingCapped = true
        }
    }

    private func writeFirstFrameLocked(bytes: UnsafePointer<UInt8>, width: Int, height: Int, bytesPerRow: Int) {
        guard let path = outputPath else { return }
        let url = URL(fileURLWithPath: path)
        do {
            if outputFormat == "ppm" {
                var data = Data()
                data.reserveCapacity(width * height * 3 + 32)
                let header = "P6\n\(width) \(height)\n255\n"
                data.append(contentsOf: header.utf8)
                var rgb = [UInt8](repeating: 0, count: width * 3)
                for row in 0..<height {
                    let rowPtr = bytes + row * bytesPerRow
                    for col in 0..<width {
                        let pixel = rowPtr + col * 4
                        rgb[col * 3] = pixel[2]
                        rgb[col * 3 + 1] = pixel[1]
                        rgb[col * 3 + 2] = pixel[0]
                    }
                    rgb.withUnsafeBufferPointer { buffer in
                        data.append(contentsOf: buffer)
                    }
                }
                try data.write(to: url)
                outputInfo = [
                    "path": path,
                    "format": "ppm",
                    "bytes": data.count,
                    "width": width,
                    "height": height,
                ]
            } else {
                var data = Data()
                data.reserveCapacity(width * height * 4)
                for row in 0..<height {
                    let rowPtr = bytes + row * bytesPerRow
                    data.append(contentsOf: UnsafeBufferPointer(start: rowPtr, count: width * 4))
                }
                try data.write(to: url)
                outputInfo = [
                    "path": path,
                    "format": "raw_bgra",
                    "bytes": data.count,
                    "width": width,
                    "height": height,
                ]
            }
        } catch {
            writeError = "failed to write \(path): \(cleanString(error.localizedDescription, maxBytes: 256))"
        }
    }

    private func intervalStats(
        stored: [Double],
        count: Int,
        minValue: Double?,
        maxValue: Double?,
        sum: Double
    ) -> [String: Any] {
        var stats: [String: Any] = ["count": count]
        if count == 0 { return stats }
        if let value = minValue { stats["min"] = roundTo(value, 3) }
        if let value = maxValue { stats["max"] = roundTo(value, 3) }
        stats["mean"] = roundTo(sum / Double(count), 3)
        if !stored.isEmpty {
            let sorted = stored.sorted()
            stats["p50"] = roundTo(percentile(sorted, 0.50), 3)
            stats["p95"] = roundTo(percentile(sorted, 0.95), 3)
            stats["p99"] = roundTo(percentile(sorted, 0.99), 3)
            stats["sampled"] = stored.count
        }
        return stats
    }

    func summary() -> [String: Any] {
        lock.lock()
        defer { lock.unlock() }
        var output: [String: Any] = [
            "samples": sampleCount,
            "frames": frameCount,
            "empty_samples": emptySampleCount,
            "distinct_frame_checksums": distinctChecksums.count,
            "checksum_tracking_capped": checksumTrackingCapped,
            "gap_count": gapCount,
            "gap_threshold_ms": roundTo(gapThresholdMs, 3),
            "gaps": gapRecords,
            "alias": aliasTracker.summary(),
        ]
        if let value = firstPtsMs { output["first_pts_ms"] = roundTo(value, 3) }
        if let value = lastPtsMs { output["last_pts_ms"] = roundTo(value, 3) }
        if let value = lastPtsMs, let first = firstPtsMs {
            output["pts_span_ms"] = roundTo(value - first, 3)
        }
        if let value = firstWallMs { output["first_wall_ms"] = roundTo(value, 3) }
        if let value = lastWallMs { output["last_wall_ms"] = roundTo(value, 3) }
        output["pts_intervals_ms"] = intervalStats(
            stored: ptsIntervals,
            count: ptsIntervalCount,
            minValue: ptsIntervalMin,
            maxValue: ptsIntervalMax,
            sum: ptsIntervalSum
        )
        output["wall_intervals_ms"] = intervalStats(
            stored: wallIntervals,
            count: wallIntervalCount,
            minValue: wallIntervalMin,
            maxValue: wallIntervalMax,
            sum: wallIntervalSum
        )
        if let format = observedPixelFormat {
            var observed: [String: Any] = [
                "pixel_format_code": Int(format),
                "pixel_format": fourCharCode(format),
                "width": observedWidth,
                "height": observedHeight,
                "bytes_per_row": observedBytesPerRow,
            ]
            if let value = firstChecksum {
                observed["first_checksum_fnv1a64"] = String(value)
                if let mean = firstMean { observed["first_mean_luma"] = roundTo(mean, 4) }
                if let variance = firstVariance { observed["first_variance_luma"] = roundTo(variance, 4) }
            }
            if let value = lastChecksum {
                observed["last_checksum_fnv1a64"] = String(value)
                if let mean = lastMean { observed["last_mean_luma"] = roundTo(mean, 4) }
                if let variance = lastVariance { observed["last_variance_luma"] = roundTo(variance, 4) }
            }
            output["observed"] = observed
        }
        if let path = outputPath {
            var outputSection: [String: Any] = [
                "path": path,
                "format": outputFormat,
                "requested": true,
                "written": outputInfo != nil,
            ]
            if let info = outputInfo { outputSection["info"] = info }
            if let error = writeError { outputSection["error"] = error }
            output["output"] = outputSection
        }
        if let error = streamStopError {
            output["stream_stop_error"] = error
        }
        return output
    }

    func outputFailed() -> Bool {
        lock.lock()
        defer { lock.unlock() }
        return writeError != nil
    }

    func finishAliases() {
        aliasTracker.finish()
    }
}

func cmdCaptureWindow(_ args: [String]) {
    currentCommand = "capture-window"
    let parsed = parseOptions(
        args,
        valueOptions: ["title", "seconds", "out", "out-format", "width", "height", "fps"],
        flagOptions: ["json"],
        maxPositional: 1
    )
    let seconds = doubleArg(parsed, "seconds", min: 0.1, max: 300.0, default: 3.0)
    let fps = doubleArg(parsed, "fps", min: 1.0, max: 240.0, default: 60.0)
    let preflight = CGPreflightScreenCaptureAccess()

    let positionalID = parsed.positional.first
    let titleNeedle = parsed.values["title"]
    if positionalID != nil && titleNeedle != nil {
        usageFail("specify either a windowID positional argument or --title, not both")
    }
    if positionalID == nil && titleNeedle == nil {
        usageFail("capture-window requires a windowID or --title SUBSTRING")
    }
    var requestedWindowID: UInt32? = nil
    if let raw = positionalID {
        guard let value = UInt32(raw), value > 0 else {
            usageFail("windowID must be a positive 32-bit integer")
        }
        requestedWindowID = value
    }
    if (parsed.values["width"] != nil) != (parsed.values["height"] != nil) {
        usageFail("--width and --height must be provided together")
    }
    let overrideWidth = parsed.values["width"] != nil ? intArg(parsed, "width", min: 1, max: 16384, default: 0) : nil
    let overrideHeight = parsed.values["height"] != nil ? intArg(parsed, "height", min: 1, max: 16384, default: 0) : nil

    var outputFormat: String? = nil
    if let raw = parsed.values["out-format"] {
        guard raw == "raw" || raw == "ppm" else {
            usageFail("--out-format must be raw or ppm")
        }
        outputFormat = raw == "raw" ? "raw_bgra" : "ppm"
    }
    let outputPath = parsed.values["out"]
    let resolvedOutputFormat: String
    if let outputFormat = outputFormat {
        resolvedOutputFormat = outputFormat
    } else if let path = outputPath, path.lowercased().hasSuffix(".ppm") {
        resolvedOutputFormat = "ppm"
    } else {
        resolvedOutputFormat = "raw_bgra"
    }
    if outputFormat != nil && outputPath == nil {
        usageFail("--out-format requires --out")
    }
    if let needle = titleNeedle, needle.isEmpty {
        usageFail("--title must not be empty")
    }

    if !preflight {
        fail(
            "screen_recording_not_granted",
            "Screen Recording permission is not granted (CGPreflightScreenCaptureAccess() == false); capture cannot start",
            exit: 3,
            extra: ["screen_recording_preflight": false, "accessibility_trusted": AXIsProcessTrusted()]
        )
    }

    let content: SCShareableContent
    switch currentShareableContent() {
    case .success(let value):
        content = value
    case .failure(let error):
        fail(
            "shareable_content_failed",
            "SCShareableContent.current failed: \(error.localizedDescription)",
            exit: 1,
            extra: [
                "screen_recording_preflight": preflight,
                "underlying_error": errorInfo(error),
            ]
        )
    }

    var matchedCount = 1
    let selectedWindow: SCWindow
    if let wantedID = requestedWindowID {
        guard let match = content.windows.first(where: { $0.windowID == wantedID }) else {
            fail(
                "window_not_found",
                "No shareable window with windowID \(wantedID)",
                exit: 1,
                extra: ["screen_recording_preflight": preflight]
            )
        }
        selectedWindow = match
    } else {
        let needle = (titleNeedle ?? "").lowercased()
        let matches = content.windows.filter { window in
            let title = (window.title ?? "").lowercased()
            return !title.isEmpty && title.contains(needle)
        }
        let sorted = matches.sorted { a, b in
            if a.isOnScreen != b.isOnScreen { return a.isOnScreen }
            return a.windowID < b.windowID
        }
        matchedCount = sorted.count
        guard let first = sorted.first else {
            fail(
                "window_not_found",
                "No shareable window title contains '\(titleNeedle ?? "")'",
                exit: 1,
                extra: ["screen_recording_preflight": preflight]
            )
        }
        selectedWindow = first
    }

    let windowInfo = scWindowJSON(selectedWindow, displays: content.displays)
    let scale = (windowInfo["scale"] as? Double) ?? 1.0
    guard selectedWindow.frame.width >= 1, selectedWindow.frame.height >= 1 else {
        fail(
            "invalid_window_frame",
            "Selected window has an empty frame: \(rectJSON(selectedWindow.frame))",
            exit: 1,
            extra: ["window": windowInfo]
        )
    }
    let derivedWidth = min(16384, max(1, Int((Double(selectedWindow.frame.width) * scale).rounded())))
    let derivedHeight = min(16384, max(1, Int((Double(selectedWindow.frame.height) * scale).rounded())))
    let requestedWidth = overrideWidth ?? derivedWidth
    let requestedHeight = overrideHeight ?? derivedHeight

    let configuration = SCStreamConfiguration()
    configuration.width = requestedWidth
    configuration.height = requestedHeight
    configuration.pixelFormat = kCVPixelFormatType_32BGRA
    configuration.showsCursor = false
    configuration.ignoreShadowsSingleWindow = true
    configuration.queueDepth = 3
    configuration.capturesAudio = false
    configuration.minimumFrameInterval = frameIntervalCMTime(fps: fps)

    let filter = SCContentFilter(desktopIndependentWindow: selectedWindow)
    let aliasTracker = MetalAliasTracker(poolDepth: 3)
    let collector = CaptureCollector(
        startWall: ProcessInfo.processInfo.systemUptime,
        outputPath: outputPath,
        outputFormat: resolvedOutputFormat,
        expectedIntervalMs: 1000.0 / fps,
        aliasTracker: aliasTracker
    )
    let stream = SCStream(filter: filter, configuration: configuration, delegate: collector)
    let sampleQueue = DispatchQueue(label: "studio.reims.yav-probe.capture", qos: .userInitiated)
    do {
        try stream.addStreamOutput(collector, type: .screen, sampleHandlerQueue: sampleQueue)
    } catch {
        fail(
            "stream_output_failed",
            "SCStream.addStreamOutput failed: \(error.localizedDescription)",
            exit: 1,
            extra: ["window": windowInfo, "underlying_error": errorInfo(error)]
        )
    }

    let startedAt = isoNow()
    let startBox = ResultBox<Void>()
    let startSemaphore = DispatchSemaphore(value: 0)
    stream.startCapture { error in
        if let error = error {
            startBox.set(.failure(error))
        } else {
            startBox.set(.success(()))
        }
        startSemaphore.signal()
    }
    let startCompleted = waitForSemaphore(startSemaphore, timeout: 15.0)
    if let startResult = startBox.get() {
        if case .failure(let error) = startResult {
            let ns = error as NSError
            let permissionFailure = !preflight || (ns.domain == "SCStreamError" && ns.code == -3801)
            collector.finishAliases()
            fail(
                "capture_start_failed",
                "SCStream.startCapture failed: \(error.localizedDescription)",
                exit: permissionFailure ? 3 : 1,
                extra: [
                    "screen_recording_preflight": preflight,
                    "window": windowInfo,
                    "underlying_error": errorInfo(error),
                    "stats": collector.summary(),
                ]
            )
        }
    } else {
        fail(
            "capture_start_failed",
            startCompleted ? "startCapture completion produced no result" : "startCapture completion timed out",
            exit: 1,
            extra: ["window": windowInfo]
        )
    }

    pumpRunLoop(for: seconds)

    let stopBox = ResultBox<Void>()
    let stopSemaphore = DispatchSemaphore(value: 0)
    stream.stopCapture { error in
        if let error = error {
            stopBox.set(.failure(error))
        } else {
            stopBox.set(.success(()))
        }
        stopSemaphore.signal()
    }
    _ = waitForSemaphore(stopSemaphore, timeout: 5.0)
    try? stream.removeStreamOutput(collector, type: .screen)
    collector.finishAliases()

    var stopErrorValue: Any = NSNull()
    if let stopResult = stopBox.get() {
        if case .failure(let error) = stopResult {
            stopErrorValue = errorInfo(error)
        }
    }
    let finishedAt = isoNow()
    let stats = collector.summary()
    let outputFailed = collector.outputFailed()
    let configInfo = captureConfigInfo(
        width: requestedWidth,
        height: requestedHeight,
        derivedWidth: derivedWidth,
        derivedHeight: derivedHeight,
        widthOverridden: overrideWidth != nil,
        heightOverridden: overrideHeight != nil,
        fps: fps
    )
    let output: [String: Any] = [
        "ok": !outputFailed,
        "command": "capture-window",
        "started_utc": startedAt,
        "finished_utc": finishedAt,
        "requested_duration_seconds": roundTo(seconds, 3),
        "screen_recording_preflight": preflight,
        "filter": "SCContentFilter(desktopIndependentWindow:)",
        "window": windowInfo,
        "matched_window_count": matchedCount,
        "config": configInfo,
        "stats": stats,
        "start_error": NSNull(),
        "stop_error": stopErrorValue,
        "effect_asserted": false,
        "notes": [
            "Frames are raw 32BGRA surfaces; no video encoding is requested.",
            "Default capture width/height is window frame in points multiplied by the display backing scale; override with --width/--height.",
            "Frame counts and intervals are measurements only; occlusion or off-screen behavior is not asserted.",
            "Each sampled frame's IOSurface is aliased to an MTLTexture through CVMetalTextureCache for instrumentation (stats.alias); the alias path never locks or copies pixel bytes. Existing checksum/luma sampling reads pixels separately.",
        ],
    ]
    emitJSON(output)
    exit(outputFailed ? 1 : 0)
}

// MARK: - alias-test

final class AliasTestCollector: NSObject, SCStreamOutput, SCStreamDelegate {
    private let lock = NSLock()
    private let aliasTracker: MetalAliasTracker

    private var sampleCount = 0
    private var frameCount = 0
    private var emptySampleCount = 0
    private var observedPixelFormat: UInt32?
    private var observedWidth = 0
    private var observedHeight = 0
    private var observedBytesPerRow = 0
    private var streamStopError: String?

    init(aliasTracker: MetalAliasTracker) {
        self.aliasTracker = aliasTracker
        super.init()
    }

    func stream(_ stream: SCStream, didOutputSampleBuffer sampleBuffer: CMSampleBuffer, of type: SCStreamOutputType) {
        guard type == .screen else { return }
        lock.lock()
        defer { lock.unlock() }
        sampleCount += 1
        guard let pixelBuffer = CMSampleBufferGetImageBuffer(sampleBuffer) else {
            emptySampleCount += 1
            return
        }
        frameCount += 1
        if observedPixelFormat == nil {
            observedPixelFormat = CVPixelBufferGetPixelFormatType(pixelBuffer)
            observedWidth = CVPixelBufferGetWidth(pixelBuffer)
            observedHeight = CVPixelBufferGetHeight(pixelBuffer)
            observedBytesPerRow = CVPixelBufferGetBytesPerRow(pixelBuffer)
        }
        aliasTracker.record(pixelBuffer: pixelBuffer)
    }

    func stream(_ stream: SCStream, didStopWithError error: Error) {
        lock.lock()
        let ns = error as NSError
        streamStopError = "\(cleanString(error.localizedDescription, maxBytes: 256)) (domain=\(ns.domain), code=\(ns.code))"
        lock.unlock()
    }

    func frameCountSnapshot() -> Int {
        lock.lock()
        defer { lock.unlock() }
        return frameCount
    }

    func stopError() -> String? {
        lock.lock()
        defer { lock.unlock() }
        return streamStopError
    }

    func finishAliases() {
        aliasTracker.finish()
    }

    func aliasPassed() -> Bool {
        return aliasTracker.passed()
    }

    func aliasErrorCode() -> String? {
        return aliasTracker.errorCode()
    }

    func summary() -> [String: Any] {
        lock.lock()
        defer { lock.unlock() }
        var output: [String: Any] = [
            "samples": sampleCount,
            "frames": frameCount,
            "empty_samples": emptySampleCount,
            "alias": aliasTracker.summary(),
        ]
        if let format = observedPixelFormat {
            output["observed"] = [
                "pixel_format_code": Int(format),
                "pixel_format": fourCharCode(format),
                "width": observedWidth,
                "height": observedHeight,
                "bytes_per_row": observedBytesPerRow,
            ]
        }
        if let error = streamStopError {
            output["stream_stop_error"] = error
        }
        return output
    }
}

func cmdAliasTest(_ args: [String]) {
    currentCommand = "alias-test"
    let parsed = parseOptions(
        args,
        valueOptions: ["title", "seconds", "frames", "width", "height", "fps"],
        flagOptions: ["json"],
        maxPositional: 1
    )
    let seconds = doubleArg(parsed, "seconds", min: 0.1, max: 300.0, default: 3.0)
    let fps = doubleArg(parsed, "fps", min: 1.0, max: 240.0, default: 60.0)
    var requestedFrames: Int? = nil
    if parsed.values["frames"] != nil {
        requestedFrames = intArg(parsed, "frames", min: 1, max: 100000, default: 1)
    }
    let preflight = CGPreflightScreenCaptureAccess()

    let positionalID = parsed.positional.first
    let titleNeedle = parsed.values["title"]
    if positionalID != nil && titleNeedle != nil {
        usageFail("specify either a windowID positional argument or --title, not both")
    }
    if positionalID == nil && titleNeedle == nil {
        usageFail("alias-test requires a windowID or --title SUBSTRING")
    }
    var requestedWindowID: UInt32? = nil
    if let raw = positionalID {
        guard let value = UInt32(raw), value > 0 else {
            usageFail("windowID must be a positive 32-bit integer")
        }
        requestedWindowID = value
    }
    if (parsed.values["width"] != nil) != (parsed.values["height"] != nil) {
        usageFail("--width and --height must be provided together")
    }
    let overrideWidth = parsed.values["width"] != nil ? intArg(parsed, "width", min: 1, max: 16384, default: 0) : nil
    let overrideHeight = parsed.values["height"] != nil ? intArg(parsed, "height", min: 1, max: 16384, default: 0) : nil
    if let needle = titleNeedle, needle.isEmpty {
        usageFail("--title must not be empty")
    }

    if !preflight {
        fail(
            "screen_recording_not_granted",
            "Screen Recording permission is not granted (CGPreflightScreenCaptureAccess() == false); capture cannot start",
            exit: 3,
            extra: ["screen_recording_preflight": false, "accessibility_trusted": AXIsProcessTrusted()]
        )
    }

    let content: SCShareableContent
    switch currentShareableContent() {
    case .success(let value):
        content = value
    case .failure(let error):
        fail(
            "shareable_content_failed",
            "SCShareableContent.current failed: \(error.localizedDescription)",
            exit: 1,
            extra: [
                "screen_recording_preflight": preflight,
                "underlying_error": errorInfo(error),
            ]
        )
    }

    var matchedCount = 1
    let selectedWindow: SCWindow
    if let wantedID = requestedWindowID {
        guard let match = content.windows.first(where: { $0.windowID == wantedID }) else {
            fail(
                "window_not_found",
                "No shareable window with windowID \(wantedID)",
                exit: 1,
                extra: ["screen_recording_preflight": preflight]
            )
        }
        selectedWindow = match
    } else {
        let needle = (titleNeedle ?? "").lowercased()
        let matches = content.windows.filter { window in
            let title = (window.title ?? "").lowercased()
            return !title.isEmpty && title.contains(needle)
        }
        let sorted = matches.sorted { a, b in
            if a.isOnScreen != b.isOnScreen { return a.isOnScreen }
            return a.windowID < b.windowID
        }
        matchedCount = sorted.count
        guard let first = sorted.first else {
            fail(
                "window_not_found",
                "No shareable window title contains '\(titleNeedle ?? "")'",
                exit: 1,
                extra: ["screen_recording_preflight": preflight]
            )
        }
        selectedWindow = first
    }

    let windowInfo = scWindowJSON(selectedWindow, displays: content.displays)
    let scale = (windowInfo["scale"] as? Double) ?? 1.0
    guard selectedWindow.frame.width >= 1, selectedWindow.frame.height >= 1 else {
        fail(
            "invalid_window_frame",
            "Selected window has an empty frame: \(rectJSON(selectedWindow.frame))",
            exit: 1,
            extra: ["window": windowInfo]
        )
    }
    let derivedWidth = min(16384, max(1, Int((Double(selectedWindow.frame.width) * scale).rounded())))
    let derivedHeight = min(16384, max(1, Int((Double(selectedWindow.frame.height) * scale).rounded())))
    let requestedWidth = overrideWidth ?? derivedWidth
    let requestedHeight = overrideHeight ?? derivedHeight

    let configuration = SCStreamConfiguration()
    configuration.width = requestedWidth
    configuration.height = requestedHeight
    configuration.pixelFormat = kCVPixelFormatType_32BGRA
    configuration.showsCursor = false
    configuration.ignoreShadowsSingleWindow = true
    configuration.queueDepth = 3
    configuration.capturesAudio = false
    configuration.minimumFrameInterval = frameIntervalCMTime(fps: fps)

    let filter = SCContentFilter(desktopIndependentWindow: selectedWindow)
    let aliasTracker = MetalAliasTracker(poolDepth: 3)
    let collector = AliasTestCollector(aliasTracker: aliasTracker)
    let stream = SCStream(filter: filter, configuration: configuration, delegate: collector)
    let sampleQueue = DispatchQueue(label: "studio.reims.yav-probe.alias-test", qos: .userInitiated)
    do {
        try stream.addStreamOutput(collector, type: .screen, sampleHandlerQueue: sampleQueue)
    } catch {
        collector.finishAliases()
        fail(
            "stream_output_failed",
            "SCStream.addStreamOutput failed: \(error.localizedDescription)",
            exit: 1,
            extra: ["window": windowInfo, "underlying_error": errorInfo(error)]
        )
    }

    let startedAt = isoNow()
    let startBox = ResultBox<Void>()
    let startSemaphore = DispatchSemaphore(value: 0)
    stream.startCapture { error in
        if let error = error {
            startBox.set(.failure(error))
        } else {
            startBox.set(.success(()))
        }
        startSemaphore.signal()
    }
    let startCompleted = waitForSemaphore(startSemaphore, timeout: 15.0)
    if let startResult = startBox.get() {
        if case .failure(let error) = startResult {
            let ns = error as NSError
            let permissionFailure = !preflight || (ns.domain == "SCStreamError" && ns.code == -3801)
            collector.finishAliases()
            fail(
                "capture_start_failed",
                "SCStream.startCapture failed: \(error.localizedDescription)",
                exit: permissionFailure ? 3 : 1,
                extra: [
                    "screen_recording_preflight": preflight,
                    "window": windowInfo,
                    "underlying_error": errorInfo(error),
                    "stats": collector.summary(),
                ]
            )
        }
    } else {
        fail(
            "capture_start_failed",
            startCompleted ? "startCapture completion produced no result" : "startCapture completion timed out",
            exit: 1,
            extra: ["window": windowInfo]
        )
    }

    let captureDeadline = Date(timeIntervalSinceNow: seconds)
    while true {
        if let maxFrames = requestedFrames, collector.frameCountSnapshot() >= maxFrames {
            break
        }
        let remaining = captureDeadline.timeIntervalSinceNow
        if remaining <= 0 { break }
        pumpRunLoop(for: min(0.02, remaining))
    }

    let stopBox = ResultBox<Void>()
    let stopSemaphore = DispatchSemaphore(value: 0)
    stream.stopCapture { error in
        if let error = error {
            stopBox.set(.failure(error))
        } else {
            stopBox.set(.success(()))
        }
        stopSemaphore.signal()
    }
    let stopCompleted = waitForSemaphore(stopSemaphore, timeout: 5.0)
    try? stream.removeStreamOutput(collector, type: .screen)
    collector.finishAliases()

    var stopErrorValue: Any = NSNull()
    var stopFailed = false
    if let stopResult = stopBox.get() {
        if case .failure(let error) = stopResult {
            stopErrorValue = errorInfo(error)
            stopFailed = true
        }
    } else if !stopCompleted {
        let timeoutError = NSError(
            domain: "studio.reims.yav_probe",
            code: 1,
            userInfo: [NSLocalizedDescriptionKey: "stopCapture completion timed out"]
        )
        stopErrorValue = errorInfo(timeoutError)
        stopFailed = true
    }

    let finishedAt = isoNow()
    let stats = collector.summary()
    let aliasPassed = collector.aliasPassed()
    let aliasError = collector.aliasErrorCode()
    let delegateStopError = collector.stopError()
    let captureStopFailed = stopFailed || delegateStopError != nil
    let finalErrorCode: String?
    if captureStopFailed {
        finalErrorCode = "stream_stop_error"
    } else {
        finalErrorCode = aliasError
    }

    let configInfo = captureConfigInfo(
        width: requestedWidth,
        height: requestedHeight,
        derivedWidth: derivedWidth,
        derivedHeight: derivedHeight,
        widthOverridden: overrideWidth != nil,
        heightOverridden: overrideHeight != nil,
        fps: fps
    )
    let framesValue = (stats["frames"] as? Int) ?? 0
    let samplesValue = (stats["samples"] as? Int) ?? 0
    let emptySamplesValue = (stats["empty_samples"] as? Int) ?? 0
    let aliasSection = (stats["alias"] as? [String: Any]) ?? [String: Any]()

    var output: [String: Any] = [
        "ok": !captureStopFailed && aliasPassed,
        "command": "alias-test",
        "started_utc": startedAt,
        "finished_utc": finishedAt,
        "requested_duration_seconds": roundTo(seconds, 3),
        "screen_recording_preflight": preflight,
        "filter": "SCContentFilter(desktopIndependentWindow:)",
        "window": windowInfo,
        "matched_window_count": matchedCount,
        "config": configInfo,
        "frames": framesValue,
        "samples": samplesValue,
        "empty_samples": emptySamplesValue,
        "alias": aliasSection,
        "alias_passed": aliasPassed,
        "capture_completed": !captureStopFailed,
        "start_error": NSNull(),
        "stop_error": stopErrorValue,
        "effect_asserted": false,
        "timestamp_utc": isoNow(),
        "notes": [
            "Raw 32BGRA ScreenCaptureKit frames only; no VideoToolbox or other video encoding is requested.",
            "Alias path maps kCVPixelFormatType_32BGRA to MTLPixelFormat.bgra8Unorm with MTLTextureUsage.shaderRead via CVMetalTextureCacheCreateTextureFromImage; it never locks the CVPixelBuffer base address or copies pixel bytes.",
            "Alias ring keeps at most 3 CVMetalTexture aliases (queueDepth=3), replacing the oldest, and flushes the CVMetalTextureCache when capture stops; up to 240 frames are sampled per run.",
            "Exit code is 0 when capture ran even if aliasing failed; ok is false and error names the alias failure (for example metal_unavailable or iosurface_absent). Capture/stream runtime failures exit 1.",
            "This probe covers the ScreenCaptureKit IOSurface to Metal texture alias layer only; Vulkan VkImage import is outside the guest probe.",
        ],
    ]
    if let observed = stats["observed"] {
        output["observed"] = observed
    }
    if let streamStopError = stats["stream_stop_error"] {
        output["stream_stop_error"] = streamStopError
    }
    if let requestedFrames = requestedFrames {
        output["requested_frames"] = requestedFrames
    } else {
        output["requested_frames"] = NSNull()
    }
    if let finalErrorCode = finalErrorCode {
        output["error"] = finalErrorCode
    } else {
        output["error"] = NSNull()
    }
    emitJSON(output)
    exit(captureStopFailed ? 1 : 0)
}

// MARK: - Accessibility helpers

func requireAccessibility() {
    if !AXIsProcessTrusted() {
        fail(
            "accessibility_not_trusted",
            "Accessibility permission is not granted (AXIsProcessTrusted() == false); enable Accessibility for the calling terminal or app",
            exit: 3,
            extra: ["ax_trusted": false]
        )
    }
}

struct TargetApp {
    let pid: pid_t
    let bundleID: String
    let name: String
}

func resolveTargetApp(_ parsed: ParsedArgs) -> TargetApp {
    let pidRaw = parsed.values["pid"]
    let bundleRaw = parsed.values["bundle"]
    if pidRaw != nil && bundleRaw != nil {
        usageFail("specify only one of --pid or --bundle")
    }
    if let raw = pidRaw {
        let pid = pidFromString(raw)
        guard let app = NSRunningApplication(processIdentifier: pid) else {
            fail("process_not_found", "No running application with pid \(Int(pid))", exit: 1)
        }
        return TargetApp(
            pid: pid,
            bundleID: cleanString(app.bundleIdentifier, maxBytes: 128),
            name: cleanString(app.localizedName, maxBytes: 128)
        )
    }
    if let bundle = bundleRaw {
        guard !bundle.isEmpty else { usageFail("--bundle must not be empty") }
        let matches = NSWorkspace.shared.runningApplications.filter {
            ($0.bundleIdentifier ?? "") == bundle
        }
        if matches.isEmpty {
            fail("app_not_found", "No running application with bundle identifier '\(bundle)'", exit: 1)
        }
        let sorted = matches.sorted { a, b in
            if a.isActive != b.isActive { return a.isActive }
            return a.processIdentifier < b.processIdentifier
        }
        let app = sorted[0]
        return TargetApp(
            pid: app.processIdentifier,
            bundleID: cleanString(app.bundleIdentifier, maxBytes: 128),
            name: cleanString(app.localizedName, maxBytes: 128)
        )
    }
    guard let app = NSWorkspace.shared.frontmostApplication else {
        fail("app_not_found", "No frontmost application; pass --pid or --bundle", exit: 1)
    }
    return TargetApp(
        pid: app.processIdentifier,
        bundleID: cleanString(app.bundleIdentifier, maxBytes: 128),
        name: cleanString(app.localizedName, maxBytes: 128)
    )
}

func axCopyValue(_ element: AXUIElement, _ attribute: String) -> CFTypeRef? {
    var value: CFTypeRef?
    let error = AXUIElementCopyAttributeValue(element, attribute as CFString, &value)
    if error != AXError.success { return nil }
    return value
}

func axString(_ element: AXUIElement, _ attribute: String, maxBytes: Int = 256) -> String? {
    guard let raw = axCopyValue(element, attribute) else { return nil }
    guard let value = raw as? String else { return nil }
    let cleaned = cleanString(value, maxBytes: maxBytes)
    return cleaned.isEmpty ? nil : cleaned
}

func axBool(_ element: AXUIElement, _ attribute: String) -> Bool? {
    guard let raw = axCopyValue(element, attribute) else { return nil }
    if let number = raw as? NSNumber { return number.boolValue }
    if let value = raw as? Bool { return value }
    return nil
}

func axNumber(_ element: AXUIElement, _ attribute: String) -> Int? {
    guard let raw = axCopyValue(element, attribute) else { return nil }
    if let number = raw as? NSNumber { return number.intValue }
    return nil
}

func axScalarValue(_ element: AXUIElement, _ attribute: String, maxBytes: Int = 256) -> Any? {
    guard let raw = axCopyValue(element, attribute) else { return nil }
    let typeID = CFGetTypeID(raw)
    if typeID == CFStringGetTypeID() {
        let text = cleanString(raw as? String ?? "", maxBytes: maxBytes)
        if text.isEmpty { return nil }
        return text
    }
    if typeID == CFBooleanGetTypeID() {
        return (raw as? NSNumber)?.boolValue ?? false
    }
    if typeID == CFNumberGetTypeID() {
        guard let number = raw as? NSNumber else { return nil }
        let doubleValue = number.doubleValue
        if doubleValue.isFinite && doubleValue.rounded() == doubleValue && abs(doubleValue) < 9_007_199_254_740_992.0 {
            return number.int64Value
        }
        if doubleValue.isFinite {
            return roundTo(doubleValue, 4)
        }
        return number.stringValue
    }
    if typeID == AXValueGetTypeID() {
        let axValue = unsafeBitCast(raw, to: AXValue.self)
        var point = CGPoint.zero
        if AXValueGetValue(axValue, .cgPoint, &point) {
            let pointInfo: [String: Any] = [
                "type": "cgPoint",
                "x": roundTo(Double(point.x), 3),
                "y": roundTo(Double(point.y), 3),
            ]
            return pointInfo
        }
        var size = CGSize.zero
        if AXValueGetValue(axValue, .cgSize, &size) {
            let sizeInfo: [String: Any] = [
                "type": "cgSize",
                "width": roundTo(Double(size.width), 3),
                "height": roundTo(Double(size.height), 3),
            ]
            return sizeInfo
        }
        var range = CFRange(location: 0, length: 0)
        if AXValueGetValue(axValue, .cfRange, &range) {
            let rangeInfo: [String: Any] = [
                "type": "cfRange",
                "location": range.location,
                "length": range.length,
            ]
            return rangeInfo
        }
        let unknownInfo: [String: Any] = ["type": "AXValue"]
        return unknownInfo
    }
    return nil
}

func axPointValue(_ element: AXUIElement, _ attribute: String) -> CGPoint? {
    guard let raw = axCopyValue(element, attribute) else { return nil }
    if CFGetTypeID(raw) != AXValueGetTypeID() { return nil }
    var point = CGPoint.zero
    if !AXValueGetValue(unsafeBitCast(raw, to: AXValue.self), .cgPoint, &point) {
        return nil
    }
    return point
}

func axSizeValue(_ element: AXUIElement, _ attribute: String) -> CGSize? {
    guard let raw = axCopyValue(element, attribute) else { return nil }
    if CFGetTypeID(raw) != AXValueGetTypeID() { return nil }
    var size = CGSize.zero
    if !AXValueGetValue(unsafeBitCast(raw, to: AXValue.self), .cgSize, &size) {
        return nil
    }
    return size
}

func axActions(_ element: AXUIElement, limit: Int = 24) -> [String] {
    var raw: CFArray?
    let error = AXUIElementCopyActionNames(element, &raw)
    if error != AXError.success { return [] }
    guard let rawArray = raw else { return [] }
    guard let names = rawArray as? [String] else { return [] }
    return Array(names.prefix(limit)).map { cleanString($0, maxBytes: 64) }
}

func axChildren(_ element: AXUIElement) -> [AXUIElement] {
    guard let raw = axCopyValue(element, kAXChildrenAttribute) else { return [] }
    guard let children = raw as? [AXUIElement] else { return [] }
    return children
}

func axErrorName(_ code: Int) -> String {
    switch code {
    case 0: return "success"
    case -25200: return "failure"
    case -25201: return "illegalArgument"
    case -25202: return "invalidUIElement"
    case -25203: return "invalidUIElementObserver"
    case -25204: return "cannotComplete"
    case -25205: return "attributeUnsupported"
    case -25206: return "actionUnsupported"
    case -25207: return "notificationUnsupported"
    case -25208: return "notImplemented"
    case -25209: return "notificationAlreadyRegistered"
    case -25210: return "notificationNotRegistered"
    case -25211: return "apiDisabled"
    case -25212: return "noValue"
    case -25213: return "parameterizedAttributeUnsupported"
    case -25214: return "notEnoughPrecision"
    default: return "unknown(\(code))"
    }
}

func axErrorJSON(_ error: AXError) -> [String: Any] {
    let code = Int(error.rawValue)
    return ["code": code, "name": axErrorName(code)]
}

func axElementDescription(_ element: AXUIElement) -> [String: Any] {
    var entry: [String: Any] = [:]
    if let role = axString(element, kAXRoleAttribute, maxBytes: 64) { entry["role"] = role }
    if let subrole = axString(element, kAXSubroleAttribute, maxBytes: 64) { entry["subrole"] = subrole }
    if let title = axString(element, kAXTitleAttribute, maxBytes: 256) { entry["title"] = title }
    if let description = axString(element, kAXDescriptionAttribute, maxBytes: 256) { entry["description"] = description }
    if let identifier = axString(element, kAXIdentifierAttribute, maxBytes: 128) { entry["identifier"] = identifier }
    if let value = axScalarValue(element, kAXValueAttribute, maxBytes: 256) { entry["value"] = value }
    if let position = axPointValue(element, kAXPositionAttribute) { entry["position"] = pointJSON(position) }
    if let size = axSizeValue(element, kAXSizeAttribute) { entry["size"] = sizeJSON(size) }
    if let enabled = axBool(element, kAXEnabledAttribute) { entry["enabled"] = enabled }
    let actions = axActions(element)
    if !actions.isEmpty { entry["actions"] = actions }
    return entry
}

// MARK: - ax-dump

struct AXWorkItem {
    let element: AXUIElement
    let parent: Int
    let depth: Int
}

func cmdAxDump(_ args: [String]) {
    currentCommand = "ax-dump"
    let parsed = parseOptions(
        args,
        valueOptions: ["pid", "bundle", "max-depth", "max-nodes"],
        flagOptions: ["json"],
        maxPositional: 0
    )
    let maxDepth = intArg(parsed, "max-depth", min: 0, max: 64, default: 6)
    let maxNodes = intArg(parsed, "max-nodes", min: 1, max: 50000, default: 400)
    let target = resolveTargetApp(parsed)
    requireAccessibility()

    let application = AXUIElementCreateApplication(target.pid)
    _ = AXUIElementSetMessagingTimeout(application, 1.0)

    var nodes: [[String: Any]] = []
    var stack: [AXWorkItem] = [AXWorkItem(element: application, parent: -1, depth: 0)]
    var truncated = false

    while let item = stack.popLast() {
        if nodes.count >= maxNodes {
            truncated = true
            break
        }
        let index = nodes.count
        var entry = axElementDescription(item.element)
        entry["index"] = index
        entry["parent"] = item.parent
        entry["depth"] = item.depth
        nodes.append(entry)

        let children = axChildren(item.element)
        if !children.isEmpty {
            if item.depth >= maxDepth {
                truncated = true
            } else {
                let remaining = maxNodes - nodes.count
                if children.count > remaining {
                    truncated = true
                }
                let take = min(children.count, max(0, remaining))
                if take > 0 {
                    for child in children.prefix(take).reversed() {
                        stack.append(AXWorkItem(element: child, parent: index, depth: item.depth + 1))
                    }
                }
            }
        }
    }

    let output: [String: Any] = [
        "ok": true,
        "command": "ax-dump",
        "ax_trusted": true,
        "pid": Int(target.pid),
        "bundle_id": target.bundleID,
        "app_name": target.name,
        "max_depth": maxDepth,
        "max_nodes": maxNodes,
        "node_count": nodes.count,
        "truncated": truncated,
        "nodes": nodes,
    ]
    emitJSON(output)
    exit(0)
}

// MARK: - ax-menu

func modifierDecoded(_ mask: Int) -> [String] {
    var names: [String] = []
    if mask & 1 != 0 { names.append("shift") }
    if mask & 2 != 0 { names.append("option") }
    if mask & 4 != 0 { names.append("control") }
    if mask & 8 == 0 { names.append("command") }
    return names
}

func axShortcutJSON(_ element: AXUIElement) -> [String: Any]? {
    var shortcut: [String: Any] = [:]
    if let char = axString(element, kAXMenuItemCmdCharAttribute, maxBytes: 16) {
        shortcut["char"] = char
    }
    if let virtualKey = axNumber(element, kAXMenuItemCmdVirtualKeyAttribute) {
        shortcut["virtual_key"] = virtualKey
    }
    if let glyph = axNumber(element, kAXMenuItemCmdGlyphAttribute) {
        shortcut["glyph"] = glyph
    }
    if let modifiers = axNumber(element, kAXMenuItemCmdModifiersAttribute) {
        shortcut["modifiers"] = modifiers
        shortcut["modifiers_decoded"] = modifierDecoded(modifiers)
    }
    if let mark = axString(element, kAXMenuItemMarkCharAttribute, maxBytes: 16) {
        shortcut["mark_char"] = mark
    }
    return shortcut.isEmpty ? nil : shortcut
}

func menuNodeJSON(
    _ element: AXUIElement,
    depth: Int,
    maxDepth: Int,
    budget: inout Int,
    truncated: inout Bool
) -> [String: Any]? {
    if budget <= 0 {
        truncated = true
        return nil
    }
    budget -= 1
    var entry: [String: Any] = [:]
    if let role = axString(element, kAXRoleAttribute, maxBytes: 64) { entry["role"] = role }
    if let title = axString(element, kAXTitleAttribute, maxBytes: 256) { entry["title"] = title }
    if let enabled = axBool(element, kAXEnabledAttribute) { entry["enabled"] = enabled }
    if let identifier = axString(element, kAXIdentifierAttribute, maxBytes: 128) { entry["identifier"] = identifier }
    if let shortcut = axShortcutJSON(element) { entry["shortcut"] = shortcut }
    let children = axChildren(element)
    if !children.isEmpty {
        if depth >= maxDepth {
            truncated = true
        } else {
            var childEntries: [[String: Any]] = []
            for child in children {
                if budget <= 0 {
                    truncated = true
                    break
                }
                if let childEntry = menuNodeJSON(child, depth: depth + 1, maxDepth: maxDepth, budget: &budget, truncated: &truncated) {
                    childEntries.append(childEntry)
                } else {
                    break
                }
            }
            entry["children"] = childEntries
            entry["child_count"] = childEntries.count
        }
    }
    return entry
}

func topMenuJSON(
    index: Int,
    barItem: AXUIElement,
    maxDepth: Int,
    budget: inout Int,
    truncated: inout Bool
) -> [String: Any]? {
    if budget <= 0 {
        truncated = true
        return nil
    }
    budget -= 1
    var entry: [String: Any] = ["index": index]
    if let role = axString(barItem, kAXRoleAttribute, maxBytes: 64) { entry["role"] = role }
    if let title = axString(barItem, kAXTitleAttribute, maxBytes: 256) { entry["title"] = title }
    if let enabled = axBool(barItem, kAXEnabledAttribute) { entry["enabled"] = enabled }
    if let identifier = axString(barItem, kAXIdentifierAttribute, maxBytes: 128) { entry["identifier"] = identifier }
    var items: [[String: Any]] = []
    for submenu in axChildren(barItem) {
        if budget <= 0 {
            truncated = true
            break
        }
        let subRole = axString(submenu, kAXRoleAttribute, maxBytes: 64) ?? ""
        if subRole == "AXMenu" {
            for item in axChildren(submenu) {
                if budget <= 0 {
                    truncated = true
                    break
                }
                if let node = menuNodeJSON(item, depth: 2, maxDepth: maxDepth, budget: &budget, truncated: &truncated) {
                    items.append(node)
                } else {
                    break
                }
            }
        } else {
            if let node = menuNodeJSON(submenu, depth: 2, maxDepth: maxDepth, budget: &budget, truncated: &truncated) {
                items.append(node)
            }
        }
    }
    entry["items"] = items
    entry["item_count"] = items.count
    return entry
}

func cmdAxMenu(_ args: [String]) {
    currentCommand = "ax-menu"
    let parsed = parseOptions(
        args,
        valueOptions: ["pid", "bundle", "max-depth", "max-nodes"],
        flagOptions: ["json"],
        maxPositional: 0
    )
    let maxDepth = intArg(parsed, "max-depth", min: 1, max: 8, default: 4)
    let budgetLimit = intArg(parsed, "max-nodes", min: 10, max: 20000, default: 2000)
    let target = resolveTargetApp(parsed)
    requireAccessibility()

    let application = AXUIElementCreateApplication(target.pid)
    _ = AXUIElementSetMessagingTimeout(application, 1.0)

    guard let rawBar = axCopyValue(application, kAXMenuBarAttribute) else {
        fail(
            "menu_bar_unavailable",
            "kAXMenuBarAttribute is unavailable for pid \(Int(target.pid))",
            exit: 1,
            extra: [
                "ax_trusted": true,
                "pid": Int(target.pid),
                "bundle_id": target.bundleID,
                "app_name": target.name,
            ]
        )
    }
    let menuBar = unsafeBitCast(rawBar, to: AXUIElement.self)
    _ = AXUIElementSetMessagingTimeout(menuBar, 1.0)
    let menuBarRole = axString(menuBar, kAXRoleAttribute, maxBytes: 64) ?? "AXMenuBar"
    let topItems = axChildren(menuBar)
    var budget = budgetLimit
    var truncated = false
    var menus: [[String: Any]] = []
    for (index, item) in topItems.enumerated() {
        if budget <= 0 {
            truncated = true
            break
        }
        if let menu = topMenuJSON(index: index, barItem: item, maxDepth: maxDepth, budget: &budget, truncated: &truncated) {
            menus.append(menu)
        } else {
            break
        }
    }
    let titles = menus.compactMap { $0["title"] as? String }

    let menuBarInfo: [String: Any] = [
        "role": menuBarRole,
        "child_count": topItems.count,
        "menu_count": menus.count,
        "top_level_titles": titles,
        "max_depth": maxDepth,
        "node_budget": budgetLimit,
        "nodes_used": budgetLimit - budget,
        "truncated": truncated,
        "menus": menus,
    ]
    let output: [String: Any] = [
        "ok": true,
        "command": "ax-menu",
        "ax_trusted": true,
        "pid": Int(target.pid),
        "bundle_id": target.bundleID,
        "app_name": target.name,
        "menu_bar": menuBarInfo,
    ]
    emitJSON(output)
    exit(0)
}

// MARK: - ax-press

func elementMatches(
    _ element: AXUIElement,
    role: String?,
    title: String?,
    titleContains: String?,
    identifier: String?,
    description: String?
) -> Bool {
    if let wanted = role {
        if (axString(element, kAXRoleAttribute, maxBytes: 64) ?? "") != wanted { return false }
    }
    if let wanted = title {
        if (axString(element, kAXTitleAttribute, maxBytes: 512) ?? "") != wanted { return false }
    }
    if let needle = titleContains {
        let current = axString(element, kAXTitleAttribute, maxBytes: 512) ?? ""
        if current.range(of: needle, options: .caseInsensitive) == nil { return false }
    }
    if let wanted = identifier {
        if (axString(element, kAXIdentifierAttribute, maxBytes: 256) ?? "") != wanted { return false }
    }
    if let wanted = description {
        if (axString(element, kAXDescriptionAttribute, maxBytes: 512) ?? "") != wanted { return false }
    }
    return true
}

func cmdAxPress(_ args: [String]) {
    currentCommand = "ax-press"
    let parsed = parseOptions(
        args,
        valueOptions: [
            "pid", "bundle", "role", "title", "title-contains", "identifier", "description",
            "window-title", "index", "max-nodes", "max-depth",
        ],
        flagOptions: ["json"],
        maxPositional: 0
    )
    let wantedRole = parsed.values["role"]
    let wantedTitle = parsed.values["title"]
    let wantedTitleContains = parsed.values["title-contains"]
    let wantedIdentifier = parsed.values["identifier"]
    let wantedDescription = parsed.values["description"]
    if wantedRole == nil && wantedTitle == nil && wantedTitleContains == nil
        && wantedIdentifier == nil && wantedDescription == nil {
        usageFail("ax-press requires at least one selector: --role, --title, --title-contains, --identifier or --description")
    }
    let targetIndex = intArg(parsed, "index", min: 0, max: 10000, default: 0)
    let maxNodes = intArg(parsed, "max-nodes", min: 1, max: 50000, default: 2000)
    let maxDepth = intArg(parsed, "max-depth", min: 0, max: 32, default: 12)
    let target = resolveTargetApp(parsed)
    requireAccessibility()

    let application = AXUIElementCreateApplication(target.pid)
    _ = AXUIElementSetMessagingTimeout(application, 1.0)

    var root = application
    if let windowNeedle = parsed.values["window-title"] {
        guard let rawWindows = axCopyValue(application, kAXWindowsAttribute),
              let windows = rawWindows as? [AXUIElement] else {
            fail(
                "window_not_found",
                "No AX windows available for pid \(Int(target.pid))",
                exit: 1,
                extra: ["ax_trusted": true, "pid": Int(target.pid), "bundle_id": target.bundleID]
            )
        }
        var foundWindow: AXUIElement? = nil
        for window in windows {
            let windowTitle = axString(window, kAXTitleAttribute, maxBytes: 512) ?? ""
            if windowTitle.range(of: windowNeedle, options: .caseInsensitive) != nil {
                foundWindow = window
                break
            }
        }
        guard let window = foundWindow else {
            fail(
                "window_not_found",
                "No AX window title contains '\(windowNeedle)' for pid \(Int(target.pid))",
                exit: 1,
                extra: ["ax_trusted": true, "pid": Int(target.pid), "bundle_id": target.bundleID, "app_name": target.name]
            )
        }
        root = window
    }

    var stack: [(element: AXUIElement, depth: Int, path: String)] = [(root, 0, "0")]
    var visited = 0
    var matchCount = 0
    var selected: AXUIElement? = nil
    var selectedPath = ""
    var truncated = false

    while let item = stack.popLast() {
        if visited >= maxNodes {
            truncated = true
            break
        }
        visited += 1
        if elementMatches(
            item.element,
            role: wantedRole,
            title: wantedTitle,
            titleContains: wantedTitleContains,
            identifier: wantedIdentifier,
            description: wantedDescription
        ) {
            if matchCount == targetIndex {
                selected = item.element
                selectedPath = item.path
                break
            }
            matchCount += 1
        }
        let children = axChildren(item.element)
        if !children.isEmpty {
            if item.depth >= maxDepth {
                truncated = true
            } else {
                for (childIndex, child) in children.enumerated().reversed() {
                    stack.append((child, item.depth + 1, item.path + ".\(childIndex)"))
                }
            }
        }
    }

    var selector: [String: Any] = [:]
    if let value = wantedRole { selector["role"] = value }
    if let value = wantedTitle { selector["title"] = value }
    if let value = wantedTitleContains { selector["title_contains"] = value }
    if let value = wantedIdentifier { selector["identifier"] = value }
    if let value = wantedDescription { selector["description"] = value }
    if let value = parsed.values["window-title"] { selector["window_title_contains"] = value }
    selector["index"] = targetIndex

    guard let element = selected else {
        fail(
            "element_not_found",
            "No matching AX element found (visited \(visited) nodes, \(matchCount) earlier matches)",
            exit: 1,
            extra: [
                "ax_trusted": true,
                "pid": Int(target.pid),
                "bundle_id": target.bundleID,
                "app_name": target.name,
                "selector": selector,
                "visited_nodes": visited,
                "matches_before_limit": matchCount,
                "truncated": truncated,
            ]
        )
    }

    let description = axElementDescription(element)
    let actions = description["actions"] as? [String] ?? []
    let supportsPress = actions.contains("AXPress")
    _ = AXUIElementSetMessagingTimeout(element, 1.0)
    let performError = AXUIElementPerformAction(element, kAXPressAction as CFString)
    let performed = performError == AXError.success

    let output: [String: Any] = [
        "ok": performed,
        "command": "ax-press",
        "ax_trusted": true,
        "pid": Int(target.pid),
        "bundle_id": target.bundleID,
        "app_name": target.name,
        "selector": selector,
        "node_path": selectedPath,
        "visited_nodes": visited,
        "matches_before_selected": matchCount,
        "truncated": truncated,
        "element": description,
        "action": "AXPress",
        "supports_press": supportsPress,
        "performed": performed,
        "ax_error": axErrorJSON(performError),
        "effect_asserted": false,
    ]
    emitJSON(output)
    exit(performed ? 0 : 1)
}

// MARK: - ax-resize

func axSetSize(_ window: AXUIElement, width: Double, height: Double) -> AXError {
    var size = CGSize(width: CGFloat(width), height: CGFloat(height))
    guard let value = AXValueCreate(.cgSize, &size) else { return AXError.failure }
    return AXUIElementSetAttributeValue(window, kAXSizeAttribute as CFString, value)
}

func axSetPosition(_ window: AXUIElement, x: Double, y: Double) -> AXError {
    var point = CGPoint(x: CGFloat(x), y: CGFloat(y))
    guard let value = AXValueCreate(.cgPoint, &point) else { return AXError.failure }
    return AXUIElementSetAttributeValue(window, kAXPositionAttribute as CFString, value)
}

func axSettable(_ element: AXUIElement, _ attribute: String) -> Bool? {
    var settable = DarwinBoolean(false)
    let error = AXUIElementIsAttributeSettable(element, attribute as CFString, &settable)
    if error != AXError.success { return nil }
    return settable.boolValue
}

func cmdAxResize(_ args: [String]) {
    currentCommand = "ax-resize"
    let parsed = parseOptions(
        args,
        valueOptions: ["pid", "bundle", "width", "height", "x", "y", "window-title", "window-index"],
        flagOptions: ["json"],
        maxPositional: 0
    )
    let width = requiredDoubleArg(parsed, "width", min: 1.0, max: 100000.0)
    let height = requiredDoubleArg(parsed, "height", min: 1.0, max: 100000.0)
    let requestedX = optionalDoubleArg(parsed, "x", min: -1_000_000.0, max: 1_000_000.0)
    let requestedY = optionalDoubleArg(parsed, "y", min: -1_000_000.0, max: 1_000_000.0)
    if (requestedX != nil) != (requestedY != nil) {
        usageFail("--x and --y must be provided together")
    }
    let windowTitleNeedle = parsed.values["window-title"]
    if windowTitleNeedle != nil && parsed.values["window-index"] != nil {
        usageFail("specify only one of --window-title or --window-index")
    }
    let windowIndex = intArg(parsed, "window-index", min: 0, max: 10000, default: 0)
    let target = resolveTargetApp(parsed)
    requireAccessibility()

    let application = AXUIElementCreateApplication(target.pid)
    _ = AXUIElementSetMessagingTimeout(application, 1.0)
    guard let rawWindows = axCopyValue(application, kAXWindowsAttribute),
          let windows = rawWindows as? [AXUIElement] else {
        fail(
            "window_not_found",
            "No AX windows available for pid \(Int(target.pid))",
            exit: 1,
            extra: ["ax_trusted": true, "pid": Int(target.pid), "bundle_id": target.bundleID]
        )
    }
    if windows.isEmpty {
        fail(
            "window_not_found",
            "Application pid \(Int(target.pid)) exposes zero AX windows",
            exit: 1,
            extra: ["ax_trusted": true, "pid": Int(target.pid), "bundle_id": target.bundleID]
        )
    }

    var selectedWindow: AXUIElement? = nil
    var selectedIndex = windowIndex
    if let needle = windowTitleNeedle {
        for (index, window) in windows.enumerated() {
            let title = axString(window, kAXTitleAttribute, maxBytes: 512) ?? ""
            if title.range(of: needle, options: .caseInsensitive) != nil {
                selectedWindow = window
                selectedIndex = index
                break
            }
        }
        guard selectedWindow != nil else {
            fail(
                "window_not_found",
                "No AX window title contains '\(needle)' for pid \(Int(target.pid))",
                exit: 1,
                extra: ["ax_trusted": true, "pid": Int(target.pid), "bundle_id": target.bundleID, "window_count": windows.count]
            )
        }
    } else {
        guard windowIndex < windows.count else {
            fail(
                "window_not_found",
                "window-index \(windowIndex) out of range for \(windows.count) AX windows",
                exit: 1,
                extra: ["ax_trusted": true, "pid": Int(target.pid), "bundle_id": target.bundleID, "window_count": windows.count]
            )
        }
        selectedWindow = windows[windowIndex]
    }
    guard let window = selectedWindow else {
        fail("window_not_found", "No AX window selected", exit: 1, extra: ["ax_trusted": true])
    }
    _ = AXUIElementSetMessagingTimeout(window, 1.0)

    let beforePosition = axPointValue(window, kAXPositionAttribute)
    let beforeSize = axSizeValue(window, kAXSizeAttribute)
    let windowTitle = axString(window, kAXTitleAttribute, maxBytes: 256)
    let sizeSettable = axSettable(window, kAXSizeAttribute)
    let positionSettable = axSettable(window, kAXPositionAttribute)

    // Resize, then reposition, then resize once more: a window can reject a
    // size that does not fit its current display position, so the final size
    // error is the outcome of the post-move resize when a position is given.
    var sizeError = axSetSize(window, width: width, height: height)
    var positionError: AXError? = nil
    if let x = requestedX, let y = requestedY {
        positionError = axSetPosition(window, x: x, y: y)
        sizeError = axSetSize(window, width: width, height: height)
    }

    _ = usleep(150_000)

    let afterPosition = axPointValue(window, kAXPositionAttribute)
    let afterSize = axSizeValue(window, kAXSizeAttribute)

    var before: [String: Any] = [:]
    if let position = beforePosition { before["position"] = pointJSON(position) }
    if let size = beforeSize { before["size"] = sizeJSON(size) }
    var after: [String: Any] = [:]
    if let position = afterPosition { after["position"] = pointJSON(position) }
    if let size = afterSize { after["size"] = sizeJSON(size) }

    var requested: [String: Any] = [
        "width": roundTo(width, 3),
        "height": roundTo(height, 3),
    ]
    if let x = requestedX, let y = requestedY {
        requested["x"] = roundTo(x, 3)
        requested["y"] = roundTo(y, 3)
    }
    var settableInfo: [String: Any] = [:]
    if let value = sizeSettable { settableInfo["size"] = value }
    if let value = positionSettable { settableInfo["position"] = value }
    let sizeOutcome: [String: Any] = [
        "ok": sizeError == AXError.success,
        "ax_error": axErrorJSON(sizeError),
    ]
    var setInfo: [String: Any] = ["size": sizeOutcome]
    if let error = positionError {
        let positionOutcome: [String: Any] = [
            "ok": error == AXError.success,
            "ax_error": axErrorJSON(error),
        ]
        setInfo["position"] = positionOutcome
    }
    let succeeded = sizeError == AXError.success && (positionError == nil || positionError == AXError.success)

    var output: [String: Any] = [
        "ok": succeeded,
        "command": "ax-resize",
        "ax_trusted": true,
        "pid": Int(target.pid),
        "bundle_id": target.bundleID,
        "app_name": target.name,
        "window_index": selectedIndex,
        "window_count": windows.count,
        "requested": requested,
        "settable": settableInfo,
        "set": setInfo,
        "before": before,
        "after": after,
        "effect_asserted": true,
    ]
    if let title = windowTitle { output["window_title"] = title }
    emitJSON(output)
    exit(succeeded ? 0 : 1)
}

// MARK: - bg-input

func resolveSLEventPostToPid() -> (fn: SLEventPostToPidFn?, source: String?) {
    let skyLightPath = "/System/Library/PrivateFrameworks/SkyLight.framework/SkyLight"
    var handleLabels: [(handle: UnsafeMutableRawPointer, label: String)] = []
    let skyLightHandle: UnsafeMutableRawPointer? = skyLightPath.withCString { path in
        dlopen(path, RTLD_NOW | RTLD_LOCAL)
    }
    if let handle = skyLightHandle {
        handleLabels.append((handle, "SkyLight framework"))
    }
    let mainHandle: UnsafeMutableRawPointer? = dlopen(nil, RTLD_NOW)
    if let handle = mainHandle {
        handleLabels.append((handle, "already-loaded process images"))
    }
    for item in handleLabels {
        let pointer: UnsafeMutableRawPointer? = "SLEventPostToPid".withCString { symbol in
            dlsym(item.handle, symbol)
        }
        if let pointer = pointer {
            let fn = unsafeBitCast(pointer, to: SLEventPostToPidFn.self)
            return (fn, item.label)
        }
    }
    if let defaultHandle = UnsafeMutableRawPointer(bitPattern: -2) {
        let pointer: UnsafeMutableRawPointer? = "SLEventPostToPid".withCString { symbol in
            dlsym(defaultHandle, symbol)
        }
        if let pointer = pointer {
            let fn = unsafeBitCast(pointer, to: SLEventPostToPidFn.self)
            return (fn, "RTLD_DEFAULT")
        }
    }
    return (nil, nil)
}

func cmdBgInput(_ args: [String]) {
    currentCommand = "bg-input"
    let parsed = parseOptions(
        args,
        valueOptions: ["pid", "kind", "x", "y", "keycode", "button", "flags"],
        flagOptions: ["json"],
        maxPositional: 0
    )
    guard let pidRaw = parsed.values["pid"] else {
        usageFail("--pid is required")
    }
    let pid = pidFromString(pidRaw)
    guard let kind = parsed.values["kind"] else {
        usageFail("--kind click|key is required")
    }
    guard kind == "click" || kind == "key" else {
        usageFail("--kind must be click or key")
    }
    let appAlive = NSRunningApplication(processIdentifier: pid) != nil
    let killResult = kill(pid, 0)
    let alive = appAlive || killResult == 0 || errno == EPERM
    if !alive {
        fail("process_not_found", "No live process with pid \(Int(pid))", exit: 1)
    }

    var eventKindLabels: [String] = []
    var payload: [String: Any] = [:]
    var downEvent: CGEvent?
    var upEvent: CGEvent?

    if kind == "click" {
        if parsed.values["keycode"] != nil {
            usageFail("--keycode is not valid with --kind click")
        }
        let x = requiredDoubleArg(parsed, "x", min: -1_000_000.0, max: 1_000_000.0)
        let y = requiredDoubleArg(parsed, "y", min: -1_000_000.0, max: 1_000_000.0)
        let buttonName = parsed.values["button"] ?? "left"
        guard buttonName == "left" || buttonName == "right" else {
            usageFail("--button must be left or right")
        }
        let point = CGPoint(x: CGFloat(x), y: CGFloat(y))
        let isRight = buttonName == "right"
        let downType: CGEventType = isRight ? .rightMouseDown : .leftMouseDown
        let upType: CGEventType = isRight ? .rightMouseUp : .leftMouseUp
        let cgButton: CGMouseButton = isRight ? .right : .left
        guard let down = CGEvent(mouseEventSource: nil, mouseType: downType, mouseCursorPosition: point, mouseButton: cgButton),
              let up = CGEvent(mouseEventSource: nil, mouseType: upType, mouseCursorPosition: point, mouseButton: cgButton) else {
            fail("event_create_failed", "CGEvent mouse creation returned nil", exit: 1)
        }
        downEvent = down
        upEvent = up
        eventKindLabels = [isRight ? "right_mouse_down" : "left_mouse_down", isRight ? "right_mouse_up" : "left_mouse_up"]
        payload = [
            "x": roundTo(x, 3),
            "y": roundTo(y, 3),
            "button": buttonName,
        ]
    } else {
        if parsed.values["x"] != nil || parsed.values["y"] != nil {
            usageFail("--x/--y are not valid with --kind key")
        }
        if parsed.values["button"] != nil {
            usageFail("--button is not valid with --kind key")
        }
        guard let keyRaw = parsed.values["keycode"] else {
            usageFail("--keycode is required with --kind key")
        }
        guard let keyInt = Int(keyRaw), keyInt >= 0, keyInt <= 65535 else {
            usageFail("--keycode must be an integer in 0...65535")
        }
        var flags: CGEventFlags = []
        var flagNames: [String] = []
        if let rawFlags = parsed.values["flags"] {
            for token in rawFlags.split(separator: ",") {
                let name = String(token).trimmingCharacters(in: .whitespaces).lowercased()
                switch name {
                case "cmd", "command":
                    flags.insert(.maskCommand); flagNames.append("cmd")
                case "shift":
                    flags.insert(.maskShift); flagNames.append("shift")
                case "alt", "option":
                    flags.insert(.maskAlternate); flagNames.append("alt")
                case "ctrl", "control":
                    flags.insert(.maskControl); flagNames.append("ctrl")
                case "":
                    continue
                default:
                    usageFail("unknown --flags token '\(name)' (expected cmd, shift, alt, ctrl)")
                }
            }
        }
        let keyCode = CGKeyCode(keyInt)
        guard let down = CGEvent(keyboardEventSource: nil, virtualKey: keyCode, keyDown: true),
              let up = CGEvent(keyboardEventSource: nil, virtualKey: keyCode, keyDown: false) else {
            fail("event_create_failed", "CGEvent keyboard creation returned nil", exit: 1)
        }
        down.flags = flags
        up.flags = flags
        downEvent = down
        upEvent = up
        eventKindLabels = ["key_down", "key_up"]
        payload = [
            "keycode": keyInt,
            "flags": flagNames,
        ]
    }

    let postPreflight = CGPreflightPostEventAccess()
    let axTrusted = AXIsProcessTrusted()
    let resolved = resolveSLEventPostToPid()
    guard let postFn = resolved.fn else {
        let output: [String: Any] = [
            "ok": true,
            "command": "bg-input",
            "available": false,
            "resolved": false,
            "called": false,
            "symbol": "SLEventPostToPid",
            "error": "symbol_not_found",
            "message": "SLEventPostToPid could not be resolved dynamically; no private headers were used and no event was posted",
            "pid": Int(pid),
            "kind": kind,
            "payload": payload,
            "effect_asserted": false,
            "ax_trusted": axTrusted,
            "post_event_preflight": postPreflight,
            "timestamp_utc": isoNow(),
        ]
        emitJSON(output)
        exit(0)
    }
    guard let down = downEvent, let up = upEvent else {
        fail("event_create_failed", "CGEvent creation failed", exit: 1)
    }

    // SLEventPostToPid is declared void SLEventPostToPid(pid_t, CGEventRef):
    // it has no return value and the call is made without CGEvent.post(tap:),
    // so the cursor is not moved and the target's reaction is not asserted.
    postFn(pid, down)
    postFn(pid, up)

    let output: [String: Any] = [
        "ok": true,
        "command": "bg-input",
        "available": true,
        "resolved": true,
        "called": true,
        "symbol": "SLEventPostToPid",
        "loaded_from": resolved.source ?? "unknown",
        "call_result": NSNull(),
        "return_type": "void",
        "events_posted": 2,
        "event_kinds": eventKindLabels,
        "pid": Int(pid),
        "kind": kind,
        "payload": payload,
        "effect_asserted": false,
        "ax_trusted": axTrusted,
        "post_event_preflight": postPreflight,
        "notes": [
            "SLEventPostToPid returns void; there is no status code and the target app's response is not asserted.",
            "Events are posted directly to the pid instead of the HID event tap, so the host cursor is not moved by this probe.",
        ],
        "timestamp_utc": isoNow(),
    ]
    emitJSON(output)
    exit(0)
}

// MARK: - Help / version / main

func helpText() -> String {
    return """
    yav_probe \(probeVersion) - Gate 0 probe for macOS window capture, accessibility, window control and background input

    USAGE
      yav_probe <command> [options]
      yav_probe --help
      yav_probe --version

    COMMANDS
      windows [--json] [--max-windows N]
          List SCShareableContent.current windows and displays with windowID, pid,
          bundle_id, app_name, title, frame, is_on_screen, display_id and scale, and
          compare against CGWindowListCopyWindowInfo bounds/layer/owner including
          frame deltas and measured shadow margins. Requires Screen Recording.

      capture-window <windowID> [options]
      capture-window --title SUBSTRING [options]
          Capture a single window through SCContentFilter(desktopIndependentWindow:)
          with SCStreamConfiguration pixelFormat=32BGRA, showsCursor=false,
          ignoreShadowsSingleWindow=true, queueDepth=3, capturesAudio=false and
          minimumFrameInterval from --fps (default 60). No video encoding.
          Options: --seconds N (default 3), --fps N (default 60), --title SUBSTRING,
          --width W --height H (default: window frame in points * display scale),
          --out FILE, --out-format raw|ppm, --json.
          Statistics include frame count, first/last PTS and wall times, interval
          summaries, idle gaps, pixel format/dimensions/bytesPerRow, sampled
          checksums and mean/variance of the first and last frame. stats.alias
          reports IOSurface/Metal alias instrumentation: each sampled frame's
          IOSurface is aliased to an MTLTexture via CVMetalTextureCache with
          MTLTextureUsage.shaderRead (no lock/copy of pixel bytes), with a
          bounded ring of 3 aliases and CVMetalTextureCacheFlush on stop.
          Requires Screen Recording. --out writes the first frame as raw BGRA
          (default) or PPM.

      alias-test <windowID> [options]
      alias-test --title SUBSTRING [options]
          Apply the same SCStreamConfiguration as capture-window
          (pixelFormat=32BGRA, showsCursor=false, ignoreShadowsSingleWindow=true,
          queueDepth=3, capturesAudio=false, no video encoding) and alias
          captured CVPixelBuffers to MTLTextures without locking or copying
          pixel bytes. A ring of at most 3 CVMetalTexture aliases is kept and
          the cache is flushed when capture stops. Prints one JSON summary with
          config, window, frames, observed pixel format/dimensions, and alias
          stats (metal_available, device_name, cache_created, samples,
          surfaces_present, alias_ok, alias_failed, unique_surfaces,
          pool_depth_target=3, max_concurrent_alias_textures, distinct_aliases,
          cpu_copy_performed=false, sample_records, failure_reasons).
          Options: --seconds N (default 3, hard cap), --frames N (stop after N
          frames or --seconds), --fps N (default 60), --title SUBSTRING,
          --width W --height H, --json.
          Exit 0 when capture ran even if alias failed (ok=false, error set to
          metal_unavailable / iosurface_absent / alias_failed / ...); exit 1
          only for runtime capture failures such as window not found or stream
          error. Requires Screen Recording.

      ax-dump [--pid P | --bundle ID] [--max-depth N] [--max-nodes N] [--json]
          Dump a bounded Accessibility tree (role, subrole, title, description,
          identifier, value, position, size, enabled, actions) as a flat node list
          with parent indices. Defaults to the frontmost app. Requires Accessibility.

      ax-menu [--pid P | --bundle ID] [--max-depth N] [--max-nodes N] [--json]
          Read kAXMenuBarAttribute and print top-level menus and submenu items with
          role, title, enabled and shortcut attributes. Requires Accessibility.

      ax-press (--pid P | --bundle ID) [selectors] [options]
          Locate an element and perform kAXPressAction. Selectors: --role, --title,
          --title-contains, --identifier, --description, optionally scoped by
          --window-title SUBSTRING. Options: --index N (default 0), --max-nodes N,
          --max-depth N, --json. Requires Accessibility.

      ax-resize (--pid P | --bundle ID) --width W --height H [--x X --y Y]
          [--window-title SUBSTRING | --window-index N] [--json]
          Set an AX window's kAXSizeAttribute and optional kAXPositionAttribute,
          reporting before/after AX size and position and AX errors. Requires
          Accessibility.

      bg-input --pid P --kind click --x X --y Y [--button left|right]
      bg-input --pid P --kind key --keycode K [--flags cmd,shift,alt,ctrl]
          Resolve SLEventPostToPid dynamically with dlsym (no private headers) and
          post CGEvent down/up events directly to the pid. Does not move the host
          cursor via the event tap. If the symbol is unavailable the JSON result
          has "available": false and exits 0. Effects are not asserted.

    EXIT CODES
      0  success (including bg-input with available=false)
      1  runtime failure
      2  usage error
      3  missing permission (Screen Recording or Accessibility)
    """
}

func cmdHelp() -> Never {
    let text = helpText() + "\n"
    _ = writeAll(Data(text.utf8))
    exit(0)
}

func cmdVersion() -> Never {
    emitJSON([
        "name": "yav_probe",
        "version": probeVersion,
        "arch": hostArch(),
        "host_os": cleanString(ProcessInfo.processInfo.operatingSystemVersionString, maxBytes: 128),
        "subcommands": ["windows", "capture-window", "alias-test", "ax-dump", "ax-menu", "ax-press", "ax-resize", "bg-input"],
    ])
    exit(0)
}

_ = signal(SIGPIPE, SIG_IGN)

let cliArgs = Array(CommandLine.arguments.dropFirst())
if cliArgs.isEmpty {
    cmdHelp()
}
if cliArgs.contains("--help") || cliArgs.contains("-h") || cliArgs[0] == "help" {
    cmdHelp()
}
if cliArgs[0] == "--version" || cliArgs[0] == "version" {
    cmdVersion()
}

let subcommand = cliArgs[0]
let subArgs = Array(cliArgs.dropFirst())

switch subcommand {
case "windows":
    cmdWindows(subArgs)
case "capture-window":
    cmdCaptureWindow(subArgs)
case "alias-test":
    cmdAliasTest(subArgs)
case "ax-dump":
    cmdAxDump(subArgs)
case "ax-menu":
    cmdAxMenu(subArgs)
case "ax-press":
    cmdAxPress(subArgs)
case "ax-resize":
    cmdAxResize(subArgs)
case "bg-input":
    cmdBgInput(subArgs)
default:
    currentCommand = subcommand
    usageFail("unknown command '\(subcommand)'; run yav_probe --help")
}
