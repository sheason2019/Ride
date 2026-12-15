//! The protocol's own assertions: the raw WIT stays purely typed, the
//! interface semver rule says what it claims, and a chain routes the way the
//! drain's isolation needs it to.
//!
//! Its own module so the production half of `wasm/mod.rs` stays the
//! vocabulary a reader is looking for, and so a scenario can grow here without
//! any file-count budget noticing.

use super::*;
use crate::wasm::network::CHAIN_FINISHED;
use std::path::Path;
use std::sync::Mutex;

#[test]
fn wit_protocol_is_purely_typed_without_shell_bloat() {
    assert_eq!(PROTOCOL_VERSION, "0.2.0");
    assert!(WIT_DEFINITION.contains("package ride:kernel@0.2.0;"));
    assert!(WIT_DEFINITION.contains("resource module-context"));
    assert!(WIT_DEFINITION.contains("interface module-guest"));
    assert!(!WIT_DEFINITION.contains("record frame"));
    assert!(!WIT_DEFINITION.contains("call-context"));
    assert!(!WIT_DEFINITION.contains("export manifest"));
    assert!(!WIT_DEFINITION.contains("capability"));
    assert!(!WIT_DEFINITION.contains("catalog"));
    assert!(!WIT_DEFINITION.contains("register-provider"));
    assert!(!WIT_DEFINITION.contains("register-tool"));
    assert!(!WIT_DEFINITION.contains("chat-row"));
    assert!(!WIT_DEFINITION.contains("interface ui"));
    assert!(!WIT_DEFINITION.contains("interface client"));
    assert!(!WIT_DEFINITION.contains("interface workspace"));
}

#[test]
fn wit_interface_names_match_with_semver_rules() {
    assert!(wit_interface_matches(
        "test:onion/limit@0.1.0",
        "test:onion/limit@0.1.9"
    ));
    assert!(wit_interface_matches(
        "test:onion/limit@1.0.0",
        "test:onion/limit@1.4.2"
    ));
    assert!(!wit_interface_matches(
        "test:onion/limit@0.1.0",
        "test:onion/limit@0.2.0"
    ));
    assert!(!wit_interface_matches(
        "test:onion/limit@1.0.0",
        "test:onion/limit@2.0.0"
    ));
    assert!(!wit_interface_matches(
        "test:onion/limit",
        "test:onion/limit@0.1.0"
    ));
}

