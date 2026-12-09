//! Guest bridge: dropped-file copying and the in-process clipboard bridge.
use crate::Message;
use crate::Studio;
use iced::Task;
use std::path::{Path, PathBuf};

/// Copies one dropped file or folder into `<share>/incoming`, timestamped so
/// repeated drops of the same name never overwrite each other.
///
/// The copy is staged *outside* the served share tree (in a
/// `.drop-staging` sibling of the share directory) and renamed into
/// `incoming` only on full success, so the guest never sees a partial
/// drop — and a failed drop leaves neither a staging dir nor a
/// destination behind.
///
/// # Errors
///
/// Returns a human-readable reason when the source is missing or cannot be
/// copied.
pub(crate) fn copy_dropped_file(
    source: &Path,
    share_dir: &Path,
    tr: &crate::i18n::Translator,
) -> Result<String, String> {
    if !source.exists() {
        return Err(tr.format_args(
            "act-drop-gone",
            Some(&crate::i18n::make_args([(
                "path",
                crate::i18n::owned_arg(source.display().to_string()),
            )])),
        ));
    }
    let incoming = share_dir.join("incoming");
    let create_err = |error: std::io::Error| {
        tr.format_args(
            "act-drop-create-folder",
            Some(&crate::i18n::make_args([(
                "error",
                crate::i18n::owned_arg(error.to_string()),
            )])),
        )
    };
    std::fs::create_dir_all(&incoming).map_err(create_err)?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let file_name = source
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| String::from("dropped"));
    let copied_message = |count: u64| {
        tr.format_args(
            "act-files-copied",
            Some(&crate::i18n::make_args([(
                "count",
                crate::i18n::num_arg(count),
            )])),
        )
    };
    // Metadata pre-flight (same walk, validate-only mode): entry-count and
    // byte caps are checked over the whole drop before anything is
    // copied, so an oversize folder never starts a doomed copy.
    let preflight_count = walk_drop(source, None, tr, &mut DropBudget::default(), true)?;
    // A root that walks to zero files (a symlink, a special file, or a
    // folder holding only those) is a clean no-op drop, not a staged
    // move of a tree that was never created.
    if preflight_count == 0 {
        return Ok(copied_message(0));
    }
    // Stage outside the served tree: a `.drop-staging` sibling of the
    // share directory (i.e. under the portable root). Only the finished
    // rename into `incoming` becomes visible to the guest.
    //
    // Two concurrent drops (spawn_blocking workers) must never share a
    // staging or destination path. Staging names are therefore *reserved*
    // with `create_dir` in a retry loop (stamp + pid + process counter),
    // never an exists()-check: the directory this call successfully
    // creates is the only staging path its cleanup may remove. The
    // reserved dir is removed again before the walk so a single-file
    // drop can rename its staged file onto that (now free, but uniquely
    // ours) path; the destination is reserved the same way, by rename,
    // after staging completes.
    let staging_root = share_dir
        .parent()
        .unwrap_or(share_dir)
        .join(".drop-staging");
    std::fs::create_dir_all(&staging_root).map_err(create_err)?;
    let staging = {
        use std::sync::atomic::{AtomicU64, Ordering};

        static STAGING_COUNTER: AtomicU64 = AtomicU64::new(1);
        let mut reserved: Option<PathBuf> = None;
        let mut last_error: Option<std::io::Error> = None;
        for _ in 0..100 {
            let counter = STAGING_COUNTER.fetch_add(1, Ordering::Relaxed);
            let candidate = staging_root.join(format!(
                "{stamp}-{}-{counter}-{file_name}",
                std::process::id()
            ));
            match std::fs::create_dir(&candidate) {
                Ok(()) => {
                    reserved = Some(candidate);
                    break;
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    last_error = Some(error);
                }
                Err(error) => {
                    last_error = Some(error);
                    break;
                }
            }
        }
        match reserved {
            Some(path) => path,
            None => {
                return Err(create_err(last_error.unwrap_or_else(|| {
                    std::io::Error::new(std::io::ErrorKind::AlreadyExists, "staging collision")
                })));
            }
        }
    };
    // Tracked staging path: cleanup below removes only this path.
    let cleanup_staging = |staging: &Path| {
        remove_staging(staging);
    };
    // Free the reserved name for the walk (see above); a failure here is
    // fatal and cleans up the dir this call created.
    if std::fs::remove_dir(&staging).is_err() {
        cleanup_staging(&staging);
        return Err(create_err(std::io::Error::other(
            "cannot prepare the staging dir",
        )));
    }
    let count = match walk_drop(source, Some(&staging), tr, &mut DropBudget::default(), true) {
        Ok(count) => count,
        Err(error) => {
            cleanup_staging(&staging);
            return Err(error);
        }
    };
    // Belt-and-braces for a source swapped between the walks: a
    // zero-count copy that created no staging tree is the same clean
    // no-op as the pre-flight case above.
    if count == 0 && std::fs::symlink_metadata(&staging).is_err() {
        let _ = std::fs::remove_dir(&staging_root);
        return Ok(copied_message(0));
    }
    // Reserve the destination by renaming the finished staging tree into
    // place. A concurrent drop may have landed on our first candidate
    // meanwhile, so pick the next collision suffix and retry, bounded.
    // Occupancy is tested with `symlink_metadata`, so even a dangling
    // symlink at a candidate name counts as taken instead of looking
    // free. Directories reserve by rename right after that check
    // (renaming onto an existing directory fails on every platform; a
    // residual race remains only against a destination created in the
    // instant between the check and the rename, and rename onto a
    // just-created empty directory would replace it). Single files
    // reserve by hard link: `rename` onto an existing file *replaces*
    // it on Windows and POSIX, which would silently overwrite the
    // winning drop, while a hard link atomically fails when the
    // destination already exists — staging and incoming live on the
    // same volume by construction, so the link takes. Only when the
    // hard link itself is unavailable (an exotic filesystem) and the
    // destination is still free do we fall back to one rename attempt;
    // that fallback honestly carries rename's replace semantics, so in
    // that one race a late rename can overwrite a same-named drop
    // installed in the same instant (last-writer-wins).
    let staging_is_dir = staging.is_dir();
    let occupied = |path: &Path| std::fs::symlink_metadata(path).is_ok();
    let mut destination = incoming.join(format!("{stamp}-{file_name}"));
    let mut collision = 2;
    let mut rename_error: Option<std::io::Error> = None;
    let mut placed = false;
    for _ in 0..100 {
        if occupied(&destination) {
            destination = incoming.join(format!("{stamp}-{collision}-{file_name}"));
            collision += 1;
            continue;
        }
        let attempt = if staging_is_dir {
            std::fs::rename(&staging, &destination)
        } else {
            match std::fs::hard_link(&staging, &destination) {
                Ok(()) => {
                    let _ = std::fs::remove_file(&staging);
                    Ok(())
                }
                // Hard link unavailable (exotic filesystem): one rename
                // attempt, only while the destination is still absent
                // (see the residual-race note above).
                Err(error) if !occupied(&destination) => {
                    let _ = error;
                    std::fs::rename(&staging, &destination)
                }
                Err(error) => Err(error),
            }
        };
        match attempt {
            Ok(()) => {
                placed = true;
                break;
            }
            Err(error) => {
                if occupied(&destination) {
                    // Lost the race for this name; try the next suffix.
                    rename_error = Some(error);
                    destination = incoming.join(format!("{stamp}-{collision}-{file_name}"));
                    collision += 1;
                    continue;
                }
                rename_error = Some(error);
                break;
            }
        }
    }
    if !placed {
        cleanup_staging(&staging);
        let error = rename_error.unwrap_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::AlreadyExists, "destination collision")
        });
        return Err(tr.format_args(
            "act-drop-copy",
            Some(&crate::i18n::make_args([
                ("path", crate::i18n::owned_arg(source.display().to_string())),
                (
                    "error",
                    crate::i18n::owned_arg(format!(
                        "cannot move the staged drop into place: {error}"
                    )),
                ),
            ])),
        ));
    }
    let _ = std::fs::remove_dir(&staging_root);
    Ok(copied_message(count))
}

/// Bounds for one drop onto the launcher window: a dropped folder must not
/// become an unbounded copy. Symlinks are skipped, never followed, so a
/// drop cannot escape the folder the user picked.
const MAX_DROP_FILE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MAX_DROP_TOTAL_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const MAX_DROP_ENTRIES: u64 = 256;

/// Why a [`DropBudget`] rejected an entry; `walk_drop` maps each variant
/// onto its existing ftl message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DropRejection {
    /// More than [`MAX_DROP_ENTRIES`] entries in one drop.
    TooManyEntries,
    /// One file over [`MAX_DROP_FILE_BYTES`].
    FileTooLarge,
    /// Cumulative file bytes over [`MAX_DROP_TOTAL_BYTES`].
    TotalTooLarge,
}

/// Pure accounting for one drop: entry count plus charged file bytes,
/// checked with saturating arithmetic so no sequence of lengths can wrap
/// past a cap. Checks precede mutation — a rejected entry leaves the
/// budget unchanged.
#[derive(Default)]
struct DropBudget {
    total_bytes: u64,
    entries: u64,
}

impl DropBudget {
    /// Records one non-root entry of length `len`. Every entry counts
    /// toward [`MAX_DROP_ENTRIES`]; files additionally charge `len`
    /// bytes, directories charge none (a directory's metadata length is
    /// not file data). Symlinks and special files never reach here:
    /// `walk_drop` skips them before budgeting, so they count toward
    /// neither entries nor bytes.
    fn observe(&mut self, len: u64, is_file: bool) -> Result<(), DropRejection> {
        if self.entries.saturating_add(1) > MAX_DROP_ENTRIES {
            return Err(DropRejection::TooManyEntries);
        }
        if is_file {
            self.add_file_bytes(len)?;
        }
        self.entries = self.entries.saturating_add(1);
        Ok(())
    }

