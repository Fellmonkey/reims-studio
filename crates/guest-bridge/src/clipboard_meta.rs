//! Wire shapes of the `GET /clipboard.json` metadata: the typed
//! counterpart of the bridge's internal clipboard payload, shared by the
//! bridge serializer and the launcher's parser so the two cannot drift
//! apart. Split out of the crate root to keep it reviewable.

use crate::{ClipboardKind, ClipboardMethod};

/// Wire shape of `GET /clipboard.json`: the typed counterpart of the
/// bridge's internal clipboard payload, shared by the bridge serializer
/// and the launcher's parser so the two cannot drift apart.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ClipboardMeta {
    /// Payload kind; serialized with its wire spelling (`"text"`,
    /// `"files"` or `"image"` — see [`ClipboardKind`]).
    pub kind: ClipboardKind,
    /// Monotonic payload id.
    pub id: u64,
    /// Present for [`ClipboardKind::Text`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Present for [`ClipboardKind::Files`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<ClipboardFileMeta>,
    /// Present for [`ClipboardKind::Image`]: PNG byte length.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    /// Present for [`ClipboardKind::Image`]: always `"image/png"` today.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime: Option<String>,
    /// How the payload arrived (`"drag"` / `"copy"` / `"typing"`):
    /// additive display metadata for the guest overlay journal.
    /// Absent (the field omitted entirely) for payloads posted by
    /// peers that predate it, so older bodies still parse here and
    /// older readers ignore the field there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<ClipboardMethod>,
}

/// One file entry of a `files` clipboard payload, as advertised by
/// [`ClipboardMeta`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ClipboardFileMeta {
    /// Safe basename.
    pub name: String,
    /// Byte length.
    pub size: u64,
}
