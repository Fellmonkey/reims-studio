//! Streaming RFB 3.8 client state machine.

use std::fmt;
use std::sync::MutexGuard;

use crate::damage::DamageRegion;
use crate::types::{FrameBuffer, MAX_FB_HEIGHT, MAX_FB_WIDTH, Rect};

use super::proto::{
    HARD_MAX_CURSOR_DIM, HARD_MAX_CUT_TEXT_BYTES, HARD_MAX_RECTS_PER_UPDATE, HARD_MAX_SERVER_NAME,
    set_encodings, set_pixel_format,
};
use super::{CursorImage, RfbConfig, RfbError, RfbEvent, RfbState, SharedFrame};

mod parser;
use parser::Parser;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ScreenLayout {
    id: u32,
    x: u16,
    y: u16,
    w: u16,
    h: u16,
    flags: u32,
}

/// Sans-I/O RFB 3.8 client.
///
/// The client consumes server bytes through [`RfbClient::push_bytes`] with
/// arbitrary chunk boundaries and produces protocol bytes through
/// [`RfbClient::poll_outgoing`]. Protocol errors are terminal: after the first
/// error, subsequent `push_bytes` calls return the same error and accept no
/// further input.
pub struct RfbClient {
    config: RfbConfig,
    frame: SharedFrame,
    outgoing: Vec<u8>,
    parser: Parser,
    state: RfbState,
    terminal_error: Option<RfbError>,
    width: u16,
    height: u16,
    server_name: String,
    cursor: Option<CursorImage>,
    awaiting_update: bool,
    pending_full: bool,
    rects_remaining: u16,
    pending_damage: DamageRegion,
    update_had_raw: bool,
    update_full: bool,
    frame_seq: u64,
    screens: Vec<ScreenLayout>,
    multi_screen: bool,
}

impl RfbClient {
    /// Creates a client starting in [`RfbState::AwaitVersion`].
    ///
    /// `frame` is the shared master framebuffer; it starts empty (`0x0`) and
    /// the client replaces its contents under the mutex when `ServerInit`,
    /// DesktopSize or ExtendedDesktopSize changes the desktop size.
    #[must_use]
    pub fn new(config: RfbConfig, frame: SharedFrame) -> Self {
        Self {
            config,
            frame,
            outgoing: Vec::new(),
            parser: Parser::Banner {
                buf: [0; 12],
                filled: 0,
            },
            state: RfbState::AwaitVersion,
            terminal_error: None,
            width: 0,
            height: 0,
            server_name: String::new(),
            cursor: None,
            awaiting_update: false,
            pending_full: false,
            rects_remaining: 0,
            pending_damage: DamageRegion::empty(),
            update_had_raw: false,
            update_full: false,
            frame_seq: 0,
            screens: Vec::new(),
            multi_screen: false,
        }
    }

    /// Feeds an arbitrary chunk of server bytes and returns all events that
    /// completed within this chunk.
    ///
    /// Incomplete messages are buffered internally without error. If the
    /// chunk completes several messages, events are ordered by the stream.
    ///
    /// # Errors
    ///
    /// Returns an [`RfbError`] for the first malformed or oversized message.
    /// The error is terminal: any later call returns the same error and
    /// ignores its input. Events that completed earlier in the same failing
    /// call are discarded together with the `Err` result; callers that need
    /// them should feed input in smaller chunks (or inspect state from prior
    /// calls).
    pub fn push_bytes(&mut self, bytes: &[u8]) -> Result<Vec<RfbEvent>, RfbError> {
        if let Some(error) = &self.terminal_error {
            return Err(error.clone());
        }
        if bytes.is_empty() {
            return Ok(Vec::new());
        }
        let mut events = Vec::new();
        let mut offset = 0usize;
        while offset < bytes.len() {
            let result = self.step(&bytes[offset..], &mut events);
            match result {
                Ok(0) => {
                    let error = RfbError::Limit("parser stalled");
                    return Err(self.fail(error));
                }
                Ok(consumed) => offset += consumed,
                Err(error) => return Err(self.fail(error)),
            }
        }
        Ok(events)
    }