    /// Charges one dropped root *file*'s bytes: the root itself is not
    /// counted as an entry (a folder holding exactly
    /// [`MAX_DROP_ENTRIES`] entries must pass), but a single dropped
    /// file still obeys both byte caps.
    fn observe_root_file(&mut self, len: u64) -> Result<(), DropRejection> {
        self.add_file_bytes(len)
    }

    fn add_file_bytes(&mut self, len: u64) -> Result<(), DropRejection> {
        if len > MAX_DROP_FILE_BYTES {
            return Err(DropRejection::FileTooLarge);
        }
        let total = self.total_bytes.saturating_add(len);
        if total > MAX_DROP_TOTAL_BYTES {
            return Err(DropRejection::TotalTooLarge);
        }
        self.total_bytes = total;
        Ok(())
    }
}

fn remove_staging(staging: &Path) {
    if staging.is_dir() {
        let _ = std::fs::remove_dir_all(staging);
    } else {
        let _ = std::fs::remove_file(staging);
    }
}

/// The one drop walk, parameterized by mode: `destination: None` is the
/// metadata-only pre-flight (caps checked, nothing written); `Some(dest)`
/// copies into the staging tree at `dest` (each file staged as
/// `<dest>.part` and renamed into place, so the guest never sees a
/// half-copied file). Entry-count, per-file and total-byte budget checks
/// live in [`DropBudget`] and apply identically in both modes. Returns
/// the number of files copied (or, in validate mode, that would be).
/// Symlinks are skipped, never followed.
fn walk_drop(
    source: &Path,
    destination: Option<&Path>,
    tr: &crate::i18n::Translator,
    budget: &mut DropBudget,
    is_root: bool,
) -> Result<u64, String> {
    let path_err = |key: &str, path: &Path, error: std::io::Error| {
        tr.format_args(
            key,
            Some(&crate::i18n::make_args([
                ("path", crate::i18n::owned_arg(path.display().to_string())),
                ("error", crate::i18n::owned_arg(error.to_string())),
            ])),
        )
    };
    let metadata = std::fs::symlink_metadata(source)
        .map_err(|error| path_err("act-drop-read", source, error))?;
    if metadata.file_type().is_symlink() {
        return Ok(0);
    }
    // Special files (FIFO, device, socket) are skipped exactly like
    // symlinks and count for nothing: they have no copyable bytes, and
    // opening one with `fs::copy` could block the drop worker forever.
    if !metadata.is_dir() && !metadata.is_file() {
        return Ok(0);
    }
    // Budget accounting lives in DropBudget; this walk only maps its
    // rejections onto the ftl wording. The dropped root itself is not
    // counted as an entry (a folder holding exactly MAX_DROP_ENTRIES
    // entries must pass), but a single dropped file still obeys the
    // byte caps.
    let rejection = if is_root {
        if metadata.is_file() {
            budget.observe_root_file(metadata.len())
        } else {
            Ok(())
        }
    } else {
        budget.observe(metadata.len(), metadata.is_file())
    };
    if let Err(rejection) = rejection {
        return Err(match rejection {
            DropRejection::TooManyEntries => tr.format_args(
                "act-drop-too-many",
                Some(&crate::i18n::make_args([(
                    "limit",
                    crate::i18n::num_arg(MAX_DROP_ENTRIES),
                )])),
            ),
            DropRejection::FileTooLarge | DropRejection::TotalTooLarge => tr.format_args(
                "act-drop-too-large",
                Some(&crate::i18n::make_args([(
                    "path",
                    crate::i18n::owned_arg(source.display().to_string()),
                )])),
            ),
        });
    }
    if metadata.is_dir() {
        if let Some(destination) = destination {
            std::fs::create_dir_all(destination)
                .map_err(|error| path_err("act-drop-create", destination, error))?;
        }
        let mut count = 0;
        let entries =
            std::fs::read_dir(source).map_err(|error| path_err("act-drop-list", source, error))?;
        for entry in entries {
            let entry = entry.map_err(|error| {
                tr.format_args(
                    "act-drop-list-folder",
                    Some(&crate::i18n::make_args([(
                        "error",
                        crate::i18n::owned_arg(error.to_string()),
                    )])),
                )
            })?;
            let child_destination = destination.map(|dest| dest.join(entry.file_name()));
            count += walk_drop(
                &entry.path(),
                child_destination.as_deref(),
                tr,
                budget,
                false,
            )?;
        }
        Ok(count)
    } else {
        // Byte budget was already charged by the observe call above.
        let Some(destination) = destination else {
            // Validate-only mode: the budget checks above are the whole job.
            return Ok(1);
        };
        // Copy beside the destination and rename into place, so the guest
        // never sees a half-copied file.
        let staged = Path::new(&format!("{}.part", destination.display())).to_path_buf();
        match std::fs::copy(source, &staged) {
            Ok(_) => std::fs::rename(&staged, destination)
                .map(|()| 1)
                .map_err(|error| {
                    let _ = std::fs::remove_file(&staged);
                    path_err("act-drop-copy", source, error)
                }),
            Err(error) => {
                let _ = std::fs::remove_file(&staged);
                Err(path_err("act-drop-copy", source, error))
            }
        }
    }
}

/// Starts the guest bridge inside the launcher process.
///
/// The bridge is a library in this workspace, not a separate binary that must
/// be packaged next to the launcher: the guest only needs an HTTP endpoint
/// on loopback, so a child process would add a packaging failure mode
/// without adding isolation.
pub(crate) fn start_bridge(studio: &mut Studio) -> Task<Message> {
    if studio.bridge.stop.is_some() {
        return Task::none();
    }
    let Ok(port) = studio.form.bridge_port.trim().parse::<u16>() else {
        studio.push_log(studio.locale.tr("act-bridge-port-invalid-log"));
        return Task::none();
    };
    let vm_dir = studio.portable_root.join("vms").join(&studio.vm_name);
    let token = std::fs::read_to_string(vm_dir.join("bridge.token"))
        .unwrap_or_else(|_| studio.bridge_token.clone());
    let mut config = reims_guest_bridge::BridgeConfig::new(
        port,
        token.trim(),
        studio.portable_root.join("share"),
    );
    // Additional named folders from vm.toml (`shared_folders`) mount beside
    // the default share under /davf/<id>/. A folder whose configured path
    // would escape the portable root was already refused by validation;
    // resolve defensively anyway and skip anything suspicious.
    if let Some(vm_config) = &studio.vm_config {
        for folder in &vm_config.shared_folders {
            let dir = studio.portable_root.join(&folder.path);
            if dir.starts_with(&studio.portable_root) {
                config = config.with_folder(reims_guest_bridge::SharedFolderMount {
                    id: folder.id.clone(),
                    dir,
                    writable: folder.writable,
                });
            }
        }
    }
    // Tell the guest agent which extra mounts to create: one folder id per
    // line in <share>/.reims-folders, which it reads on its mount retries.
    let share_dir = studio.portable_root.join("share");
    let manifest_path = share_dir.join(".reims-folders");
    let folder_ids: Vec<String> = studio.vm_config.as_ref().map_or_else(Vec::new, |config| {
        config
            .shared_folders
            .iter()
            .map(|folder| folder.id.clone())
            .collect()
    });
    // One error collection, one log line: whichever step fails (create,
    // tmp write, rename, remove) is reported once, not per step.
    let folders_result: Result<(), std::io::Error> = if folder_ids.is_empty() {
        match std::fs::remove_file(&manifest_path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    } else {
        let tmp_path = share_dir.join(".reims-folders.tmp");
        let write_tmp = std::fs::create_dir_all(&share_dir)
            .and_then(|()| std::fs::write(&tmp_path, folder_ids.join("\n")));
        match write_tmp.and_then(|()| std::fs::rename(&tmp_path, &manifest_path)) {
            Ok(()) => Ok(()),
            Err(error) => {
                let _ = std::fs::remove_file(&tmp_path);
                Err(error)
            }
        }
    };
    if let Err(error) = folders_result {
        studio.push_log(studio.locale.tr_args(
            "act-bridge-folders-log",
            &crate::i18n::make_args([("error", crate::i18n::owned_arg(error.to_string()))]),
        ));
    }
    // Refresh the served guest-agent files on every bridge start, so a VM
    // created by an older launcher picks up the current agent script the
    // next time its bootstrap runs — not only at creation time.
    if let Err(error) =
        crate::vm::prepare_guest_agent(&studio.portable_root, token.trim(), &port.to_string())
    {
        studio.push_log(studio.locale.tr_args(
            "act-bridge-agent-prepare-failed-log",
            &crate::i18n::make_args([("error", crate::i18n::owned_arg(error.to_string()))]),
        ));
    }
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    studio.bridge.stop = Some(stop);
    studio.bridge.healthy = true;
    studio.push_log(studio.locale.tr("act-bridge-started-log"));
    Task::perform(
        async move {
            let server = reims_guest_bridge::serve(config);
            tokio::select! {
                result = server => result.map_err(|error| error.to_string()),
                // The receiver is dropped when the VM stops; the server then
                // exits and the task reports a clean shutdown.
                _ = stopped => Ok(()),
            }
        },
        Message::BridgeExited,
    )
}

/// Clears the per-session clipboard/paste echo-guard state. Called when
/// the bridge stops or exits so a restarted bridge never replays stale
/// guards (sequences, applied ids, pending pastes) into the new session.
pub(crate) fn reset_bridge_session(studio: &mut Studio) {
    studio.bridge.clipboard_pending = false;
    studio.bridge.network_pending = false;
    studio.bridge.active_window_pending = false;
    studio.bridge.clipboard_sequence = 0;
    studio.bridge.clipboard_applied_id = 0;
    studio.bridge.clipboard_posted_fingerprint.clear();
    studio.bridge.clipboard_pending_text = None;
    studio.bridge.paste_fetch_pending = false;
    studio.bridge.paste_sending = false;
    studio.bridge.paste_handled_seq = 0;
    studio.bridge.paste_claim = None;
}

pub(crate) fn stop_bridge(studio: &mut Studio) {
    if let Some(stop) = studio.bridge.stop.take() {
        // The receiver may already be gone when the server failed to bind.
        // Its exit is reported through BridgeExited either way.
        let _ = stop.send(());
        studio.bridge.healthy = false;
        studio.bridge.network_report = None;
        studio.bridge.guest_activity = None;
        studio.bridge.auto_setup_tried = false;
        studio.bridge.agent_active = false;
        reset_bridge_session(studio);
    }
}

/// Pushes host clipboard text to the guest through the loopback bridge.
pub(crate) fn post_clipboard(
    port: u16,
    token: &str,
    text: &str,
    tr: &crate::i18n::Translator,
) -> Result<(), String> {
    let agent = crate::http::loopback_agent(std::time::Duration::from_secs(2));
    let url = format!("http://127.0.0.1:{port}/clipboard");
    agent
        .post(&url)
        .header("Authorization", format!("Bearer {token}"))
        .send(text.to_owned())
        .map(|_| ())
        .map_err(|error| {
            tr.format_args(
                "clip-write-failed",
                Some(&crate::i18n::make_args([(
                    "error",
                    crate::i18n::owned_arg(error.to_string()),
                )])),
            )
        })
}

/// One authenticated loopback GET against the guest bridge, returning
/// the response body as text. Blocking; call on a worker. `read_key` /
/// `body_key` are the caller's existing ftl failure keys, preserved
/// verbatim per caller.
fn bridge_get_text(
    port: u16,
    token: &str,
    path: &str,
    locale: crate::i18n::Locale,
    read_key: &str,
    body_key: &str,
) -> Result<String, String> {
    let tr = crate::i18n::Translator::new(locale);
    let agent = crate::http::loopback_agent(std::time::Duration::from_secs(2));
    let url = format!("http://127.0.0.1:{port}{path}");
    let mut response = agent
        .get(&url)
        .header("Authorization", format!("Bearer {token}"))
        .call()
        .map_err(|error| tr.format_error(read_key, error))?;
    response
        .body_mut()
        .read_to_string()
        .map_err(|error| tr.format_error(body_key, error))
}

/// Reads the current guest clipboard text through the loopback bridge.
pub(crate) fn guest_clipboard_task(
    port: u16,
    token: String,
    locale: crate::i18n::Locale,
) -> Task<Message> {
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || {
                bridge_get_text(
                    port,
                    &token,
                    "/clipboard",
                    locale,
                    "clip-read-failed",
                    "clip-body-failed",
                )
            })
            .await
            .unwrap_or_else(|error| Err(format!("clipboard task failed: {error}")))
        },
        Message::GuestClipboardRead,
    )
}

