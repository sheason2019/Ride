//! Draining-instance isolation under `call` (`allow_draining`) and `publish`
//! (`ride:kernel@0.4.0`).

use super::super::*;
use super::{NetworkBehavior, listener, network_bus};
use std::sync::{Arc, Mutex};

#[tokio::test]
async fn a_drain_hears_publishes_and_nothing_else_by_default() {
    let visits = Arc::new(Mutex::new(Vec::new()));
    let (bus, network) = network_bus(vec![listener(
        "core",
        ChannelVisibility::Public,
        &["local/test#turn"],
        NetworkBehavior::WriteAttrThenEnd("core", "1"),
        visits.clone(),
    )]);
    let retired = Arc::new(listener(
        "core-old",
        ChannelVisibility::Public,
        &["local/test#turn"],
        NetworkBehavior::WriteAttrThenEnd("retired", "1"),
        visits.clone(),
    ));
    bus.draining
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push(retired);

    bus.publish("local/test#turn", Some("peer"), b"event".to_vec(), None)
        .await
        .unwrap();
    bus.flush_observers().await;
    let mut seen = visits.lock().unwrap().clone();
    seen.sort();
    assert_eq!(
        seen,
        vec![
            "core-old:local/test#turn".to_string(),
            "core:local/test#turn".to_string(),
        ],
        "publish events still reach draining stream owners"
    );

    let (call_bus, call_net) = network_bus(vec![listener(
        "handler",
        ChannelVisibility::Public,
        &["local/test#work"],
        NetworkBehavior::WriteAttrThenEnd("cur", "1"),
        visits.clone(),
    )]);
    call_bus
        .draining
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push(Arc::new(listener(
            "handler-old",
            ChannelVisibility::Public,
            &["local/test#work"],
            NetworkBehavior::WriteAttrThenEnd("old", "1"),
            visits.clone(),
        )));

    visits.lock().unwrap().clear();
    let chain = call_net.open();
    call_bus
        .call_on_chain(
            chain,
            ModuleKey::host("host"),
            None,
            "local/test#work",
            CallOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(
        visits.lock().unwrap().as_slice(),
        &["handler:local/test#work"]
    );
    call_net.retire(chain);
    call_net.close(chain);
    let _ = network;
}

#[tokio::test]
async fn allow_draining_call_reaches_the_draining_instance_and_is_answered() {
    let visits = Arc::new(Mutex::new(Vec::new()));
    let (bus, network) = network_bus(vec![listener(
        "workspace",
        ChannelVisibility::Public,
        &["local/test#history"],
        NetworkBehavior::WriteAttrThenNext("passed-on", "1"),
        visits.clone(),
    )]);
    let retired = Arc::new(listener(
        "workspace-old",
        ChannelVisibility::Public,
        &["local/test#history"],
        NetworkBehavior::WriteResponse("\"kept\""),
        visits.clone(),
    ));
    bus.draining
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push(retired);

    visits.lock().unwrap().clear();
    let plain = network.open();
    bus.call_on_chain(
        plain,
        ModuleKey::host("host"),
        None,
        "local/test#history",
        CallOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(
        visits.lock().unwrap().as_slice(),
        &["workspace:local/test#history".to_string()]
    );
    assert!(bus.network.response(plain).is_none());
    network.retire(plain);
    network.close(plain);

    visits.lock().unwrap().clear();
    let cont = network.open();
    bus.call_on_chain(
        cont,
        ModuleKey::host("host"),
        None,
        "local/test#history",
        CallOptions {
            allow_draining: true,
            ..CallOptions::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(
        visits.lock().unwrap().as_slice(),
        &[
            "workspace:local/test#history".to_string(),
            "workspace-old:local/test#history".to_string(),
        ]
    );
    assert_eq!(bus.network.response(cont), Some(b"\"kept\"".to_vec()));
    network.retire(cont);
    network.close(cont);
}
