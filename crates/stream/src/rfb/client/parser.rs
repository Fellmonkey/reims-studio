//! RFB 3.8 parser state machine for [`super::RfbClient`].

use crate::rfb::des::vnc_response;
use crate::rfb::proto::{
    HARD_MAX_SECURITY_REASON, MAX_COLOURMAP_ENTRIES, MAX_EXT_PAYLOAD, MAX_EXT_SCREENS,
    VERSION_REPLY, decode_alpha_cursor, decode_rich_cursor, validate_banner,
};
use crate::types::Rect;

use super::{RfbClient, RfbError, RfbEvent, RfbState, ScreenLayout};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FailureKind {
    Security,
    Auth,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CursorKind {
    Rich,
    Alpha,
}

pub(super) enum Parser {
    Banner {
        buf: [u8; 12],
        filled: usize,
    },
    SecurityCount,
    SecurityTypes {
        buf: Vec<u8>,
        count: usize,
    },
    VncChallenge {
        buf: [u8; 16],
        filled: usize,
    },
    SecurityResult {
        buf: [u8; 4],
        filled: usize,
    },
    FailureLen {
        kind: FailureKind,
        buf: [u8; 4],
        filled: usize,
    },
    FailureReason {
        kind: FailureKind,
        remaining: usize,
        buf: Vec<u8>,
    },
    ServerInitHeader {
        buf: [u8; 24],
        filled: usize,
    },
    ServerName {
        width: u16,
        height: u16,
        remaining: usize,
        buf: Vec<u8>,
    },
    MessageType,
    FbUpdateHeader {
        buf: [u8; 3],
        filled: usize,
    },
    RectHeader {
        buf: [u8; 12],
        filled: usize,
    },
    RawRect {
        x: u16,
        y: u16,
        w: u16,
        h: u16,
        rows_done: u16,
        row_pos: usize,
    },
    ExtScreenCount {
        width: u16,
        height: u16,
        status: u16,
    },
    ExtPayload {
        width: u16,
        height: u16,
        status: u16,
        nscreens: u8,
        buf: [u8; MAX_EXT_PAYLOAD],
        have: usize,
        need: usize,
    },
    CursorInner {
        width: u16,
        height: u16,
        hotspot_x: u16,
        hotspot_y: u16,
        buf: [u8; 4],
        filled: usize,
    },
    CursorPayload {
        kind: CursorKind,
        width: u16,
        height: u16,
        hotspot_x: u16,
        hotspot_y: u16,
        remaining: usize,
        buf: Vec<u8>,
    },
    ColourMapHeader {
        buf: [u8; 5],
        filled: usize,
    },
    CutTextHeader {
        buf: [u8; 7],
        filled: usize,
    },
    CutTextData {
        remaining: usize,
        buf: Vec<u8>,
    },
    Skip {
        remaining: u64,
    },
    Failed,
}

impl RfbClient {
    pub(super) fn drive(
        &mut self,
        parser: Parser,
        input: &[u8],
        events: &mut Vec<RfbEvent>,
    ) -> Result<(usize, Parser), RfbError> {
        match parser {
            Parser::Banner {
                mut buf,
                mut filled,
            } => {
                let take = fill_fixed(input, &mut buf, &mut filled);
                if filled < buf.len() {
                    return Ok((take, Parser::Banner { buf, filled }));
                }
                if !validate_banner(&buf) {
                    return Err(RfbError::UnsupportedVersion(buf));
                }
                self.push_outgoing(VERSION_REPLY);
                self.state = RfbState::AwaitSecurityTypes;
                Ok((take, Parser::SecurityCount))
            }
            Parser::SecurityCount => {
                let count = input[0];
                if count == 0 {
                    Ok((
                        1,
                        Parser::FailureLen {
                            kind: FailureKind::Security,
                            buf: [0; 4],
                            filled: 0,
                        },
                    ))
                } else {
                    let capacity = usize::from(count);
                    Ok((
                        1,
                        Parser::SecurityTypes {
                            buf: Vec::with_capacity(capacity),
                            count: capacity,
                        },
                    ))
                }
            }
            Parser::SecurityTypes { mut buf, count } => {
                let need = count.saturating_sub(buf.len());
                let take = need.min(input.len());
                buf.extend_from_slice(&input[..take]);
                if buf.len() < count {
                    return Ok((take, Parser::SecurityTypes { buf, count }));
                }
                let list = buf;
                let has_none = list.contains(&1);
                let has_vnc = list.contains(&2);
                if self.config.password.is_some() {
                    if has_vnc {
                        self.push_outgoing(&[2]);
                        self.state = RfbState::AwaitVncChallenge;
                        Ok((
                            take,
                            Parser::VncChallenge {
                                buf: [0; 16],
                                filled: 0,
                            },
                        ))
                    } else if has_none {
                        Err(RfbError::AuthUnavailable)
                    } else {
                        Err(RfbError::UnsupportedSecurityTypes(list))
                    }
                } else if has_none {
                    self.push_outgoing(&[1]);
                    self.state = RfbState::AwaitSecurityResult;
                    Ok((
                        take,
                        Parser::SecurityResult {
                            buf: [0; 4],
                            filled: 0,
                        },
                    ))
                } else if has_vnc {
                    Err(RfbError::PasswordRequired)
                } else {
                    Err(RfbError::UnsupportedSecurityTypes(list))
                }
            }
            Parser::VncChallenge {
                mut buf,
                mut filled,
            } => {
                let take = fill_fixed(input, &mut buf, &mut filled);
                if filled < buf.len() {
                    return Ok((take, Parser::VncChallenge { buf, filled }));
                }
                let Some(password) = self.config.password.as_deref() else {
                    return Err(RfbError::PasswordRequired);
                };
                let response = vnc_response(password, &buf);
                self.push_outgoing(&response);
                self.state = RfbState::AwaitSecurityResult;
                Ok((
                    take,
                    Parser::SecurityResult {
                        buf: [0; 4],
                        filled: 0,
                    },
                ))
            }
            Parser::SecurityResult {
                mut buf,
                mut filled,
            } => {
                let take = fill_fixed(input, &mut buf, &mut filled);
                if filled < buf.len() {
                    return Ok((take, Parser::SecurityResult { buf, filled }));
                }
                if u32::from_be_bytes(buf) == 0 {
                    let shared = u8::from(self.config.shared);
                    self.push_outgoing(&[shared]);
                    self.state = RfbState::AwaitServerInit;
                    Ok((
                        take,
                        Parser::ServerInitHeader {
                            buf: [0; 24],
                            filled: 0,
                        },
                    ))
                } else {
                    Ok((
                        take,
                        Parser::FailureLen {
                            kind: FailureKind::Auth,
                            buf: [0; 4],
                            filled: 0,
                        },
                    ))
                }
            }
            Parser::FailureLen {
                kind,
                mut buf,
                mut filled,
            } => {
                let take = fill_fixed(input, &mut buf, &mut filled);
                if filled < buf.len() {
                    return Ok((take, Parser::FailureLen { kind, buf, filled }));
                }
                let len = u32::from_be_bytes(buf);
                if len > HARD_MAX_SECURITY_REASON {
                    return Err(RfbError::Limit("security failure reason"));
                }
                let length =
                    usize::try_from(len).map_err(|_| RfbError::Limit("security failure reason"))?;
                if length == 0 {
                    return Err(failure_error(kind, String::new()));
                }
                Ok((
                    take,
                    Parser::FailureReason {
                        kind,
                        remaining: length,
                        buf: Vec::with_capacity(length),
                    },
                ))
            }
            Parser::FailureReason {
                kind,
                mut remaining,
                mut buf,
            } => {
                let take = remaining.min(input.len());
                buf.extend_from_slice(&input[..take]);
                remaining -= take;
                if remaining > 0 {
                    return Ok((
                        take,
                        Parser::FailureReason {
                            kind,
                            remaining,
                            buf,
                        },
                    ));
                }
                let text = String::from_utf8_lossy(&buf).into_owned();
                Err(failure_error(kind, text))
            }
            Parser::ServerInitHeader {
                mut buf,
                mut filled,
            } => {
                let take = fill_fixed(input, &mut buf, &mut filled);
                if filled < buf.len() {
                    return Ok((take, Parser::ServerInitHeader { buf, filled }));
                }
                let width = u16::from_be_bytes([buf[0], buf[1]]);
                let height = u16::from_be_bytes([buf[2], buf[3]]);
                let name_len = u32::from_be_bytes([buf[20], buf[21], buf[22], buf[23]]);
                let name_bytes =
                    usize::try_from(name_len).map_err(|_| RfbError::ServerNameTooLong(name_len))?;
                if name_bytes > self.server_name_limit() {
                    return Err(RfbError::ServerNameTooLong(name_len));
                }
                self.validate_framebuffer(width, height)?;
                if name_bytes == 0 {
                    self.finish_server_init(width, height, String::new(), events);
                    Ok((take, Parser::MessageType))
                } else {
                    Ok((
                        take,
                        Parser::ServerName {
                            width,
                            height,
                            remaining: name_bytes,
                            buf: Vec::with_capacity(name_bytes),
                        },
                    ))
                }
            }
            Parser::ServerName {
                width,
                height,
                mut remaining,
                mut buf,
            } => {
                let take = remaining.min(input.len());
                buf.extend_from_slice(&input[..take]);
                remaining -= take;
                if remaining > 0 {
                    return Ok((
                        take,
                        Parser::ServerName {
                            width,
                            height,
                            remaining,
                            buf,
                        },
                    ));
                }
                let name = String::from_utf8_lossy(&buf).into_owned();
                self.finish_server_init(width, height, name, events);
                Ok((take, Parser::MessageType))
            }
            Parser::MessageType => {
                let message_type = input[0];
                let next = match message_type {
                    0 => Parser::FbUpdateHeader {
                        buf: [0; 3],
                        filled: 0,
                    },
                    1 => Parser::ColourMapHeader {
                        buf: [0; 5],
                        filled: 0,
                    },
                    2 => {
                        events.push(RfbEvent::Bell);
                        Parser::MessageType
                    }
                    3 => Parser::CutTextHeader {
                        buf: [0; 7],
                        filled: 0,
                    },
                    other => return Err(RfbError::UnsupportedServerMessage(other)),
                };
                Ok((1, next))
            }
            Parser::FbUpdateHeader {
                mut buf,
                mut filled,
            } => {
                let take = fill_fixed(input, &mut buf, &mut filled);
                if filled < buf.len() {
                    return Ok((take, Parser::FbUpdateHeader { buf, filled }));
                }
                let nrects = u16::from_be_bytes([buf[1], buf[2]]);
                if nrects > self.rects_limit() {
                    return Err(RfbError::TooManyRects(nrects));
                }
                self.reset_update();
                if nrects == 0 {
                    self.complete_update(events);
                    Ok((take, Parser::MessageType))
                } else {
                    self.rects_remaining = nrects;
                    Ok((
                        take,
                        Parser::RectHeader {
                            buf: [0; 12],
                            filled: 0,
                        },
                    ))
                }
            }
            Parser::RectHeader {
                mut buf,
                mut filled,
            } => {
                let take = fill_fixed(input, &mut buf, &mut filled);
                if filled < buf.len() {
                    return Ok((take, Parser::RectHeader { buf, filled }));
                }
                let x = u16::from_be_bytes([buf[0], buf[1]]);
                let y = u16::from_be_bytes([buf[2], buf[3]]);
                let w = u16::from_be_bytes([buf[4], buf[5]]);
                let h = u16::from_be_bytes([buf[6], buf[7]]);
                let encoding = i32::from_be_bytes([buf[8], buf[9], buf[10], buf[11]]);
                let next = match encoding {
                    0 => {
                        let valid = w > 0
                            && h > 0
                            && u32::from(x) + u32::from(w) <= u32::from(self.width)
                            && u32::from(y) + u32::from(h) <= u32::from(self.height);
                        if !valid {
                            return Err(RfbError::InvalidRect { x, y, w, h });
                        }
                        Parser::RawRect {
                            x,
                            y,
                            w,
                            h,
                            rows_done: 0,
                            row_pos: 0,
                        }
                    }
                    -223 => {
                        self.validate_new_size(x, y, w, h)?;
                        self.apply_resize(w, h);
                        self.finish_rect(events)
                    }
                    -308 => {
                        self.validate_new_size(x, y, w, h)?;
                        Parser::ExtScreenCount {
                            width: w,
                            height: h,
                            status: y,
                        }
                    }
                    -239 => {
                        self.validate_cursor(x, y, w, h)?;
                        let expected = usize::from(w) * usize::from(h) * 4
                            + usize::from(w.div_ceil(8)) * usize::from(h);
                        Parser::CursorPayload {
                            kind: CursorKind::Rich,
                            width: w,
                            height: h,
                            hotspot_x: x,
                            hotspot_y: y,
                            remaining: expected,
                            buf: Vec::with_capacity(expected),
                        }
                    }
                    -314 => {
                        self.validate_cursor(x, y, w, h)?;
                        Parser::CursorInner {
                            width: w,
                            height: h,
                            hotspot_x: x,
                            hotspot_y: y,
                            buf: [0; 4],
                            filled: 0,
                        }
                    }
                    other => return Err(RfbError::UnsupportedEncoding(other)),
                };
                Ok((take, next))
            }
            Parser::RawRect {
                x,
                y,
                w,
                h,
                mut rows_done,
                mut row_pos,
            } => {
                let row_bytes = usize::from(w) * 4;
                let mut consumed = 0usize;
                {
                    let mut frame = self.lock_frame();
                    while consumed < input.len() && rows_done < h {
                        let remaining_row = row_bytes - row_pos;
                        let take = remaining_row.min(input.len() - consumed);
                        let dst_row = y + rows_done;
                        let row_offset = frame
                            .row_offset(x, dst_row)
                            .ok_or(RfbError::Limit("framebuffer row out of bounds"))?;
                        let offset = row_offset
                            .checked_add(row_pos)
                            .ok_or(RfbError::Limit("framebuffer offset overflow"))?;
                        let end = offset
                            .checked_add(take)
                            .ok_or(RfbError::Limit("framebuffer offset overflow"))?;
                        let target = frame
                            .pixels_mut()
                            .get_mut(offset..end)
                            .ok_or(RfbError::Limit("framebuffer write out of bounds"))?;
                        target.copy_from_slice(&input[consumed..consumed + take]);
                        consumed += take;
                        row_pos += take;
                        if row_pos == row_bytes {
                            row_pos = 0;
                            rows_done += 1;
                        }
                    }
                }
                if rows_done < h {
                    return Ok((
                        consumed,
                        Parser::RawRect {
                            x,
                            y,
                            w,
                            h,
                            rows_done,
                            row_pos,
                        },
                    ));
                }
                self.pending_damage.add(Rect::new(
                    i32::from(x),
                    i32::from(y),
                    i32::from(w),
                    i32::from(h),
                ));
                self.update_had_raw = true;
                let next = self.finish_rect(events);
                Ok((consumed, next))
            }
            Parser::ExtScreenCount {
                width,
                height,
                status,
            } => {
                let nscreens = input[0];
                if nscreens == 0 {
                    return Err(RfbError::BadScreenLayout("zero_screens"));
                }
                if nscreens > MAX_EXT_SCREENS {
                    return Err(RfbError::BadScreenLayout("too_many_screens"));
                }
                let need = 3 + usize::from(nscreens) * 16;
                Ok((
                    1,
                    Parser::ExtPayload {
                        width,
                        height,
                        status,
                        nscreens,
                        buf: [0; MAX_EXT_PAYLOAD],
                        have: 0,
                        need,
                    },
                ))
            }
            Parser::ExtPayload {
                width,
                height,
                status,
                nscreens,
                mut buf,
                mut have,
                need,
            } => {
                let take = (need - have).min(input.len());
                buf[have..have + take].copy_from_slice(&input[..take]);
                have += take;
                if have < need {
                    return Ok((
                        take,
                        Parser::ExtPayload {
                            width,
                            height,
                            status,
                            nscreens,
                            buf,
                            have,
                            need,
                        },
                    ));
                }
                let screens = parse_ext_screens(&buf, nscreens, width, height)?;
                if status == 0 {
                    self.screens = screens;
                    self.multi_screen = nscreens > 1;
                    self.apply_resize(width, height);
                }
                let next = self.finish_rect(events);
                Ok((take, next))
            }
            Parser::CursorInner {
                width,
                height,
                hotspot_x,
                hotspot_y,
                mut buf,
                mut filled,
            } => {
                let take = fill_fixed(input, &mut buf, &mut filled);
                if filled < buf.len() {
                    return Ok((
                        take,
                        Parser::CursorInner {
                            width,
                            height,
                            hotspot_x,
                            hotspot_y,
                            buf,
                            filled,
                        },
                    ));
                }
                if i32::from_be_bytes(buf) != 0 {
                    return Err(RfbError::InvalidCursor("alpha inner encoding"));
                }
                let expected = usize::from(width) * usize::from(height) * 4;
                Ok((
                    take,
                    Parser::CursorPayload {
                        kind: CursorKind::Alpha,
                        width,
                        height,
                        hotspot_x,
                        hotspot_y,
                        remaining: expected,
                        buf: Vec::with_capacity(expected),
                    },
                ))
            }
            Parser::CursorPayload {
                kind,
                width,
                height,
                hotspot_x,
                hotspot_y,
                mut remaining,
                mut buf,
            } => {
                let take = remaining.min(input.len());
                buf.extend_from_slice(&input[..take]);
                remaining -= take;
                if remaining > 0 {
                    return Ok((
                        take,
                        Parser::CursorPayload {
                            kind,
                            width,
                            height,
                            hotspot_x,
                            hotspot_y,
                            remaining,
                            buf,
                        },
                    ));
                }
                let image = match kind {
                    CursorKind::Rich => {
                        decode_rich_cursor(width, height, hotspot_x, hotspot_y, &buf)
                    }
                    CursorKind::Alpha => {
                        decode_alpha_cursor(width, height, hotspot_x, hotspot_y, &buf)
                    }
                };
                self.cursor = Some(image.clone());
                events.push(RfbEvent::Cursor(image));
                let next = self.finish_rect(events);
                Ok((take, next))
            }
            Parser::ColourMapHeader {
                mut buf,
                mut filled,
            } => {
                let take = fill_fixed(input, &mut buf, &mut filled);
                if filled < buf.len() {
                    return Ok((take, Parser::ColourMapHeader { buf, filled }));
                }
                let count = u16::from_be_bytes([buf[3], buf[4]]);
                if count > MAX_COLOURMAP_ENTRIES {
                    return Err(RfbError::Limit("colourmap entries"));
                }
                let bytes = usize::from(count) * 6;
                if bytes == 0 {
                    Ok((take, Parser::MessageType))
                } else {
                    let remaining = u64::try_from(bytes).unwrap_or(u64::MAX);
                    Ok((take, Parser::Skip { remaining }))
                }
            }
            Parser::CutTextHeader {
                mut buf,
                mut filled,
            } => {
                let take = fill_fixed(input, &mut buf, &mut filled);
                if filled < buf.len() {
                    return Ok((take, Parser::CutTextHeader { buf, filled }));
                }
                let len = u32::from_be_bytes([buf[3], buf[4], buf[5], buf[6]]);
                let limit = self.cut_text_limit();
                let limit_u64 = u64::try_from(limit).unwrap_or(u64::MAX);
                if u64::from(len) > limit_u64 {
                    return Ok((
                        take,
                        Parser::Skip {
                            remaining: u64::from(len),
                        },
                    ));
                }
                let length =
                    usize::try_from(len).map_err(|_| RfbError::Limit("cut text length"))?;
                if length == 0 {
                    events.push(RfbEvent::CutText(String::new()));
                    Ok((take, Parser::MessageType))
                } else {
                    Ok((
                        take,
                        Parser::CutTextData {
                            remaining: length,
                            buf: Vec::with_capacity(length),
                        },
                    ))
                }
            }
            Parser::CutTextData {
                mut remaining,
                mut buf,
            } => {
                let take = remaining.min(input.len());
                buf.extend_from_slice(&input[..take]);
                remaining -= take;
                if remaining > 0 {
                    return Ok((take, Parser::CutTextData { remaining, buf }));
                }
                let text: String = buf.iter().map(|&byte| char::from(byte)).collect();
                events.push(RfbEvent::CutText(text));
                Ok((take, Parser::MessageType))
            }
            Parser::Skip { remaining } => {
                let remaining_usize = usize::try_from(remaining).unwrap_or(usize::MAX);
                let take = remaining_usize.min(input.len());
                let take_u64 = u64::try_from(take).unwrap_or(remaining);
                if take_u64 >= remaining {
                    Ok((take, Parser::MessageType))
                } else {
                    Ok((
                        take,
                        Parser::Skip {
                            remaining: remaining - take_u64,
                        },
                    ))
                }
            }
            Parser::Failed => Err(RfbError::Limit("client failed")),
        }
    }
}

fn fill_fixed<const N: usize>(input: &[u8], buf: &mut [u8; N], filled: &mut usize) -> usize {
    let need = N.saturating_sub(*filled);
    let take = need.min(input.len());
    if take > 0 {
        let start = *filled;
        buf[start..start + take].copy_from_slice(&input[..take]);
        *filled += take;
    }
    take
}

fn failure_error(kind: FailureKind, text: String) -> RfbError {
    match kind {
        FailureKind::Security => RfbError::SecurityFailure(text),
        FailureKind::Auth => RfbError::AuthFailed(Some(text)),
    }
}

fn parse_ext_screens(
    buf: &[u8; MAX_EXT_PAYLOAD],
    nscreens: u8,
    width: u16,
    height: u16,
) -> Result<Vec<ScreenLayout>, RfbError> {
    let count = usize::from(nscreens);
    let mut screens = Vec::with_capacity(count);
    for index in 0..count {
        let base = 3 + index * 16;
        let Some(chunk) = buf.get(base..base + 16) else {
            return Err(RfbError::BadScreenLayout("screen_payload"));
        };
        let id = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        let x = u16::from_be_bytes([chunk[4], chunk[5]]);
        let y = u16::from_be_bytes([chunk[6], chunk[7]]);
        let w = u16::from_be_bytes([chunk[8], chunk[9]]);
        let h = u16::from_be_bytes([chunk[10], chunk[11]]);
        let flags = u32::from_be_bytes([chunk[12], chunk[13], chunk[14], chunk[15]]);
        if w == 0
            || h == 0
            || u32::from(x) + u32::from(w) > u32::from(width)
            || u32::from(y) + u32::from(h) > u32::from(height)
        {
            return Err(RfbError::BadScreenLayout("screen_bounds"));
        }
        if screens.iter().any(|screen: &ScreenLayout| screen.id == id) {
            return Err(RfbError::BadScreenLayout("duplicate_screen_id"));
        }
        screens.push(ScreenLayout {
            id,
            x,
            y,
            w,
            h,
            flags,
        });
    }
    Ok(screens)
}