/// What the host typed-clipboard capture found this round.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum HostTypedCapture {
    /// Files copied on the host, with bridge-safe names and their bytes.
    Files {
        /// Clipboard sequence the capture belongs to.
        sequence: u32,
        /// `(safe basename, bytes)` pairs within the bridge caps.
        entries: Vec<(String, Vec<u8>)>,
    },
    /// A PNG copied on the host.
    Image {
        /// Clipboard sequence the capture belongs to.
        sequence: u32,
        /// PNG bytes.
        png: Vec<u8>,
    },
    /// Nothing typed to sync (text is handled by the legacy text loop);
    /// carries the sequence seen so it is not re-probed every tick.
    Unchanged(u32),
}

/// Outcome of reading the typed bridge clipboard for the guest-to-host
/// direction. Applying to the OS clipboard already happened on the worker;
/// the handler only updates UI state.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum GuestTypedClipboard {
    /// The payload is the host's own echo, already applied, or empty.
    Unchanged,
    /// Guest text to write to the host clipboard.
    Text {
        /// Bridge payload id.
        id: u64,
        /// The text.
        text: String,
    },
    /// Guest files downloaded to a staging folder; `applied` says whether
    /// they also reached the OS clipboard (Windows only today).
    Files {
        /// Bridge payload id.
        id: u64,
        /// Staging folder holding the downloaded files.
        dir: PathBuf,
        /// Whether the OS clipboard now holds the files.
        applied: bool,
    },
    /// Guest image; `applied` says whether the OS clipboard holds it.
    Image {
        /// Bridge payload id.
        id: u64,
        /// Whether the OS clipboard now holds the image.
        applied: bool,
    },
}

/// Maps a host file name onto the bridge's clipboard-name charset
/// (alphanumerics, `._-` and internal spaces — the bridge's
/// `is_valid_clipboard_name` policy), de-duplicated within one payload.
/// Only characters outside that set are renamed (to `_`); `my notes.txt`
/// keeps its name. The result is capped at the bridge's 128-byte limit
/// (the mapped name is pure ASCII, so truncation stays on a boundary).
fn safe_clipboard_name(raw: &str, taken: &mut Vec<String>) -> String {
    let mut cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | ' ') {
                c
            } else {
                '_'
            }
        })
        .collect();
    // Edge spaces do not survive the bridge's line-based guest protocols,
    // and a leading dot must not survive either — but trimming one can
    // expose the other (" .hidden" -> ".hidden" -> "hidden"), so repeat
    // until stable.
    loop {
        let before = cleaned.clone();
        cleaned = cleaned.trim_matches(' ').to_owned();
        while cleaned.starts_with('.') {
            cleaned.remove(0);
        }
        if cleaned == before {
            break;
        }
    }
    if cleaned.len() > 128 {
        cleaned.truncate(128);
        cleaned = cleaned.trim_matches(' ').to_owned();
    }
    if cleaned.is_empty() {
        cleaned = String::from("file");
    }
    let stem = cleaned.clone();
    let mut candidate = cleaned;
    let mut suffix = 2u32;
    while taken.contains(&candidate) {
        // The dedup suffix must fit the same 128-byte cap: truncate the
        // stem first, then re-trim a trailing space the cut may expose.
        let suffix_text = format!("-{suffix}");
        let mut truncated = stem.clone();
        truncated.truncate(128usize.saturating_sub(suffix_text.len()));
        let truncated = truncated.trim_end_matches(' ').to_owned();
        candidate = format!("{truncated}{suffix_text}");
        suffix += 1;
    }
    debug_assert!(reims_guest_bridge::is_valid_clipboard_name(&candidate));
    taken.push(candidate.clone());
    candidate
}

/// Fingerprint of a files payload (`name:size,…`), used to recognize the
/// host's own payload coming back from the guest.
pub(crate) fn typed_fingerprint(entries: &[(String, Vec<u8>)]) -> String {
    files_fingerprint(
        entries
            .iter()
            .map(|(name, bytes)| (name.as_str(), bytes.len() as u64)),
    )
}

/// The one files-fingerprint shape, shared by the host capture side
/// (entries with bytes) and the guest metadata side (names with sizes).
fn files_fingerprint<'a>(entries: impl Iterator<Item = (&'a str, u64)>) -> String {
    entries
        .map(|(name, size)| format!("{name}:{size}"))
        .collect::<Vec<_>>()
        .join(",")
}

/// Fingerprint of an image payload, one spelling everywhere it is built
/// (capture side stamps it onto the posted fingerprint, worker side
/// compares against it).
pub(crate) fn image_fingerprint(size: u64) -> String {
    format!("image:{size}")
}

/// Captures typed (files/image) host clipboard content when its sequence
/// changed. Blocking; call on a worker.
pub(crate) fn capture_typed_clipboard(last_sequence: u32) -> HostTypedCapture {
    let sequence = reims_platform::clipboard_sequence();
    if sequence == 0 || sequence == last_sequence {
        return HostTypedCapture::Unchanged(sequence);
    }
    let clipboard_paths = reims_platform::read_clipboard_files().filter(|paths| !paths.is_empty());
    if let Some(paths) = clipboard_paths {
        let mut entries: Vec<(String, Vec<u8>)> = Vec::new();
        let mut taken: Vec<String> = Vec::new();
        let mut total: u64 = 0;
        // Read/metadata IO failures are retryable: the file may still be
        // settling (or briefly locked) and the next tick can succeed.
        // Permanent skips (not a file, over a size cap) are *spent*: the
        // same clipboard content will never become syncable, so retrying
        // on every tick would re-read the same dead paths forever.
        let mut any_read_failure = false;
        for path in &paths {
            let Ok(metadata) = std::fs::metadata(path) else {
                any_read_failure = true;
                continue;
            };
            if !metadata.is_file()
                || metadata.len() > reims_guest_bridge::MAX_CLIPBOARD_FILES_BYTES as u64
                || total.saturating_add(metadata.len())
                    > reims_guest_bridge::MAX_CLIPBOARD_FILES_BYTES as u64
            {
                continue;
            }
            let Ok(bytes) = std::fs::read(path) else {
                any_read_failure = true;
                continue;
            };
            let raw_name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| String::from("file"));
            let name = safe_clipboard_name(&raw_name, &mut taken);
            total += bytes.len() as u64;
            entries.push((name, bytes));
        }
        if !entries.is_empty() {
            return HostTypedCapture::Files { sequence, entries };
        }
        // Nothing syncable was captured. If any read actually failed,
        // keep the old sequence so the next tick retries instead of
        // advancing past a change whose bytes were never captured.
        // Permanent-only emptiness advances to the new sequence below
        // (the content is spent; re-probing it every tick would not help).
        if any_read_failure {
            return HostTypedCapture::Unchanged(last_sequence);
        }
    }
    if let Some(png) = reims_platform::read_clipboard_image_png()
        && !png.is_empty()
        && png.len() <= reims_guest_bridge::MAX_CLIPBOARD_IMAGE_BYTES
    {
        return HostTypedCapture::Image { sequence, png };
    }
    HostTypedCapture::Unchanged(sequence)
}

