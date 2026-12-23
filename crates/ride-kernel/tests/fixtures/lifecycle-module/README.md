# lifecycle-module

A real WASIp3 module implementing the optional `ride:kernel/ride-module-guest`
lifecycle hooks (`init` / `teardown`), used by `ride-kernel`'s
`tests/module_lifecycle.rs` to drive the module table's swap/unmount timing
for real.

The tests **build this crate themselves** (same contract as
`../network-listener`): the first run compiles it for `wasm32-wasip3` under
`target/`, later runs reuse the artifact until a source is newer. Unlike the
network-listener tests these do not skip on a missing toolchain — the
lifecycle is their whole subject.

Identity: each test writes `/bundle/identity` into a fresh sandbox, and the
guest reads it to know who it is. `init` fails when the identity is
`fail-init`. Hooks leave proof by writing a key and emitting a `proof` chain;
a native observer on that channel copies the bytes out. The `slow` channel
sleeps 400ms on the wasi monotonic clock to pin drain timing.

The world here is `lifecycle-fixture` (the shared `kernel-module` plus
`wasi:clocks/monotonic-clock`); `wit/deps/kernel.wit` keeps the shared interfaces
identical to `crates/ride-kernel/wit/kernel.wit` and only adds that world.

To rebuild by hand:

```sh
cd crates/ride-kernel/tests/fixtures/lifecycle-module
cargo build --release --target wasm32-wasip3
```