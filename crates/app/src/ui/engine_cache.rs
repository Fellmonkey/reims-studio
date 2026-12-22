//! Per-frame caches for engine-bundle facts and parsed changelogs.
//!
//! Views ask for the installed state, a capability or a changelog of every
//! catalog row on every frame. Reading and parsing each bundle's
//! `manifest.json` there is a disk read and a JSON allocation per widget
//! (hundreds per second on the UI thread), so the parsed facts are cached and
//! revalidated with one metadata call: a reinstall, apply or deletion changes
//! the file's identity and is picked up on the next frame.
//!
//! The cache lives in the UI layer because it only serves view queries;
//! lifecycle code keeps its direct disk reads.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::SystemTime;

use reims_core::prelude::EngineManifest;

use crate::catalog::CommitEntry;

/// One cached manifest plus the file identity it was parsed from.
struct CachedManifest {
    modified: Option<SystemTime>,
    len: u64,
    manifest: Option<EngineManifest>,
}

/// Upper bound on cached bundles: a portable folder holds a handful of
/// engines, so clearing on overflow is cheaper than an eviction policy.
const MAX_CACHED_MANIFESTS: usize = 64;

static MANIFESTS: LazyLock<Mutex<HashMap<(PathBuf, String), CachedManifest>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn lock_manifests() -> std::sync::MutexGuard<'static, HashMap<(PathBuf, String), CachedManifest>> {
    MANIFESTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Runs `read` on the manifest of one engine bundle, loading it only when
/// the file's metadata changed since the cached parse.
fn with_manifest<T>(
    root: &Path,
    engine_id: &str,
    read: impl FnOnce(Option<&EngineManifest>) -> T,
) -> T {
    let path = reims_engine_mgr::engine_dir(root, engine_id).join("manifest.json");
    let metadata = std::fs::metadata(&path).ok();
    let identity = metadata
        .as_ref()
        .map(|metadata| (metadata.modified().ok(), metadata.len()));
    let key = (root.to_path_buf(), engine_id.to_owned());
    let mut cache = lock_manifests();
    let unchanged = cache
        .get(&key)
        .is_some_and(|entry| Some((entry.modified, entry.len)) == identity);
    if !unchanged {
        let manifest = if metadata.is_some() {
            reims_core::prelude::load_json::<EngineManifest>(&path).ok()
        } else {
            None
        };
        if cache.len() >= MAX_CACHED_MANIFESTS {
            cache.clear();
        }
        cache.insert(
            key.clone(),
            CachedManifest {
                modified: identity.and_then(|(modified, _)| modified),
                len: identity.map_or(0, |(_, len)| len),
                manifest,
            },
        );
    }
    read(cache.get(&key).and_then(|entry| entry.manifest.as_ref()))
}

/// Whether the engine bundle `engine_id` is present under `root` with a
/// matching manifest (the cached twin of `catalog::engine_is_installed`).
pub(crate) fn is_installed(root: &Path, engine_id: &str) -> bool {
    with_manifest(root, engine_id, |manifest| {
        manifest.is_some_and(|manifest| manifest.engine_id == engine_id)
    })
}

/// Whether the engine bundle advertises `capability` in its manifest (the
/// cached twin of the `engine_has_capability` readers in `vm::create`).
pub(crate) fn has_capability(root: &Path, engine_id: &str, capability: &str) -> bool {
    with_manifest(root, engine_id, |manifest| {
        manifest.is_some_and(|manifest| {
            manifest
                .capabilities
                .iter()
                .any(|advertised| advertised == capability)
        })
    })
}

/// Parsed changelog of one engine build: the accordion entries plus the AI
/// summary, shared through `Arc` so a view clones pointers, not text.
#[derive(Debug, Clone, Default)]
pub(crate) struct ParsedChangelog {
    /// Commit entries of the generated changelog.
    pub(crate) entries: Arc<Vec<CommitEntry>>,
    /// Prepared AI summary, when the changelog has an explicit one.
    pub(crate) summary: Option<Arc<str>>,
}