/// Posts a typed payload to the bridge as JSON. Blocking. On success the
/// `Ok` carries the payload fingerprint, so the caller stamps its echo
/// guard only once the post actually landed.
pub(crate) fn post_typed_clipboard(
    port: u16,
    token: &str,
    capture: &HostTypedCapture,
    tr: &crate::i18n::Translator,
) -> Result<String, String> {
    let (value, fingerprint) = match capture {
        HostTypedCapture::Files { entries, .. } => (
            serde_json::json!({
                "kind": reims_guest_bridge::ClipboardKind::Files.as_str(),
                "files": entries
                    .iter()
                    .map(|(name, bytes)| {
                        serde_json::json!({
                            "name": name,
                            "data_base64": reims_guest_bridge::base64_encode(bytes),
                        })
                    })
                    .collect::<Vec<_>>(),
            }),
            typed_fingerprint(entries),
        ),
        HostTypedCapture::Image { png, .. } => (
            serde_json::json!({
                "kind": reims_guest_bridge::ClipboardKind::Image.as_str(),
                "png_base64": reims_guest_bridge::base64_encode(png),
            }),
            image_fingerprint(png.len() as u64),
        ),
        HostTypedCapture::Unchanged(_) => return Ok(String::new()),
    };
    let agent = crate::http::loopback_agent(std::time::Duration::from_secs(10));
    let url = format!("http://127.0.0.1:{port}/clipboard.json");
    agent
        .post(&url)
        .header("Authorization", format!("Bearer {token}"))
        .header("Content-Type", "application/json")
        .send(value.to_string())
        .map(|_| fingerprint)
        .map_err(|error| {
            tr.format_args(
                "clip-write-failed",
                Some(&crate::i18n::make_args([(
                    "error",
                    crate::i18n::owned_arg(error.to_string()),
                )])),
            )
        })
}

/// Mints the opaque claim token for one press attempt: pid, a process-wide
/// counter and the wall-clock nanos make collisions between a GUI tick
/// press and a CLI press effectively impossible, and the bridge binds the
/// claim (and its confirmation) to this exact token.
pub(crate) fn new_paste_claim_token() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    format!("{}-{counter}-{nanos}", std::process::id())
}

/// Claims a staged guest paste for this presser under `claim_token`
/// (see [`new_paste_claim_token`]): exactly one of the GUI tick and a CLI
/// invocation may press the chord for a given sequence, and only the
/// token that claimed it may confirm it afterwards.
///
/// `Ok(true)` — we claimed it and must press; `Ok(false)` — a 409: another
/// presser already claimed it, stand down silently; `Err` — transport or
/// other failure (the caller logs/resets and retries).
pub(crate) fn claim_paste(
    agent: &ureq::Agent,
    port: u16,
    token: &str,
    claim_token: &str,
    seq: u64,
) -> Result<bool, String> {
    let url = format!("http://127.0.0.1:{port}/input/paste-claim");
    match agent
        .post(&url)
        .header("Authorization", format!("Bearer {token}"))
        .send(format!("{seq}:{claim_token}"))
    {
        Ok(_) => Ok(true),
        // ureq 3 surfaces non-2xx replies as `Error::StatusCode`.
        Err(ureq::Error::StatusCode(409)) => Ok(false),
        Err(error) => Err(format!("claiming the guest paste failed: {error}")),
    }
}

/// Confirms a pressed paste to the bridge under the same claim token that
/// claimed it; the bridge refuses (409) any other token.
pub(crate) fn confirm_paste_done(
    agent: &ureq::Agent,
    port: u16,
    token: &str,
    claim_token: &str,
    seq: u64,
) -> Result<(), String> {
    agent
        .post(&format!("http://127.0.0.1:{port}/input/paste-done"))
        .header("Authorization", format!("Bearer {token}"))
        .send(format!("{seq}:{claim_token}"))
        .map(|_| ())
        .map_err(|error| format!("confirming the guest paste failed: {error}"))
}

/// Acknowledges a bridge clipboard payload id (plain-text body).
fn post_clipboard_ack(agent: &ureq::Agent, port: u16, token: &str, id: u64) {
    let url = format!("http://127.0.0.1:{port}/clipboard/ack");
    let _ = agent
        .post(&url)
        .header("Authorization", format!("Bearer {token}"))
        .send(id.to_string());
}

/// Reads the typed bridge clipboard and applies files/image to the host.
/// Blocking; call on a worker. `posted_fingerprint` and `applied_id`
/// recognize the host's own echo payloads.
pub(crate) fn guest_typed_clipboard(
    port: u16,
    token: &str,
    root: &Path,
    posted_fingerprint: &str,
    applied_id: u64,
) -> Result<GuestTypedClipboard, String> {
    let agent = crate::http::loopback_agent(std::time::Duration::from_secs(10));
    let auth = format!("Bearer {token}");
    let meta_url = format!("http://127.0.0.1:{port}/clipboard.json");
    let mut response = agent
        .get(&meta_url)
        .header("Authorization", &auth)
        .call()
        .map_err(|error| format!("clipboard meta request failed: {error}"))?;
    let body = response
        .body_mut()
        .read_to_string()
        .map_err(|error| format!("clipboard meta body failed: {error}"))?;
    let meta: reims_guest_bridge::ClipboardMeta =
        serde_json::from_str(&body).map_err(|error| error.to_string())?;
    let id = meta.id;
    // Exhaustive over the typed kind: an unknown kind string now fails
    // the `ClipboardMeta` parse above instead of reaching this match.
    match meta.kind {
        reims_guest_bridge::ClipboardKind::Text => {
            if id == applied_id && id != 0 {
                return Ok(GuestTypedClipboard::Unchanged);
            }
            let text = meta.text.unwrap_or_default();
            post_clipboard_ack(&agent, port, token, id);
            Ok(GuestTypedClipboard::Text { id, text })
        }
        reims_guest_bridge::ClipboardKind::Files => {
            let files = &meta.files;
            let fingerprint =
                files_fingerprint(files.iter().map(|entry| (entry.name.as_str(), entry.size)));
            if id == applied_id
                || (!posted_fingerprint.is_empty() && fingerprint == posted_fingerprint)
            {
                post_clipboard_ack(&agent, port, token, id);
                return Ok(GuestTypedClipboard::Unchanged);
            }
            let dir = root.join("clipboard-guest").join(id.to_string());
            std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
            let mut paths: Vec<PathBuf> = Vec::new();
            for entry in files {
                let name = entry.name.as_str();
                // Guest-supplied names become disk paths here: re-validate
                // host-side with the bridge's own clipboard-name predicate
                // (internal spaces are legitimate file names) instead of
                // trusting the bridge's own checks.
                if !reims_guest_bridge::is_valid_clipboard_name(name) {
                    continue;
                }
                // Names with spaces must travel percent-encoded (a raw
                // space is not a valid request target).
                let encoded = reims_guest_bridge::percent_encode_segment(name);
                let url = format!("http://127.0.0.1:{port}/clipboard/bytes/{id}/{encoded}");
                let mut file_response = agent
                    .get(&url)
                    .header("Authorization", &auth)
                    .call()
                    .map_err(|error| format!("clipboard bytes request failed: {error}"))?;
                let bytes = file_response
                    .body_mut()
                    .read_to_vec()
                    .map_err(|error| format!("clipboard bytes body failed: {error}"))?;
                let path = dir.join(name);
                std::fs::write(&path, &bytes).map_err(|error| error.to_string())?;
                paths.push(path);
            }
            let applied = !paths.is_empty() && reims_platform::write_clipboard_files(&paths);
            if applied {
                post_clipboard_ack(&agent, port, token, id);
                // The staging folder for this payload is delivered; drop
                // every *older payload's* staging dir so they do not leak.
                // Precision matters: only siblings whose names parse as
                // u64 payload ids (other than the current one) are ours
                // to remove — anything else in clipboard-guest/ is not a
                // payload dir — and symlinks are skipped, never followed.
                if let Ok(entries) = std::fs::read_dir(dir.parent().unwrap_or(&dir)) {
                    for entry in entries.flatten() {
                        let stale = entry.path();
                        let Some(name) = stale.file_name() else {
                            continue;
                        };
                        let Ok(payload_id) = name.to_string_lossy().parse::<u64>() else {
                            continue;
                        };
                        if payload_id == id {
                            continue;
                        }
                        let Ok(metadata) = std::fs::symlink_metadata(&stale) else {
                            continue;
                        };
                        if metadata.file_type().is_symlink() {
                            continue;
                        }
                        // Payload dirs only: a numeric regular file in
                        // clipboard-guest/ is not a staging dir we made
                        // and is left alone.
                        if metadata.is_dir() {
                            let _ = std::fs::remove_dir_all(&stale);
                        }
                    }
                }
            }
            Ok(GuestTypedClipboard::Files { id, dir, applied })
        }
        reims_guest_bridge::ClipboardKind::Image => {
            let size = meta.size.unwrap_or(0);
            let fingerprint = image_fingerprint(size);
            if id == applied_id || fingerprint == posted_fingerprint {
                post_clipboard_ack(&agent, port, token, id);
                return Ok(GuestTypedClipboard::Unchanged);
            }
            let url = format!("http://127.0.0.1:{port}/clipboard/image");
            let mut image_response = agent
                .get(&url)
                .header("Authorization", &auth)
                .call()
                .map_err(|error| error.to_string())?;
            let png = image_response
                .body_mut()
                .read_to_vec()
                .map_err(|error| error.to_string())?;
            let applied = reims_platform::write_clipboard_png(&png);
            if applied {
                post_clipboard_ack(&agent, port, token, id);
            }
            Ok(GuestTypedClipboard::Image { id, applied })
        }
    }
}

