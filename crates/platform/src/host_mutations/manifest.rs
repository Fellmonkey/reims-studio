//! Manifest persistence: strict JSON encode/decode and crash-safe writes.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use super::spec::MutationSpec;
use super::types::{HostMutationRecord, HostMutationsError, JournalEvent};

const MANIFEST_VERSION: u64 = 1;
/// Newest journal events kept in the manifest.
pub(crate) const JOURNAL_CAP: usize = 64;

/// Decoded manifest contents.
#[derive(Debug, Default, Clone)]
pub(crate) struct Manifest {
    pub(crate) mutations: Vec<HostMutationRecord>,
    pub(crate) journal: Vec<JournalEvent>,
}

impl Manifest {
    pub(crate) fn empty() -> Self {
        Self::default()
    }

    /// Loads `path`; a missing file is an empty manifest, anything corrupt is
    /// [`HostMutationsError::ManifestInvalid`] and never rewritten.
    pub(crate) fn load(path: &Path) -> Result<Self, HostMutationsError> {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Self::empty()),
            Err(source) => {
                return Err(HostMutationsError::ManifestIo {
                    path: path.to_path_buf(),
                    source,
                });
            }
        };
        let value: Value = serde_json::from_slice(&bytes).map_err(|error| {
            HostMutationsError::ManifestInvalid {
                path: path.to_path_buf(),
                message: format!("invalid JSON: {error}"),
            }
        })?;
        decode_manifest(&value).map_err(|message| HostMutationsError::ManifestInvalid {
            path: path.to_path_buf(),
            message,
        })
    }

    /// Atomically writes the manifest as owner-only JSON.
    ///
    /// # Errors
    ///
    /// Returns [`HostMutationsError::ManifestIo`] on directory or write
    /// failures and [`HostMutationsError::ManifestInvalid`] if encoding fails.
    pub(crate) fn save(&self, path: &Path) -> Result<(), HostMutationsError> {
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent).map_err(|source| HostMutationsError::ManifestIo {
                path: path.to_path_buf(),
                source,
            })?;
        }
        let value = encode_manifest(self);
        let mut text = serde_json::to_string_pretty(&value).map_err(|error| {
            HostMutationsError::ManifestInvalid {
                path: path.to_path_buf(),
                message: format!("cannot encode manifest: {error}"),
            }
        })?;
        text.push('\n');
        reims_core::fsutil::write_atomic_private(path, text.as_bytes()).map_err(|source| {
            HostMutationsError::ManifestIo {
                path: path.to_path_buf(),
                source,
            }
        })
    }

    pub(crate) fn get_record(&self, id: &str) -> Option<&HostMutationRecord> {
        self.mutations.iter().find(|record| record.id == id)
    }

    pub(crate) fn get_record_mut(&mut self, id: &str) -> Option<&mut HostMutationRecord> {
        self.mutations.iter_mut().find(|record| record.id == id)
    }

    pub(crate) fn upsert_record(&mut self, record: HostMutationRecord) {
        if let Some(existing) = self
            .mutations
            .iter_mut()
            .find(|existing| existing.id == record.id)
        {
            *existing = record;
        } else {
            self.mutations.push(record);
        }
    }

    pub(crate) fn remove_record(&mut self, id: &str) -> Option<HostMutationRecord> {
        let index = self.mutations.iter().position(|record| record.id == id)?;
        Some(self.mutations.remove(index))
    }

    /// Appends an event, keeping only the newest [`JOURNAL_CAP`] entries.
    pub(crate) fn push_journal(&mut self, event: JournalEvent) {
        self.journal.push(event);
        if self.journal.len() > JOURNAL_CAP {
            let excess = self.journal.len() - JOURNAL_CAP;
            self.journal.drain(..excess);
        }
    }

    /// Whether the newest journal event for `id` is a failure.
    pub(crate) fn latest_journal_failed(&self, id: &str) -> bool {
        self.journal
            .iter()
            .rev()
            .find(|event| event.id == id)
            .is_some_and(|event| !event.ok)
    }
}

fn encode_manifest(manifest: &Manifest) -> Value {
    let mutations: Vec<Value> = manifest.mutations.iter().map(record_to_value).collect();
    let journal: Vec<Value> = manifest.journal.iter().map(journal_to_value).collect();
    json!({
        "version": MANIFEST_VERSION,
        "mutations": mutations,
        "journal": journal,
    })
}

fn record_to_value(record: &HostMutationRecord) -> Value {
    json!({
        "id": record.id,
        "spec": spec_to_value(&record.spec),
        "applied_at": record.applied_at_unix,
        "fingerprint": record.fingerprint,
        "previous": record.previous,
        "last_error": record.last_error,
    })
}