    /// Drains all accumulated outgoing bytes (version reply, security choice,
    /// VNC response, ClientInit, SetPixelFormat, SetEncodings and
    /// FramebufferUpdateRequests). Returns an empty vector when there is
    /// nothing to send.
    pub fn poll_outgoing(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.outgoing)
    }

    /// Enables or disables update requests and thus further traffic.
    ///
    /// Disabling never cancels an in-flight `FramebufferUpdate`: its reply is
    /// still parsed and applied. Enabling sends one request immediately when
    /// the handshake is complete and no update is in flight (non-incremental
    /// if [`RfbClient::request_full_refresh`] was requested).
    pub fn set_requests_enabled(&mut self, enabled: bool) {
        self.config.requests_enabled = enabled;
        if enabled {
            self.maybe_send_next();
        }
    }

    /// Returns whether update requests are currently enabled.
    #[must_use]
    pub fn requests_enabled(&self) -> bool {
        self.config.requests_enabled
    }

    /// Requests a full (non-incremental, whole-screen) frame.
    ///
    /// Sent immediately when the handshake is complete, requests are enabled
    /// and no update is in flight; otherwise it is used for the first request
    /// after the current update finishes.
    pub fn request_full_refresh(&mut self) {
        self.pending_full = true;
        self.maybe_send_next();
    }

    /// Requests a full (non-incremental, whole-screen) frame immediately,
    /// superseding any update request still in flight.
    ///
    /// When the handshake is complete and requests are enabled, the
    /// non-incremental request is queued right away even when an earlier
    /// update request has not completed. Servers that keep only the latest
    /// request state (QEMU VNC) answer the new request; this recovers a
    /// paused session when the request sent before the pause is never
    /// answered. When requests are disabled or the handshake is not complete
    /// it behaves like [`RfbClient::request_full_refresh`].
    pub fn request_full_refresh_now(&mut self) {
        if self.state == RfbState::Normal && self.config.requests_enabled {
            self.send_request(false);
        } else {
            self.request_full_refresh();
        }
    }

    /// Returns the shared master framebuffer handle.
    #[must_use]
    pub fn frame(&self) -> &SharedFrame {
        &self.frame
    }

    /// Returns the current handshake/parser state.
    #[must_use]
    pub fn state(&self) -> RfbState {
        self.state
    }

    /// Returns `true` when an update request was sent and its
    /// `FramebufferUpdate` has not completed yet.
    #[must_use]
    pub fn awaiting_update(&self) -> bool {
        self.awaiting_update
    }

    /// Returns the current desktop size (`0x0` before `ServerInit`).
    #[must_use]
    pub fn dimensions(&self) -> (u16, u16) {
        (self.width, self.height)
    }

    /// Returns the desktop name from `ServerInit` (empty before completion).
    #[must_use]
    pub fn server_name(&self) -> &str {
        &self.server_name
    }

    /// Returns the most recent cursor image, if any.
    #[must_use]
    pub fn cursor(&self) -> Option<&CursorImage> {
        self.cursor.as_ref()
    }

    /// Returns the sequence of the last emitted damage frame (`0` before the
    /// first pixel-damage update in this connection).
    #[must_use]
    pub fn frame_seq(&self) -> u64 {
        self.frame_seq
    }

    fn fail(&mut self, error: RfbError) -> RfbError {
        self.terminal_error = Some(error.clone());
        self.state = RfbState::Failed;
        self.parser = Parser::Failed;
        error
    }

    fn step(&mut self, input: &[u8], events: &mut Vec<RfbEvent>) -> Result<usize, RfbError> {
        let parser = std::mem::replace(&mut self.parser, Parser::Failed);
        let (consumed, next) = self.drive(parser, input, events)?;
        self.parser = next;
        Ok(consumed)
    }

    fn push_outgoing(&mut self, bytes: &[u8]) {
        self.outgoing.extend_from_slice(bytes);
    }

    fn lock_frame(&self) -> MutexGuard<'_, FrameBuffer> {
        match self.frame.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    fn max_width(&self) -> u16 {
        self.config.limits.max_width.min(MAX_FB_WIDTH)
    }

    fn max_height(&self) -> u16 {
        self.config.limits.max_height.min(MAX_FB_HEIGHT)
    }

    fn server_name_limit(&self) -> usize {
        self.config.limits.max_server_name.min(HARD_MAX_SERVER_NAME)
    }

    /// Effective rectangle limit per `FramebufferUpdate`; values above the
    /// hard cap of 16384 are clamped to [`HARD_MAX_RECTS_PER_UPDATE`].
    fn rects_limit(&self) -> u16 {
        self.config
            .limits
            .max_rects_per_update
            .min(HARD_MAX_RECTS_PER_UPDATE)
    }

    fn cursor_limit(&self) -> u16 {
        self.config.limits.max_cursor_dim.min(HARD_MAX_CURSOR_DIM)
    }

    fn cut_text_limit(&self) -> usize {
        self.config
            .limits
            .max_cut_text_bytes
            .min(HARD_MAX_CUT_TEXT_BYTES)
    }

    fn validate_framebuffer(&self, width: u16, height: u16) -> Result<(), RfbError> {
        if width == 0 || height == 0 || width > self.max_width() || height > self.max_height() {
            return Err(RfbError::FramebufferTooLarge { width, height });
        }
        Ok(())
    }

    fn validate_new_size(&self, x: u16, y: u16, w: u16, h: u16) -> Result<(), RfbError> {
        if w == 0 || h == 0 {
            return Err(RfbError::InvalidRect { x, y, w, h });
        }
        self.validate_framebuffer(w, h)
    }

    fn validate_cursor(&self, x: u16, y: u16, w: u16, h: u16) -> Result<(), RfbError> {
        let limit = self.cursor_limit();
        if w == 0 || h == 0 || w > limit || h > limit {
            return Err(RfbError::CursorTooLarge {
                width: w,
                height: h,
            });
        }
        if x >= w || y >= h {
            return Err(RfbError::InvalidCursor("hotspot"));
        }
        Ok(())
    }

    fn apply_resize(&mut self, width: u16, height: u16) {
        self.width = width;
        self.height = height;
        {
            let mut frame = self.lock_frame();
            *frame = FrameBuffer::new(width, height);
        }
        self.pending_damage =
            DamageRegion::from_rect(Rect::new(0, 0, i32::from(width), i32::from(height)));
        self.update_full = true;
    }

    fn finish_server_init(
        &mut self,
        width: u16,
        height: u16,
        name: String,
        events: &mut Vec<RfbEvent>,
    ) {
        self.width = width;
        self.height = height;
        self.server_name = name.clone();
        {
            let mut frame = self.lock_frame();
            *frame = FrameBuffer::new(width, height);
        }
        let pixel_format = set_pixel_format();
        let encodings = set_encodings();
        let mut handshake = Vec::with_capacity(pixel_format.len() + encodings.len());
        handshake.extend_from_slice(&pixel_format);
        handshake.extend_from_slice(&encodings);
        self.push_outgoing(&handshake);
        self.state = RfbState::Normal;
        if self.config.requests_enabled {
            self.send_request(false);
        }
        events.push(RfbEvent::Ready {
            width,
            height,
            name,
        });
    }

    fn reset_update(&mut self) {
        self.rects_remaining = 0;
        self.pending_damage = DamageRegion::empty();
        self.update_had_raw = false;
        self.update_full = false;
    }

    fn complete_update(&mut self, events: &mut Vec<RfbEvent>) {
        self.awaiting_update = false;
        if self.update_had_raw || self.update_full {
            if self.update_had_raw {
                self.frame_seq = self.frame_seq.saturating_add(1);
            }
            let region = std::mem::take(&mut self.pending_damage);
            events.push(RfbEvent::Damage {
                region,
                full: self.update_full,
                frame_seq: self.frame_seq,
            });
        }
        self.reset_update();
        self.maybe_send_next();
    }

    fn finish_rect(&mut self, events: &mut Vec<RfbEvent>) -> Parser {
        self.rects_remaining = self.rects_remaining.saturating_sub(1);
        if self.rects_remaining == 0 {
            self.complete_update(events);
            Parser::MessageType
        } else {
            Parser::RectHeader {
                buf: [0; 12],
                filled: 0,
            }
        }
    }

    fn send_request(&mut self, incremental: bool) {
        let mut request = [0u8; 10];
        request[0] = 3;
        request[1] = u8::from(incremental);
        request[6..8].copy_from_slice(&self.width.to_be_bytes());
        request[8..10].copy_from_slice(&self.height.to_be_bytes());
        self.push_outgoing(&request);
        self.awaiting_update = true;
        if !incremental {
            self.pending_full = false;
        }
    }

    fn maybe_send_next(&mut self) {
        if self.state == RfbState::Normal && self.config.requests_enabled && !self.awaiting_update {
            let incremental = !self.pending_full;
            self.send_request(incremental);
        }
    }
}

impl fmt::Debug for RfbClient {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RfbClient")
            .field("state", &self.state)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("server_name", &self.server_name)
            .field("frame_seq", &self.frame_seq)
            .field("awaiting_update", &self.awaiting_update)
            .field("pending_full", &self.pending_full)
            .field("requests_enabled", &self.config.requests_enabled)
            .field("multi_screen", &self.multi_screen)
            .field("screens", &self.screens)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod cursor_tests;
#[cfg(test)]
mod protocol_tests;
#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;
