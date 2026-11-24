//! The pure shared vocabulary of the `ride-std` modules: wire DTOs
//! ([`types`]), the envelope a cross-module channel carries ([`channel`]),
//! and the task queue every module's pump drains ([`rt`]).
//!
//! Nothing here touches `loro` — collaborative state stays inside the module
//! that owns it — and nothing here abstracts a clock: a wasm module reads
//! `wasi:clocks` through its own generated bindings, a few glued lines each,
//! so time never crosses this crate.
//!
//! This crate is an ordinary `rlib`, built for the host and for every wasm
//! target a split module compiles to. It is the dependency a future
//! `ride-std-*` wasm crate shares with its siblings and with `ride-kernel`,
//! which is why its types are plain `serde` data and nothing else.

pub mod bus_error;
pub mod channel;
pub mod channels;
pub mod config;
pub mod docs;
pub mod engine;
pub mod error;
pub mod frame;
pub mod fsmap;
pub mod identity;
pub mod media;
pub mod paths;
pub mod persona;
pub mod rt;
pub mod status;
pub mod tools;
pub mod types;
pub mod wire;
