//! File transfer offers, chunks and completion messages.

use serde::{Deserialize, Serialize};

use crate::ProtocolError;
use crate::error::{check_count, check_len, check_text_len, require_non_empty};

/// Maximum UTF-8 byte length of a file name in an offer.
pub const MAX_FILE_NAME_BYTES: usize = 255;

/// Maximum number of files in one offer.
pub const MAX_FILES_PER_OFFER: usize = 64;

/// Maximum byte length of one file chunk.
pub const MAX_CHUNK_BYTES: usize = 64 * 1024;

/// Maximum UTF-8 byte length of an optional cancel reason.
pub const MAX_CANCEL_REASON_BYTES: usize = 256;

/// One file announced in a [`FileOffer`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    /// Identifier used to address chunks within the transfer.
    pub file_id: u64,
    /// Base file name without directory components.
    pub name: String,
    /// Total size in bytes.
    pub size_bytes: u64,
}

impl FileEntry {
    /// Creates an entry after validating the base file name.
    pub fn new(
        file_id: u64,
        name: impl Into<String>,
        size_bytes: u64,
    ) -> Result<Self, ProtocolError> {
        let entry = Self {
            file_id,
            name: name.into(),
            size_bytes,
        };
        entry.validate()?;
        Ok(entry)
    }

    /// Validates name bounds and rejects path components.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        require_non_empty("name", &self.name)?;
        check_text_len("name", &self.name, MAX_FILE_NAME_BYTES)?;
        let invalid = self.name == "."
            || self.name == ".."
            || self.name.contains('/')
            || self.name.contains('\\')
            || self.name.contains('\0');
        if invalid {
            return Err(ProtocolError::InvalidField {
                field: "name",
                reason: "must be a base file name without path components",
            });
        }
        Ok(())
    }
}

/// Announces files the sender offers to transfer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileOffer {
    /// Identifier of the transfer.
    pub transfer_id: u64,
    /// Offered files, one to [`MAX_FILES_PER_OFFER`] entries.
    pub files: Vec<FileEntry>,
}

impl FileOffer {
    /// Creates an offer after validating the file list and every entry.
    pub fn new(transfer_id: u64, files: Vec<FileEntry>) -> Result<Self, ProtocolError> {
        let offer = Self { transfer_id, files };
        offer.validate()?;
        Ok(offer)
    }

    /// Validates the file count and every file entry.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        let count = self.files.len();
        if count == 0 {
            return Err(ProtocolError::InvalidField {
                field: "files",
                reason: "must contain at least one file",
            });
        }
        check_count("files", count, MAX_FILES_PER_OFFER)?;
        for file in &self.files {
            file.validate()?;
        }
        Ok(())
    }
}

/// One bounded chunk of a file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileChunk {
    /// Identifier of the transfer.
    pub transfer_id: u64,
    /// Identifier of the file within the transfer.
    pub file_id: u64,
    /// Byte offset of this chunk in the file.
    pub offset: u64,
    /// Chunk bytes, at most [`MAX_CHUNK_BYTES`].
    pub data: Vec<u8>,
}

impl FileChunk {
    /// Creates a chunk after checking the payload byte bound.
    pub fn new(
        transfer_id: u64,
        file_id: u64,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<Self, ProtocolError> {
        let chunk = Self {
            transfer_id,
            file_id,
            offset,
            data,
        };
        chunk.validate()?;
        Ok(chunk)
    }

    /// Validates the chunk payload byte bound.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        check_len("data", self.data.len(), MAX_CHUNK_BYTES)
    }
}

/// Marks one offered file as fully transferred.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileComplete {
    /// Identifier of the transfer.
    pub transfer_id: u64,
    /// Identifier of the completed file.
    pub file_id: u64,
}

/// Cancels an in-flight transfer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileCancel {
    /// Identifier of the transfer.
    pub transfer_id: u64,
    /// Optional human-readable cancel reason.
    pub reason: Option<String>,
}

impl FileCancel {
    /// Creates a cancel message after validating the optional reason.
    pub fn new(transfer_id: u64, reason: Option<String>) -> Result<Self, ProtocolError> {
        let cancel = Self {
            transfer_id,
            reason,
        };
        cancel.validate()?;
        Ok(cancel)
    }

    /// Validates the optional cancel reason bound.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        if let Some(reason) = &self.reason {
            check_text_len("reason", reason, MAX_CANCEL_REASON_BYTES)?;
        }
        Ok(())
    }
}

/// File transfer contract messages, tagged by `op`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum FilesMessage {
    /// Announces files offered for transfer.
    Offer(FileOffer),
    /// Carries one bounded chunk of a file.
    Chunk(FileChunk),
    /// Marks one offered file as fully transferred.
    Complete(FileComplete),
    /// Cancels an in-flight transfer.
    Cancel(FileCancel),
}

impl FilesMessage {
    /// Validates the nested message payload.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        match self {
            Self::Offer(message) => message.validate(),
            Self::Chunk(message) => message.validate(),
            Self::Complete(_) => Ok(()),
            Self::Cancel(message) => message.validate(),
        }
    }
}
