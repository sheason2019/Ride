//! A drain keeps hearing its own streams and nothing else.
//!
//! A retired instance is off the table, so new business is the replacement's —
//! but the turn it started before the swap is still speaking, and those
//! packets name the instance that owns them. The two kinds of traffic are told
//! apart by the chain, and this asserts both directions on one bus: a plain
//! chain reaches only the mounted listener, and a chain marked `callback`
//! reaches the draining one too. Without the split, ordinary requests keep
//! arriving at a module on its way out and the drain never settles; without
//! the draining half, a swapped-out instance never finishes the streams it
//! owes.
//!
//! Its own file so the frozen host actually shrinks its production half
//! instead of paying for a scenario: the length gate counts production lines,
//! and a long test module is the one thing it does not punish.

use super::super::*;
use super::{NetworkBehavior, listener, network_bus};
use std::sync::{Arc, Mutex};

#[tokio::test]
async fn a_drain_hears_callbacks_and_nothing_else() {
    let visits = Arc::new(Mutex::new(Vec::new()));
    let (bus, network) = network_bus(vec![listener(
        "core",
        ModulePhase::Core,
        &["turn"],
        NetworkBehavior::WriteOnly("core", "1"),
        visits.clone(),
    )]);
    // A retired instance of a module that listens to the same channel: it is
    // off the table and still draining, which is exactly the state a swap
    // leaves behind.
    let retired = Arc::new(listener(
        "core-old",
        ModulePhase::Core,
        &["turn"],
        NetworkBehavior::WriteOnly("retired", "1"),
        visits.clone(),
    ));
    bus.draining
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push(retired);

    // A plain request: the mounted listener only.
    visits.lock().unwrap().clear();
    let request = network.open();
    let req_frame = bus.open_network(request, "turn").unwrap();
    bus.run_network_frame(request, req_frame, 0).await.unwrap();
    assert_eq!(
        visits.lock().unwrap().as_slice(),
        &["core:turn".to_string()],
        "a request reaches the instance mounted now, never the draining one"
    );

    // A callback is delivered to every listener that declared the channel,
    // the way the host's own `emit` delivers one: each is handed the chain
    // directly, since nobody owns it and there is no `next` for anyone to
    // walk.
    visits.lock().unwrap().clear();
    let callback = network.open();
    network.set(callback, CHAIN_CALLBACK.to_string(), b"1".to_vec());
    let cb_frame = network.begin(callback, "turn", Vec::new()).unwrap();
    for module in bus.network_steps("turn", true).unwrap() {
        let invocation = ListenerInvocation {
            channel: "turn".to_string(),
            chain_id: callback,
            frame_id: cb_frame,
            step_index: 0,
        };
        module.deliver(&bus, invocation).await.unwrap();
    }
    assert_eq!(
        visits.lock().unwrap().as_slice(),
        &["core:turn".to_string(), "core-old:turn".to_string()],
        "a callback reaches the stream's owner, draining included"
    );
    network.retire(callback);
}

/// A request marked `continue` reaches the draining instance through `next`,
/// and comes back with that instance's answer.
///
/// This is the third kind of traffic, and the one neither of the other two
/// covers. A callback is a fan-out nobody answers; a plain request must never
/// touch a retired instance. But the frames a run keeps sending about its own
/// conversation — the history it appends, the config it resolves, the tool it
/// runs — are request-and-answer, and across a swap the replacement has not
/// opened that conversation, so the instance on its way out is the only one
/// that can answer. `continue` is what says so: the draining instance joins
/// the chain *and* the answer still comes back.
#[tokio::test]
async fn a_continued_request_reaches_the_draining_instance_and_is_answered() {
    let visits = Arc::new(Mutex::new(Vec::new()));
    // The replacement: it does not hold this conversation, so it passes the
    // frame on — which is exactly what `forward_or` does when `serves_agent`
    // says no.
    let (bus, network) = network_bus(vec![listener(
        "workspace",
        ModulePhase::Core,
        &["history"],
        NetworkBehavior::WriteThenNext("passed-on", "1"),
        visits.clone(),
    )]);
    // The instance still draining: the one that opened the conversation.
    let retired = Arc::new(listener(
        "workspace-old",
        ModulePhase::Core,
        &["history"],
        NetworkBehavior::WriteOnly("response", "\"kept\""),
        visits.clone(),
    ));
    bus.draining
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push(retired);

    // Without the mark the chain ends at the replacement: the frame is passed
    // on to nobody, and nothing answers.
    visits.lock().unwrap().clear();
    let plain = network.open();
    let plain_frame = bus.open_network(plain, "history").unwrap();
    bus.run_network_frame(plain, plain_frame, 0).await.unwrap();
    assert_eq!(
        visits.lock().unwrap().as_slice(),
        &["workspace:history".to_string()],
        "a plain request never reaches the retired instance"
    );
    assert!(
        bus.network.get(plain, "response").is_none(),
        "and nothing answered it, which is why the run's finish would be lost"
    );
    network.retire(plain);

    // With the mark, the chain includes the draining instance and the answer
    // comes back off it.
    visits.lock().unwrap().clear();
    let continued = network.open();
    network.set(continued, CHAIN_CONTINUE.to_string(), b"1".to_vec());
    let cont_frame = bus.open_network_frame(continued, "history", true).unwrap();
    bus.run_network_frame(continued, cont_frame, 0)
        .await
        .unwrap();
    assert_eq!(
        visits.lock().unwrap().as_slice(),
        &[
            "workspace:history".to_string(),
            "workspace-old:history".to_string()
        ],
        "a continued request walks past the replacement to its owner"
    );
    assert_eq!(
        bus.network.get(continued, "response"),
        Some(b"\"kept\"".to_vec()),
        "and the owner's answer is the one the run reads back"
    );
    network.retire(continued);
}

/// The three marks route a chain three ways, and `continue` is the one that
/// both reaches a draining instance *and* keeps its answer.
///
/// The rule lives in one place (`Bus::route_of`) and both the emitter and the
/// instance's door read it, so this asserts the rule rather than a copy of it.
#[tokio::test]
async fn the_three_marks_route_a_chain_three_ways() {
    let (bus, network) = network_bus(Vec::new());

    let plain = network.open();
    assert_eq!(bus.route_of(plain), Route::Request);
    assert!(!bus.route_of(plain).reaches_draining());
    network.retire(plain);

    let event = network.open();
    network.set(event, CHAIN_CALLBACK.to_string(), b"1".to_vec());
    assert_eq!(bus.route_of(event), Route::Callback);
    assert!(
        bus.route_of(event).reaches_draining(),
        "an event still has to reach the instance that owns its stream"
    );
    network.retire(event);

    let continued = network.open();
    network.set(continued, CHAIN_CONTINUE.to_string(), b"1".to_vec());
    assert_eq!(bus.route_of(continued), Route::Continue);
    assert!(
        bus.route_of(continued).reaches_draining(),
        "a continued request has to reach the instance that can answer it"
    );
    network.retire(continued);

    // A callback wins over a continue if both are ever set: an event is
    // fanned out and answered by nobody, which is the stronger statement.
    let both = network.open();
    network.set(both, CHAIN_CALLBACK.to_string(), b"1".to_vec());
    network.set(both, CHAIN_CONTINUE.to_string(), b"1".to_vec());
    assert_eq!(bus.route_of(both), Route::Callback);
    network.retire(both);
}
