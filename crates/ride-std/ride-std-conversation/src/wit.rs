//! The message vocabulary, generated from the provider's `provider.wit`.
//!
//! The `provider-types` world imports only type definitions — no functions, no
//! resources — so the expansion is plain Rust structs and enums with zero WASI
//! imports. The agent, workspace and client modules point their own bindings'
//! `with` clause at these types so there is exactly one definition of every
//! wire record on both sides of the Loro document.

wit_bindgen::generate!({
    path: "wit",
    world: "ride:std-conversation/conversation-types@0.1.0",
    generate_all,
    generate_unused_types: true,
    additional_derives: [
        PartialEq,
        Eq,
        serde::Serialize,
        serde::Deserialize,
    ],
});
