//! Stream display-profile runtime (`StreamEngine`).
//!
//! The engine owns the per-VM runtime for the Stream profile: the
//! prioritized QMP multiplexer ([`qmp_mux`]), the session machine, the RFB
//! pump and the surface orchestration ([`engine`]).

pub mod engine;
pub mod qmp_mux;