fn journal_to_value(event: &JournalEvent) -> Value {
    json!({
        "at": event.at_unix,
        "action": event.action,
        "id": event.id,
        "ok": event.ok,
        "detail": event.detail,
    })
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn spec_to_value(spec: &MutationSpec) -> Value {
    match spec {
        MutationSpec::Autostart { exe, workdir } => json!({
            "type": "autostart",
            "exe": path_text(exe),
            "workdir": path_text(workdir),
        }),
        MutationSpec::Whpx => json!({ "type": "whpx" }),
        MutationSpec::HypervHypervisor => json!({ "type": "hyperv_hypervisor" }),
        MutationSpec::TapWindows {
            driver_dir,
            launcher_exe,
        } => json!({
            "type": "tap-windows",
            "driver_dir": path_text(driver_dir),
            "launcher_exe": path_text(launcher_exe),
        }),
        MutationSpec::TapBridge { tap_guid } => json!({
            "type": "tap-bridge",
            "tap_guid": tap_guid,
        }),
        MutationSpec::Udmabuf => json!({ "type": "udmabuf" }),
        MutationSpec::UdmabufListLimit { target } => json!({
            "type": "udmabuf.list_limit",
            "target": target,
        }),
        MutationSpec::KvmGroup { user } => json!({
            "type": "kvm",
            "user": user,
        }),
        MutationSpec::MaxMapCount { target } => json!({
            "type": "vm.max_map_count",
            "target": target,
        }),
        MutationSpec::MinTtl => json!({ "type": "lru_gen min_ttl_ms" }),
        MutationSpec::KvmIgnoreMsrs => json!({ "type": "kvm_ignore_msrs" }),
        MutationSpec::UsbUdev => json!({ "type": "usb" }),
        MutationSpec::RawDisks { user } => json!({
            "type": "raw-disks",
            "user": user,
        }),
        MutationSpec::BridgePrepare => json!({ "type": "bridge-prepare" }),
        MutationSpec::LinuxTap {
            vm,
            tap,
            bridge,
            uplink,
            user,
            create_tap,
            attach_uplink,
            bridge_up,
            attach_tap,
            tap_up,
        } => json!({
            "type": "linux-tap",
            "vm": vm,
            "tap": tap,
            "bridge": bridge,
            "uplink": uplink,
            "user": user,
            "create_tap": create_tap,
            "attach_uplink": attach_uplink,
            "bridge_up": bridge_up,
            "attach_tap": attach_tap,
            "tap_up": tap_up,
        }),
        MutationSpec::AppShortcut {
            bundle_id,
            app_name,
            launcher_exe,
            icon_path,
            install_icon,
        } => json!({
            "type": "app-shortcut",
            "bundle_id": bundle_id,
            "app_name": app_name,
            "launcher_exe": path_text(launcher_exe),
            "icon_path": path_text(icon_path),
            "install_icon": install_icon,
        }),
        MutationSpec::AppFileAssociations {
            launcher_exe,
            install_args,
        } => json!({
            "type": "app-file-associations",
            "launcher_exe": path_text(launcher_exe),
            "install_args": install_args,
        }),
    }
}

fn decode_manifest(value: &Value) -> Result<Manifest, String> {
    let object = value
        .as_object()
        .ok_or_else(|| String::from("manifest must be a JSON object"))?;
    check_fields(object, &["version", "mutations", "journal"], "manifest")?;
    let version = get_u64(object, "version", "manifest")?;
    if version != MANIFEST_VERSION {
        return Err(format!("unsupported manifest version {version}"));
    }
    let mut mutations = Vec::new();
    for (index, item) in get_array(object, "mutations", "manifest")?
        .iter()
        .enumerate()
    {
        let record =
            decode_record(item).map_err(|message| format!("mutations[{index}]: {message}"))?;
        if mutations
            .iter()
            .any(|existing: &HostMutationRecord| existing.id == record.id)
        {
            return Err(format!("duplicate mutation id {:?}", record.id));
        }
        mutations.push(record);
    }
    let mut journal = Vec::new();
    for (index, item) in get_array(object, "journal", "manifest")?.iter().enumerate() {
        journal.push(
            decode_journal_event(item).map_err(|message| format!("journal[{index}]: {message}"))?,
        );
    }
    if journal.len() > JOURNAL_CAP {
        let excess = journal.len() - JOURNAL_CAP;
        journal.drain(..excess);
    }
    Ok(Manifest { mutations, journal })
}

fn decode_record(value: &Value) -> Result<HostMutationRecord, String> {
    let object = value
        .as_object()
        .ok_or_else(|| String::from("mutation must be a JSON object"))?;
    check_fields(
        object,
        &[
            "id",
            "spec",
            "applied_at",
            "fingerprint",
            "previous",
            "last_error",
        ],
        "mutation",
    )?;
    let id = get_string(object, "id", "mutation")?;
    let spec_value = object
        .get("spec")
        .ok_or_else(|| String::from("missing field \"spec\" in mutation"))?;
    let spec = decode_spec(spec_value)?;
    let expected_id = spec.id();
    if id != expected_id {
        return Err(format!(
            "mutation id {id:?} does not match spec id {expected_id:?}"
        ));
    }
    Ok(HostMutationRecord {
        id,
        spec,
        applied_at_unix: get_u64(object, "applied_at", "mutation")?,
        fingerprint: get_opt_string(object, "fingerprint", "mutation")?,
        previous: get_opt_string(object, "previous", "mutation")?,
        last_error: get_opt_string(object, "last_error", "mutation")?,
    })
}

fn decode_journal_event(value: &Value) -> Result<JournalEvent, String> {
    let object = value
        .as_object()
        .ok_or_else(|| String::from("journal event must be a JSON object"))?;
    check_fields(
        object,
        &["at", "action", "id", "ok", "detail"],
        "journal event",
    )?;
    Ok(JournalEvent {
        at_unix: get_u64(object, "at", "journal event")?,
        action: get_string(object, "action", "journal event")?,
        id: get_string(object, "id", "journal event")?,
        ok: get_bool(object, "ok", "journal event")?,
        detail: get_string(object, "detail", "journal event")?,
    })
}

fn decode_spec(value: &Value) -> Result<MutationSpec, String> {
    let object = value
        .as_object()
        .ok_or_else(|| String::from("spec must be a JSON object"))?;
    let kind = get_string(object, "type", "spec")?;
    let spec = match kind.as_str() {
        "autostart" => {
            check_spec_fields(object, &["type", "exe", "workdir"])?;
            MutationSpec::Autostart {
                exe: PathBuf::from(get_string(object, "exe", "spec")?),
                workdir: PathBuf::from(get_string(object, "workdir", "spec")?),
            }
        }
        "whpx" => {
            check_spec_fields(object, &["type"])?;
            MutationSpec::Whpx
        }
        "hyperv_hypervisor" => {
            check_spec_fields(object, &["type"])?;
            MutationSpec::HypervHypervisor
        }
        "tap-windows" => {
            check_spec_fields(object, &["type", "driver_dir", "launcher_exe"])?;
            MutationSpec::TapWindows {
                driver_dir: PathBuf::from(get_string(object, "driver_dir", "spec")?),
                launcher_exe: PathBuf::from(get_string(object, "launcher_exe", "spec")?),
            }
        }
        "tap-bridge" => {
            check_spec_fields(object, &["type", "tap_guid"])?;
            MutationSpec::TapBridge {
                tap_guid: get_string(object, "tap_guid", "spec")?,
            }
        }
        "udmabuf" => {
            check_spec_fields(object, &["type"])?;
            MutationSpec::Udmabuf
        }
        "udmabuf.list_limit" => {
            check_spec_fields(object, &["type", "target"])?;
            MutationSpec::UdmabufListLimit {
                target: get_u64(object, "target", "spec")?,
            }
        }
        "kvm" => {
            check_spec_fields(object, &["type", "user"])?;
            MutationSpec::KvmGroup {
                user: get_string(object, "user", "spec")?,
            }
        }
        "vm.max_map_count" => {
            check_spec_fields(object, &["type", "target"])?;
            MutationSpec::MaxMapCount {
                target: get_u64(object, "target", "spec")?,
            }
        }
        "lru_gen min_ttl_ms" => {
            check_spec_fields(object, &["type"])?;
            MutationSpec::MinTtl
        }
        "kvm_ignore_msrs" => {
            check_spec_fields(object, &["type"])?;
            MutationSpec::KvmIgnoreMsrs
        }
        "usb" => {
            check_spec_fields(object, &["type"])?;
            MutationSpec::UsbUdev
        }
        "raw-disks" => {
            check_spec_fields(object, &["type", "user"])?;
            MutationSpec::RawDisks {
                user: get_string(object, "user", "spec")?,
            }
        }
        "bridge-prepare" => {
            check_spec_fields(object, &["type"])?;
            MutationSpec::BridgePrepare
        }
        "linux-tap" => {
            check_spec_fields(
                object,
                &[
                    "type",
                    "vm",
                    "tap",
                    "bridge",
                    "uplink",
                    "user",
                    "create_tap",
                    "attach_uplink",
                    "bridge_up",
                    "attach_tap",
                    "tap_up",
                ],
            )?;
            MutationSpec::LinuxTap {
                vm: get_string(object, "vm", "spec")?,
                tap: get_string(object, "tap", "spec")?,
                bridge: get_string(object, "bridge", "spec")?,
                uplink: get_string(object, "uplink", "spec")?,
                user: get_string(object, "user", "spec")?,
                create_tap: get_bool(object, "create_tap", "spec")?,
                attach_uplink: get_bool(object, "attach_uplink", "spec")?,
                bridge_up: get_bool(object, "bridge_up", "spec")?,
                attach_tap: get_bool(object, "attach_tap", "spec")?,
                tap_up: get_bool(object, "tap_up", "spec")?,
            }
        }
        "app-shortcut" => {
            check_spec_fields(
                object,
                &[
                    "type",
                    "bundle_id",
                    "app_name",
                    "launcher_exe",
                    "icon_path",
                    "install_icon",
                ],
            )?;
            MutationSpec::AppShortcut {
                bundle_id: get_string(object, "bundle_id", "spec")?,
                app_name: get_string(object, "app_name", "spec")?,
                launcher_exe: PathBuf::from(get_string(object, "launcher_exe", "spec")?),
                icon_path: PathBuf::from(get_string(object, "icon_path", "spec")?),
                install_icon: get_bool(object, "install_icon", "spec")?,
            }
        }
        "app-file-associations" => {
            check_spec_fields(object, &["type", "launcher_exe", "install_args"])?;
            MutationSpec::AppFileAssociations {
                launcher_exe: PathBuf::from(get_string(object, "launcher_exe", "spec")?),
                install_args: get_string_array(object, "install_args", "spec")?,
            }
        }
        other => return Err(format!("unknown mutation type {other:?}")),
    };
    // Paths stored in the manifest are platform-shaped: a portable folder
    // moved to the other OS still has to decode the recorded entry so cleanup
    // can report it as maintained by the other platform instead of rejecting
    // the whole manifest. The path-shape check for the live platform lives in
    // the runner's support check.
    let validation = match &spec {
        MutationSpec::Autostart { exe, workdir } => {
            if exe.as_os_str().is_empty() || workdir.as_os_str().is_empty() {
                Err(String::from(
                    "autostart executable and working directory must not be empty",
                ))
            } else {
                Ok(())
            }
        }
        _ => spec.validate_stored(),
    };
    validation.map_err(|message| format!("invalid mutation spec: {message}"))?;
    Ok(spec)
}

fn check_spec_fields(object: &Map<String, Value>, allowed: &[&str]) -> Result<(), String> {
    check_fields(object, allowed, "spec")
}

fn check_fields(object: &Map<String, Value>, allowed: &[&str], what: &str) -> Result<(), String> {
    for key in object.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(format!("unknown field {key:?} in {what}"));
        }
    }
    for key in allowed {
        if !object.contains_key(*key) {
            return Err(format!("missing field {key:?} in {what}"));
        }
    }
    Ok(())
}

