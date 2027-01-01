//! RFB 3.8 client state machine and protocol parser (RFC 6143).
//!
//! The module is sans-I/O: callers feed received bytes through
//! [`RfbClient::push_bytes`] and drain bytes to send through
//! [`RfbClient::poll_outgoing`]. The client owns a shared [`SharedFrame`]
//! master framebuffer in BGRX 8888 layout and applies Raw, DesktopSize and
//! ExtendedDesktopSize updates under its mutex.
//!
//! Supported security types are `None` (1) and VNC Authentication (2, single
//! DES-ECB with a bit-reversed password key). Supported encodings are Raw,
//! DesktopSize, ExtendedDesktopSize, AlphaCursor and RichCursor.
//!
//! ```
//! use std::sync::{Arc, Mutex};
//!
//! use reims_stream::rfb::{RfbClient, RfbConfig, RfbEvent, RfbLimits};
//! use reims_stream::types::FrameBuffer;
//!
//! let frame = Arc::new(Mutex::new(FrameBuffer::new(0, 0)));
//! let mut client = RfbClient::new(
//!     RfbConfig {
//!         password: None,
//!         limits: RfbLimits::default(),
//!         requests_enabled: true,
//!         shared: true,
//!     },
//!     Arc::clone(&frame),
//! );
//! let events = client
//!     .push_bytes(b"RFB 003.008\n")
//!     .unwrap_or_default();
//! assert!(events.is_empty());
//! assert_eq!(client.poll_outgoing(), b"RFB 003.008\n");
//! ```

use std::fmt;
use std::sync::{Arc, Mutex};

use crate::damage::DamageRegion;
use crate::types::FrameBuffer;

mod client;
mod des;
mod proto;

pub use client::RfbClient;

/// Shared handle to the master framebuffer.
///
/// The client keeps the same `Arc` for its whole lifetime and replaces the
/// inner [`FrameBuffer`] contents under the mutex when the desktop size
/// changes or Raw pixels arrive.
pub type SharedFrame = Arc<Mutex<FrameBuffer>>;

/// Protocol limits enforced by [`RfbClient`].
///
/// The defaults match the stream contract: 5120x2160 framebuffer, 4096-byte
/// server name, 16384 rectangles per update, 512-pixel cursor edge and 64 KiB
/// buffered cut text. Limits may be lowered; values above the contract hard
/// caps are clamped to those caps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RfbLimits {
    /// Maximum accepted framebuffer width in pixels (default 5120).
    pub max_width: u16,
    /// Maximum accepted framebuffer height in pixels (default 2160).
    pub max_height: u16,
    /// Maximum accepted server desktop name length in bytes (default 4096).
    pub max_server_name: usize,
    /// Maximum number of rectangles in one `FramebufferUpdate` (default 16384).
    pub max_rects_per_update: u16,
    /// Maximum accepted cursor width and height in pixels (default 512).
    pub max_cursor_dim: u16,
    /// Maximum buffered `ServerCutText` payload in bytes (default 65536).
    ///
    /// Longer cut text is skipped as a stream without buffering and without
    /// emitting a [`RfbEvent::CutText`] event.
    pub max_cut_text_bytes: usize,
}

impl Default for RfbLimits {
    fn default() -> Self {
        Self {
            max_width: crate::types::MAX_FB_WIDTH,
            max_height: crate::types::MAX_FB_HEIGHT,
            max_server_name: 4096,
            max_rects_per_update: 16384,
            max_cursor_dim: 512,
            max_cut_text_bytes: 65536,
        }
    }
}

/// Configuration for [`RfbClient`].
#[derive(Clone)]
pub struct RfbConfig {
    /// VNC password.
    ///
    /// `Some(p)` prefers VNC Authentication (2); if the server offers only
    /// `None` (1), the connection fails with [`RfbError::AuthUnavailable`]
    /// because a password must never silently downgrade to unauthenticated.
    /// `None` accepts only `None` auth; a VNC-auth-only server fails with
    /// [`RfbError::PasswordRequired`].
    pub password: Option<String>,
    /// Protocol limits applied while parsing.
    pub limits: RfbLimits,
    /// Whether `FramebufferUpdateRequest` messages may be sent.
    ///
    /// With `false`, the client completes the handshake without sending any
    /// update request and produces zero traffic until requests are enabled.
    pub requests_enabled: bool,
    /// Value of the `ClientInit` shared flag (`true` = shared session).
    pub shared: bool,
}

impl Default for RfbConfig {
    fn default() -> Self {
        Self {
            password: None,
            limits: RfbLimits::default(),
            requests_enabled: true,
            shared: true,
        }
    }
}

impl fmt::Debug for RfbConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RfbConfig")
            .field("password", &self.password.as_ref().map(|_| "<redacted>"))
            .field("limits", &self.limits)
            .field("requests_enabled", &self.requests_enabled)
            .field("shared", &self.shared)
            .finish()
    }
}

/// Client pixel format sent through `SetPixelFormat` (RFC 6143 §7.4).
///
/// 32 bits per pixel, depth 24, little-endian, true colour, maxima
/// 255/255/255, shifts `R=16`, `G=8`, `B=0`. In memory each pixel is
/// `[B, G, R, X]`.
pub const PIXEL_FORMAT_BGRX: [u8; 16] = [32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0];

/// Encodings requested through `SetEncodings`, in wire order.
///
/// Raw (0), DesktopSize (-223), ExtendedDesktopSize (-308), AlphaCursor
/// (-314), RichCursor (-239).
pub const ENCODINGS: [i32; 5] = [0, -223, -308, -314, -239];

