//! Draining-instance isolation under `request` (`allow_draining`) and `publish`
//! (`ride:kernel@0.1.2`).

use super::super::*;
use super::{TestBehavior, listener, test_bus};
use std::sync::{Arc, Mutex};

#[tokio::test]
async fn a_drain_hears_publishes_and_ignores_default_requests() {
    let visits = Arc::new(Mutex::new(Vec::new()));
    let bus = test_bus(vec![listener(
        "local/core",
        &["local/test#turn"],
        TestBehavior::Reply("core"),
        visits.clone(),
    )]);
    let retired = Arc::new(listener(
        "local/core-old",
        &["local/test#turn"],
        TestBehavior::Reply("retired"),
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
            "local/core-old:local/test#turn".to_string(),
            "local/core:local/test#turn".to_string(),
        ],
        "publish events still reach draining stream owners"
    );

    let call_bus = test_bus(Vec::new());
    call_bus
        .draining
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push(Arc::new(listener(
            "local/handler-old",
            &["local/test#work"],
            TestBehavior::Reply("old"),
            visits.clone(),
        )));

    visits.lock().unwrap().clear();
    let err = call_bus
        .request_from(
            ModuleKey::host("host"),
            None,
            "local/test#work",
            Vec::new(),
            RequestOptions::default(),
        )
        .await
        .expect_err("draining instance must not handle non-allow_draining request");
    assert!(err.contains("no listener"), "{err}");
    assert!(visits.lock().unwrap().is_empty());
}

#[tokio::test]
async fn allow_draining_request_reaches_the_draining_instance_and_is_answered() {
    let visits = Arc::new(Mutex::new(Vec::new()));
    let bus = test_bus(Vec::new());
    let retired = Arc::new(listener(
        "local/workspace-old",
        &["local/test#history"],
        TestBehavior::Reply("\"kept\""),
        visits.clone(),
    ));
    bus.draining
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push(retired);

    let err = bus
        .request_from(
            ModuleKey::host("host"),
            None,
            "local/test#history",
            Vec::new(),
            RequestOptions::default(),
        )
        .await
        .expect_err("allow_draining=false skips draining");
    assert!(err.contains("no listener"), "{err}");

    let reply = bus
        .request_from(
            ModuleKey::host("host"),
            None,
            "local/test#history",
            Vec::new(),
            RequestOptions {
                allow_draining: true,
                ..RequestOptions::default()
            },
        )
        .await
        .expect("allow_draining=true reaches draining instance");
    assert_eq!(reply, b"\"kept\"");
    assert_eq!(
        visits.lock().unwrap().as_slice(),
        &["local/workspace-old:local/test#history".to_string()]
    );
}
