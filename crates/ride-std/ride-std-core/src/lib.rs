//! The glue every ride-std wasm module needs but must not own twice: protocol
//! frames. Business and protocol data live in the shared `protocol.wit` and in
//! `ride-std-conversation`; nothing here is a DTO.

pub mod frame;
