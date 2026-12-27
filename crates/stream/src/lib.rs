//! Sans-I/O stream logic for Reims Studio host application windows.
//!
//! `reims-stream` is a platform-neutral leaf crate: it holds the pure data
//! types and deterministic computations behind the `Stream` display profile.
//! It performs no I/O and owns no sockets, threads, timers or OS handles;
//! time, randomness and OS events are passed in by the caller. RFB framing,
//! damage regions, window layout and occlusion, blit planning, input batching
//! and the stream session state machine all live here. OS surfaces and runtime
//! threads live in the platform and app crates.
//!
//! # Quick start
//!
//! ```
//! use reims_stream::damage::DamageRegion;
//! use reims_stream::types::Rect;
//!
//! let mut damage = DamageRegion::empty();
//! damage.add(Rect::new(10, 10, 100, 50));
//! assert!(damage.contains_point(50, 30));
//! let visible = damage.clipped(Rect::new(0, 0, 64, 64));
//! assert_eq!(visible.len(), 1);
//! ```

pub mod blit;
pub mod damage;
pub mod input;
pub mod keymap;
pub mod layout;
pub mod rfb;
pub mod session_sm;
pub mod types;