/// Upper bound on cached changelogs (one per selected engine build is
/// enough; the cap keeps a long browsing session bounded).
const MAX_CACHED_CHANGELOGS: usize = 32;

static CHANGELOGS: LazyLock<Mutex<HashMap<(String, u64), ParsedChangelog>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// The parsed changelog of `engine`, computed once per engine id and
/// changelog content. The content fingerprint keeps a replaced changelog
/// (same id, new text) from serving the old parse.
pub(crate) fn changelog(engine: &reims_core::prelude::EngineRelease) -> ParsedChangelog {
    use std::hash::{Hash as _, Hasher as _};

    let Some(raw) = engine.changelog.as_deref() else {
        return ParsedChangelog::default();
    };
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    raw.hash(&mut hasher);
    let key = (engine.engine_id.clone(), hasher.finish());
    let mut cache = CHANGELOGS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(parsed) = cache.get(&key) {
        return parsed.clone();
    }
    let parsed = ParsedChangelog {
        entries: Arc::new(crate::catalog::parse_changelog(raw)),
        summary: crate::catalog::changelog_summary(raw).map(Arc::from),
    };
    if cache.len() >= MAX_CACHED_CHANGELOGS {
        cache.clear();
    }
    cache.insert(key, parsed.clone());
    parsed
}

#[cfg(test)]
mod tests {
    use super::{changelog, has_capability, is_installed};
    use reims_core::prelude::{Channel, HostOs};
    use std::sync::Arc;

    fn write_manifest(root: &std::path::Path, manifest: &reims_core::prelude::EngineManifest) {
        let bundle = reims_engine_mgr::engine_dir(root, &manifest.engine_id);
        std::fs::create_dir_all(&bundle).expect("bundle dir");
        std::fs::write(
            bundle.join("manifest.json"),
            serde_json::to_string(manifest).expect("manifest json"),
        )
        .expect("manifest fixture");
    }

    /// Installed state and capabilities come from the manifest, and a
    /// rewritten manifest is picked up instead of serving the old parse.
    #[test]
    fn manifest_queries_follow_the_file_on_disk() {
        let directory = tempfile::tempdir().expect("temp dir");
        let root = directory.path();
        let engine_id = "win64-master-20260101T000000Z";
        assert!(!is_installed(root, engine_id));
        assert!(!has_capability(root, engine_id, "host-drop"));

        let mut manifest = reims_testkit::manifest_for(HostOs::Windows, Channel::Master, engine_id);
        write_manifest(root, &manifest);
        assert!(is_installed(root, engine_id));
        assert!(!has_capability(root, engine_id, "host-drop"));

        manifest.capabilities = vec![String::from("host-drop")];
        write_manifest(root, &manifest);
        assert!(
            has_capability(root, engine_id, "host-drop"),
            "a rewritten manifest must invalidate the cache"
        );

        std::fs::remove_dir_all(reims_engine_mgr::engine_dir(root, engine_id))
            .expect("remove bundle");
        assert!(!is_installed(root, engine_id));
    }

    /// The same engine build parses its changelog once: later calls share
    /// the entries and summary instead of re-allocating them.
    #[test]
    fn changelog_parses_once_per_engine_id() {
        let mut engine = reims_testkit::release();
        engine.changelog = Some(String::from(
            "### Summary\nA nicer build.\n\n## abc123 · 2026-01-02\n### Fix the thing\nbody line\n",
        ));
        let first = changelog(&engine);
        assert_eq!(first.entries.len(), 1);
        assert_eq!(first.entries[0].subject, "Fix the thing");
        assert_eq!(first.summary.as_deref(), Some("A nicer build."));

        let second = changelog(&engine);
        assert!(Arc::ptr_eq(&first.entries, &second.entries));
    }
}
