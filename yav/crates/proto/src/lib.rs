//! Wire protocol contract for the rootless guest session.
//!
//! The crate carries no engine or launcher dependencies: it is a small serde
//! model shared by the host side and the guest agent. Every message travels
//! inside an [`Envelope`] whose [`Header`] pins the protocol version, and the
//! closed [`Message`] enum tags the contract group (`session`, `ax`, `input`,
//! `surface`, `files`, `clipboard`).
//!
//! ```no_run
//! use yav_proto::{Capability, Envelope, Message, SessionHello, SessionMessage};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let hello = SessionHello::new("host", vec![Capability::Input])?;
//! let envelope = Envelope::new(1, Message::Session(SessionMessage::Hello(hello)));
//! let bytes = envelope.to_json_vec()?;
//! let decoded = Envelope::from_json_slice(&bytes)?;
//! assert_eq!(decoded, envelope);
//! # Ok(())
//! # }
//! ```

mod ax;
mod clipboard;
mod envelope;
mod error;
mod files;
mod input;
mod session;
mod surface;
#[cfg(test)]
mod tests;

pub use ax::{
    AxAction, AxActionRequest, AxFocusChanged, AxFrame, AxMessage, AxNode, AxTree, AxTreeRequest,
    AxValue, MAX_AX_DEPTH, MAX_AX_NODES, MAX_AX_TEXT_BYTES, MAX_AX_VALUE_BYTES,
};
pub use clipboard::{
    ClipboardContent, ClipboardImage, ClipboardMessage, ClipboardOffer, ClipboardText,
    MAX_CLIPBOARD_IMAGE_BYTES, MAX_CLIPBOARD_IMAGE_DIMENSION, MAX_CLIPBOARD_TEXT_BYTES,
};
pub use envelope::{Envelope, Header, MAX_ENVELOPE_BYTES, Message, PROTOCOL_VERSION};
pub use error::ProtocolError;
pub use files::{
    FileCancel, FileChunk, FileComplete, FileEntry, FileOffer, FilesMessage,
    MAX_CANCEL_REASON_BYTES, MAX_CHUNK_BYTES, MAX_FILE_NAME_BYTES, MAX_FILES_PER_OFFER,
};
pub use input::{
    InputMessage, InputModifiers, InputState, KeyEvent, MouseButton, PointerButton, PointerMove,
    ScrollEvent,
};
pub use session::{
    Capability, CloseReason, MAX_CAPABILITIES, MAX_LABEL_BYTES, SessionClose, SessionHello,
    SessionMessage, SessionReady,
};
pub use surface::{
    BYTES_PER_PIXEL, MAX_SURFACE_DIMENSION, PixelFormat, SurfaceDescriptor, SurfaceMessage,
    SurfaceRelease, SurfaceResize, SurfaceStorage,
};
