//! The glue every ride-std wasm module needs but must not own twice: channel
//! envelopes, the native task pump, protocol frames and the Tracing/identity
//! helpers. Business and protocol data live in the shared `protocol.wit` and
//! in `ride-std-conversation`; nothing here is a DTO.

pub mod bus_error;
pub mod channels;
pub mod frame;
pub mod fsmap;
pub mod identity;
pub mod rt;