fn get_string(object: &Map<String, Value>, key: &str, what: &str) -> Result<String, String> {
    object
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| format!("{what}.{key} must be a string"))
}

fn get_opt_string(
    object: &Map<String, Value>,
    key: &str,
    what: &str,
) -> Result<Option<String>, String> {
    match object.get(key) {
        Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        _ => Err(format!("{what}.{key} must be a string or null")),
    }
}

fn get_string_array(
    object: &Map<String, Value>,
    key: &str,
    what: &str,
) -> Result<Vec<String>, String> {
    let items = object
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("{what}.{key} must be an array"))?;
    items
        .iter()
        .map(|item| {
            item.as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("{what}.{key} must contain only strings"))
        })
        .collect()
}

fn get_u64(object: &Map<String, Value>, key: &str, what: &str) -> Result<u64, String> {
    object
        .get(key)
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("{what}.{key} must be a non-negative integer"))
}

fn get_bool(object: &Map<String, Value>, key: &str, what: &str) -> Result<bool, String> {
    object
        .get(key)
        .and_then(Value::as_bool)
        .ok_or_else(|| format!("{what}.{key} must be a boolean"))
}

fn get_array<'a>(
    object: &'a Map<String, Value>,
    key: &str,
    what: &str,
) -> Result<&'a Vec<Value>, String> {
    object
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("{what}.{key} must be an array"))
}
