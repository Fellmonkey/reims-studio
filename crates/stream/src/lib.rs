//! Sans-I/O stream logic for Reims Studio host application windows.
//!
//! The crate is platform-neutral: it holds RFB framing, damage regions,
//! window layout and occlusion, blit planning, input batching and the pure
//! stream session state machine. OS surfaces, sockets and timers live in the
//! platform and app crates.