/// Public handshake/parser state of [`RfbClient`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RfbState {
    /// Waiting for the 12-byte `RFB xxx.yyy\n` protocol version banner.
    AwaitVersion,
    /// Waiting for or parsing the security type list.
    AwaitSecurityTypes,
    /// VNC Authentication selected; waiting for the 16-byte challenge.
    AwaitVncChallenge,
    /// Waiting for `SecurityResult` (or for the failure reason string).
    AwaitSecurityResult,
    /// Waiting for `ServerInit` (header and desktop name).
    AwaitServerInit,
    /// Handshake complete; parsing server messages.
    Normal,
    /// A terminal protocol error occurred; the client accepts no more input.
    Failed,
}

/// Event produced by [`RfbClient::push_bytes`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RfbEvent {
    /// `ServerInit` was parsed; `FramebufferUpdate` messages follow.
    Ready {
        /// Desktop width in pixels.
        width: u16,
        /// Desktop height in pixels.
        height: u16,
        /// Desktop name reported by the server.
        name: String,
    },
    /// A `FramebufferUpdate` completed (or a DesktopSize/ExtendedDesktopSize
    /// pseudo-rectangle resized the framebuffer).
    Damage {
        /// Damaged area, bounded to 16 rectangles.
        region: DamageRegion,
        /// `true` when the desktop size changed / the whole frame is invalid.
        full: bool,
        /// Monotonic damage frame sequence within this client connection.
        ///
        /// Starts at `1` for the first `FramebufferUpdate` carrying Raw pixel
        /// damage and increments once per such update, so all rectangles in
        /// one update share the sequence. It saturates at `u64::MAX`.
        /// Cursor-only, empty, bell, cut-text and desktop-size-only updates do
        /// not advance it; a desktop-size-only damage event reports the
        /// current sequence unchanged. A new client (reconnect) restarts at
        /// `0` before its first damage update.
        frame_seq: u64,
    },
    /// A RichCursor (-239) or AlphaCursor (-314) pseudo-rectangle arrived.
    Cursor(CursorImage),
    /// Bell message (type 2).
    Bell,
    /// `ServerCutText` (type 3) within the configured byte limit.
    ///
    /// Longer cut text is streamed past and produces no event.
    CutText(String),
}

/// Decoded cursor image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CursorImage {
    /// Cursor width in pixels.
    pub width: u16,
    /// Cursor height in pixels.
    pub height: u16,
    /// Hotspot x coordinate (`< width`).
    pub hotspot_x: u16,
    /// Hotspot y coordinate (`< height`).
    pub hotspot_y: u16,
    /// Straight (non-premultiplied) RGBA8888 pixels in native `R, G, B, A`
    /// order; length is `width * height * 4`.
    pub pixels: Vec<u8>,
}

/// Terminal RFB protocol errors.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RfbError {
    /// The server banner is not `RFB 003.xxx\n` with `xxx >= 8`.
    #[error("unsupported RFB version banner")]
    UnsupportedVersion([u8; 12]),
    /// The server reported a security failure (number of security types 0)
    /// with a reason string.
    #[error("security failure: {0}")]
    SecurityFailure(String),
    /// The offered security types include neither `None` (1) nor VNC
    /// Authentication (2), or no acceptable type given the password config.
    #[error("unsupported security types")]
    UnsupportedSecurityTypes(Vec<u8>),
    /// The server requires VNC Authentication (2) but no password is set.
    #[error("VNC password required")]
    PasswordRequired,
    /// A password is set but the server offers only `None` (1) security.
    #[error("VNC authentication unavailable")]
    AuthUnavailable,
    /// `SecurityResult` was non-zero; carries the server reason string when
    /// one was sent.
    #[error("VNC authentication failed")]
    AuthFailed(Option<String>),
    /// Reserved: the server pixel format was not BGRX.
    ///
    /// The server format in `ServerInit` is parsed and ignored because the
    /// client always sends its own `SetPixelFormat`.
    #[error("unsupported pixel format")]
    UnsupportedPixelFormat,
    /// A rectangle used an encoding not requested in `SetEncodings`.
    #[error("unsupported encoding {0}")]
    UnsupportedEncoding(i32),
    /// A Raw or DesktopSize rectangle is empty or outside the framebuffer.
    #[error("invalid rectangle at ({x}, {y}) {w}x{h}")]
    InvalidRect {
        /// Rectangle x coordinate from the wire header.
        x: u16,
        /// Rectangle y coordinate from the wire header.
        y: u16,
        /// Rectangle width from the wire header.
        w: u16,
        /// Rectangle height from the wire header.
        h: u16,
    },
    /// A `FramebufferUpdate` announced more rectangles than allowed.
    #[error("too many rectangles: {0}")]
    TooManyRects(u16),
    /// ServerInit or a desktop resize asked for an invalid/oversized frame.
    #[error("framebuffer too large: {width}x{height}")]
    FramebufferTooLarge {
        /// Requested width.
        width: u16,
        /// Requested height.
        height: u16,
    },
    /// The `ServerInit` desktop name length exceeds the limit.
    #[error("server name too long: {0}")]
    ServerNameTooLong(u32),
    /// A cursor rectangle exceeds the cursor size limit (or is empty).
    #[error("cursor too large: {width}x{height}")]
    CursorTooLarge {
        /// Requested cursor width.
        width: u16,
        /// Requested cursor height.
        height: u16,
    },
    /// Invalid cursor hotspot, payload or inner encoding.
    #[error("invalid cursor: {0}")]
    InvalidCursor(&'static str),
    /// Invalid `ExtendedDesktopSize` screen layout.
    #[error("bad screen layout: {0}")]
    BadScreenLayout(&'static str),
    /// Unknown server-to-client message type.
    #[error("unsupported server message {0}")]
    UnsupportedServerMessage(u8),
    /// A protocol limit was exceeded.
    #[error("protocol limit exceeded: {0}")]
    Limit(&'static str),
}
