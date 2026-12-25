//! Early drag-out ingress: a guest drag announces its files before their bytes.
//!
//! A drag of a large file takes seconds to stream from the guest to the
//! bridge's portal staging directory. The engine reads a request only once
//! its files are complete, so the guest agent first uploads a small
//! `reims-drag-manifest.txt` into `.portal-uploads/<batch>/` with every
//! dragged file's name and size, then streams the files themselves. This
//! watcher sees the manifest on the host share, creates placeholder files
//! inside the engine's exchange directory and publishes the window's drag
//! request at once; meanwhile it waits for each portal file to land, copies
//! it over its placeholder and finally stamps `ready` with the request
//! generation. The engine leaves a waiting request alone until `ready` and
//! takes it only while the guest's drag is held at the window's edge (see
//! `crates/reims-vgpu-window/src/drag_out.rs`); every staged path must lie
//! inside the exchange directory, or the engine refuses the request whole.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::drag_out::{
    DRAG_OUT_CURRENT, DRAG_OUT_FILES, exchange_generation, mark_drag_out_ready,
    publish_drag_out_request, take_drag_out_result,
};

/// The guest drag's manifest file in its portal staging dir; the agent
/// writes the same literal (`agent::typed::DRAG_MANIFEST_NAME`).
const MANIFEST_NAME: &str = "reims-drag-manifest.txt";

/// The most files one manifest may carry (matches the engine's drag cap).
const MANIFEST_FILES_MAX: usize = 64;

/// How long a portal upload may take before its placeholder drag gives up.
const UPLOAD_WAIT: Duration = Duration::from_secs(180);

/// One file named by the manifest.
struct ManifestFile {
    name: String,
    size: u64,
}

/// The drag a manifest announces.
struct Manifest {
    batch: u64,
    files: Vec<ManifestFile>,
}

static WATCHER_STARTED: AtomicBool = AtomicBool::new(false);

/// Starts the manifest watcher once per launcher process and clears any
/// exchange files a previous launcher process left beside the new ones.
pub(crate) fn start(root: PathBuf) {
    if WATCHER_STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    let exchange = root.join("drag-out");
    for name in ["request", "taken", "result", "ready"] {
        let _ = std::fs::remove_file(exchange.join(name));
    }
    // Staging dirs from an earlier launcher run cannot be in use now; drop
    // them from the exchange and from the old clipboard-guest location, with
    // the rest of that session's leftovers. Only real directories inside the
    // exchange are removed, never a link or an arbitrary file.
    for (parent, prefixes) in [
        (exchange.as_path(), &["drag-", "payload-"][..]),
        (root.join("clipboard-guest").as_path(), &["drag-"][..]),
    ] {
        let Ok(entries) = std::fs::read_dir(parent) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            if !prefixes
                .iter()
                .any(|prefix| name.to_string_lossy().starts_with(prefix))
            {
                continue;
            }
            let path = entry.path();
            if std::fs::symlink_metadata(&path)
                .is_ok_and(|meta| meta.is_dir() && !meta.is_symlink())
            {
                let _ = std::fs::remove_dir_all(path);
            }
        }
    }
    let error_root = root.clone();
    let spawned = std::thread::Builder::new()
        .name(String::from("reims-studio.drag-ingress"))
        .spawn(move || scan(root));
    if let Err(error) = spawned {
        log_line(
            &error_root,
            &format!("drag-ingress watcher did not start: {error}"),
        );
    }
}

fn log_line(root: &Path, line: &str) {
    use std::io::Write as _;
    let log_dir = root.join("clipboard-guest");
    let _ = std::fs::create_dir_all(&log_dir);
    let path = log_dir.join("drag-out.log");
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{line}");
    }
}

