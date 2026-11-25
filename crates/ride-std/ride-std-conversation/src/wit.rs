//! The pure protocol types generated from `protocol.wit`.
//!
//! This world imports only type definitions — no functions, no resources — so
//! the expansion is plain Rust structs and enums with zero WASI imports. Other
//! ride-std modules point their own bindings' `with` clause at these types so
//! there is exactly one definition of every wire record.

wit_bindgen::generate!({
    path: ["../../ride-kernel/wit", "../wit/protocol.wit"],
    world: "ride:std-protocol/protocol-types@0.1.0",
    generate_all,
    generate_unused_types: true,
    additional_derives: [
        PartialEq,
        Eq,
        serde::Serialize,
        serde::Deserialize,
    ],
});
