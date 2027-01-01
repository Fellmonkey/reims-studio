//! Protocol version, envelope header and top-level message tagging.

use serde::{Deserialize, Serialize};

use crate::ProtocolError;
use crate::ax::AxMessage;
use crate::clipboard::ClipboardMessage;
use crate::files::FilesMessage;
use crate::input::InputMessage;
use crate::session::SessionMessage;
use crate::surface::SurfaceMessage;

/// Wire protocol version carried by every [`Header`].
pub const PROTOCOL_VERSION: u32 = 1;

/// Maximum encoded envelope size accepted by [`Envelope::from_json_slice`]
/// and emitted by [`Envelope::to_json_vec`], in bytes.
pub const MAX_ENVELOPE_BYTES: usize = 1024 * 1024;

/// Envelope header: protocol version and a correlation identifier.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Header {
    /// Protocol version; must equal [`PROTOCOL_VERSION`].
    pub version: u32,
    /// Correlation identifier chosen by the sender.
    pub id: u64,
}

impl Header {
    /// Creates a header stamped with the current [`PROTOCOL_VERSION`].
    #[must_use]
    pub fn new(id: u64) -> Self {
        Self {
            version: PROTOCOL_VERSION,
            id,
        }
    }

    /// Rejects a version other than [`PROTOCOL_VERSION`].
    pub fn validate(&self) -> Result<(), ProtocolError> {
        if self.version == PROTOCOL_VERSION {
            Ok(())
        } else {
            Err(ProtocolError::UnsupportedVersion {
                found: self.version,
                expected: PROTOCOL_VERSION,
            })
        }
    }
}

/// Closed set of protocol messages, tagged by `type` and `payload`.
///
/// Unknown `type` values fail deserialization instead of being accepted as
/// an open-ended extension, so both peers agree on the contract revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "payload", rename_all = "snake_case")]
pub enum Message {
    /// Session startup, readiness and shutdown.
    Session(SessionMessage),
    /// Accessibility tree queries and actions.
    Ax(AxMessage),
    /// Pointer, keyboard and scroll input.
    Input(InputMessage),
    /// Surface metadata for BGRA/IOSurface capture (no video codec).
    Surface(SurfaceMessage),
    /// File transfer offers, chunks and completion.
    Files(FilesMessage),
    /// Clipboard text and image synchronization.
    Clipboard(ClipboardMessage),
}

impl Message {
    /// Validates the group-local bounds and required fields of the message.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        match self {
            Self::Session(message) => message.validate(),
            Self::Ax(message) => message.validate(),
            Self::Input(message) => message.validate(),
            Self::Surface(message) => message.validate(),
            Self::Files(message) => message.validate(),
            Self::Clipboard(message) => message.validate(),
        }
    }
}

/// Self-describing protocol envelope: header plus typed message.
///
/// On the wire the header and the message tag share one flat JSON object, so
/// an envelope looks like
/// `{"version":1,"id":7,"type":"session","payload":{...}}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Envelope {
    /// Version and correlation identifier.
    #[serde(flatten)]
    pub header: Header,
    /// Typed protocol message.
    #[serde(flatten)]
    pub message: Message,
}

impl Envelope {
    /// Wraps `message` in an envelope stamped with [`PROTOCOL_VERSION`].
    #[must_use]
    pub fn new(id: u64, message: Message) -> Self {
        Self {
            header: Header::new(id),
            message,
        }
    }

    /// Validates the header version and the message contract bounds.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        self.header.validate()?;
        self.message.validate()
    }

    /// Serializes the validated envelope to JSON bytes.
    ///
    /// Returns [`ProtocolError::MessageTooLarge`] when the encoded envelope
    /// exceeds [`MAX_ENVELOPE_BYTES`].
    pub fn to_json_vec(&self) -> Result<Vec<u8>, ProtocolError> {
        self.validate()?;
        let bytes = serde_json::to_vec(self)?;
        check_encoded_len(bytes.len())?;
        Ok(bytes)
    }

    /// Decodes JSON bytes after enforcing [`MAX_ENVELOPE_BYTES`], then
    /// validates the header version and message bounds.
    pub fn from_json_slice(bytes: &[u8]) -> Result<Self, ProtocolError> {
        check_encoded_len(bytes.len())?;
        let envelope: Self = serde_json::from_slice(bytes)?;
        envelope.validate()?;
        Ok(envelope)
    }
}

/// Rejects an encoded envelope above [`MAX_ENVELOPE_BYTES`].
fn check_encoded_len(size: usize) -> Result<(), ProtocolError> {
    if size > MAX_ENVELOPE_BYTES {
        Err(ProtocolError::MessageTooLarge {
            size,
            max: MAX_ENVELOPE_BYTES,
        })
    } else {
        Ok(())
    }
}