/// One typed host capture on a worker thread.
pub(crate) fn host_typed_capture_task(last_sequence: u32) -> Task<Message> {
    // A panicked worker must fall back to the *last* sequence, not 0:
    // reporting 0 would look like "sequence unknown" and force a full
    // re-probe (or worse, stamp 0 over a newer sequence) next tick.
    let fallback_sequence = last_sequence;
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || capture_typed_clipboard(last_sequence))
                .await
                .unwrap_or(HostTypedCapture::Unchanged(fallback_sequence))
        },
        Message::HostTypedClipboard,
    )
}

/// Posts one typed capture on a worker thread.
pub(crate) fn typed_clipboard_post_task(
    port: u16,
    token: String,
    capture: HostTypedCapture,
    locale: crate::i18n::Locale,
) -> Task<Message> {
    // The sequence travels with the post result: the caller stamps it
    // only on success, so a failed post re-captures/reposts next tick
    // instead of advancing past content the guest never received. An
    // `Unchanged` capture posts nothing and yields the empty-fingerprint
    // sentinel with its own sequence.
    let sequence = match &capture {
        HostTypedCapture::Files { sequence, .. }
        | HostTypedCapture::Image { sequence, .. }
        | HostTypedCapture::Unchanged(sequence) => *sequence,
    };
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || {
                let tr = crate::i18n::Translator::new(locale);
                post_typed_clipboard(port, &token, &capture, &tr)
                    .map(|fingerprint| (fingerprint, sequence))
            })
            .await
            .unwrap_or_else(|error| Err(format!("clipboard task failed: {error}")))
        },
        Message::TypedClipboardPosted,
    )
}

/// Reads and applies the typed bridge clipboard on a worker thread.
pub(crate) fn guest_typed_clipboard_task(
    port: u16,
    token: String,
    root: PathBuf,
    posted_fingerprint: String,
    applied_id: u64,
) -> Task<Message> {
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || {
                guest_typed_clipboard(port, &token, &root, &posted_fingerprint, applied_id)
            })
            .await
            .unwrap_or_else(|error| Err(format!("clipboard task failed: {error}")))
        },
        Message::GuestTypedClipboard,
    )
}

/// Reads the guest agent's network report through the loopback bridge: its
/// interface addresses and default gateway, as text lines the agent posts.
pub(crate) fn guest_network_task(
    port: u16,
    token: String,
    locale: crate::i18n::Locale,
) -> Task<Message> {
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || {
                bridge_get_text(
                    port,
                    &token,
                    "/network",
                    locale,
                    "clip-network-read-failed",
                    "clip-network-body-failed",
                )
            })
            .await
            .unwrap_or_else(|error| Err(format!("network task failed: {error}")))
        },
        Message::GuestNetworkRead,
    )
}

/// The parsed core of the guest agent's active-window report: which
/// app is frontmost in the guest and how many windows it reported.
/// `window_count` is `None` for identity-mode reports (frontmost app
/// name + pid only, no window list), where a count would be a guess.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GuestActivity {
    /// Name of the frontmost app, when the report resolves one.
    pub frontmost_app: Option<String>,
    /// Number of reported windows, when the report carries a list.
    pub window_count: Option<usize>,
    /// Main display size `(width, height)`, when reported.
    pub display_size: Option<(u64, u64)>,
}

/// Parses one active-window report body into [`GuestActivity`].
///
/// Two agent shapes exist: the full-geometry report
/// (`{"front_pid":P,"disp":[w,h],"wins":[{"pid":P,"app":"…",…}]}`) and
/// the identity report (`{"bundle":"…","name":"…","pid":P}`). The
/// frontmost app is the first window whose pid equals `front_pid`
/// (identity reports fall back to the top-level `name`/`pid`);
/// anything malformed — non-JSON, a non-object, or a window list that
/// is not an array — yields `None` so the caller keeps its previous
/// state instead of acting on a guess.
pub(crate) fn parse_guest_activity(report: &str) -> Option<GuestActivity> {
    let value: serde_json::Value = serde_json::from_str(report).ok()?;
    value.as_object()?;
    let wins = value.get("wins").and_then(serde_json::Value::as_array);
    let front_pid = value
        .get("front_pid")
        .and_then(serde_json::Value::as_i64)
        .or_else(|| value.get("pid").and_then(serde_json::Value::as_i64));
    let frontmost_from_wins = wins.and_then(|wins| {
        let front_pid = front_pid.filter(|pid| *pid >= 0)?;
        wins.iter()
            .find(|window| window.get("pid").and_then(serde_json::Value::as_i64) == Some(front_pid))
    });
    let frontmost_app = frontmost_from_wins
        .and_then(|window| window.get("app"))
        .and_then(serde_json::Value::as_str)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            value
                .get("name")
                .and_then(serde_json::Value::as_str)
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
        });
    let display_size = value
        .get("disp")
        .and_then(serde_json::Value::as_array)
        .and_then(|disp| match (disp.first(), disp.get(1)) {
            (Some(w), Some(h)) => Some((
                w.as_u64().unwrap_or_default(),
                h.as_u64().unwrap_or_default(),
            )),
            _ => None,
        })
        .filter(|(w, h)| *w > 0 && *h > 0);
    Some(GuestActivity {
        frontmost_app,
        window_count: wins.map(Vec::len),
        display_size,
    })
}

/// Reads the guest agent's active-window report through the loopback
/// bridge: the frontmost app and window list from the wingeom helper,
/// or the identity-only report when no helper runs. A `404` (nothing
/// reported yet) surfaces as `Err` and the handler keeps its previous
/// state, exactly like the network-report read.
pub(crate) fn guest_active_window_task(
    port: u16,
    token: String,
    locale: crate::i18n::Locale,
) -> Task<Message> {
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || {
                bridge_get_text(
                    port,
                    &token,
                    "/active-window",
                    locale,
                    "clip-network-read-failed",
                    "clip-network-body-failed",
                )
            })
            .await
            .unwrap_or_else(|error| Err(format!("active window task failed: {error}")))
        },
        Message::GuestActiveWindowRead,
    )
}

/// Asks the bridge whether the guest agent staged a paste waiting for the
/// host to press the paste chord. The agent holds its own request open
/// until the chord is confirmed, so this only reports the sequence.
pub(crate) fn guest_paste_pending_task(
    port: u16,
    token: String,
    locale: crate::i18n::Locale,
) -> Task<Message> {
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || {
                let body = bridge_get_text(
                    port,
                    &token,
                    "/input/paste-pending",
                    locale,
                    "clip-network-read-failed",
                    "clip-network-body-failed",
                )?;
                let trimmed = body.trim();
                if trimmed.is_empty() {
                    return Ok(None);
                }
                let tr = crate::i18n::Translator::new(locale);
                trimmed.parse::<u64>().map(Some).map_err(|error| {
                    tr.format_args(
                        "clip-network-body-failed",
                        Some(&crate::i18n::make_args([(
                            "error",
                            crate::i18n::owned_arg(error.to_string()),
                        )])),
                    )
                })
            })
            .await
            .unwrap_or_else(|error| Err(format!("paste pending task failed: {error}")))
        },
        Message::GuestPastePending,
    )
}

/// Outcome of one [`guest_paste_send_task`] run, carrying everything the
/// update handler needs to maintain the retained claim in
/// `BridgeUiState::paste_claim`:
///
/// - `Confirmed`: we held the claim, pressed (unless a retained claim said
///   the chord had already gone out), and the bridge accepted the
///   confirmation.
/// - `StoodDown`: another presser (the CLI) holds the claim for this
///   sequence; the handler drops its retained claim and stops polling
///   this sequence.
/// - `Failed`: transport or QMP failure. `pressed` says whether the
///   chord already went out under `token`; the handler retains exactly
///   that pair so the next poll retries the same phase instead of
///   presenting a different token the server would refuse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PasteSendResult {
    /// Pressed (or confirmed on a confirm-only retry) and confirmed.
    Confirmed(u64),
    /// Another presser holds the claim for this sequence.
    StoodDown(u64),
    /// The attempt failed after (maybe) claiming; retry with this token.
    Failed {
        /// Sequence of the staged paste.
        seq: u64,
        /// Claim token to retain for the retry.
        token: String,
        /// Whether the chord already went out under `token`.
        pressed: bool,
        /// Human-readable failure text for the log.
        error: String,
    },
}

