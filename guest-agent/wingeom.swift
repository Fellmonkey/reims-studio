// Resident window-geometry reporter for the Reims guest agent.
//
// Prints one JSON line every 250 ms listing the on-screen windows
// front-to-back (CGWindowList order): id, owner pid, app name, and bounds
// in Quartz coordinates (top-left origin), plus the frontmost pid and the
// main display size. The guest agent forwards each line to the bridge.
//
// No TCC grant is required for this shape: bounds/pid/number/layer are
// populated without Screen Recording; only window titles are withheld
// there, so app names are resolved through the owner pid instead. The
// "sr" field reports whether Screen Recording happens to be granted, for
// diagnostics only.
//
// Built in CI as an x86_64 binary (see build-wingeom.yml), embedded into
// the launcher and served from /files/wingeom; the agent simply skips
// this helper when no binary exists and falls back to identity-only
// frontmost reports.

import AppKit
import CoreGraphics
import Darwin
import Foundation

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

let stdout = FileHandle.standardOutput
let options: CGWindowListOption = [.optionOnScreenOnly, .excludeDesktopElements]
var tick = 0
var screenAccess = CGPreflightScreenCaptureAccess()
// The agent spawns us directly (our parent is the main agent shell;
// the forwarding reader subshell is our sibling — a fellow child of
// the main shell, neither our parent nor our child) with
// REIMS_AGENT_PID set to the agent's (main) pid, so getppid() and the
// pid check below can both tell here when the agent died.
let agentPid = pid_t(ProcessInfo.processInfo.environment["REIMS_AGENT_PID"] ?? "") ?? 0

while true {
    // Orphaned by the agent's death: launchd reparented us to pid 1, or
    // the recorded agent pid no longer exists (kill(pid, 0) fails with
    // ESRCH). Exit so no stale-token reporter outlives the agent that
    // directly spawned us. Our life is likewise bounded when the
    // sibling reader subshell exits: the FIFO then has no reader, so
    // the next stdout write here fails with SIGPIPE/EPIPE (and the
    // reader symmetrically sees EOF when we exit). Accepted
    // edge: if the dead agent's pid is instantly reused by an unrelated
    // process, kill(agentPid, 0) reads alive and only the
    // getppid()==1 orphan check (plus SIGPIPE/EPIPE when the shell
    // reader exits) bounds our life; verifying the reused pid's
    // identity would need a ps-style check this helper deliberately
    // avoids in its hot loop.
    if getppid() == 1 { exit(0) }
    if agentPid > 0 && kill(agentPid, 0) != 0 { exit(0) }
    tick += 1
    if tick % 240 == 0 { screenAccess = CGPreflightScreenCaptureAccess() }
    autoreleasepool {
    let frontPid = NSWorkspace.shared.frontmostApplication?.processIdentifier ?? -1
    let display = CGDisplayBounds(CGMainDisplayID())
    var parts: [String] = []
    let list = (CGWindowListCopyWindowInfo(options, kCGNullWindowID) as? [[CFString: Any]]) ?? []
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
        stdout.write(data)
    }
    }
    Thread.sleep(forTimeInterval: 0.25)
}
