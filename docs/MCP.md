# MCP server (stdio)

Reims Studio can serve an [MCP](https://modelcontextprotocol.io) server
over stdio, so an MCP client (an editor, an agent harness, a script)
can inspect and drive the running guest VM with typed tools instead of
shelling out to `--cli`.

## Running it

```text
reims-studio --mcp [--portable <dir>]
```

`--portable <dir>` (or `--portable=<dir>`) is the only accepted
argument; anything else is a usage error (exit code 2) on stderr. The
portable root otherwise resolves exactly like `--cli`:
`REIMS_PORTABLE_DIR`, else the executable's folder when it looks like a
portable root, else the current directory.

The server speaks newline-delimited JSON-RPC 2.0 on stdin/stdout:
`initialize` (protocol versions `2025-06-18`, `2025-03-26`,
`2024-11-05` are negotiated), `notifications/initialized` (no reply),
`ping`, `tools/list`, `tools/call`. `tools/*` before `initialize` is
refused with `-32002`. Stdout carries JSON-RPC only; audit lines
(`tool=… vm=… len=…`, and `tool=qmp … command=…` with only the QMP
`execute` name — never typed text, pixels, snapshot names, installer
paths, bundle identifiers, app names, window titles, or QMP arguments)
go to stderr. The server exits cleanly at stdin EOF.

Input lines may also be **batch arrays**: one line holding a JSON array
of JSON-RPC messages is processed element by element, and the replies
come back as one array line. A message **without an `id` is a
notification** — it is processed where meaningful but never answered,
singly or inside a batch (an all-notification batch answers nothing at
all). Unknown notifications are ignored. An empty batch array is
`Invalid Request: empty batch`.

Like `--cli`, every command prefers a running GUI instance over the
single-instance pipe and runs in-process when none answers, so tool
results agree with the window the user sees.

## Client configuration (example)

```json
{
  "mcpServers": {
    "reims-studio": {
      "command": "/path/to/reims-studio",
      "args": ["--mcp"]
    }
  }
}
```

With an explicit portable folder (note the doubled backslashes on
Windows JSON):

```json
{
  "mcpServers": {
    "reims-studio": {
      "command": "C:\\ReimsStudio\\reims-studio.exe",
      "args": ["--mcp", "--portable", "C:\\ReimsStudio"]
    }
  }
}
```

The binary is a GUI-subsystem executable on Windows; the launcher
attaches to the parent console for the stdio transport, and the pipes
an MCP host provides are used as-is.

## Tools

| Tool | Arguments | Notes |
|---|---|---|
| `screenshot` | `vm?`, `max_width?` (64–1920, default 1280), `format?` (`png`/`jpeg`), `region?`, `ref_width?`, `ref_height?` | Returns an image content block plus `WxH (source WxH)` text; `structuredContent` carries `width`, `height`, `source_width`, `source_height` (the full frame before crop), `vm`, `format` and the applied `region` (or `null`). `region{x,y,width,height}` is in source pixels, applied before downscaling and clamped to the frame (empty intersection is an `isError`); with `ref_width`/`ref_height` it is in reference pixels and mapped outward into source coordinates (near edge floor, far edge ceil). |
| `key` | `chord` (required), `keymap?` (`raw`/`mac`), `vm?` | Sends one key chord, e.g. `cmd+c`, `ctrl+alt+delete`, under the target VM's saved keymap. |
| `type` | `text` (required, 1–4000 characters, ≤ 64 KiB), `vm?` | Types text into the guest. |
| `click` | `x`, `y`, `ref_width?`, `ref_height?`, `vm?` | Press and release at a point. |
| `mouse` | `x`, `y`, `ref_width?`, `ref_height?`, `vm?` | Move the pointer without clicking. |
| `drag` | `x1`, `y1`, `x2`, `y2`, `ref_width?`, `ref_height?`, `vm?` | Press at the first point, move to the second, release. |
| `key_down` | `chord` (required), `vm?` | Press and **hold** a key chord. Stays down until `key_up`, `release`, or the 120 s TTL (see *Held keys and buttons*). |
| `key_up` | `chord` (required), `vm?` | Release a chord held with `key_down`. |
| `button_down` | `button` (`left`/`right`/`middle`, required), `x?`, `y?`, `ref_width?`, `ref_height?`, `vm?` | Move to (x, y) when given, then press and **hold** that button. Coordinates scale exactly like `click`. `x` and `y` are **both-or-neither**: exactly one of them is `-32602`. |
| `button_up` | `button` (required), `vm?` | Release a button held with `button_down`. |
| `release` | `keys?` (chord array), `buttons?` (button array), `vm?` | Release held inputs: everything held for the VM when both lists are omitted, otherwise only the listed inputs (an empty list releases nothing of that kind). Idempotent. |
| `type_secret` | `setting` (required), `vm?` | Type the secret configured in the server process environment (`REIMS_MCP_SECRET_<SETTING>`) into the guest. The secret is never a tool argument and never returned; only `chars_sent` + `vm` are reported (see *`type_secret`*). |
| `vm_status` | `vm?` | Launched/pid/uptime/suspended/QMP status for one VM. |
| `list_vms` | — | Inventory of every VM under `vms/`. |
| `vm_start` | `vm?`, `wait?` | Starts a VM. Synchronous: `wait` is accepted but changes nothing — the call returns after the start finished. |
| `vm_stop` | `vm?`, `force?` | Stops a VM gracefully, or at once with `force: true`. Synchronous. |
| `vm_restart` | `vm?`, `wait?` | Restarts a VM. **Async job** (see below). |
| `vm_suspend` | `vm?`, `wait?` | Suspends a VM to disk. **Async job**. |
| `vm_resume` | `vm?`, `wait?` | Resumes a VM from its suspend snapshot. **Async job**. |
| `job_status` | `job_id` (required) | `status` (`running`/`done`/`failed`), the finished command's `outcome` data and its exit `code`. An unknown `job_id` is `-32602`. |
| `snapshot_list` | `vm?` | Disk snapshots and usage for one VM. |
| `snapshot_create` | `name` (required), `vm?` | Takes a named snapshot of a stopped VM. |
| `snapshot_restore` | `name`, `confirm: true`, `vm?` | Rolls the disk back. Without `confirm: true` the call is `-32602` and nothing runs. |
| `snapshot_delete` | `name`, `confirm: true`, `vm?` | Deletes a snapshot. Same confirm gate as restore. |
| `qmp` | `command` (required object), `vm?` | Sends one raw QMP command, e.g. `{"execute":"query-status"}`, and returns the reply verbatim. `command.execute` must be a non-empty string; audit logs only that name, never the arguments. |
| `session_clone` | `vm?` (source), `name?` | Clones a stopped VM as a copy-on-write session clone and marks it MCP-owned (see *CoW session clones*). Returns `name`, `source`, `marker: true`, `mac`, `backing_file`, `virtual_bytes`. |
| `session_delete` | `vm` (required) | Deletes a marked session clone: whole folder, marker included, via `vm delete --yes` without `--keep-files`. Refuses (`isError`, nothing deleted) unless the marker is present and valid. |
| `stream_status` | `vm?` | Stream session phase/status/view/framebuffer/error, via `stream status`. Works without a running GUI (reads the on-disk session state). |
| `stream_start` | `vm?`, `view?` (`app_windows`/`mac_mode`) | Starts a stopped VM in the Stream profile, optionally setting the initial view, or switches the active session's view. Synchronous; needs the running GUI instance (like `--cli stream start`). |
| `stream_view` | `view` (required, `app_windows`/`mac_mode`), `vm?` | Switches the active Stream session's view without restarting the VM. Needs the running GUI instance. |
| `stream_pause` | `vm?` | Pauses the guest of the Stream session with QMP stop. Needs the running GUI instance. |
| `stream_resume` | `vm?` | Resumes a paused Stream session. Needs the running GUI instance. |
| `app_list` | `vm?` | Lists the apps recorded for a VM in `vms/<vm>/runtime/apps.json` (`count`, `apps`, `guest_arch`, `updated_at_ms`). Works without a running GUI. |
| `app_install` | `path` (required, non-empty, no control characters), `vm?` | Installs a `.dmg`/`.pkg` file or `.app` bundle into the guest through the running GUI instance. `path` is passed verbatim to `app install` (relative paths resolve against the serving process's working directory). |
| `app_open` | `target` (required, non-empty, no control characters), `vm?` | Opens a bundle identifier or absolute `.app` path in the guest's App windows through the running GUI instance. `target` is passed verbatim. |
| `app_sync` | `vm?` | Refreshes a VM's app registry from the guest through the running GUI instance. |
| `app_remove` | `bundle` (required, non-empty, ≤ 128 bytes, no control characters), `confirm: true`, `vm?` | Uninstalls a managed app through the running GUI instance. Destructive: without `confirm: true` the call is `-32602` and nothing runs (same gate as `snapshot_restore`/`snapshot_delete`); with it the underlying `app remove --yes` runs. |
| `windows_list` | `vm?` | Reads the guest bridge `/windows` v2 snapshot for a VM: `seq`, `disp`, `scale`, `front_pid`, `windows[]` (id/pid/layer/z/bundle/app/title/geometry/on_screen/minimized), `stale`, `age_ms`, `revision`, plus `vm`. Local-only (`windows list`): works without a running GUI when the VM's bridge is up; `isError` when the bridge is not running, rejects the token, has the feed disabled, or has no snapshot yet (404). |

Operational failures (VM stopped, QMP refused, …) come back as tool
results with `isError: true`, the human-readable message as text
content and the structured payload in `structuredContent` — not as
JSON-RPC errors. Invalid arguments (empty `text`, `x: -1`, `x: 1.5`,
an unsafe `vm` name such as `../x`, …) are JSON-RPC `-32602`, as is an
unknown tool; an unknown method is `-32601`.

## Coordinates — read this

Pointer coordinates are **USB-tablet device units, `0..=32767`** on
each axis, not screen pixels. Typical workflow: take a `screenshot`,
read its pixel size from `structuredContent`, then pass coordinates in
those pixels together with `ref_width`/`ref_height` (the screenshot's
width/height). The server scales `x * 32767 / ref_width` (and likewise
for y), clamped to `0..=32767`. Without references, values above 32767
are rejected.

## Held keys and buttons

`key_down`/`key_up` and `button_down`/`button_up` hold individual
keys (resolved from the chord through the target VM's saved keymap,
exactly like `key`) and pointer buttons down across calls, for
multi-step gestures a tap cannot express (hold Shift while clicking,
keep a button pressed while moving, and so on). `button_down` with
`x`/`y` moves first and presses as a separate command, mirroring
`click`'s polling discipline.

Two argument rules are worth stating plainly, because they differ from
the tap tools: **`key_down`/`key_up` accept no `keymap` override** —
unlike `key`, their schemas have no `keymap` property at all
(`additionalProperties: false` refuses one); the chord always resolves
through the target VM's saved keymap (bindings included). And
**`button_down` coordinates are both-or-neither**: `x` without `y` (or
vice versa) is `-32602`, never a partial move.

Holds are owned by a process-local ledger in the process that
executes the input commands (the running GUI when piping, this MCP
process otherwise), keyed by `(vm, key/button)` with a generation
counter:

- **TTL.** Each key/button stays down for **120 s** from its last
  `key_down`/`button_down`; a repeat press re-arms the TTL. A sweeper
  thread ticks every ~5 s and releases expired holds, so the worst
  case is TTL + one tick.
- **Generation guard.** Expiry snapshots a hold's generation and only
  releases if it still matches; a re-press in the meantime (new
  generation, new deadline) is never released by the stale snapshot.
- **Failure policy.** If the guest refuses a release (a QMP `error`
  reply — the VM is alive), the hold is re-armed +30 s and retried.
  If QMP cannot be reached at all, the entry is **forgotten**: a
  connection failure cannot be distinguished from a dead VM, and
  retrying a corpse forever is worse than the accepted residue — a
  transient connection blip against a live VM can leave the guest
  key down until the guest is reset.
- **`release`.** `release` with no lists releases everything held
  for the VM; with `keys`/`buttons` it releases only those inputs
  (an empty list releases nothing of that kind, it does not widen to
  "all"). Releasing an input that is not held is a no-op success.
  The report counts released keys/buttons and any that could not be
  released.

EOF semantics differ by where the ledger lives:

- **Local** (no GUI instance): when stdin reaches EOF, this MCP
  process releases its local ledger before exiting.
- **Pipe** (GUI running): the ledger lives in the GUI process, so
  this process's EOF cannot release there; the GUI sweeper releases
  at TTL (~120 s + tick) instead. An explicit `release` call works
  the same either way, because it executes in the ledger's process.

If the local MCP process is **killed** (no EOF hook runs — SIGKILL,
crash, machine sleep with a hard exit), its ledger dies with it: the
guest key/button can stay down until the VM is reset/stopped, and a
new MCP process starts with an empty ledger, so `release` will not
know about the stuck hold (a raw `qmp` `input-send-event` key/button
up is the manual escape). Two MCP processes against one root each
keep separate local ledgers — run one per root, as noted below.

## `type_secret`

`type_secret{setting, vm?}` types a secret into the guest without the
secret ever appearing in a tool call. The schema has no text field
(`additionalProperties: false` refuses one); instead the server looks
the value up in **its own process environment**:

```text
REIMS_MCP_SECRET_<SETTING>
```

`<SETTING>` is the `setting` argument uppercased, with every
non-alphanumeric character folded to `_` — setting `github-token`
reads `REIMS_MCP_SECRET_GITHUB_TOKEN`. Setting names are 1–64
characters of letters, digits, `_`, `-`, `.`; anything else is
`-32602`.

```json
{
  "mcpServers": {
    "reims-studio": {
      "command": "C:\\ReimsStudio\\reims-studio.exe",
      "args": ["--mcp"],
      "env": {
        "REIMS_MCP_SECRET_GITHUB_TOKEN": "…"
      }
    }
  }
}
```

Call it as `{"setting": "github_token"}`: the client names the slot,
the server supplies the value. Prefer injecting the value into the
server process's environment from your OS credential store / secret
manager rather than writing it into the client config file — a
literal in the config is the accepted MVP risk: anyone who can read
that file (the same user) can read the secret. An OS keyring source
is a future epic, not implemented here.

Guarantees and limits:

- Only `setting` and `vm` are accepted; there is no way to pass the
  secret as a tool or CLI argument, and the secret is handed only to
  the internal `type` execution in the executing process.
- Success reports `structuredContent {chars_sent, vm}` and a
  `Typed N character(s).` text — counts only, never content.
- Missing or empty secret is an `isError` result with
  `error: "secret_missing"`, and nothing is dispatched. The same
  typing limits as `type` apply (1–4000 characters, ≤ 64 KiB);
  an oversized secret is a generic `isError`.
- Failures are sanitized to a generic message: the underlying type
  error can quote the exact character that has no key, so for
  secrets the error text is replaced wholesale rather than forwarded.
- The audit line is `tool=type_secret vm=… setting=… len=…` — the
  sanitized setting name and the secret's byte length, never the
  secret. (Stdout JSON-RPC and tool results likewise never carry it.)

## Per-VM behaviour

Every per-VM tool accepts an optional `vm` and defaults to the
default VM (`macos-tahoe`). The name travels through the same
`--cli --vm` flags and pipe dispatch a shell invocation uses (pipe
protocol v2 carries it; the GUI-side handler re-validates it), so a
named VM is driven through its own QMP socket, its own saved keymap
and its own recorded engine — never silently the default guest.
`list_vms` takes no `vm`.

`vm` values are validated as safe single path components
(`reims_core::contracts::is_safe_name`) before anything is dispatched:
separators, traversal (`../x`), leading dots and control characters
are `-32602`.

## Async jobs (`vm_suspend` / `vm_resume` / `vm_restart`)

Suspending, resuming and restarting can take minutes, so these three
tools are asynchronous: the call returns immediately with
`structuredContent` `{job_id, status: "running"}`, the command runs on
a worker thread through the normal dispatch path, and `job_status`
reports `running`, then `done` or `failed` together with the command's
structured `outcome` and exit `code`. Passing `wait: true` to the
starting tool waits for the job up to 120 seconds and returns the outcome
directly (with `job_id`/`status` merged in) when it settles; past that
deadline it returns the still-running `job_id` instead, and `job_status`
picks the result up later. `vm_start`
and `vm_stop` are *not* jobs: they always run synchronously.
Jobs live only in this server process's memory (at most 64 are kept,
finished ones pruned first);
restarting the MCP server forgets them, and an unknown `job_id` is
`-32602`. If the GUI instance dies while a job is running, the job
fails with the pipe's "did not answer" outcome — check `vm_status`
for the VM's actual state rather than assuming either outcome.

## CoW session clones (`session_clone` / `session_delete`)

For ephemeral agent work — boot a throwaway copy of a known-good VM,
drive it, throw it away — `session_clone` creates a copy-on-write
clone through the exact same `vm clone` path `--cli` uses, and
`session_delete` removes it again. The clone's `disk.qcow2` is a qcow2
overlay backed by the source's disk, so cloning costs almost no host
space; the clone gets its own freshly generated MAC and its host
forwards renumbered onto free ports.

```json
// session_clone
{ "vm": "base-vm", "name": "work-1" }
// session_delete
{ "vm": "work-1" }
```

- **`session_clone{vm?, name?}`** clones the source `vm` (defaulting
  to the default VM, like every per-VM tool). The source must be
  **stopped** — not running, not suspended, with its installer
  detached; those guards (and the qcow2/disk checks) are the clone
  command's own, refused clones come back as `isError` outcomes,
  unchanged. `name` is optional: without it the clone takes the
  `vm clone` default (`<source>-clone`, then `-2`, `-3`, …). The
  clone's config is the source's with a new name/MAC/forwards; USB
  devices, shared folders, the one-shot guest setup and the installer
  attachment are cleared, so it boots the installed system.
- **The marker is the ownership authority.** After a successful
  clone+registration the MCP layer writes
  `vms/<clone>/.reims-mcp-session.json` containing
  `{source_vm, created_at}` (UTC). A clone created any other way
  (the `--cli vm clone`, the GUI) has no marker and is never treated
  as an MCP session. The clone's *name* is irrelevant — no prefix is
  required; only the marker decides. A successful call returns the
  clone outcome's `name`, `source`, `mac`, `backing_file` and
  `virtual_bytes`, plus `"marker": true`. If the marker cannot be
  written the call is an `isError` with `"marker": false` (the clone
  itself exists and is a normal VM).
- **`session_delete{vm}`** (`vm` required — a destructive delete
  never defaults to another VM) deletes **only** marked clones.
  Without a marker, or with a marker that does not parse or carries
  no valid `source_vm`, the call is an `isError`
  ("… is not an MCP session clone …") and **nothing is deleted** —
  cleanup is owned-only. With a valid marker the call runs
  `vm delete` with `--yes` and *without* `--keep-files`; calling
  `session_delete` is itself the confirmation (there is no extra
  `confirm` argument). The whole clone folder, marker included, goes
  away on success. A refused delete — the clone is running, say —
  comes back as `isError` and the marker stays, so the call can be
  retried after stopping the clone.
- A session clone is an ordinary VM for every other tool:
  `vm_status`, `list_vms`, `vm_start`/`vm_stop`, snapshots and the
  console tools all work on it by name as usual.
- **While a clone lives, its source is a backing parent.** The
  source disk must not be rewritten, grown, rolled back, started,
  resumed or deleted underneath the overlay — those operations are
  refused while any clone backs onto it. Delete the session clone
  (or stop relying on it) before modifying the base VM.
- **No orphan sweep.** `--mcp` startup does not scan for leftover
  session clones (that is a deferred, opt-in cleanup: pid-based
  ownership has a pid-reuse hazard). An agent that dies without
  `session_delete` leaves the clone and its marker behind; remove it
  explicitly with `session_delete`, or with `--cli vm delete --vm
  <clone> --yes` like any other VM.

## Stream profile, App windows and `windows_list`

The Stream and App tools dispatch the same commands as their `--cli`
counterparts, so behavior and failure messages agree:

- **Needs the running GUI instance:** `stream_start`, `stream_view`,
  `stream_pause`, `stream_resume`, `app_install`, `app_open`,
  `app_remove` and `app_sync` are answered by the running launcher's
  reducer/worker (the `--cli stream start|view|pause|resume` and
  `--cli app install|open|remove|sync` commands). Without a running
  instance they return an `isError` result saying the running launcher
  instance is needed.
- **Work without a running GUI:** `stream_status` reads the on-disk
  Stream session state (`--cli stream status`), `app_list` reads
  `vms/<vm>/runtime/apps.json` (`--cli app list`), and `windows_list`
  performs the local `--cli windows list [--vm <name>] [--json]` request
  against the VM's guest bridge loopback endpoint. `stream_start` is
  synchronous like `vm_start` (no `job_id`).
- **`app_remove` is destructive.** `confirm` must be exactly boolean
  `true`; a missing or false `confirm` is `-32602` before anything is
  dispatched, and only a confirmed call reaches `app remove` with `--yes`.
- **`windows_list`** reads `vms/<vm>/bridge.port` and
  `vms/<vm>/bridge.token` and issues `GET /windows` with
  `Authorization: Bearer <token>` on loopback. It returns the bridge's
  full snapshot object verbatim plus `"vm"` in `structuredContent`
  (including `stale` and `age_ms`, so a frozen list is never mistaken
  for a live one), and a human-readable list of windows (app/title,
  bundle or pid, `WxH+X+Y`, on-screen/minimized/front flags). Because the
  endpoint always serves the merged snapshot, an empty `windows` array
  is a valid answer. A missing `bridge.port`/`bridge.token`, refused or
  failed connection, HTTP 401/404/503 or malformed/oversized/non-UTF-8
  body is an `isError` result with a clear message (for example "guest
  bridge is not running for VM `<vm>`; start the VM first").
- **Audit log.** Like every tool, the audit line is only
  `tool=<name> vm=<vm> len=<n>` (len is 0 for these tools); installer
  paths, targets, bundle identifiers, app names and window titles are
  never written to the audit log or echoed beyond the command's own
  result.

## Known limitations

- **Unicode `type` into a non-active VM while the GUI is running.**
  Text that QMP `send-key` cannot spell travels through the guest
  bridge queue. Each running VM now has its own bridge port, token and
  payload (`vms/<name>/bridge.port`, `guest-tools/<vm>/`), so the CLI
  resolves the target VM's bridge directly; the remaining limitation is
  that host clipboard/drag-in relays follow the GUI's active VM only, so
  the paste-confirmation path can still time out (~90 s) for a non-active
  VM. ASCII `type` over QMP is unaffected.
- **One MCP process per portable root.** With no GUI instance to
  arbitrate over the pipe, two `--mcp` processes against the same
  root can open competing QMP sessions and race lifecycle commands.
  Run at most one per root (per connected client).
- **Killed local MCP process and held inputs.** A local (non-pipe)
  MCP process that dies without stdin EOF (SIGKILL, crash) cannot run
  its EOF release: keys/buttons it held stay down in the guest, and a
  fresh process's empty ledger cannot see them. Reset/stop the VM, or
  send a raw `qmp` key/button-up. Pipe-held inputs are unaffected —
  the GUI sweeper releases them at TTL.
- No resources, prompts, sampling or logging subscriptions; the only
  advertised capability is `tools`.
- One server process serves one client connection until EOF; tool
  calls are handled sequentially (a long `type` of 4000 characters
  paces keystrokes like `--cli type` does) — except that async-job
  threads keep running while later calls (including `job_status`)
  are served.
