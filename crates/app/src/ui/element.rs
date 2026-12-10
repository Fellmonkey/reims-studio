//! The one rendered-element type of this app.
//!
//! Kept in a leaf module so screen and widget modules can name the type
//! without depending on the `ui` parent module (which depends on them).

use iced::{Element, Renderer, Theme};

use crate::Message;

/// One rendered element of this app, so signatures name the renderer once.
pub(crate) type Ui<'a> = Element<'a, Message, Theme, Renderer>;
