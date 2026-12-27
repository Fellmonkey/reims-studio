//! Outbound XDND version 5 drag source.
//!
//! Runs on its own X11 connection and thread: it owns `XdndSelection`, serves
//! the staged files as a `text/uri-list`, tracks the window under the pointer,
//! speaks `XdndEnter`/`XdndPosition`/`XdndLeave`/`XdndDrop` to the target and
//! reports `XdndStatus`/`XdndFinished` back as [`DragOutStatus`].

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc::Sender};
use std::time::{Duration, Instant};

use x11rb::connection::Connection as _;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    AtomEnum, CLIENT_MESSAGE_EVENT, ClientMessageData, ClientMessageEvent, ConnectionExt as _,
    CreateWindowAux, EventMask, GrabMode, GrabStatus, KeyButMask, PropMode, SELECTION_NOTIFY_EVENT,
    SelectionNotifyEvent, SelectionRequestEvent, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use reims_stream::input::HostKey;

use super::atoms::DragAtoms;
use super::pure::{
    XDND_VERSION, keycode_keysym, keysym_to_host_key, pack_xy, parse_xdnd_finished,
    parse_xdnd_status,
};
use crate::present::{DragOutStatus, PresentEvent, PresentFault};

/// How long to wait for `XdndStatus` after the button is released.
const RELEASE_STATUS_WAIT: Duration = Duration::from_millis(500);
/// How long to wait for `XdndFinished` after sending `XdndDrop`.
const FINISHED_WAIT: Duration = Duration::from_secs(5);
/// Upper bound for one drag-out session.
const DRAG_TIMEOUT: Duration = Duration::from_secs(120);
/// Pointer poll interval.
const POLL_INTERVAL: Duration = Duration::from_millis(10);

struct SourceSession {
    conn: RustConnection,
    root: u32,
    owner: u32,
    atoms: DragAtoms,
    payload: Vec<u8>,
    timestamp: u32,
    escape_keycode: Option<u8>,
    keyboard_grabbed: bool,
}

impl Drop for SourceSession {
    fn drop(&mut self) {
        if self.keyboard_grabbed {
            let _ = self.conn.ungrab_keyboard(0_u32);
        }
        let _ = self.conn.destroy_window(self.owner);
        let _ = self.conn.flush();
    }
}

impl SourceSession {
    fn send_message(&self, destination: u32, type_: u32, data: [u32; 5]) {
        if destination == 0 {
            return;
        }
        let event = ClientMessageEvent {
            response_type: CLIENT_MESSAGE_EVENT,
            format: 32,
            sequence: 0,
            window: destination,
            type_,
            data: ClientMessageData::from(data),
        };
        let _ = self
            .conn
            .send_event(false, destination, EventMask::NO_EVENT, event);
    }

    fn send_leave(&self, target: Option<u32>) {
        if let Some(target) = target {
            self.send_message(target, self.atoms.xdnd_leave, [self.owner, 0, 0, 0, 0]);
        }
    }

    fn send_enter(&self, target: u32, version: u8) {
        let flags = u32::from(version) << 24;
        self.send_message(
            target,
            self.atoms.xdnd_enter,
            [self.owner, flags, self.atoms.text_uri_list, 0, 0],
        );
    }

    fn send_position(&self, target: u32, x: i16, y: i16) {
        self.send_message(
            target,
            self.atoms.xdnd_position,
            [
                self.owner,
                0,
                pack_xy(x, y),
                self.timestamp,
                self.atoms.xdnd_action_copy,
            ],
        );
    }

    fn send_drop(&self, target: u32) {
        self.send_message(
            target,
            self.atoms.xdnd_drop,
            [self.owner, 0, self.timestamp, 0, 0],
        );
    }

    fn query_pointer(&self, window: u32) -> Option<x11rb::protocol::xproto::QueryPointerReply> {
        self.conn.query_pointer(window).ok()?.reply().ok()
    }