/// Presses the paste chord in the guest over QMP, then confirms the staged
/// paste to the bridge so the waiting agent can restore its clipboard.
/// Runs on a blocking thread: the QMP socket is synchronous.
///
/// `claim_token`/`pressed` are the retained claim from
/// `BridgeUiState::paste_claim` for `seq`: the same token is re-presented
/// on every retry (the bridge replays a claim idempotently for the
/// holding token), and when `pressed` is set the chord is not pressed
/// again — only the confirmation is retried.
pub(crate) fn guest_paste_send_task(
    keys: Vec<String>,
    socket: std::path::PathBuf,
    port: u16,
    token: String,
    seq: u64,
    claim_token: String,
    pressed: bool,
) -> Task<Message> {
    Task::perform(
        async move {
            let fallback_token = claim_token.clone();
            let fallback_pressed = pressed;
            tokio::task::spawn_blocking(move || {
                let agent = crate::http::loopback_agent(std::time::Duration::from_secs(5));
                let mut claim_token = claim_token;
                let mut pressed = pressed;
                let failed =
                    |token: String, pressed: bool, error: String| PasteSendResult::Failed {
                        seq,
                        token,
                        pressed,
                        error,
                    };
                // Bounded claim attempts (2): a 409 on the first attempt
                // either means another presser (the CLI) genuinely holds
                // this sequence, or our retained token no longer matches
                // the server's claim (it timed out server-side and the
                // sequence was restaged). Mint a fresh token and retry
                // once; a second 409 is a genuine stand-down.
                for attempt in 0..2 {
                    match claim_paste(&agent, port, &token, &claim_token, seq) {
                        Ok(true) => {
                            if !pressed {
                                let refs: Vec<&str> = keys.iter().map(String::as_str).collect();
                                let session_key =
                                    crate::qmp::SessionKey::new(Some(socket.clone()), 0);
                                if let Err(error) =
                                    crate::qmp::with_qmp_session(&session_key, |reader| {
                                        press_keys(reader, &refs)
                                    })
                                {
                                    return failed(claim_token, false, error);
                                }
                                pressed = true;
                            }
                            return match confirm_paste_done(&agent, port, &token, &claim_token, seq)
                            {
                                Ok(()) => PasteSendResult::Confirmed(seq),
                                Err(error) => failed(claim_token, pressed, error),
                            };
                        }
                        Ok(false) => {
                            if attempt == 0 {
                                claim_token = new_paste_claim_token();
                                pressed = false;
                                continue;
                            }
                            return PasteSendResult::StoodDown(seq);
                        }
                        Err(error) => return failed(claim_token, pressed, error),
                    }
                }
                PasteSendResult::StoodDown(seq)
            })
            .await
            .unwrap_or_else(|error| PasteSendResult::Failed {
                seq,
                token: fallback_token,
                pressed: fallback_pressed,
                error: format!("paste send task failed: {error}"),
            })
        },
        Message::GuestPasteSent,
    )
}

/// QMP send-key qcodes for one character (the shared table in
/// crate::qmp::char_qcodes), with the typer's error text.
fn key_combos(character: char) -> Result<Vec<&'static str>, String> {
    crate::qmp::char_qcodes(character)
        .ok_or_else(|| format!("cannot type character {character:?} via QMP"))
}

/// Presses one key combination in the guest over QMP.
fn press_keys(
    reader: &mut std::io::BufReader<crate::qmp::QmpStream>,
    keys: &[&str],
) -> Result<(), String> {
    let label = keys.join("+");
    crate::qmp::send(reader, &crate::qmp::send_key_command(keys))
        .and_then(|()| crate::qmp::expect_success(crate::qmp::read_reply(reader)?))
        .map_err(|error| format!("send-key {label} failed: {error}"))
}

/// Types `text` into the guest keystroke by keystroke.
fn type_text(
    reader: &mut std::io::BufReader<crate::qmp::QmpStream>,
    text: &str,
) -> Result<(), String> {
    for character in text.chars() {
        let keys = key_combos(character)?;
        press_keys(reader, &keys)?;
        std::thread::sleep(crate::qmp::KEY_PACE);
    }
    Ok(())
}

