//! Stream display-profile runtime (`StreamEngine`).
//!
//! The engine owns the per-VM runtime for the Stream profile: the
//! prioritized QMP multiplexer ([`qmp_mux`]), the session machine, the RFB
//! pump and the surface orchestration. This module starts with the QMP
//! multiplexer; the engine loop lands on top of it.

pub mod qmp_mux;