    fn find_aware(&self, window: u32) -> Option<u8> {
        if window == 0 {
            return None;
        }
        let reply = self
            .conn
            .get_property(false, window, self.atoms.xdnd_aware, AtomEnum::ATOM, 0, 1)
            .ok()?
            .reply()
            .ok()?;
        if reply.format != 32 || reply.type_ != u32::from(AtomEnum::ATOM) {
            return None;
        }
        let first = reply.value.get(0..4)?;
        let version = u32::from_ne_bytes([first[0], first[1], first[2], first[3]]);
        if version < 3 {
            return None;
        }
        Some(
            u8::try_from(version)
                .unwrap_or(XDND_VERSION)
                .min(XDND_VERSION),
        )
    }

    fn find_target(&self, top_level: u32) -> Option<(u32, u8)> {
        let mut current = top_level;
        for _ in 0..32 {
            if current == 0 {
                return None;
            }
            if let Some(version) = self.find_aware(current) {
                return Some((current, version));
            }
            let pointer = self.query_pointer(current)?;
            if !pointer.same_screen || pointer.child == 0 || pointer.child == current {
                return None;
            }
            current = pointer.child;
        }
        None
    }

    fn serve_selection(&self, event: &SelectionRequestEvent) {
        if event.selection != self.atoms.xdnd_selection || event.requestor == 0 {
            return;
        }
        let property = if event.property == 0 {
            event.target
        } else {
            event.property
        };
        let served = if event.target == self.atoms.text_uri_list {
            self.conn
                .change_property8(
                    PropMode::REPLACE,
                    event.requestor,
                    property,
                    event.target,
                    &self.payload,
                )
                .is_ok()
        } else if event.target == self.atoms.targets {
            self.conn
                .change_property32(
                    PropMode::REPLACE,
                    event.requestor,
                    property,
                    AtomEnum::ATOM,
                    &[
                        self.atoms.targets,
                        self.atoms.text_uri_list,
                        self.atoms.timestamp,
                    ],
                )
                .is_ok()
        } else if event.target == self.atoms.timestamp {
            self.conn
                .change_property32(
                    PropMode::REPLACE,
                    event.requestor,
                    property,
                    AtomEnum::INTEGER,
                    &[self.timestamp],
                )
                .is_ok()
        } else {
            false
        };
        let notify = SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: event.time,
            requestor: event.requestor,
            selection: event.selection,
            target: event.target,
            property: if served { property } else { 0 },
        };
        let _ = self
            .conn
            .send_event(false, event.requestor, EventMask::NO_EVENT, notify);
    }

    fn acquire_timestamp(&mut self) -> u32 {
        let _ = self.conn.change_property8(
            PropMode::REPLACE,
            self.owner,
            AtomEnum::WM_NAME,
            AtomEnum::STRING,
            b"",
        );
        let _ = self.conn.flush();
        let deadline = Instant::now() + Duration::from_millis(200);
        while Instant::now() < deadline {
            match self.conn.poll_for_event() {
                Ok(Some(Event::PropertyNotify(event))) if event.window == self.owner => {
                    let _ = self
                        .conn
                        .delete_property(self.owner, u32::from(AtomEnum::WM_NAME));
                    if event.time != 0 {
                        return event.time;
                    }
                }
                Ok(Some(_)) => {}
                Ok(None) => std::thread::sleep(Duration::from_millis(5)),
                Err(_) => break,
            }
        }
        0
    }
}

fn escape_keycode(conn: &RustConnection) -> Option<u8> {
    let setup = conn.setup();
    let min_keycode = setup.min_keycode;
    let max_keycode = setup.max_keycode;
    if max_keycode < min_keycode {
        return None;
    }
    let count = if max_keycode == min_keycode {
        1
    } else {
        max_keycode - min_keycode + 1
    };
    let reply = conn
        .get_keyboard_mapping(min_keycode, count)
        .ok()?
        .reply()
        .ok()?;
    let per = usize::from(reply.keysyms_per_keycode);
    for keycode in min_keycode..=max_keycode {
        let sym = keycode_keysym(
            &reply.keysyms,
            per,
            min_keycode,
            keycode,
            false,
            false,
            false,
        );
        if keysym_to_host_key(sym) == Some(HostKey::Escape) {
            return Some(keycode);
        }
    }
    None
}

fn is_copy_action(action: u32, copy: u32) -> bool {
    action == copy || action == 0
}