/// A listener stand-in that records its visits and can call `next`, short
/// circuit, fail, or emit a chain of its own.
#[derive(Clone)]
pub(super) enum NetworkBehavior {
    WriteThenNext(&'static str, &'static str),
    WriteOnly(&'static str, &'static str),
    Fail(&'static str),
    CatchThenNext(&'static str),
    EmitThenNext(&'static str),
    /// Write before `next`, write again after it returns: the post phase.
    WrapWrite(&'static str, &'static str, &'static str),
    /// Write this chain's own id, so concurrent chains stay distinguishable.
    WriteChainId(&'static str),
    /// Read the request frame, reverse its bytes, and write them back as
    /// `response` — a native stand-in for a guest slice's echo.
    ReverseFrame,
    /// Emit an inner chain, finish it, then continue the outer one.
    NestedThenContinue,
}

pub(super) struct TestListenerModule {
    bundle: Option<&'static str>,
    name: &'static str,
    phase: ModulePhase,
    listens: Vec<String>,
    behavior: NetworkBehavior,
    visits: Arc<Mutex<Vec<String>>>,
}

impl BusModule for TestListenerModule {
    fn manifest(&self) -> ModuleManifest {
        let mut manifest = ModuleManifest::new(self.name).with_phase(self.phase);
        for channel in &self.listens {
            manifest = manifest.with_listen(channel);
        }
        manifest
    }

    fn bundle_name(&self) -> Option<&str> {
        self.bundle
    }

    fn deliver(
        &self,
        bus: &Bus,
        invocation: ListenerInvocation,
    ) -> BoxFuture<'_, Result<(), String>> {
        self.visits
            .lock()
            .unwrap()
            .push(format!("{}:{}", self.name, invocation.channel));
        let behavior = self.behavior.clone();
        let bus = bus.clone();
        Box::pin(async move {
            let chain = invocation.chain_id;
            let next_step = invocation.step_index + 1;
            match behavior {
                NetworkBehavior::WriteThenNext(key, value) => {
                    bus.network
                        .set(chain, key.to_string(), value.as_bytes().to_vec());
                    bus.run_network_frame(chain, invocation.frame_id, next_step)
                        .await?;
                    Ok(())
                }
                NetworkBehavior::WriteOnly(key, value) => {
                    bus.network
                        .set(chain, key.to_string(), value.as_bytes().to_vec());
                    Ok(())
                }
                NetworkBehavior::Fail(message) => Err(message.to_string()),
                NetworkBehavior::CatchThenNext(key) => {
                    let caught = bus
                        .run_network_frame(chain, invocation.frame_id, next_step)
                        .await
                        .err();
                    bus.network.set(
                        chain,
                        key.to_string(),
                        caught.unwrap_or_default().into_bytes(),
                    );
                    Ok(())
                }
                NetworkBehavior::WrapWrite(key, before, after) => {
                    bus.network
                        .set(chain, key.to_string(), before.as_bytes().to_vec());
                    bus.run_network_frame(chain, invocation.frame_id, next_step)
                        .await?;
                    bus.network
                        .set(chain, key.to_string(), after.as_bytes().to_vec());
                    Ok(())
                }
                NetworkBehavior::WriteChainId(key) => {
                    bus.network
                        .set(chain, key.to_string(), chain.to_le_bytes().to_vec());
                    Ok(())
                }
                NetworkBehavior::ReverseFrame => {
                    let frame = bus
                        .chain_value(chain, CHAIN_REQUEST)
                        .ok_or("slice_call delivered no frame")?;
                    let reversed: Vec<u8> = frame.into_iter().rev().collect();
                    bus.network.set(chain, "response".to_string(), reversed);
                    Ok(())
                }
                NetworkBehavior::EmitThenNext(key) => {
                    let inner = bus.network.open();
                    let inner_frame = bus.open_network(inner, "inner")?;
                    let wrote = bus.run_network_frame(inner, inner_frame, 0).await;
                    bus.network.retire(inner);
                    bus.network.close(inner);
                    bus.network
                        .set(chain, key.to_string(), format!("{wrote:?}").into_bytes());
                    bus.run_network_frame(chain, invocation.frame_id, next_step)
                        .await
                }
                NetworkBehavior::NestedThenContinue => {
                    let inner = bus.network.open();
                    let inner_frame = bus.open_network(inner, "inner")?;
                    bus.run_network_frame(inner, inner_frame, 0).await?;
                    bus.network.retire(inner);
                    bus.network.close(inner);
                    bus.run_network_frame(chain, invocation.frame_id, next_step)
                        .await
                }
            }
        })
    }
}

pub(super) fn listener(
    name: &'static str,
    phase: ModulePhase,
    listens: &[&str],
    behavior: NetworkBehavior,
    visits: Arc<Mutex<Vec<String>>>,
) -> TestListenerModule {
    TestListenerModule {
        bundle: None,
        name,
        phase,
        listens: listens.iter().map(|name| name.to_string()).collect(),
        behavior,
        visits,
    }
}

impl TestListenerModule {
    pub(super) fn with_bundle(mut self, bundle: &'static str) -> Self {
        self.bundle = Some(bundle);
        self
    }
}

pub(super) fn network_bus(modules: Vec<TestListenerModule>) -> (Bus, Arc<NetworkHub>) {
    let mut orchestrator = Orchestrator::new();
    for module in modules {
        orchestrator = orchestrator.with_module(module);
    }
    let bus = orchestrator.bus();
    let network = Arc::clone(&bus.network);
    (bus, network)
}

#[tokio::test]
async fn slice_call_returns_the_listeners_response() {
    let visits = Arc::new(Mutex::new(Vec::new()));
    let (bus, _) = network_bus(vec![listener(
        "echo-slice",
        ModulePhase::Core,
        &["echo-slice"],
        NetworkBehavior::ReverseFrame,
        visits,
    )]);
    // The request is JSON `"abc"` (quotes included); reversing those bytes
    // yields JSON `"cba"`, which slice_call decodes back into a String.
    let reply = bus
        .slice_call::<_, String>("echo-slice", &"abc".to_string())
        .await
        .expect("the native listener wrote a response");
    assert_eq!(reply, "cba");
}

#[tokio::test]
async fn a_listener_chain_runs_in_phase_then_mount_order() {
    let visits = Arc::new(Mutex::new(Vec::new()));
    let (bus, network) = network_bus(vec![
        listener(
            "core",
            ModulePhase::Core,
            &["dispatch"],
            NetworkBehavior::WriteOnly("core", "1"),
            visits.clone(),
        ),
        listener(
            "intercept",
            ModulePhase::Intercept,
            &["dispatch"],
            NetworkBehavior::WriteThenNext("intercept", "1"),
            visits.clone(),
        ),
    ]);
    let chain = network.open();
    let frame = bus.open_network(chain, "dispatch").unwrap();
    bus.run_network_frame(chain, frame, 0).await.unwrap();
    assert_eq!(
        visits.lock().unwrap().as_slice(),
        &[
            "intercept:dispatch".to_string(),
            "core:dispatch".to_string()
        ]
    );
}

/// A local frame the host itself hands over — a dropped remote link is the
/// one it announces — reaches a listener that declared that channel, and
/// carries the peer it names: what tells a client to reopen its readers.
#[tokio::test]
async fn a_delivered_frame_reaches_its_listener_with_the_peer() {
    let visits = Arc::new(Mutex::new(Vec::new()));
    let (bus, _network) = network_bus(vec![listener(
        "client",
        ModulePhase::Core,
        &[LINK_GONE_CHANNEL],
        NetworkBehavior::WriteOnly("heard", "1"),
        visits.clone(),
    )]);
    bus.deliver(LINK_GONE_CHANNEL, "machine@abc", String::new())
        .await
        .unwrap();
    assert_eq!(
        visits.lock().unwrap().as_slice(),
        &[format!("client:{LINK_GONE_CHANNEL}")]
    );
}

/// A connection event is an announcement, not a request: every listener that
/// declared the channel must see it even when the first one short-circuits and
/// never calls `next`. `broadcast` fans out over the listeners instead of
/// running a single chain that a listener can truncate.
#[tokio::test]
async fn a_broadcast_reaches_every_listener_even_when_one_does_not_call_next() {
    let visits = Arc::new(Mutex::new(Vec::new()));
    let (bus, _network) = network_bus(vec![
        listener(
            "first",
            ModulePhase::Core,
            &[LINK_GONE_CHANNEL],
            NetworkBehavior::WriteOnly("first", "1"),
            visits.clone(),
        ),
        listener(
            "second",
            ModulePhase::Core,
            &[LINK_GONE_CHANNEL],
            NetworkBehavior::WriteOnly("second", "1"),
            visits.clone(),
        ),
    ]);
    bus.broadcast(LINK_GONE_CHANNEL, "machine@abc", String::new())
        .await;
    assert_eq!(
        visits.lock().unwrap().as_slice(),
        &[
            format!("first:{LINK_GONE_CHANNEL}"),
            format!("second:{LINK_GONE_CHANNEL}")
        ]
    );
}

/// An optional hook with no listener is a no-op rather than an error, while a
/// plain call to the same channel still reports that nobody declared it.
#[tokio::test]
async fn an_optional_channel_with_no_listener_is_a_no_op() {
    let (bus, _network) = network_bus(vec![]);
    let chain = bus.network.open();
    bus.network
        .set(chain, CHAIN_OPTIONAL.to_string(), b"1".to_vec());
    assert!(
        bus.optional_has_no_listener(chain, "no-such-hook", false)
            .expect("the optional check itself succeeds")
    );
    assert!(
        bus.open_network_frame(chain, "no-such-hook", false)
            .is_err()
    );
    bus.network.retire(chain);
    bus.network.close(chain);
}

#[tokio::test]
async fn a_listener_keeps_working_after_next_returns() {
    let visits = Arc::new(Mutex::new(Vec::new()));
    let (bus, network) = network_bus(vec![
        listener(
            "outer",
            ModulePhase::Intercept,
            &["rpc"],
            NetworkBehavior::CatchThenNext("after"),
            visits,
        ),
        listener(
            "inner",
            ModulePhase::Core,
            &["rpc"],
            NetworkBehavior::WriteOnly("inner", "seen"),
            Arc::new(Mutex::new(Vec::new())),
        ),
    ]);
    let chain = network.open();
    let frame = bus.open_network(chain, "rpc").unwrap();
    bus.run_network_frame(chain, frame, 0).await.unwrap();
    assert_eq!(network.get(chain, "inner").as_deref(), Some(&b"seen"[..]));
    assert_eq!(network.get(chain, "after").as_deref(), Some(&b""[..]));
}

#[tokio::test]
async fn a_listener_that_does_not_call_next_ends_the_chain() {
    let visits = Arc::new(Mutex::new(Vec::new()));
    let (bus, network) = network_bus(vec![
        listener(
            "first",
            ModulePhase::Intercept,
            &["agents"],
            NetworkBehavior::WriteOnly("stop", "here"),
            visits.clone(),
        ),
        listener(
            "second",
            ModulePhase::Core,
            &["agents"],
            NetworkBehavior::WriteOnly("unreachable", "no"),
            visits.clone(),
        ),
    ]);
    let chain = network.open();
    let frame = bus.open_network(chain, "agents").unwrap();
    bus.run_network_frame(chain, frame, 0).await.unwrap();
    assert_eq!(visits.lock().unwrap().len(), 1);
    assert!(network.get(chain, "unreachable").is_none());
}

#[tokio::test]
async fn a_failing_listener_fails_the_chain_and_an_outer_one_can_catch_it() {
    let visits = Arc::new(Mutex::new(Vec::new()));
    let (bus, network) = network_bus(vec![
        listener(
            "outer",
            ModulePhase::Intercept,
            &["models"],
            NetworkBehavior::CatchThenNext("caught"),
            visits,
        ),
        listener(
            "broken",
            ModulePhase::Core,
            &["models"],
            NetworkBehavior::Fail("nope"),
            Arc::new(Mutex::new(Vec::new())),
        ),
    ]);
    let chain = network.open();
    let frame = bus.open_network(chain, "models").unwrap();
    bus.run_network_frame(chain, frame, 0).await.unwrap();
    assert_eq!(network.get(chain, "caught").as_deref(), Some(&b"nope"[..]));
}

#[tokio::test]
async fn an_uncaught_failure_reaches_the_emitter() {
    let (bus, network) = network_bus(vec![listener(
        "broken",
        ModulePhase::Core,
        &["models"],
        NetworkBehavior::Fail("kaboom"),
        Arc::new(Mutex::new(Vec::new())),
    )]);
    let chain = network.open();
    let frame = bus.open_network(chain, "models").unwrap();
    assert_eq!(
        bus.run_network_frame(chain, frame, 0).await.unwrap_err(),
        "kaboom".to_string()
    );
}

#[tokio::test]
async fn a_listener_can_emit_a_chain_of_its_own() {
    let (bus, network) = network_bus(vec![
        listener(
            "outer",
            ModulePhase::Core,
            &["agent-events"],
            NetworkBehavior::EmitThenNext("inner-outcome"),
            Arc::new(Mutex::new(Vec::new())),
        ),
        listener(
            "inner",
            ModulePhase::Core,
            &["inner"],
            NetworkBehavior::WriteOnly("inner-wrote", "yes"),
            Arc::new(Mutex::new(Vec::new())),
        ),
    ]);
    let chain = network.open();
    let frame = bus.open_network(chain, "agent-events").unwrap();
    bus.run_network_frame(chain, frame, 0).await.unwrap();
    assert_eq!(
        network.get(chain, "inner-outcome").as_deref(),
        Some(&b"Ok(())"[..])
    );
}

#[tokio::test]
async fn two_chains_never_share_bytes() {
    let visits = Arc::new(Mutex::new(Vec::new()));
    let (bus, network) = network_bus(vec![listener(
        "writer",
        ModulePhase::Core,
        &["rpc"],
        NetworkBehavior::WriteOnly("k", "v"),
        visits,
    )]);
    let first = network.open();
    let second = network.open();
    let frame_a = bus.open_network(first, "rpc").unwrap();
    let frame_b = bus.open_network(second, "rpc").unwrap();
    let (left, right) = futures::future::join(
        bus.run_network_frame(first, frame_a, 0),
        bus.run_network_frame(second, frame_b, 0),
    )
    .await;
    left.unwrap();
    right.unwrap();
    assert_eq!(network.get(first, "k").as_deref(), Some(&b"v"[..]));
    assert_eq!(network.get(second, "k").as_deref(), Some(&b"v"[..]));
    assert_ne!(first, second);
    network.close(first);
    assert!(network.get(first, "k").is_none());
    assert!(network.get(second, "k").is_some());
}

#[tokio::test]
async fn a_channel_nobody_declares_is_refused() {
    let (bus, network) = network_bus(vec![listener(
        "only",
        ModulePhase::Core,
        &["models"],
        NetworkBehavior::WriteOnly("k", "v"),
        Arc::new(Mutex::new(Vec::new())),
    )]);
    let chain = network.open();
    assert_eq!(
        bus.open_network(chain, "nobody").unwrap_err(),
        "no listener subscribes to channel `nobody`".to_string()
    );
}

#[tokio::test]
async fn a_retired_chain_keeps_its_bytes_for_the_emitter() {
    let (bus, network) = network_bus(vec![listener(
        "writer",
        ModulePhase::Core,
        &["models"],
        NetworkBehavior::WriteOnly("kept", "value"),
        Arc::new(Mutex::new(Vec::new())),
    )]);
    let chain = network.open();
    let frame = bus.open_network(chain, "models").unwrap();
    bus.run_network_frame(chain, frame, 0).await.unwrap();
    network.retire(chain);
    assert_eq!(network.get(chain, "kept").as_deref(), Some(&b"value"[..]));
}

async fn open_writer_frame(
    key: &'static str,
    val: &'static str,
) -> (Bus, Arc<NetworkHub>, u64, u64) {
    let (bus, network) = network_bus(vec![listener(
        "writer",
        ModulePhase::Core,
        &["models"],
        NetworkBehavior::WriteOnly(key, val),
        Arc::new(Mutex::new(Vec::new())),
    )]);
    let chain = network.open();
    let frame = bus.open_network(chain, "models").unwrap();
    bus.run_network_frame(chain, frame, 0).await.unwrap();
    (bus, network, chain, frame)
}

#[tokio::test]
async fn a_borrow_outliving_its_chain_is_told_so() {
    let (bus, network, chain, frame) = open_writer_frame("k", "v").await;
    network.retire(chain);
    assert_eq!(network.get(chain, "k").as_deref(), Some(&b"v"[..]));
    assert_eq!(
        bus.run_network_frame(chain, frame, 0).await.unwrap_err(),
        CHAIN_FINISHED
    );
    assert_eq!(
        network
            .step(chain, frame, 0)
            .err()
            .expect("retired chain error")
            .reason(),
        CHAIN_FINISHED.to_string()
    );
}

#[tokio::test]
async fn a_nested_emit_walks_its_own_chain_and_returns_to_the_outer_one() {
    let (bus, network) = network_bus(vec![
        listener(
            "outer",
            ModulePhase::Intercept,
            &["rpc"],
            NetworkBehavior::NestedThenContinue,
            Arc::new(Mutex::new(Vec::new())),
        ),
        listener(
            "tail",
            ModulePhase::Core,
            &["rpc"],
            NetworkBehavior::WriteOnly("outer-tail", "ran"),
            Arc::new(Mutex::new(Vec::new())),
        ),
        listener(
            "inner-hop",
            ModulePhase::Intercept,
            &["inner"],
            NetworkBehavior::WrapWrite("inner-key", "inner-before", "inner-after"),
            Arc::new(Mutex::new(Vec::new())),
        ),
        listener(
            "inner-tail",
            ModulePhase::Core,
            &["inner"],
            NetworkBehavior::WriteOnly("inner-tail", "ran"),
            Arc::new(Mutex::new(Vec::new())),
        ),
    ]);
    let chain = network.open();
    let frame = bus.open_network(chain, "rpc").unwrap();
    bus.run_network_frame(chain, frame, 0).await.unwrap();
    assert_eq!(
        network.get(chain, "outer-tail").as_deref(),
        Some(&b"ran"[..])
    );
}

#[tokio::test]
async fn a_wrapped_listener_writes_before_and_after_next() {
    let (bus, network) = network_bus(vec![
        listener(
            "wrapper",
            ModulePhase::Intercept,
            &["agent-events"],
            NetworkBehavior::WrapWrite("key", "before", "after"),
            Arc::new(Mutex::new(Vec::new())),
        ),
        listener(
            "middle",
            ModulePhase::Core,
            &["agent-events"],
            NetworkBehavior::WriteOnly("middle-saw", "ran"),
            Arc::new(Mutex::new(Vec::new())),
        ),
    ]);
    let chain = network.open();
    let frame = bus.open_network(chain, "agent-events").unwrap();
    bus.run_network_frame(chain, frame, 0).await.unwrap();
    assert_eq!(network.get(chain, "key").as_deref(), Some(&b"after"[..]));
    assert_eq!(
        network.get(chain, "middle-saw").as_deref(),
        Some(&b"ran"[..])
    );
}

#[tokio::test]
async fn concurrent_chains_on_one_channel_keep_their_own_bytes() {
    let (bus, network) = network_bus(vec![listener(
        "writer",
        ModulePhase::Core,
        &["dispatch"],
        NetworkBehavior::WriteChainId("who"),
        Arc::new(Mutex::new(Vec::new())),
    )]);
    let first = network.open();
    let second = network.open();
    let frame_a = bus.open_network(first, "dispatch").unwrap();
    let frame_b = bus.open_network(second, "dispatch").unwrap();
    let (left, right) = futures::future::join(
        bus.run_network_frame(first, frame_a, 0),
        bus.run_network_frame(second, frame_b, 0),
    )
    .await;
    left.unwrap();
    right.unwrap();
    assert_eq!(
        network.get(first, "who"),
        Some(first.to_le_bytes().to_vec())
    );
    assert_eq!(
        network.get(second, "who"),
        Some(second.to_le_bytes().to_vec())
    );
}

#[tokio::test]
async fn dropping_a_context_closes_its_chain() {
    let (_, network, chain, frame) = open_writer_frame("k", "v").await;
    assert!(network.get(chain, "k").is_some());
    network.close(chain);
    assert!(network.get(chain, "k").is_none());
    assert_eq!(
        network
            .step(chain, frame, 0)
            .err()
            .expect("retired chain error")
            .reason(),
        "network context is no longer live".to_string()
    );
}

#[tokio::test]
async fn a_closed_chain_reports_rather_than_panics() {
    let (bus, network) = network_bus(vec![listener(
        "writer",
        ModulePhase::Core,
        &["models"],
        NetworkBehavior::WriteOnly("k", "v"),
        Arc::new(Mutex::new(Vec::new())),
    )]);
    let chain = network.open();
    let frame = bus.open_network(chain, "models").unwrap();
    network.close(chain);
    assert_eq!(
        bus.run_network_frame(chain, frame, 0).await.unwrap_err(),
        "network context is no longer live".to_string()
    );
}

#[tokio::test]
async fn bytes_survive_a_round_trip_that_is_not_utf8() {
    let (_, network) = network_bus(vec![]);
    let chain = network.open();
    let payload = vec![0xff, 0x00, 0xfe, 0x80];
    network.set(chain, "blob".into(), payload.clone());
    assert_eq!(network.get(chain, "blob"), Some(payload));
}

/// The real WASIp3 listener this suite drives lives in
/// `crates/ride-kernel/tests/fixtures/network-listener`. It reads the
/// chain's `seed` through the borrowed `context`, writes it back, and (on
/// the `onion` channel) continues the chain with `next` before writing a
/// post-phase key.
///
/// It is built here rather than committed: a `.wasm` in the tree would be
/// an artifact nobody can review, and the source beside it says the same
/// thing in a form a reader can check. The build happens at most once per
/// test process, is skipped when the artifact is already newer than its
/// sources, and answers `None` — with the reason printed — when the wasm
/// toolchain is absent, so a checkout without it still passes.
fn listener_wasm() -> Option<&'static [u8]> {
    static WASM: std::sync::OnceLock<Option<Vec<u8>>> = std::sync::OnceLock::new();
    WASM.get_or_init(build_listener_wasm).as_deref()
}

/// Say why the two cross-store tests will not run. This writes to the real
/// stderr rather than `eprintln!`: libtest captures the print macros, which
/// would leave a skipped test looking like an ordinary pass. A skip here
/// means the borrow path went unexercised, and that must be visible.
fn announce_skip(reason: String) {
    use std::io::Write;
    let _ = writeln!(
        std::io::stderr(),
        "\nSKIPPED a_real_component_listener_*: {reason}\n\
         the cross-store borrow<context> path was NOT exercised by this run\n"
    );
}

fn fixture_dir() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/network-listener")
}

/// Build the fixture when its output is missing or older than any source
/// it is built from. A failure is reported once, by reason, and the tests
/// that need it skip.
fn build_listener_wasm() -> Option<Vec<u8>> {
    let dir = fixture_dir();
    let artifact = dir.join("target/wasm32-wasip2/release/network_listener.wasm");
    let sources = [
        dir.join("src/lib.rs"),
        dir.join("wit/kernel.wit"),
        dir.join("Cargo.toml"),
    ];
    let stale = match std::fs::metadata(&artifact) {
        Ok(meta) => {
            let built = meta.modified().ok()?;
            sources.iter().any(|source| {
                std::fs::metadata(source)
                    .and_then(|meta| meta.modified())
                    .is_ok_and(|edited| edited > built)
            })
        }
        Err(_) => true,
    };
    if stale {
        let output = std::process::Command::new(env!("CARGO"))
            .current_dir(&dir)
            // Built where it is read: an inherited `CARGO_TARGET_DIR` would
            // put the artifact somewhere this never looks.
            .env("CARGO_TARGET_DIR", dir.join("target"))
            .args(["build", "--release", "--target", "wasm32-wasip2"])
            .output();
        match output {
            Ok(output) if output.status.success() => {}
            Ok(output) => {
                announce_skip(format!(
                    "building {} failed\n{}",
                    dir.display(),
                    String::from_utf8_lossy(&output.stderr)
                ));
                return None;
            }
            Err(err) => {
                announce_skip(format!("could not run cargo for {}: {err}", dir.display()));
                return None;
            }
        }
    }
    match std::fs::read(&artifact) {
        Ok(bytes) => Some(bytes),
        Err(err) => {
            announce_skip(format!("{} is unreadable: {err}", artifact.display()));
            None
        }
    }
}

fn listener_module(
    runtime: &WasmRuntime,
    name: &str,
    phase: ModulePhase,
    channel: &str,
) -> WasmModule {
    runtime
        .prepare_module(
            ModuleManifest::new(name)
                .with_phase(phase)
                .with_emit("ride:kernel/bus@0.2.0")
                .with_emit("selfemit")
                .with_listen(channel),
            crate::wasm::BundleContext::new(
                "network-listener",
                std::env::temp_dir(),
                BundlePermissions::default(),
            ),
            listener_wasm().expect("the listener fixture built"),
        )
        .expect("the listener component prepares")
}

#[tokio::test]
async fn a_real_component_listener_reads_and_writes_the_chain() {
    let Some(_) = listener_wasm() else { return };
    let runtime = WasmRuntime::new().unwrap();
    let orch = Orchestrator::new();
    orch.mount_and_start(Arc::new(listener_module(
        &runtime,
        "listener",
        ModulePhase::Core,
        "probe",
    )))
    .await
    .unwrap();
    let bus = orch.bus();
    let chain = bus.network.open();
    bus.network.set(chain, "seed".into(), b"from-host".to_vec());
    let frame = bus.open_network(chain, "probe").unwrap();
    bus.run_network_frame(chain, frame, 0)
        .await
        .expect("the real guest listener ran");
    assert_eq!(
        bus.network.get(chain, "seen").as_deref(),
        Some(&b"from-host"[..])
    );
    assert_eq!(
        bus.network.get(chain, "raw").as_deref(),
        Some(&[0xff, 0x00, 0x80][..])
    );
}

#[tokio::test]
async fn a_listener_can_reenter_itself_on_one_chain() {
    let Some(_) = listener_wasm() else { return };
    let runtime = WasmRuntime::new().unwrap();
    let orch = Orchestrator::new();
    orch.mount_and_start(Arc::new(listener_module(
        &runtime,
        "solo",
        ModulePhase::Core,
        "selfemit",
    )))
    .await
    .unwrap();
    let bus = orch.bus();
    let chain = bus.network.open();
    let frame = bus.open_network(chain, "selfemit").unwrap();
    let out = tokio::time::timeout(
        std::time::Duration::from_secs(20),
        bus.run_network_frame(chain, frame, 0),
    )
    .await
    .expect("the reentrant emit completes instead of hanging");
    out.expect("the reentrant emit succeeded");
    assert_eq!(
        bus.network.get(chain, "inner-saw").as_deref(),
        Some(&b"outer"[..])
    );
    assert_eq!(
        bus.network.get(chain, "after").as_deref(),
        Some(&b"outer-continued"[..])
    );
}

#[tokio::test]
async fn a_real_component_listener_continues_the_chain_and_writes_after_next() {
    let Some(_) = listener_wasm() else { return };
    let runtime = WasmRuntime::new().unwrap();
    let orch = Orchestrator::new();
    orch.mount_and_start(Arc::new(listener_module(
        &runtime,
        "outer",
        ModulePhase::Intercept,
        "onion",
    )))
    .await
    .unwrap();
    orch.mount_and_start(Arc::new(listener_module(
        &runtime,
        "inner",
        ModulePhase::Core,
        "onion",
    )))
    .await
    .unwrap();
    let bus = orch.bus();
    let chain = bus.network.open();
    bus.network.set(chain, "seed".into(), b"from-host".to_vec());
    let frame = bus.open_network(chain, "onion").unwrap();
    bus.run_network_frame(chain, frame, 0)
        .await
        .expect("both real guest listeners ran");
    assert_eq!(
        bus.network.get(chain, "seen").as_deref(),
        Some(&b"from-host"[..])
    );
    assert_eq!(
        bus.network.get(chain, "post").as_deref(),
        Some(&b"after-next"[..])
    );
}

#[tokio::test]
async fn runtime_subscription_routing_ignores_declared_but_unsubscribed_channels() {
    let Some(_) = listener_wasm() else { return };
    let runtime = WasmRuntime::new().unwrap();
    let orch = Orchestrator::new();
    let module = runtime
        .prepare_module(
            ModuleManifest::new("partial-sub")
                .with_phase(ModulePhase::Core)
                .with_listen("probe")
                .with_listen("never-subscribed"),
            crate::wasm::BundleContext::new(
                "network-listener",
                std::env::temp_dir(),
                BundlePermissions::default(),
            ),
            listener_wasm().unwrap(),
        )
        .unwrap();
    orch.mount_and_start(Arc::new(module)).await.unwrap();
    let bus = orch.bus();
    let chain = bus.network.open();
    assert!(bus.open_network(chain, "probe").is_ok());
    assert!(bus.open_network(chain, "never-subscribed").is_err());
}

struct DummyExtension(&'static str);

impl HostExtension for DummyExtension {
    fn name(&self) -> &str {
        self.0
    }

    fn add_to_linker(
        &self,
        _linker: &mut wasmtime::component::Linker<HostState>,
    ) -> wasmtime::Result<()> {
        Ok(())
    }

    fn on_store_init(&self, state: &mut HostState) {
        state.insert_extension_state::<String>(format!("init:{}", self.0));
    }
}

#[tokio::test]
async fn runtime_tracks_registered_host_extensions() {
    let Some(_) = listener_wasm() else { return };
    let runtime = WasmRuntime::new()
        .unwrap()
        .with_extension(Arc::new(DummyExtension("ride:test/ext@0.2.0")));
    assert_eq!(runtime.extensions().len(), 1);
    assert_eq!(runtime.extensions()[0].name(), "ride:test/ext@0.2.0");

    let orch = Orchestrator::new();
    let module = runtime
        .prepare_module(
            ModuleManifest::new("ext-mod").with_listen("probe"),
            crate::wasm::BundleContext::new(
                "ext-bundle",
                std::env::temp_dir(),
                BundlePermissions::default(),
            ),
            listener_wasm().unwrap(),
        )
        .unwrap();
    orch.mount_and_start(Arc::new(module)).await.unwrap();
    assert!(
        orch.bus()
            .has_module_listener("ext-bundle", "ext-mod", "probe")
    );
}

mod acl_test;
mod drain_test;
