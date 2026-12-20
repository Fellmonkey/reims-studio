//! Engine host-drop reports (`POST /host-drop`): the wire type the engine
//! posts for files dropped onto its window and the caps the route enforces.
//! Split out of `lib.rs` to keep that file under the production-line
//! ratchet; the routes and the buffered queue live in `server/dispatch.rs`
//! and `lib.rs` (`State`).

/// Maximum accepted `POST /host-drop` body (one engine drop report).
pub const MAX_HOST_DROP_BYTES: usize = 256 * 1024;
/// Maximum drop reports buffered for the host tick to drain. Older
/// reports are dropped past the cap: the poll is frequent, so a full
/// queue means the host stopped draining, not a burst worth keeping.
pub const MAX_HOST_DROP_QUEUE: usize = 32;
/// Maximum file paths in one host-drop report.
pub const MAX_HOST_DROP_PATHS: usize = 64;

/// One engine host-drop report (`POST /host-drop`): files the user
/// dropped onto the engine window, with the normalized position inside
/// the display image and which display it landed on. The launcher
/// stages copies of `paths` (absolute host paths) and pastes them into
/// the guest; `GET /host-drop-events` drains the buffered reports.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DropEvent {
    /// Index of the display the drop landed on.
    pub display_index: u32,
    /// Drop x position inside the display image, `0.0..=1.0`.
    pub norm_x: f64,
    /// Drop y position inside the display image, `0.0..=1.0`.
    pub norm_y: f64,
    /// Whether the drop point is inside the guest display image.
    pub in_image: bool,
    /// Absolute host paths of the dropped files, 1 to
    /// [`MAX_HOST_DROP_PATHS`] non-empty entries.
    pub paths: Vec<String>,
}

impl DropEvent {
    /// Validates the report semantics serde cannot express: normalized
    /// coordinates finite and in `0.0..=1.0` (an overflowing JSON number
    /// such as `1e999` parses to an infinite `f64`), and 1 to
    /// [`MAX_HOST_DROP_PATHS`] non-empty paths.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        fn unit(value: f64) -> bool {
            value.is_finite() && (0.0..=1.0).contains(&value)
        }
        unit(self.norm_x)
            && unit(self.norm_y)
            && !self.paths.is_empty()
            && self.paths.len() <= MAX_HOST_DROP_PATHS
            && self.paths.iter().all(|path| !path.is_empty())
    }
}