fn scan(root: PathBuf) {
    let portal_root = root.join("share").join(".portal-uploads");
    let mut handled: HashSet<PathBuf> = HashSet::new();
    loop {
        if let Ok(entries) = std::fs::read_dir(&portal_root) {
            for entry in entries.flatten() {
                let dir = entry.path();
                if !dir.is_dir() || handled.contains(&dir) {
                    continue;
                }
                let manifest_path = dir.join(MANIFEST_NAME);
                let Ok(text) = std::fs::read_to_string(&manifest_path) else {
                    continue;
                };
                let Some(manifest) = parse_manifest(&text) else {
                    // Half-written manifest: look again on the next pass.
                    continue;
                };
                if std::fs::remove_file(&manifest_path).is_err() {
                    continue;
                }
                handled.insert(dir.clone());
                let root = root.clone();
                let error_dir = dir.clone();
                let spawned = std::thread::Builder::new()
                    .name(format!("reims-studio.drag-{}", manifest.batch))
                    .spawn(move || {
                        handle_drag(&root, &dir, manifest);
                        let _ = std::fs::remove_dir_all(&dir);
                    });
                if spawned.is_err() {
                    handled.remove(&error_dir);
                }
            }
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}

/// Parses the manifest body: `id=<batch>`, then `name=<safe name>` and
/// `size=<bytes>` pairs. Refuses anything malformed or unsafe.
fn parse_manifest(text: &str) -> Option<Manifest> {
    let mut batch: Option<u64> = None;
    let mut files: Vec<ManifestFile> = Vec::new();
    let mut current: Option<(String, Option<u64>)> = None;
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        if let Some(value) = line.strip_prefix("id=") {
            if batch.is_some() {
                return None;
            }
            let id = value.parse().ok()?;
            if id == 0 {
                return None;
            }
            batch = Some(id);
        } else if let Some(value) = line.strip_prefix("name=") {
            if let Some((name, size)) = current.take() {
                files.push(ManifestFile { name, size: size? });
            }
            if !reims_guest_bridge::is_valid_clipboard_name(value) {
                return None;
            }
            current = Some((value.to_string(), None));
        } else {
            let value = line.strip_prefix("size=")?;
            let size = value.parse().ok()?;
            let (_, slot) = current.as_mut()?;
            if slot.is_some() {
                return None;
            }
            *slot = Some(size);
        }
    }
    if let Some((name, size)) = current.take() {
        files.push(ManifestFile { name, size: size? });
    }
    if files.is_empty() || files.len() > MANIFEST_FILES_MAX {
        return None;
    }
    Some(Manifest {
        batch: batch?,
        files,
    })
}

fn handle_drag(root: &Path, portal_dir: &Path, manifest: Manifest) {
    let batch = manifest.batch;
    let log = |line: &str| log_line(root, &format!("batch={batch} {line}"));
    let exchange = root.join("drag-out");
    // The engine refuses every request path outside its exchange directory,
    // so the staged files live under drag-out/ itself.
    let staged = exchange.join(format!("drag-{batch}"));
    if std::fs::create_dir_all(&staged).is_err() {
        log("cannot create its staging dir");
        return;
    }
    let mut paths: Vec<PathBuf> = Vec::with_capacity(manifest.files.len());
    for file in &manifest.files {
        let path = staged.join(&file.name);
        if std::fs::write(&path, b"").is_err() {
            log("cannot create a staging placeholder");
            let _ = std::fs::remove_dir_all(&staged);
            return;
        }
        paths.push(path);
    }
    let generation = {
        let _publish = DRAG_OUT_FILES
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let generation = DRAG_OUT_CURRENT.fetch_add(1, Ordering::AcqRel) + 1;
        publish_drag_out_request(&exchange, generation, &paths);
        generation
    };
    log(&format!(
        "gen={generation} early request written for {} file(s)",
        paths.len()
    ));
    let deadline = Instant::now() + UPLOAD_WAIT;
    for (index, file) in manifest.files.iter().enumerate() {
        let portal_file = portal_dir.join(&file.name);
        loop {
            match std::fs::metadata(&portal_file) {
                Ok(meta) if meta.len() == file.size => break,
                Ok(meta) if meta.len() > file.size => {
                    log(&format!(
                        "gen={generation} portal file {} is larger than announced",
                        file.name
                    ));
                    withdraw_request(&exchange, generation);
                    let _ = std::fs::remove_dir_all(&staged);
                    return;
                }
                _ => {}
            }
            if Instant::now() >= deadline {
                log(&format!(
                    "gen={generation} upload of {} timed out",
                    file.name
                ));
                withdraw_request(&exchange, generation);
                let _ = std::fs::remove_dir_all(&staged);
                return;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        // Write beside the placeholder then replace it outright: the
        // path the engine handed its CF_HDROP keeps existing throughout.
        let tmp = staged.join(format!(".{}.part", file.name));
        if std::fs::copy(&portal_file, &tmp).is_err()
            || std::fs::rename(&tmp, &paths[index]).is_err()
        {
            let _ = std::fs::remove_file(&tmp);
            log(&format!("gen={generation} could not stage {}", file.name));
            withdraw_request(&exchange, generation);
            let _ = std::fs::remove_dir_all(&staged);
            return;
        }
    }
    // The portal bytes are all copied; the batch dir need not outlive them.
    let _ = std::fs::remove_dir_all(portal_dir);
    mark_drag_out_ready(&exchange, generation);
    log(&format!("gen={generation} ready"));
    wait_for_outcome(root, &exchange, generation, &staged);
}

/// Withdraws `request` when it is still this generation's: the engine will
/// never take it now.
fn withdraw_request(exchange: &Path, generation: u64) {
    let _publish = DRAG_OUT_FILES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if DRAG_OUT_CURRENT.load(Ordering::Acquire) != generation {
        return;
    }
    let request = exchange.join("request");
    let ours = std::fs::read_to_string(&request)
        .ok()
        .and_then(|text| exchange_generation(&text))
        == Some(generation);
    if ours {
        let _ = std::fs::remove_file(&request);
    }
}

/// Cleans up after the engine's drag of `generation`: a result ends it, a
/// generation superseded before being taken is abandoned at once, and a
/// request nobody took within 20 s is withdrawn.
fn wait_for_outcome(root: &Path, exchange: &Path, generation: u64, staged: &Path) {
    let log = |line: &str| log_line(root, &format!("gen={generation} {line}"));
    let started = Instant::now();
    let mut taken = false;
    let mut taken_at: Option<Instant> = None;
    let mut outcome = String::new();
    loop {
        if let Some(dropped) = take_drag_out_result(exchange, generation) {
            outcome.push_str(if dropped { "dropped" } else { "cancelled" });
            break;
        }
        if !taken
            && let Ok(text) = std::fs::read_to_string(exchange.join("taken"))
            && exchange_generation(&text) == Some(generation)
        {
            taken = true;
            taken_at = Some(Instant::now());
            log("taken by the engine");
        }
        let current = DRAG_OUT_CURRENT.load(Ordering::Acquire);
        if !taken && current != generation {
            log(&format!("superseded by gen={current} before it was taken"));
            break;
        }
        if !taken && started.elapsed() > Duration::from_secs(20) {
            withdraw_request(exchange, generation);
            log("not taken within 20 s; request withdrawn");
            break;
        }
        if taken && taken_at.is_some_and(|at| at.elapsed() > Duration::from_secs(300)) {
            log("taken but no result within 300 s");
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    log(&format!("outcome={outcome:?} taken={taken}"));
    let _ = std::fs::remove_dir_all(staged);
    log("staging removed");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_manifest_round_trips_names_and_sizes() {
        let text = "id=7\nname=a.txt\nsize=3\nname=b.mp4\nsize=13515053\n";
        let manifest = parse_manifest(text).expect("manifest parses");
        assert_eq!(manifest.batch, 7);
        assert_eq!(manifest.files.len(), 2);
        assert_eq!(manifest.files[0].name, "a.txt");
        assert_eq!(manifest.files[0].size, 3);
        assert_eq!(manifest.files[1].name, "b.mp4");
        assert_eq!(manifest.files[1].size, 13515053);
    }

    #[test]
    fn a_manifest_refuses_bad_shapes_and_unsafe_names() {
        assert!(parse_manifest("").is_none());
        assert!(parse_manifest("id=0\nname=a.txt\nsize=1\n").is_none());
        assert!(parse_manifest("id=1\nname=a.txt\n").is_none());
        assert!(parse_manifest("id=1\nsize=1\n").is_none());
        assert!(parse_manifest("id=1\nname=../evil\nsize=1\n").is_none());
        assert!(parse_manifest("id=1\nname=a.txt\nsize=x\n").is_none());
        assert!(
            parse_manifest(&format!(
                "id=1\nname=a.txt\nsize=1\n{}",
                "name=b.txt\nsize=1\n".repeat(MANIFEST_FILES_MAX)
            ))
            .is_none()
        );
    }

    #[test]
    fn drag_ingress_stages_inside_the_engine_exchange_directory() {
        let _guard = super::super::drag_out::DRAG_OUT_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path().to_path_buf();
        let portal = root.join("share/.portal-uploads/7");
        std::fs::create_dir_all(&portal).expect("portal dir");
        std::fs::write(portal.join("notes.txt"), b"hello").expect("portal file");
        let manifest = parse_manifest("id=7\nname=notes.txt\nsize=5\n").expect("manifest");
        let worker_root = root.clone();
        let worker_portal = portal.clone();
        let worker =
            std::thread::spawn(move || handle_drag(&worker_root, &worker_portal, manifest));
        let exchange = root.join("drag-out");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !exchange.join("ready").is_file() {
            assert!(
                Instant::now() < deadline,
                "the watcher did not mark the drag ready"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let request = std::fs::read_to_string(exchange.join("request")).expect("request");
        let ready = std::fs::read_to_string(exchange.join("ready")).expect("ready");
        let mut lines = request.lines();
        let generation = lines.next().expect("generation line");
        assert!(generation.starts_with("gen="), "{request}");
        assert_eq!(ready, format!("{generation}\n"));
        let path = PathBuf::from(lines.next().expect("staged path"));
        assert!(lines.next().is_none(), "{request}");
        assert!(
            path.starts_with(&exchange),
            "staged path {} is outside {}",
            path.display(),
            exchange.display()
        );
        assert_eq!(std::fs::read(&path).expect("staged file"), b"hello");
        assert!(!portal.exists(), "the portal batch is removed once staged");
        let result = format!("{generation}\ndropped\n");
        let tmp = exchange.join("result.test");
        std::fs::write(&tmp, result).expect("result tmp");
        std::fs::rename(tmp, exchange.join("result")).expect("result rename");
        worker.join().expect("drag worker joins");
        assert!(
            !path.exists(),
            "the staged file is removed after the outcome"
        );
    }
}