fn run_source(payload: Vec<u8>) -> Result<DragOutStatus, String> {
    let (conn, screen_num) =
        RustConnection::connect(None).map_err(|error| format!("X11 connection failed: {error}"))?;
    let root = conn
        .setup()
        .roots
        .get(screen_num)
        .ok_or_else(|| String::from("X11 setup has no default screen"))?
        .root;
    let atoms = DragAtoms::intern(&conn)?;
    let owner = conn
        .generate_id()
        .map_err(|error| format!("X11 id allocation failed: {error}"))?;
    let aux = CreateWindowAux::new().event_mask(
        EventMask::PROPERTY_CHANGE | EventMask::STRUCTURE_NOTIFY | EventMask::KEY_PRESS,
    );
    conn.create_window(
        0,
        owner,
        root,
        0,
        0,
        1,
        1,
        0,
        WindowClass::COPY_FROM_PARENT,
        0,
        &aux,
    )
    .map_err(|error| format!("X11 helper window creation failed: {error}"))?
    .check()
    .map_err(|error| format!("X11 helper window creation failed: {error}"))?;
    let escape = escape_keycode(&conn);
    let mut session = SourceSession {
        conn,
        root,
        owner,
        atoms,
        payload,
        timestamp: 0,
        escape_keycode: escape,
        keyboard_grabbed: false,
    };
    session.timestamp = session.acquire_timestamp();
    session
        .conn
        .set_selection_owner(session.owner, session.atoms.xdnd_selection, 0_u32)
        .map_err(|error| format!("XdndSelection ownership failed: {error}"))?
        .check()
        .map_err(|error| format!("XdndSelection ownership failed: {error}"))?;
    let owner_check = session
        .conn
        .get_selection_owner(session.atoms.xdnd_selection)
        .map_err(|error| format!("XdndSelection query failed: {error}"))?
        .reply()
        .map_err(|error| format!("XdndSelection query failed: {error}"))?;
    if owner_check.owner != session.owner {
        return Err(String::from("could not acquire XdndSelection ownership"));
    }
    if let Ok(cookie) =
        session
            .conn
            .grab_keyboard(true, session.owner, 0_u32, GrabMode::ASYNC, GrabMode::ASYNC)
        && let Ok(reply) = cookie.reply()
        && reply.status == GrabStatus::SUCCESS
    {
        session.keyboard_grabbed = true;
        let _ = session.conn.flush();
    }
    let Some(first) = session.query_pointer(session.root) else {
        return Ok(DragOutStatus::Cancelled);
    };
    if !first.same_screen || !first.mask.contains(KeyButMask::BUTTON1) {
        return Ok(DragOutStatus::Unheld);
    }
    let started = Instant::now();
    let mut target: Option<u32> = None;
    let mut accepted = false;
    let mut status_received = false;
    let mut drop_sent: Option<Instant> = None;
    let mut release_wait: Option<Instant> = None;
    let mut last_sent: Option<(i16, i16)> = None;
    loop {
        loop {
            match session.conn.poll_for_event() {
                Ok(Some(Event::ClientMessage(event))) => {
                    if event.format != 32 {
                        continue;
                    }
                    let data = event.data.as_data32();
                    if event.type_ == session.atoms.xdnd_status {
                        let status = parse_xdnd_status(data);
                        if Some(status.target) == target {
                            status_received = true;
                            accepted = status.accept
                                && is_copy_action(status.action, session.atoms.xdnd_action_copy);
                        }
                    } else if event.type_ == session.atoms.xdnd_finished && drop_sent.is_some() {
                        let finished = parse_xdnd_finished(data);
                        if Some(finished.target) == target {
                            let dropped = finished.accepted
                                && finished.action == session.atoms.xdnd_action_copy;
                            return Ok(if dropped {
                                DragOutStatus::Dropped
                            } else {
                                DragOutStatus::Cancelled
                            });
                        }
                    }
                }
                Ok(Some(Event::SelectionRequest(event))) => session.serve_selection(&event),
                Ok(Some(Event::SelectionClear(event)))
                    if event.selection == session.atoms.xdnd_selection =>
                {
                    session.send_leave(target);
                    return Ok(DragOutStatus::Cancelled);
                }
                Ok(Some(Event::KeyPress(event)))
                    if session.escape_keycode == Some(event.detail) =>
                {
                    session.send_leave(target);
                    return Ok(DragOutStatus::Cancelled);
                }
                Ok(Some(Event::Error(_))) => {
                    if drop_sent.is_none() {
                        // A stale target window can disappear mid-drag; drop
                        // the target and look it up again on the next poll.
                        target = None;
                        accepted = false;
                        status_received = false;
                        last_sent = None;
                    }
                }
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(_) => {
                    session.send_leave(target);
                    return Ok(DragOutStatus::Cancelled);
                }
            }
        }
        let now = Instant::now();
        if now.duration_since(started) > DRAG_TIMEOUT {
            session.send_leave(target);
            return Ok(DragOutStatus::Cancelled);
        }
        if let Some(since) = drop_sent {
            if now.duration_since(since) > FINISHED_WAIT {
                return Ok(DragOutStatus::Cancelled);
            }
            std::thread::sleep(POLL_INTERVAL);
            continue;
        }
        if let Some(since) = release_wait {
            if let Some(target_window) = target
                && status_received
            {
                if accepted {
                    session.send_drop(target_window);
                    drop_sent = Some(now);
                    release_wait = None;
                    continue;
                }
                session.send_leave(target);
                return Ok(DragOutStatus::Cancelled);
            }
            if now.duration_since(since) > RELEASE_STATUS_WAIT {
                session.send_leave(target);
                return Ok(DragOutStatus::Cancelled);
            }
            std::thread::sleep(POLL_INTERVAL);
            continue;
        }
        let Some(pointer) = session
            .query_pointer(session.root)
            .filter(|reply| reply.same_screen)
        else {
            session.send_leave(target);
            return Ok(DragOutStatus::Cancelled);
        };
        if !pointer.mask.contains(KeyButMask::BUTTON1) {
            let Some(target_window) = target else {
                return Ok(DragOutStatus::Cancelled);
            };
            if status_received && accepted {
                session.send_drop(target_window);
                drop_sent = Some(now);
                continue;
            } else if !status_received {
                release_wait = Some(now);
                continue;
            } else {
                session.send_leave(target);
                return Ok(DragOutStatus::Cancelled);
            }
        }
        let found = session.find_target(pointer.child);
        let new_target = found.map(|(window, _)| window);
        let new_version = found.map_or(XDND_VERSION, |(_, version)| version);
        if new_target != target {
            session.send_leave(target);
            target = new_target;
            accepted = false;
            status_received = false;
            last_sent = None;
            if let Some(window) = target {
                session.send_enter(window, new_version);
            }
        }
        if let Some(window) = target {
            let position = (pointer.root_x, pointer.root_y);
            if last_sent != Some(position) {
                session.send_position(window, position.0, position.1);
                last_sent = Some(position);
            }
        }
        let _ = session.conn.flush();
        std::thread::sleep(POLL_INTERVAL);
    }
}

/// Starts the drag-out worker thread.
///
/// The caller has already set `running` to `true`; the worker resets it when
/// it finishes and emits [`PresentEvent::DragOutFinished`].
pub(super) fn spawn(
    request_id: u64,
    payload: Vec<u8>,
    events: Sender<PresentEvent>,
    running: Arc<AtomicBool>,
) -> Result<(), std::io::Error> {
    std::thread::Builder::new()
        .name(String::from("reims-x11-drag-out"))
        .spawn(move || {
            struct RunningGuard(Arc<AtomicBool>);
            impl Drop for RunningGuard {
                fn drop(&mut self) {
                    self.0.store(false, Ordering::SeqCst);
                }
            }
            let guard = RunningGuard(running);
            let outcome = match run_source(payload) {
                Ok(outcome) => outcome,
                Err(_) => {
                    let _ = events.send(PresentEvent::Fault(PresentFault::DragFailed));
                    DragOutStatus::Cancelled
                }
            };
            drop(guard);
            let _ = events.send(PresentEvent::DragOutFinished {
                request_id,
                outcome,
            });
        })?;
    Ok(())
}
