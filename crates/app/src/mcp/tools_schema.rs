//! The static tool definitions advertised by `tools/list`:
//! JSON schemas only, no logic.

use serde_json::{Value, json};

use super::executor::SECRET_SETTING_MAX_CHARS;
use super::{
    SCREENSHOT_DEFAULT_WIDTH, SCREENSHOT_MAX_WIDTH, SCREENSHOT_MIN_WIDTH, TABLET_MAX,
    TYPE_MAX_RUNES,
};

/// The tool definitions advertised by `tools/list`.
pub(crate) fn tools_list() -> Value {
    let vm_property = json!({
        "type": "string",
        "description": format!(
            "Target VM folder name (a safe single path component); defaults to the default VM ({}).",
            reims_engine_mgr::DEFAULT_VM
        ),
    });
    let ref_width = json!({
        "type": "integer", "minimum": 1,
        "description": "Reference width in pixels the x coordinate is measured in; scales x to 0..=32767 (clamped).",
    });
    let ref_height = json!({
        "type": "integer", "minimum": 1,
        "description": "Reference height in pixels the y coordinate is measured in; scales y to 0..=32767 (clamped).",
    });
    let x_property = |axis: &str| {
        json!({
            "type": "integer", "minimum": 0, "maximum": TABLET_MAX,
            "description": format!("{axis} coordinate in USB-tablet device units 0..={TABLET_MAX}, or in reference pixels when ref_width/ref_height is given."),
        })
    };
    let wait_property = json!({
        "type": "boolean",
        "description": "When true, wait until the job finishes and return its outcome; when false/absent, return a job_id with status running at once (poll job_status).",
    });
    let wait_sync_property = json!({
        "type": "boolean",
        "description": "Accepted for symmetry; this tool always runs synchronously and returns only after the operation finished.",
    });
    let button_property = json!({
        "type": "string",
        "enum": ["left", "right", "middle"],
        "description": "Pointer button to press and hold, or to release.",
    });
    let view_property = json!({
        "type": "string",
        "enum": ["app_windows", "mac_mode"],
        "description": "Stream view: app_windows shows each guest app window as its own native host window; mac_mode shows the guest desktop as one window.",
    });
    let region_property = json!({
        "type": "object",
        "description": "Crop rectangle in source (full-frame) pixels, applied before downscaling and clamped to the frame; an empty intersection is an error. With ref_width/ref_height the rectangle is in reference pixels and is mapped outward into source coordinates.",
        "properties": {
            "x": { "type": "integer", "minimum": 0 },
            "y": { "type": "integer", "minimum": 0 },
            "width": { "type": "integer", "minimum": 1 },
            "height": { "type": "integer", "minimum": 1 },
        },
        "required": ["x", "y", "width", "height"],
        "additionalProperties": false,
    });
    json!([
        {
            "name": "screenshot",
            "description": "Capture a screenshot of the running guest and return it as an image (PNG by default, or JPEG), optionally cropped to region and downscaled to at most max_width pixels wide.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "vm": vm_property,
                    "max_width": { "type": "integer", "minimum": SCREENSHOT_MIN_WIDTH, "maximum": SCREENSHOT_MAX_WIDTH, "default": SCREENSHOT_DEFAULT_WIDTH },
                    "format": { "type": "string", "enum": ["png", "jpeg"], "default": "png" },
                    "region": region_property,
                    "ref_width": ref_width,
                    "ref_height": ref_height,
                },
                "required": [],
                "additionalProperties": false,
            },
        },
        {
            "name": "key",
            "description": "Send a key chord to the guest, e.g. \"esc\", \"cmd+c\", \"ctrl+alt+delete\".",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "chord": { "type": "string", "description": "Key chord, '+'-separated (see --cli key)." },
                    "keymap": { "type": "string", "enum": ["raw", "mac"], "description": "Optional keymap preset override; defaults to the VM's saved keymap." },
                    "vm": vm_property,
                },
                "required": ["chord"],
                "additionalProperties": false,
            },
        },
        {
            "name": "type",
            "description": "Type text into the guest, 1..=4000 characters.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "text": { "type": "string", "minLength": 1, "maxLength": TYPE_MAX_RUNES },
                    "vm": vm_property,
                },
                "required": ["text"],
                "additionalProperties": false,
            },
        },
        {
            "name": "click",
            "description": "Click at (x, y) in the guest. Coordinates are USB-tablet units 0..=32767, or screenshot pixels scaled via ref_width/ref_height.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "x": x_property("x"),
                    "y": x_property("y"),
                    "ref_width": ref_width,
                    "ref_height": ref_height,
                    "vm": vm_property,
                },
                "required": ["x", "y"],
                "additionalProperties": false,
            },
        },
        {
            "name": "mouse",
            "description": "Move the guest pointer to (x, y) without clicking. Coordinates are USB-tablet units 0..=32767, or screenshot pixels scaled via ref_width/ref_height.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "x": x_property("x"),
                    "y": x_property("y"),
                    "ref_width": ref_width,
                    "ref_height": ref_height,
                    "vm": vm_property,
                },
                "required": ["x", "y"],
                "additionalProperties": false,
            },
        },
        {
            "name": "drag",
            "description": "Drag from (x1, y1) to (x2, y2) in the guest. Coordinates are USB-tablet units 0..=32767, or screenshot pixels scaled via ref_width/ref_height.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "x1": x_property("x1"),
                    "y1": x_property("y1"),
                    "x2": x_property("x2"),
                    "y2": x_property("y2"),
                    "ref_width": ref_width,
                    "ref_height": ref_height,
                    "vm": vm_property,
                },
                "required": ["x1", "y1", "x2", "y2"],
                "additionalProperties": false,
            },
        },
        {
            "name": "key_down",
            "description": "Press and hold a key chord in the guest (e.g. \"ctrl\", \"shift\"). The keys stay down until key_up, release, or the 120s hold TTL expires. Chord validation and keymap resolution match the key tool.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "chord": { "type": "string", "description": "Key chord to hold down, '+'-separated (see --cli key)." },
                    "vm": vm_property,
                },
                "required": ["chord"],
                "additionalProperties": false,
            },
        },
        {
            "name": "key_up",
            "description": "Release a key chord previously held with key_down.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "chord": { "type": "string", "description": "Key chord to release, '+'-separated." },
                    "vm": vm_property,
                },
                "required": ["chord"],
                "additionalProperties": false,
            },
        },
        {
            "name": "button_down",
            "description": "Press and hold a pointer button, optionally moving to (x, y) first (move, then press, as separate commands). The button stays down until button_up, release, or the 120s hold TTL expires. Coordinates are USB-tablet units 0..=32767, or screenshot pixels scaled via ref_width/ref_height.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "button": button_property,
                    "x": x_property("x"),
                    "y": x_property("y"),
                    "ref_width": ref_width,
                    "ref_height": ref_height,
                    "vm": vm_property,
                },
                "required": ["button"],
                "additionalProperties": false,
            },
        },
        {
            "name": "button_up",
            "description": "Release a pointer button previously held with button_down.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "button": button_property,
                    "vm": vm_property,
                },
                "required": ["button"],
                "additionalProperties": false,
            },
        },
        {
            "name": "release",
            "description": "Release held keys/buttons for a VM: everything held when keys and buttons are both omitted, otherwise only the listed chords/buttons. Idempotent — releasing an input that is not held is a no-op.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "keys": { "type": "array", "items": { "type": "string" }, "description": "Key chords to release, e.g. [\"ctrl\", \"c\"]. Omit to release every held key; an empty array releases no keys." },
                    "buttons": { "type": "array", "items": button_property, "description": "Buttons to release: \"left\", \"right\" or \"middle\". Omit to release every held button; an empty array releases no buttons." },
                    "vm": vm_property,
                },
                "required": [],
                "additionalProperties": false,
            },
        },
        {
            "name": "type_secret",
            "description": "Type a secret into the guest without ever receiving it as an argument: the server looks up setting in its own environment (REIMS_MCP_SECRET_<SETTING>, upper-snake) and types that value. Only the character count is reported back.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "setting": { "type": "string", "minLength": 1, "maxLength": SECRET_SETTING_MAX_CHARS, "description": "Secret setting name; the server reads REIMS_MCP_SECRET_<SETTING> (uppercased, non-alphanumerics folded to '_') from its process environment." },
                    "vm": vm_property,
                },
                "required": ["setting"],
                "additionalProperties": false,
            },
        },
        {
            "name": "vm_status",
            "description": "Report whether a VM is launched, its pid/uptime, suspended state and QMP status.",
            "inputSchema": {
                "type": "object",
                "properties": { "vm": vm_property },
                "required": [],
                "additionalProperties": false,
            },
        },
        {
            "name": "list_vms",
            "description": "List every VM under vms/ (name, status, engine).",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "required": [],
                "additionalProperties": false,
            },
        },
        {
            "name": "vm_start",
            "description": "Start a VM. Synchronous: returns only after the start finished (wait is accepted but changes nothing).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "vm": vm_property,
                    "wait": wait_sync_property,
                },
                "required": [],
                "additionalProperties": false,
            },
        },
        {
            "name": "vm_stop",
            "description": "Stop a VM gracefully (ACPI, then QMP quit), or at once with force. Synchronous.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "vm": vm_property,
                    "force": { "type": "boolean", "description": "Power off at once instead of a graceful stop." },
                },
                "required": [],
                "additionalProperties": false,
            },
        },
        {
            "name": "vm_restart",
            "description": "Restart a VM (stop when running, then start). Asynchronous: returns a job_id at once unless wait is true; poll job_status for the outcome.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "vm": vm_property,
                    "wait": wait_property,
                },
                "required": [],
                "additionalProperties": false,
            },
        },
        {
            "name": "vm_suspend",
            "description": "Suspend a VM to disk. Asynchronous: returns a job_id at once unless wait is true; poll job_status for the outcome.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "vm": vm_property,
                    "wait": wait_property,
                },
                "required": [],
                "additionalProperties": false,
            },
        },
        {
            "name": "vm_resume",
            "description": "Resume a VM from its sealed suspend snapshot. Asynchronous: returns a job_id at once unless wait is true; poll job_status for the outcome.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "vm": vm_property,
                    "wait": wait_property,
                },
                "required": [],
                "additionalProperties": false,
            },
        },
        {
            "name": "job_status",
            "description": "Report an asynchronous job (vm_suspend/vm_resume/vm_restart): status running|done|failed plus the finished command's outcome.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "job_id": { "type": "string", "minLength": 1, "description": "The job_id returned by vm_suspend/vm_resume/vm_restart." },
                },
                "required": ["job_id"],
                "additionalProperties": false,
            },
        },
        {
            "name": "snapshot_list",
            "description": "List a VM's disk snapshots and usage.",
            "inputSchema": {
                "type": "object",
                "properties": { "vm": vm_property },
                "required": [],
                "additionalProperties": false,
            },
        },
        {
            "name": "snapshot_create",
            "description": "Take a named disk snapshot of a stopped VM.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "vm": vm_property,
                    "name": { "type": "string", "minLength": 1, "description": "Snapshot name (validated like --cli snapshot create)." },
                },
                "required": ["name"],
                "additionalProperties": false,
            },
        },
        {
            "name": "snapshot_restore",
            "description": "Roll a VM's disk back to a snapshot. Destructive: confirm must be true.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "vm": vm_property,
                    "name": { "type": "string", "minLength": 1 },
                    "confirm": { "type": "boolean", "description": "Must be true, or the call is refused with -32602 before anything runs." },
                },
                "required": ["name", "confirm"],
                "additionalProperties": false,
            },
        },
        {
            "name": "snapshot_delete",
            "description": "Delete a VM disk snapshot. Destructive: confirm must be true.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "vm": vm_property,
                    "name": { "type": "string", "minLength": 1 },
                    "confirm": { "type": "boolean", "description": "Must be true, or the call is refused with -32602 before anything runs." },
                },
                "required": ["name", "confirm"],
                "additionalProperties": false,
            },
        },
        {
            "name": "qmp",
            "description": "Send one raw QMP command object (e.g. {\"execute\":\"query-status\"}) to the guest and return the reply verbatim. Only the execute name is audit-logged, never the arguments.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "command": {
                        "type": "object",
                        "properties": {
                            "execute": { "type": "string", "minLength": 1, "description": "QMP command name." },
                        },
                        "required": ["execute"],
                    },
                    "vm": vm_property,
                },
                "required": ["command"],
                "additionalProperties": false,
            },
        },
        {
            "name": "session_clone",
            "description": "Clone a stopped VM as a copy-on-write (CoW) session clone for ephemeral agent work, and mark the clone as MCP-owned with a .reims-mcp-session.json marker in its folder. The source (vm, defaulting to the default VM) must be stopped, not suspended, with its installer detached — the underlying vm clone guards apply. On success the result carries name, source, marker:true and the clone outcome's mac/backing_file/virtual_bytes.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "vm": vm_property,
                    "name": { "type": "string", "minLength": 1, "description": "Optional name for the new clone VM folder; defaults to the vm clone default (<source>-clone, then -2, -3, ...)." },
                },
                "required": [],
                "additionalProperties": false,
            },
        },
        {
            "name": "session_delete",
            "description": "Delete an MCP session clone previously created by session_clone. Refuses with isError (and deletes nothing) unless the VM folder carries a valid .reims-mcp-session.json session marker — the marker, not the clone's name, is the ownership authority. With a valid marker this runs vm delete with --yes and without --keep-files (the whole clone folder, marker included, goes away); calling this tool is the confirmation. A refused delete (e.g. the clone is running) leaves the marker in place.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "vm": { "type": "string", "minLength": 1, "description": "Name of the session-clone VM folder to delete (required; session_delete never defaults to another VM)." },
                },
                "required": ["vm"],
                "additionalProperties": false,
            },
        },
        {
            "name": "stream_status",
            "description": "Report the Stream session of a VM: phase, status, active view, framebuffer info and last error. Works without a running GUI (reads the on-disk session state).",
            "inputSchema": {
                "type": "object",
                "properties": { "vm": vm_property },
                "required": [],
                "additionalProperties": false,
            },
        },
        {
            "name": "stream_start",
            "description": "Start a stopped VM in the Stream profile, optionally choosing the initial view, or switch the active Stream session's view. Synchronous; needs the running GUI instance (like --cli stream start).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "vm": vm_property,
                    "view": view_property,
                },
                "required": [],
                "additionalProperties": false,
            },
        },
        {
            "name": "stream_view",
            "description": "Switch the active Stream session's view (app_windows or mac_mode) without restarting the VM. Needs the running GUI instance (like --cli stream view).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "view": view_property,
                    "vm": vm_property,
                },
                "required": ["view"],
                "additionalProperties": false,
            },
        },
        {
            "name": "stream_pause",
            "description": "Pause the guest of the active Stream session with QMP stop. Needs the running GUI instance (like --cli stream pause).",
            "inputSchema": {
                "type": "object",
                "properties": { "vm": vm_property },
                "required": [],
                "additionalProperties": false,
            },
        },
        {
            "name": "stream_resume",
            "description": "Resume a paused Stream session. Needs the running GUI instance (like --cli stream resume).",
            "inputSchema": {
                "type": "object",
                "properties": { "vm": vm_property },
                "required": [],
                "additionalProperties": false,
            },
        },
        {
            "name": "app_list",
            "description": "List the apps recorded for a VM in its app registry (vms/<vm>/runtime/apps.json). Works without a running GUI.",
            "inputSchema": {
                "type": "object",
                "properties": { "vm": vm_property },
                "required": [],
                "additionalProperties": false,
            },
        },
        {
            "name": "app_install",
            "description": "Install a .dmg/.pkg file or .app bundle into the guest through the running GUI instance. path is passed verbatim as the positional argument (non-empty, no control characters); relative paths resolve against the serving process's working directory.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "minLength": 1, "description": "Installer file (.dmg/.pkg) or .app bundle path to install." },
                    "vm": vm_property,
                },
                "required": ["path"],
                "additionalProperties": false,
            },
        },
        {
            "name": "app_open",
            "description": "Open an app (bundle identifier or absolute .app path) in the guest's App windows through the running GUI instance. target is passed verbatim (non-empty, no control characters).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": { "type": "string", "minLength": 1, "description": "Bundle identifier (e.g. com.apple.Safari) or absolute .app path." },
                    "vm": vm_property,
                },
                "required": ["target"],
                "additionalProperties": false,
            },
        },
        {
            "name": "app_sync",
            "description": "Refresh a VM's app registry from the guest through the running GUI instance (like --cli app sync).",
            "inputSchema": {
                "type": "object",
                "properties": { "vm": vm_property },
                "required": [],
                "additionalProperties": false,
            },
        },
        {
            "name": "app_remove",
            "description": "Uninstall a managed app from the guest through the running GUI instance. Destructive: confirm must be true, or the call is refused with -32602 before anything runs.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "bundle": { "type": "string", "minLength": 1, "description": "Bundle identifier of the managed app to uninstall." },
                    "confirm": { "type": "boolean", "description": "Must be true, or the call is refused with -32602 before anything runs." },
                    "vm": vm_property,
                },
                "required": ["bundle", "confirm"],
                "additionalProperties": false,
            },
        },
        {
            "name": "windows_list",
            "description": "Read the guest's current window snapshot from the per-VM guest bridge /windows v2 feed: full window list with geometry, app/title/bundle, stale and age_ms freshness fields. Works without a running GUI when the VM's bridge is running; fails when the bridge is not running or has no snapshot yet.",
            "inputSchema": {
                "type": "object",
                "properties": { "vm": vm_property },
                "required": [],
                "additionalProperties": false,
            },
        },
    ])
}
