//! Guest-bridge integration tests, split by area into `fixture`,
//! `http_units`, `clipboard`, `longpoll` and `dav`; the neighboring
//! `clipboard_limits_tests` / `clipboard_method_tests` modules keep
//! importing the fixture helpers from here.

mod apps;
mod clipboard;
mod dav;
mod drag;
mod fixture;
mod folder_guard;
mod http_units;
mod limits;
mod longpoll;
mod menubar;
mod slot_arbitration;
mod tools;
mod windows;

pub(crate) use fixture::{fixture, fixture_with_policy, http_request, request, response_body};
