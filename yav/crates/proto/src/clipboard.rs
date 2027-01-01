//! Clipboard synchronization messages.

use serde::{Deserialize, Serialize};

use crate::ProtocolError;
use crate::error::{check_len, check_text_len};
use crate::surface::validate_dimension;

/// Maximum UTF-8 byte length of clipboard text.
pub const MAX_CLIPBOARD_TEXT_BYTES: usize = 64 * 1024;

/// Maximum width or height of a clipboard image, in pixels.
pub const MAX_CLIPBOARD_IMAGE_DIMENSION: u32 = 8_192;

/// Maximum byte length of raw clipboard image pixels.
pub const MAX_CLIPBOARD_IMAGE_BYTES: usize = 128 * 1024;

/// Bytes per pixel for raw BGRA clipboard images.
const CLIPBOARD_BYTES_PER_PIXEL: u32 = 4;

/// UTF-8 clipboard text payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardText {
    /// UTF-8 text, at most [`MAX_CLIPBOARD_TEXT_BYTES`] bytes.
    pub text: String,
}

impl ClipboardText {
    /// Creates a text payload after checking the byte bound.
    pub fn new(text: impl Into<String>) -> Result<Self, ProtocolError> {
        let text = Self { text: text.into() };
        text.validate()?;
        Ok(text)
    }

    /// Validates the text byte bound.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        check_text_len("text", &self.text, MAX_CLIPBOARD_TEXT_BYTES)
    }
}

/// Raw BGRA clipboard image payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardImage {
    /// Image width in pixels.
    pub width: u32,
    /// Image height in pixels.
    pub height: u32,
    /// Raw BGRA bytes, `width * height * 4` bytes, at most
    /// [`MAX_CLIPBOARD_IMAGE_BYTES`].
    pub bytes: Vec<u8>,
}

impl ClipboardImage {
    /// Creates an image payload after validating dimensions and byte length.
    pub fn new(width: u32, height: u32, bytes: Vec<u8>) -> Result<Self, ProtocolError> {
        let image = Self {
            width,
            height,
            bytes,
        };
        image.validate()?;
        Ok(image)
    }

    /// Validates dimensions, the total byte bound and the exact pixel length.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        validate_dimension("width", self.width, MAX_CLIPBOARD_IMAGE_DIMENSION)?;
        validate_dimension("height", self.height, MAX_CLIPBOARD_IMAGE_DIMENSION)?;
        check_len("bytes", self.bytes.len(), MAX_CLIPBOARD_IMAGE_BYTES)?;
        let expected =
            u64::from(self.width) * u64::from(self.height) * u64::from(CLIPBOARD_BYTES_PER_PIXEL);
        if usize::try_from(expected).ok() != Some(self.bytes.len()) {
            return Err(ProtocolError::InvalidField {
                field: "bytes",
                reason: "must equal width * height * 4",
            });
        }
        Ok(())
    }
}

/// Clipboard content carried by an offer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ClipboardContent {
    /// UTF-8 text content.
    Text(ClipboardText),
    /// Raw BGRA image content.
    Image(ClipboardImage),
}

impl ClipboardContent {
    /// Validates the nested content payload.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        match self {
            Self::Text(text) => text.validate(),
            Self::Image(image) => image.validate(),
        }
    }
}

/// Offers updated clipboard content with a revision sequence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardOffer {
    /// Monotonic clipboard revision chosen by the sender.
    pub sequence: u64,
    /// Offered content.
    pub content: ClipboardContent,
}

impl ClipboardOffer {
    /// Creates an offer after validating the content payload.
    pub fn new(sequence: u64, content: ClipboardContent) -> Result<Self, ProtocolError> {
        let offer = Self { sequence, content };
        offer.validate()?;
        Ok(offer)
    }

    /// Validates the offered content payload.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        self.content.validate()
    }
}

/// Clipboard contract messages, tagged by `op`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ClipboardMessage {
    /// Offers updated clipboard content.
    Offer(ClipboardOffer),
    /// Requests the current clipboard content.
    Request,
    /// Reports that the clipboard is empty.
    Cleared,
}

impl ClipboardMessage {
    /// Validates the nested message payload.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        match self {
            Self::Offer(message) => message.validate(),
            Self::Request | Self::Cleared => Ok(()),
        }
    }
}
