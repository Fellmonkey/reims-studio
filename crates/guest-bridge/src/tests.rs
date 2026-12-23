//! Guest-bridge integration tests, split by area into `fixture`,
//! `http_units`, `clipboard`, `longpoll` and `dav`; the neighboring
//! `clipboard_limits_tests` / `clipboard_method_tests` /
//! `host_drop_tests` modules keep importing the fixture helpers
//! from here.

mod clipboard;
mod dav;
mod fixture;
mod http_units;
mod limits;
mod longpoll;
mod slot_arbitration;
mod tools;

pub(crate) use fixture::{
    Fixture, fixture, fixture_with_policy, http_request, request, response_body,
};