/// Best-effort one-time guest setup without touching the guest by hand:
/// opens Spotlight (Cmd+Space), launches Terminal, and types the bootstrap
/// command. Assumes a US keyboard layout in the guest; with any other
/// layout the typed text comes out wrong and the manual command below the
/// button remains the fallback. Runs on a blocking thread.
///
/// # Errors
///
/// Returns why typing failed (no QMP answer, unsupported character).
pub(crate) fn type_bootstrap_into_guest(socket: &Path, command: &str) -> Result<(), String> {
    let key = crate::qmp::SessionKey::new(Some(socket.to_path_buf()), 0);
    crate::qmp::with_qmp_session(&key, |reader| {
        // Spotlight is Cmd+Space. The shared chord parser spells Cmd as
        // `meta_l` — the only bare-meta spelling QEMU accepts (its QKeyCode
        // enum has meta_l/meta_r, no "meta"; verified against the bundled
        // engine). Keep the right-side and F4 fallbacks for builds whose
        // keyboard device answers only those; a rejected combo presses
        // nothing. The mods-only pipeline is deliberate: key bindings must
        // never affect guest-setup typing.
        let mut last_error = String::new();
        let mut opened = false;
        let mut candidates: Vec<Vec<String>> = Vec::new();
        for spelling in ["cmd+spc", "meta_r+spc", "f4"] {
            if let Ok(keys) = crate::qmp::parse_key_chord_mods(
                spelling,
                &reims_core::prelude::KeymapConfig::raw(),
            ) {
                candidates.push(keys);
            }
        }
        for keys in &candidates {
            let refs: Vec<&str> = keys.iter().map(String::as_str).collect();
            match press_keys(reader, &refs) {
                Ok(()) => {
                    opened = true;
                    break;
                }
                Err(error) => last_error = format!("{}: {error}", keys.join("+")),
            }
        }
        if !opened {
            return Err(format!("opening Spotlight (Cmd+Space): {last_error}"));
        }
        std::thread::sleep(std::time::Duration::from_millis(900));
        type_text(reader, "Terminal")
            .map_err(|error| format!("typing Terminal into Spotlight: {error}"))?;
        press_keys(reader, &["ret"]).map_err(|error| format!("launching Terminal: {error}"))?;
        std::thread::sleep(std::time::Duration::from_millis(2000));
        type_text(reader, command).map_err(|error| format!("typing the setup command: {error}"))?;
        press_keys(reader, &["ret"])
            .map_err(|error| format!("running the setup command: {error}"))?;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::{
        DropBudget, DropRejection, GuestActivity, MAX_DROP_ENTRIES, MAX_DROP_FILE_BYTES,
        MAX_DROP_TOTAL_BYTES, parse_guest_activity, safe_clipboard_name, typed_fingerprint,
    };

    #[test]
    fn guest_activity_resolves_frontmost_by_pid() {
        let report = r#"{"t":1,"sr":1,"front_pid":20,"disp":[1920,1080],"wins":[{"id":1,"pid":10,"app":"Safari","x":0,"y":0,"w":800,"h":600},{"id":2,"pid":20,"app":"Terminal","x":0,"y":0,"w":640,"h":480}]}"#;
        assert_eq!(
            parse_guest_activity(report),
            Some(GuestActivity {
                frontmost_app: Some("Terminal".to_owned()),
                window_count: Some(2),
                display_size: Some((1920, 1080)),
            })
        );
    }

    #[test]
    fn guest_activity_without_a_matching_pid_has_no_frontmost() {
        let report = r#"{"front_pid":99,"wins":[{"pid":10,"app":"Safari"}]}"#;
        assert_eq!(
            parse_guest_activity(report),
            Some(GuestActivity {
                frontmost_app: None,
                window_count: Some(1),
                display_size: None,
            })
        );
        // The -1 sentinel (no frontmost application) resolves to none.
        let report = r#"{"front_pid":-1,"disp":[1512,982],"wins":[]}"#;
        assert_eq!(
            parse_guest_activity(report),
            Some(GuestActivity {
                frontmost_app: None,
                window_count: Some(0),
                display_size: Some((1512, 982)),
            })
        );
    }

    #[test]
    fn guest_activity_parses_the_identity_shape() {
        let report = r#"{"bundle":"com.apple.Terminal","name":"Terminal","pid":42}"#;
        assert_eq!(
            parse_guest_activity(report),
            Some(GuestActivity {
                frontmost_app: Some("Terminal".to_owned()),
                window_count: None,
                display_size: None,
            })
        );
    }

    #[test]
    fn guest_activity_rejects_malformed_reports() {
        assert_eq!(parse_guest_activity("{broken"), None);
        assert_eq!(parse_guest_activity("[]"), None);
        assert_eq!(parse_guest_activity(""), None);
        assert_eq!(parse_guest_activity("not json"), None);
    }

    #[test]
    fn clipboard_names_are_made_bridge_safe_and_unique() {
        let mut taken = Vec::new();
        // Spaces survive (the bridge accepts internal spaces); only
        // characters outside the clipboard-name charset become `_`.
        assert_eq!(
            safe_clipboard_name("my notes (final).txt", &mut taken),
            "my notes _final_.txt"
        );
        assert_eq!(
            safe_clipboard_name("my notes (final).txt", &mut taken),
            "my notes _final_.txt-2"
        );
        assert_eq!(
            safe_clipboard_name("  padded name.txt  ", &mut taken),
            "padded name.txt"
        );
        assert_eq!(safe_clipboard_name("...hidden", &mut taken), "hidden");
        // Trimming the space exposes a leading dot; the loop strips both.
        assert_eq!(safe_clipboard_name(" .hidden", &mut taken), "hidden-2");
        assert_eq!(safe_clipboard_name("тест.txt", &mut taken), "____.txt");
        assert_eq!(safe_clipboard_name("", &mut taken), "file");

        // The dedup suffix respects the 128-byte cap.
        let long = "a".repeat(128);
        assert_eq!(safe_clipboard_name(&long, &mut taken).len(), 128);
        let deduped = safe_clipboard_name(&long, &mut taken);
        assert_eq!(deduped.len(), 128);
        assert!(deduped.ends_with("-2"), "{deduped}");
        assert!(reims_guest_bridge::is_valid_clipboard_name(&deduped));
    }

    #[test]
    fn typed_fingerprint_names_sizes() {
        let entries = vec![
            (String::from("a.txt"), vec![1u8, 2, 3]),
            (String::from("b.png"), vec![9u8]),
        ];
        assert_eq!(typed_fingerprint(&entries), "a.txt:3,b.png:1");
        assert_eq!(typed_fingerprint(&[]), "");
    }

    #[test]
    fn drop_budget_counts_entries_up_to_the_limit() {
        assert_eq!(MAX_DROP_ENTRIES, 256, "the shipped entry limit");
        let mut budget = DropBudget::default();
        for _ in 0..MAX_DROP_ENTRIES {
            budget.observe(0, true).expect("entry within the limit");
        }
        assert_eq!(budget.entries, MAX_DROP_ENTRIES);
        assert_eq!(
            budget.observe(0, true),
            Err(DropRejection::TooManyEntries),
            "entry 257 is rejected"
        );
        assert_eq!(
            budget.entries, MAX_DROP_ENTRIES,
            "rejection commits nothing"
        );
    }

    #[test]
    fn drop_budget_directories_count_entries_but_not_bytes() {
        let mut budget = DropBudget::default();
        // A directory's metadata length is not file data: even a huge
        // len charges no bytes and trips no per-file cap. (Symlinks and
        // special files never reach observe at all — walk_drop skips
        // them first — so they count toward nothing.)
        budget.observe(u64::MAX, false).expect("directory entry");
        assert_eq!(budget.entries, 1);
        assert_eq!(budget.total_bytes, 0);
        // But directories do count toward the entry limit.
        for _ in 1..MAX_DROP_ENTRIES {
            budget.observe(0, false).expect("entry within the limit");
        }
        assert_eq!(budget.observe(0, false), Err(DropRejection::TooManyEntries));
    }

    #[test]
    fn drop_budget_rejects_a_file_over_the_per_file_limit() {
        assert_eq!(MAX_DROP_FILE_BYTES, 2 * 1024 * 1024 * 1024);
        let mut at_limit = DropBudget::default();
        at_limit
            .observe(MAX_DROP_FILE_BYTES, true)
            .expect("exactly at the per-file limit passes");
        let mut over = DropBudget::default();
        assert_eq!(
            over.observe(MAX_DROP_FILE_BYTES + 1, true),
            Err(DropRejection::FileTooLarge)
        );
        assert_eq!(over.entries, 0, "rejection commits nothing");
        assert_eq!(over.total_bytes, 0, "rejection commits nothing");
    }

    #[test]
    fn drop_budget_rejects_total_overflow_without_wrapping() {
        assert_eq!(MAX_DROP_TOTAL_BYTES, 4 * 1024 * 1024 * 1024);
        // Two max-size files land exactly on the total cap; the next
        // byte is rejected. This pure test replaces the former
        // 3 x 1.5 GiB sparse-fixture integration test, which could
        // fill a real disk on filesystems without sparse support;
        // no-destination-on-rejection stays covered by the small-file
        // entry-limit integration tests below.
        let mut budget = DropBudget::default();
        budget
            .observe(MAX_DROP_FILE_BYTES, true)
            .expect("first max-size file");
        budget
            .observe(MAX_DROP_FILE_BYTES, true)
            .expect("second max-size file reaches the total cap exactly");
        assert_eq!(budget.total_bytes, MAX_DROP_TOTAL_BYTES);
        assert_eq!(budget.observe(1, true), Err(DropRejection::TotalTooLarge));
        // Saturating arithmetic: a total already at u64::MAX cannot
        // wrap around to a small (passing) sum.
        let mut maxed = DropBudget {
            total_bytes: u64::MAX,
            entries: 0,
        };
        assert_eq!(maxed.observe(1, true), Err(DropRejection::TotalTooLarge));
        assert_eq!(maxed.total_bytes, u64::MAX);
        // Entry counting saturates the same way.
        let mut full = DropBudget {
            total_bytes: 0,
            entries: u64::MAX,
        };
        assert_eq!(full.observe(0, false), Err(DropRejection::TooManyEntries));
    }

    #[test]
    fn drop_budget_root_file_obeys_bytes_without_counting_an_entry() {
        let mut budget = DropBudget::default();
        assert_eq!(
            budget.observe_root_file(MAX_DROP_FILE_BYTES + 1),
            Err(DropRejection::FileTooLarge),
            "root file over the per-file limit"
        );
        assert_eq!(budget.entries, 0);
        budget
            .observe_root_file(MAX_DROP_FILE_BYTES)
            .expect("root file at the per-file limit");
        assert_eq!(budget.entries, 0, "the root is never an entry");
        assert_eq!(budget.total_bytes, MAX_DROP_FILE_BYTES);
    }

    #[test]
    fn dropped_folder_is_bounded() {
        use super::copy_dropped_file;
        let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
        let directory = tempfile::tempdir().expect("temp dir");
        let source = directory.path().join("many");
        std::fs::create_dir_all(&source).expect("source dir");
        for index in 0..300 {
            std::fs::write(source.join(format!("f{index}.txt")), b"x").expect("file");
        }
        let share = directory.path().join("share");
        let error = copy_dropped_file(&source, &share, &tr).expect_err("too many files");
        assert!(error.contains("too many files"), "{error}");
    }

    #[test]
    fn dropped_folder_with_exactly_the_entry_limit_passes() {
        use super::copy_dropped_file;
        let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
        let directory = tempfile::tempdir().expect("temp dir");
        let source = directory.path().join("exact");
        std::fs::create_dir_all(&source).expect("source dir");
        for index in 0..256 {
            std::fs::write(source.join(format!("f{index}.txt")), b"x").expect("file");
        }
        let share = directory.path().join("share");
        let summary = copy_dropped_file(&source, &share, &tr).expect("256 files pass");
        assert!(summary.contains("256"), "{summary}");
        let incoming = share.join("incoming");
        let delivered: Vec<_> = std::fs::read_dir(&incoming)
            .expect("incoming")
            .filter_map(|entry| entry.ok())
            .collect();
        assert_eq!(delivered.len(), 1, "one delivered folder: {delivered:?}");
        let folder = delivered[0].path();
        assert!(
            !folder
                .file_name()
                .expect("name")
                .to_string_lossy()
                .starts_with(".staging-"),
            "staging name must not be delivered: {folder:?}"
        );
        assert_eq!(
            std::fs::read_dir(&folder).expect("delivered").count(),
            256,
            "all 256 files delivered"
        );
    }

    #[test]
    fn two_rapid_same_name_drops_land_as_two_distinct_destinations() {
        use super::copy_dropped_file;
        let directory = tempfile::tempdir().expect("temp dir");
        let share = directory.path().join("share");
        // Same file name, different contents, dropped concurrently (the
        // GUI runs each drop on its own spawn_blocking worker): neither
        // staging nor destination selection may collide or overwrite.
        let mut sources = Vec::new();
        for (label, body) in [("a", "first-drop-body"), ("b", "second-drop-body")] {
            let source = directory.path().join(label).join("report.txt");
            std::fs::create_dir_all(source.parent().expect("parent")).expect("source dir");
            std::fs::write(&source, body).expect("source file");
            sources.push(source);
        }
        std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for source in &sources {
                let share = share.clone();
                handles.push(scope.spawn(move || {
                    let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
                    copy_dropped_file(source, &share, &tr)
                }));
            }
            for handle in handles {
                handle.join().expect("drop thread").expect("drop succeeds");
            }
        });
        let incoming = share.join("incoming");
        let mut bodies: Vec<String> = std::fs::read_dir(&incoming)
            .expect("incoming")
            .filter_map(|entry| entry.ok())
            .map(|entry| std::fs::read_to_string(entry.path()).expect("delivered file"))
            .collect();
        bodies.sort();
        assert_eq!(bodies, ["first-drop-body", "second-drop-body"]);
    }

    #[test]
    fn dropped_folder_over_the_entry_limit_leaves_no_partial_dir() {
        use super::copy_dropped_file;
        let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
        let directory = tempfile::tempdir().expect("temp dir");
        let source = directory.path().join("over");
        std::fs::create_dir_all(&source).expect("source dir");
        for index in 0..257 {
            std::fs::write(source.join(format!("f{index}.txt")), b"x").expect("file");
        }
        let share = directory.path().join("share");
        let error = copy_dropped_file(&source, &share, &tr).expect_err("257 files fail");
        assert!(error.contains("too many files"), "{error}");
        let incoming = share.join("incoming");
        assert!(
            !incoming.exists()
                || std::fs::read_dir(&incoming)
                    .expect("incoming")
                    .next()
                    .is_none(),
            "no partial or staging dir left behind"
        );
    }

    // The former total-bytes integration test (three sparse 1.5 GiB
    // files) and the former single-file oversize integration test
    // (`dropped_oversize_file_is_refused_before_copying`, a 2 GiB+1
    // sparse root file) are replaced by the pure DropBudget tests
    // above: `drop_budget_root_file_obeys_bytes_without_counting_an_entry`
    // covers `observe_root_file(MAX_DROP_FILE_BYTES + 1)` — the exact
    // per-file/root-cap path `walk_drop` uses for a dropped root file —
    // and `drop_budget_rejects_a_file_over_the_per_file_limit` /
    // `drop_budget_rejects_total_overflow_without_wrapping` cover the
    // per-file and total caps. `copy_dropped_file`/`walk_drop` carry no
    // separate size logic: the pre-flight walk charges `metadata.len()`
    // to the same DropBudget before any staging or copy, so only its
    // budget rejection ever needed multi-GiB fixtures. Those fixtures
    // were also flaky by class — sparse files can allocate for real
    // (NTFS under load, or filesystems without sparse support) and fill
    // the disk. Real-IO copy behavior and refusal-before-copying (no
    // destination left behind) stay covered by the small-file
    // integration tests around here (`dropped_folder_is_bounded`,
    // `dropped_folder_over_the_entry_limit_leaves_no_partial_dir`).

    /// Fake bridge over a real loopback socket: serves a files payload
    /// whose name contains a space and asserts the bytes request travels
    /// percent-encoded (`my%20notes.txt`).
    #[test]
    fn guest_typed_clipboard_downloads_spaced_names_percent_encoded() {
        use super::guest_typed_clipboard;
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::Duration;

        // Sets the shared `done` flag on drop, so a panicking client call
        // still ends the fake bridge instead of leaking its thread.
        struct FinishOnDrop(Arc<AtomicBool>);
        impl Drop for FinishOnDrop {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Relaxed);
            }
        }

        let payload: &[u8] = b"hello";
        let listener = TcpListener::bind("127.0.0.1:0").expect("fake bridge listener");
        let port = listener.local_addr().expect("address").port();
        listener
            .set_nonblocking(true)
            .expect("nonblocking listener");
        // The client pools connections, so the fake bridge speaks HTTP/1.1
        // keep-alive: several requests per connection, a request never
        // split from its response by a close. Closing a pooled connection
        // under the client makes it retry on a dead socket (a reset on
        // Windows, a refused retry once the listener is gone). `done` ends
        // the server once the client call returned - no timer decides the
        // outcome, and the trailing ack (only sent when the host could
        // write its clipboard) needs no special case.
        let done = Arc::new(AtomicBool::new(false));
        let server_done = Arc::clone(&done);
        let server = std::thread::spawn(move || {
            loop {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        // A nonblocking listener can hand back a nonblocking
                        // socket on Windows, and then reads return WouldBlock
                        // before the client's request arrives. The read
                        // timeout below needs blocking mode to mean
                        // anything.
                        stream.set_nonblocking(false).expect("blocking stream");
                        stream
                            .set_read_timeout(Some(Duration::from_millis(200)))
                            .expect("read timeout");
                        let mut buffered: Vec<u8> = Vec::new();
                        loop {
                            // Read one complete request head, then the body
                            // the head announces (the ack POST has one).
                            let head_end = loop {
                                if let Some(at) =
                                    buffered.windows(4).position(|window| window == b"\r\n\r\n")
                                {
                                    break Some(at + 4);
                                }
                                let mut chunk = [0_u8; 1024];
                                match stream.read(&mut chunk) {
                                    Ok(0) => break None,
                                    Ok(read) => buffered.extend_from_slice(&chunk[..read]),
                                    Err(error)
                                        if matches!(
                                            error.kind(),
                                            std::io::ErrorKind::WouldBlock
                                                | std::io::ErrorKind::TimedOut
                                        ) =>
                                    {
                                        // No request in flight: a keep-alive
                                        // connection may just be idle, so
                                        // only a finished client ends us.
                                        if server_done.load(Ordering::Relaxed) {
                                            return;
                                        }
                                    }
                                    Err(_) => break None,
                                }
                            };
                            let Some(head_end) = head_end else { break };
                            let head = String::from_utf8_lossy(&buffered[..head_end]).into_owned();
                            buffered.drain(..head_end);
                            let request_line = head.lines().next().unwrap_or_default();
                            let path = request_line
                                .split_whitespace()
                                .nth(1)
                                .unwrap_or_default()
                                .to_owned();
                            let length = head
                                .lines()
                                .find_map(|line| {
                                    let (name, value) = line.split_once(':')?;
                                    if !name.trim().eq_ignore_ascii_case("content-length") {
                                        return None;
                                    }
                                    value.trim().parse::<usize>().ok()
                                })
                                .unwrap_or(0);
                            while buffered.len() < length {
                                let mut chunk = [0_u8; 1024];
                                match stream.read(&mut chunk) {
                                    Ok(0) | Err(_) => break,
                                    Ok(read) => buffered.extend_from_slice(&chunk[..read]),
                                }
                            }
                            buffered.drain(..length.min(buffered.len()));
                            let (status, body): (&str, Vec<u8>) = if path == "/clipboard.json" {
                                (
                                    "200 OK",
                                    br#"{"kind":"files","id":7,"files":[{"name":"my notes.txt","size":5}]}"#
                                        .to_vec(),
                                )
                            } else if path.starts_with("/clipboard/bytes/7/") {
                                assert!(
                                    path.contains("my%20notes.txt"),
                                    "spaced name must be percent-encoded in the request path: {path}"
                                );
                                ("200 OK", payload.to_vec())
                            } else if path == "/clipboard/ack" {
                                ("204 No Content", Vec::new())
                            } else {
                                ("404 Not Found", Vec::new())
                            };
                            let response = format!(
                                "HTTP/1.1 {status}\r\nContent-Length: {}\r\n\r\n",
                                body.len()
                            );
                            // A client that went away early must not kill
                            // the fake bridge for the remaining requests.
                            let _ = stream.write_all(response.as_bytes());
                            let _ = stream.write_all(&body);
                            let _ = stream.flush();
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        if server_done.load(Ordering::Relaxed) {
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => panic!("fake bridge accept failed: {error}"),
                }
            }
        });

        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let finish = FinishOnDrop(Arc::clone(&done));
        let outcome = guest_typed_clipboard(port, "", root, "", 0).expect("guest typed clipboard");
        drop(finish);
        server.join().expect("fake bridge thread");
        match outcome {
            super::GuestTypedClipboard::Files {
                id,
                dir,
                applied: _,
            } => {
                assert_eq!(id, 7);
                assert_eq!(dir, root.join("clipboard-guest").join("7"));
                let delivered = std::fs::read(dir.join("my notes.txt")).expect("delivered file");
                assert_eq!(delivered, payload, "file bytes round-trip");
            }
            other => panic!("expected Files outcome, got {other:?}"),
        }
    }

    #[cfg(unix)]
    #[test]
    fn dropped_root_symlink_is_a_clean_zero_file_noop() {
        use super::copy_dropped_file;
        let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
        let directory = tempfile::tempdir().expect("temp dir");
        let outside = directory.path().join("outside-secret.txt");
        std::fs::write(&outside, b"secret").expect("outside file");
        let link = directory.path().join("link.txt");
        std::os::unix::fs::symlink(&outside, &link).expect("symlink");
        let share = directory.path().join("share");
        let summary = copy_dropped_file(&link, &share, &tr).expect("root symlink drop is a no-op");
        assert!(summary.contains('0'), "{summary}");
        let incoming = share.join("incoming");
        let delivered = std::fs::read_dir(&incoming)
            .expect("incoming")
            .filter_map(|entry| entry.ok())
            .count();
        assert_eq!(delivered, 0, "nothing may be delivered for a symlink root");
    }

    #[cfg(unix)]
    #[test]
    fn dropped_fifo_is_skipped_not_copied() {
        use super::copy_dropped_file;
        let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
        let directory = tempfile::tempdir().expect("temp dir");
        let source = directory.path().join("drop");
        std::fs::create_dir_all(&source).expect("source dir");
        std::fs::write(source.join("real.txt"), b"real").expect("real file");
        let fifo = source.join("pipe");
        let made = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("mkfifo runs");
        if !made.success() {
            // No mkfifo on this host: the code guard still applies, but
            // there is no fixture to plant.
            return;
        }
        let share = directory.path().join("share");
        let summary = copy_dropped_file(&source, &share, &tr).expect("copy drop");
        assert!(summary.contains('1'), "{summary}");
        let incoming = share.join("incoming");
        let mut names: Vec<String> = Vec::new();
        for entry in std::fs::read_dir(&incoming).expect("incoming").flatten() {
            let folder = entry.path();
            for inner in std::fs::read_dir(&folder)
                .expect("delivered folder")
                .flatten()
            {
                names.push(inner.file_name().to_string_lossy().into_owned());
            }
        }
        assert_eq!(names, ["real.txt"], "the fifo must not be delivered");
    }

    #[cfg(unix)]
    #[test]
    fn dropped_symlinks_are_skipped_not_followed() {
        use super::copy_dropped_file;
        let tr = crate::i18n::Translator::new(crate::i18n::Locale::ENGLISH);
        let directory = tempfile::tempdir().expect("temp dir");
        let outside = directory.path().join("outside-secret.txt");
        std::fs::write(&outside, b"secret").expect("outside file");
        let source = directory.path().join("drop");
        std::fs::create_dir_all(&source).expect("source dir");
        std::fs::write(source.join("real.txt"), b"real").expect("real file");
        std::os::unix::fs::symlink(&outside, source.join("link.txt")).expect("symlink");
        let share = directory.path().join("share");
        let summary = copy_dropped_file(&source, &share, &tr).expect("copy drop");
        assert!(summary.contains("1"), "{summary}");
        let incoming = share.join("incoming");
        let copied: Vec<String> = std::fs::read_dir(&incoming)
            .expect("incoming")
            .filter_map(|entry| entry.ok())
            .map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                let path = entry.path();
                let inner: Vec<String> = std::fs::read_dir(path)
                    .map(|entries| {
                        entries
                            .filter_map(|e| e.ok())
                            .map(|e| e.file_name().to_string_lossy().into_owned())
                            .collect()
                    })
                    .unwrap_or_default();
                format!("{name}:{inner:?}")
            })
            .collect();
        assert!(
            copied.iter().all(|entry| !entry.contains("link")),
            "symlink was not followed: {copied:?}"
        );
    }
}
