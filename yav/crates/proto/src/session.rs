//! Session lifecycle messages: hello, ready and close.

use serde::{Deserialize, Serialize};

use crate::ProtocolError;
use crate::error::{check_count, check_text_len, require_non_empty};

/// Maximum UTF-8 byte length of a client label or session identifier.
pub const MAX_LABEL_BYTES: usize = 128;

/// Maximum number of capabilities announced in one hello message.
pub const MAX_CAPABILITIES: usize = 5;

/// Protocol capabilities negotiated during session startup.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    /// Accessibility tree queries and actions.
    Ax,
    /// Pointer, keyboard and scroll injection.
    Input,
    /// Surface metadata for captured frames.
    Surface,
    /// File transfer.
    Files,
    /// Clipboard synchronization.
    Clipboard,
}

/// Client greeting that opens a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionHello {
    /// Human-readable client label, at most [`MAX_LABEL_BYTES`] bytes.
    pub client: String,
    /// Capabilities the client supports.
    pub capabilities: Vec<Capability>,
}

impl SessionHello {
    /// Creates a greeting after validating the label and capability count.
    pub fn new(
        client: impl Into<String>,
        capabilities: Vec<Capability>,
    ) -> Result<Self, ProtocolError> {
        let hello = Self {
            client: client.into(),
            capabilities,
        };
        hello.validate()?;
        Ok(hello)
    }

    /// Validates the client label and capability count.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        require_non_empty("client", &self.client)?;
        check_text_len("client", &self.client, MAX_LABEL_BYTES)?;
        check_count("capabilities", self.capabilities.len(), MAX_CAPABILITIES)?;
        Ok(())
    }
}

/// Host acceptance of a greeting, assigning the session identifier.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionReady {
    /// Opaque session identifier, at most [`MAX_LABEL_BYTES`] bytes.
    pub session_id: String,
}

impl SessionReady {
    /// Creates a ready message after validating the identifier.
    pub fn new(session_id: impl Into<String>) -> Result<Self, ProtocolError> {
        let ready = Self {
            session_id: session_id.into(),
        };
        ready.validate()?;
        Ok(ready)
    }

    /// Validates that the session identifier is non-empty and bounded.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        require_non_empty("session_id", &self.session_id)?;
        check_text_len("session_id", &self.session_id, MAX_LABEL_BYTES)?;
        Ok(())
    }
}

/// Reason a session is closing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloseReason {
    /// The client requested the close.
    ClientRequested,
    /// The host is shutting down or restarting.
    HostShutdown,
    /// A protocol violation ended the session.
    ProtocolError,
    /// The session expired while idle.
    IdleTimeout,
}

/// Either side ends the session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionClose {
    /// Why the session is ending.
    pub reason: CloseReason,
}

impl SessionClose {
    /// Creates a close message for `reason`.
    #[must_use]
    pub fn new(reason: CloseReason) -> Self {
        Self { reason }
    }
}

/// Session contract messages, tagged by `op`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum SessionMessage {
    /// Client greeting with supported capabilities.
    Hello(SessionHello),
    /// Host acceptance with the assigned session identifier.
    Ready(SessionReady),
    /// Either side ends the session.
    Close(SessionClose),
}

impl SessionMessage {
    /// Validates the nested message payload.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        match self {
            Self::Hello(message) => message.validate(),
            Self::Ready(message) => message.validate(),
            Self::Close(_) => Ok(()),
        }
    }
}
