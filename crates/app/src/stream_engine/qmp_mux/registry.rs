//! Process-wide registry of active Stream QMP multiplexers by socket path.
//!
//! The legacy shared QMP session (`crate::qmp::with_qmp_session`) consults
//! this registry to route its operations through the multiplexer that owns
//! the VM's socket while a Stream session is live.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use super::QmpMuxHandle;
use crate::qmp::{invalidate_qmp_session, lock_unpoisoned};

/// Active multiplexers keyed by normalized QMP socket path.
static ACTIVE_MUXES: LazyLock<Mutex<HashMap<PathBuf, QmpMuxHandle>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Registers `mux` as the active multiplexer for the QMP socket at `socket`.
///
/// The path is normalized so the same socket reached through a relative,
/// dotted or differently-cased (Windows) spelling resolves to one entry.
/// Re-registering the same path replaces the previous handle safely; the
/// last registered handle wins and the old one is only dropped.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the Stream session lifecycle registers its multiplexer"
    )
)]
pub(crate) fn register_active_mux(socket: &Path, mux: QmpMuxHandle) {
    let previous = {
        let mut active = lock_unpoisoned(&ACTIVE_MUXES);
        active.insert(normalize_socket_path(socket), mux)
    };
    // A legacy cached session would keep a second client on the socket the
    // multiplexer is taking over; drop it so the multiplexer can connect.
    invalidate_qmp_session();
    drop(previous);
}

/// Removes the active multiplexer registration for `socket`. Idempotent: a
/// path with no registration is a no-op. Never shuts the multiplexer down;
/// the Stream session owns its lifecycle.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the Stream session lifecycle unregisters its multiplexer"
    )
)]
pub(crate) fn unregister_active_mux(socket: &Path) {
    let removed = lock_unpoisoned(&ACTIVE_MUXES).remove(&normalize_socket_path(socket));
    drop(removed);
}

/// Returns the active multiplexer registered for `socket`, if any.
pub(crate) fn active_mux(socket: &Path) -> Option<QmpMuxHandle> {
    lock_unpoisoned(&ACTIVE_MUXES)
        .get(&normalize_socket_path(socket))
        .cloned()
}

/// Lexically normalizes `socket` to an absolute path with `.`/`..` folded
/// and, on Windows, case folded since the filesystem is case-insensitive.
fn normalize_socket_path(socket: &Path) -> PathBuf {
    let absolute = std::path::absolute(socket).unwrap_or_else(|_| socket.to_path_buf());
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    if cfg!(windows)
        && let Some(text) = normalized.to_str()
    {
        return PathBuf::from(text.to_lowercase());
    }
    normalized
}
