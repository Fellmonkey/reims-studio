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

impl ClipboardMeta {
    /// The legacy line spelling of this meta (`GET /clipboard/meta`):
    /// `kind=`, `id=`, the optional `method=`, then one `name=`/`size=`
    /// pair per file (or the image's `size=`).
    ///
    /// Files entries carry a `size=<bytes>` line after each `name=` line:
    /// an additive line older agents ignore (their parser skips unknown
    /// keys), consumed by newer agents as the expected byte count for
    /// download progress and completion verification. The payload's
    /// transfer `method=` line rides the same additive way: older agents
    /// skip the unknown key, newer ones stamp it onto their journal
    /// events.
    pub(crate) fn to_lines(&self) -> String {
        let mut body = format!("kind={}\nid={}\n", self.kind.as_str(), self.id);
        if let Some(method) = self.method {
            body.push_str(&format!("method={}\n", method.as_str()));
        }
        match self.kind {
            crate::ClipboardKind::Files => {
                for file in &self.files {
                    body.push_str(&format!("name={}\nsize={}\n", file.name, file.size));
                }
            }
            crate::ClipboardKind::Image => {
                if let Some(size) = self.size {
                    body.push_str(&format!("size={size}\n"));
                }
            }
            crate::ClipboardKind::Text => {}
        }
        body
    }

    /// The JSON spelling of the same meta (`GET /clipboard.json`).
    pub(crate) fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}
