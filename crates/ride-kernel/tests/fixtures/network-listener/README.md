# network-listener

A real WASIp3 listener for `ride:kernel/ride-network-guest@0.1.0`, used by
`ride-kernel`'s network tests to drive the cross-store `borrow<context>` path
for real instead of through a Rust stand-in.

The tests **build this crate themselves**. The first run of
`cargo test -p ride-kernel` that needs it compiles it for `wasm32-wasip3` and
keeps the artifact under `target/`, which is git-ignored; later runs reuse it
until `src/lib.rs`, `wit/kernel.wit`, or `Cargo.toml` is newer than the
artifact. If the `wasm32-wasip3` target is not installed, or the build fails,
the two tests that need it print the reason and skip rather than fail.

This crate is deliberately its own workspace: it is not a member of the root
workspace, so its `wit-bindgen` dependency never enters the kernel's
dependency graph.

To rebuild by hand:

```sh
cd crates/ride-kernel/tests/fixtures/network-listener
cargo build --release --target wasm32-wasip3
```

`wit/kernel.wit` here mirrors `crates/ride-kernel/wit/kernel.wit` interface
for interface; the one deliberate divergence is the world: this fixture
exports no `ride-module-guest`, because it is the hookless guest the
lifecycle tests use to pin backward compatibility. The staleness check
compares modification times, so a hand copy of the file is picked up on the
next test run.
