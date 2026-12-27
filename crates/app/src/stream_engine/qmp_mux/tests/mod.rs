//! Tests for the prioritized QMP multiplexer: a scripted in-process fake
//! QMP server over the platform's Unix-domain socket (std on Unix,
//! `uds_windows` on Windows) drives the actor through ordering, eviction,
//! timeout, reconnect and shutdown scenarios.

mod harness;
mod legacy;
mod priority;
mod resilience;
