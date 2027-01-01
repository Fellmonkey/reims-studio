//! Accessibility tree queries, snapshots and actions.

use serde::{Deserialize, Serialize};

use crate::ProtocolError;
use crate::error::{check_count, check_text_len, require_non_empty};

/// Maximum depth a client may request for a tree walk.
pub const MAX_AX_DEPTH: u8 = 32;

/// Maximum number of nodes in one tree snapshot.
pub const MAX_AX_NODES: usize = 512;

/// Maximum UTF-8 byte length of an accessibility role or title.
pub const MAX_AX_TEXT_BYTES: usize = 256;

/// Maximum UTF-8 byte length of a value assigned by an action.
pub const MAX_AX_VALUE_BYTES: usize = 1024;

/// Screen-space frame of an accessibility element, in surface pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AxFrame {
    /// Left edge in pixels.
    pub x: i32,
    /// Top edge in pixels.
    pub y: i32,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
}

/// One accessibility element in a tree snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AxNode {
    /// Identifier of the element within the snapshot.
    pub id: u64,
    /// Accessibility role, at most [`MAX_AX_TEXT_BYTES`] bytes.
    pub role: String,
    /// Optional human-readable title or label.
    pub title: Option<String>,
    /// Screen-space frame of the element.
    pub frame: AxFrame,
}

impl AxNode {
    /// Validates the role and optional title bounds.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        require_non_empty("role", &self.role)?;
        check_text_len("role", &self.role, MAX_AX_TEXT_BYTES)?;
        if let Some(title) = &self.title {
            check_text_len("title", title, MAX_AX_TEXT_BYTES)?;
        }
        Ok(())
    }
}

/// Request for a bounded accessibility tree snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AxTreeRequest {
    /// Requested walk depth, 1..=[`MAX_AX_DEPTH`].
    pub max_depth: u8,
}

impl AxTreeRequest {
    /// Creates a request after checking the depth bound.
    pub fn new(max_depth: u8) -> Result<Self, ProtocolError> {
        let request = Self { max_depth };
        request.validate()?;
        Ok(request)
    }

    /// Validates that `max_depth` lies in `1..=MAX_AX_DEPTH`.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        if self.max_depth == 0 || self.max_depth > MAX_AX_DEPTH {
            Err(ProtocolError::FieldOutOfRange {
                field: "max_depth",
                value: u64::from(self.max_depth),
                min: 1,
                max: u64::from(MAX_AX_DEPTH),
            })
        } else {
            Ok(())
        }
    }
}

/// Bounded snapshot of the accessibility tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AxTree {
    /// Elements in the snapshot, at most [`MAX_AX_NODES`].
    pub nodes: Vec<AxNode>,
}

impl AxTree {
    /// Creates a snapshot after validating node count and each node.
    pub fn new(nodes: Vec<AxNode>) -> Result<Self, ProtocolError> {
        let tree = Self { nodes };
        tree.validate()?;
        Ok(tree)
    }

    /// Validates node count and every node in the snapshot.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        check_count("nodes", self.nodes.len(), MAX_AX_NODES)?;
        for node in &self.nodes {
            node.validate()?;
        }
        Ok(())
    }
}

/// Text value assigned to an accessibility element.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AxValue {
    /// Replacement text, at most [`MAX_AX_VALUE_BYTES`] bytes.
    pub value: String,
}

impl AxValue {
    /// Creates a value after checking the byte bound.
    pub fn new(value: impl Into<String>) -> Result<Self, ProtocolError> {
        let value = Self {
            value: value.into(),
        };
        value.validate()?;
        Ok(value)
    }

    /// Validates the value byte bound.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        check_text_len("value", &self.value, MAX_AX_VALUE_BYTES)
    }
}

/// Action performed on one accessibility element.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AxAction {
    /// Press or activate the element.
    Press,
    /// Move keyboard focus to the element.
    Focus,
    /// Replace the element's value.
    SetValue(AxValue),
    /// Open the element's context menu.
    ShowMenu,
}

impl AxAction {
    /// Validates the action payload.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        match self {
            Self::SetValue(value) => value.validate(),
            Self::Press | Self::Focus | Self::ShowMenu => Ok(()),
        }
    }
}

/// Request to perform an action on one accessibility element.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AxActionRequest {
    /// Identifier of the target element.
    pub node_id: u64,
    /// Action to perform.
    pub action: AxAction,
}

impl AxActionRequest {
    /// Creates a request after validating the action payload.
    pub fn new(node_id: u64, action: AxAction) -> Result<Self, ProtocolError> {
        let request = Self { node_id, action };
        request.validate()?;
        Ok(request)
    }

    /// Validates the action payload.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        self.action.validate()
    }
}

/// Notification that keyboard focus moved to an element.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AxFocusChanged {
    /// Identifier of the newly focused element.
    pub node_id: u64,
}

/// Accessibility contract messages, tagged by `op`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum AxMessage {
    /// Requests a bounded accessibility tree snapshot.
    TreeRequest(AxTreeRequest),
    /// Returns a bounded accessibility tree snapshot.
    TreeResponse(AxTree),
    /// Performs an action on one element.
    Action(AxActionRequest),
    /// Reports that keyboard focus moved.
    FocusChanged(AxFocusChanged),
}

impl AxMessage {
    /// Validates the nested message payload.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        match self {
            Self::TreeRequest(message) => message.validate(),
            Self::TreeResponse(message) => message.validate(),
            Self::Action(message) => message.validate(),
            Self::FocusChanged(_) => Ok(()),
        }
    }
}
