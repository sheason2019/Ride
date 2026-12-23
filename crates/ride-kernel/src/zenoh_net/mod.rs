//! Pure Zenoh networking fabric for Ride: embedded router/client lifecycle,
//! native `auth_usrpwd` authentication, bus pub/sub and peer RPC,
//! liveliness presence tracking, and CAS blob fetches.

pub mod center;
pub mod client;
pub use crate::locator;
pub mod peer;
pub mod protocol;

pub use crate::locator::{
    allocate_bind_addr, local_locator, locator_is_loopback, normalize_listen_locator,
    normalize_locator, socket_addr_to_locator,
};
pub use crate::zenoh_proto::{ProbeReply, format_peer_uid, fresh_connect_id};
pub use center::ZenohCenter;
pub use client::{ZenohRpcClient, login, open_oneshot_client, probe};
pub use peer::ZenohPeer;

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use futures::future::BoxFuture;

    use super::*;
    use crate::auth::{AuthGate, ClientCredential};
    use crate::host::RidePaths;
    use crate::wasm::{
        Bus, BusModule, Delivery, ModuleKey, ModuleManifest, NodeRole, Orchestrator,
        PublishOptions, PublishTarget, RequestNode, RequestOptions,
    };

    struct TestModule {
        id: &'static str,
        subs: Vec<&'static str>,
        seen: Arc<Mutex<Vec<(String, String)>>>,
        reply_tag: &'static str,
    }

    impl BusModule for TestModule {
        fn manifest(&self) -> ModuleManifest {
            ModuleManifest::new(self.id)
        }

        fn subscriptions(&self) -> Vec<String> {
            self.subs.iter().map(|s| (*s).to_string()).collect()
        }

        fn deliver(
            &self,
            _bus: &Bus,
            delivery: Delivery,
        ) -> BoxFuture<'_, Result<Vec<u8>, String>> {
            let text = String::from_utf8_lossy(&delivery.payload).into_owned();
            self.seen
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push((delivery.meta.channel.clone(), text.clone()));
            let out = format!("{}:{text}", self.reply_tag).into_bytes();
            Box::pin(async move { Ok(out) })
        }
    }

    #[test]
    fn locator_normalization_and_http_rejection() {
        assert_eq!(
            normalize_locator("127.0.0.1").unwrap(),
            "tcp/127.0.0.1:17433"
        );
        assert_eq!(
            normalize_locator("127.0.0.1:9000/").unwrap(),
            "tcp/127.0.0.1:9000"
        );
        assert_eq!(normalize_locator("[::1]:9000").unwrap(), "tcp/[::1]:9000");
        assert_eq!(
            normalize_locator("tcp/example.com").unwrap(),
            "tcp/example.com:17433"
        );
        assert_eq!(
            normalize_locator("tls/example.com:7447").unwrap(),
            "tls/example.com:7447"
        );
        assert_eq!(
            normalize_locator("quic/127.0.0.1:7447").unwrap(),
            "quic/127.0.0.1:7447"
        );
        assert_eq!(
            normalize_locator("ws/127.0.0.1:8080").unwrap(),
            "ws/127.0.0.1:8080"
        );
        assert!(normalize_locator("http://127.0.0.1:17433").is_err());
        assert!(normalize_locator("https://example.com").is_err());
        assert!(normalize_locator("wss/example.com:443").is_err());
        assert!(normalize_locator("udp/127.0.0.1:7447").is_err());
        assert!(locator_is_loopback("tcp/127.0.0.1:17433"));
        assert!(locator_is_loopback("tls/127.0.0.1:17433"));
        assert!(locator_is_loopback("ws/localhost:17434"));
        assert!(locator_is_loopback("tcp/[::1]:17433"));
        assert!(locator_is_loopback("unixsock-stream//tmp/ride.sock"));
        assert!(!locator_is_loopback("tls/192.168.1.5:17433"));
    }

    #[test]
    fn listen_locator_accepts_plaintext_and_rejects_tls_or_quic() {
        assert_eq!(
            normalize_listen_locator("127.0.0.1").unwrap(),
            "tcp/127.0.0.1:17433"
        );
        assert_eq!(
            normalize_listen_locator("tcp/127.0.0.1:0").unwrap(),
            "tcp/127.0.0.1:0"
        );
        assert_eq!(
            normalize_listen_locator("ws/127.0.0.1:17434").unwrap(),
            "ws/127.0.0.1:17434"
        );
        assert_eq!(
            normalize_listen_locator("unixsock-stream//tmp/ride.sock").unwrap(),
            "unixsock-stream//tmp/ride.sock"
        );
        assert!(normalize_listen_locator("tls/127.0.0.1:17433").is_err());
        assert!(normalize_listen_locator("TLS/127.0.0.1:17433").is_err());
        assert!(normalize_listen_locator("quic/127.0.0.1:17433").is_err());
        assert!(normalize_listen_locator("QUIC/127.0.0.1:17433").is_err());
        assert!(normalize_listen_locator("wss/127.0.0.1:17434").is_err());
        assert!(normalize_listen_locator("udp/127.0.0.1:7447").is_err());
        assert!(normalize_listen_locator("https://example.com").is_err());
        assert!(normalize_listen_locator("").is_err());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn auth_probe_and_secret_login_roundtrip_over_tcp_and_ws() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = RidePaths::new(tmp.path());
        let gate = AuthGate::open(&paths).unwrap();
        gate.admit(Some("s3cr3t".into())).unwrap();
        let listen = vec!["tcp/127.0.0.1:0".to_string(), "ws/127.0.0.1:0".to_string()];
        let opened = ZenohCenter::open_router("127.0.0.1:0".parse().unwrap(), &listen, &gate)
            .await
            .unwrap();
        assert_eq!(opened.locators.len(), 2);
        assert!(opened.locators[0].starts_with("tcp/127.0.0.1:"));
        assert!(opened.locators[1].starts_with("ws/127.0.0.1:"));
        let orch = Orchestrator::with_session(
            NodeRole::Center,
            opened.session.clone(),
            protocol::CENTER_NODE_SEG.to_string(),
            fresh_connect_id(),
            true,
        );
        let center = ZenohCenter::attach(orch, opened).await.unwrap();

        for locator in center.locators() {
            let unauth = probe(locator, Some("bad-token")).await.unwrap_err();
            assert!(
                unauth.is_unauthorized(),
                "expected unauthorized on {locator}, got {unauth:?}"
            );

            let bad_login = login(locator, "wrong").await.unwrap_err();
            assert!(
                bad_login.is_unauthorized(),
                "expected unauthorized on {locator}, got {bad_login:?}"
            );

            let local_secret = std::fs::read_to_string(paths.auth_secret()).unwrap();
            assert!(
                probe(locator, Some(local_secret.trim()))
                    .await
                    .is_err_and(|e| e.is_unauthorized()),
                "home secret is only valid as user=local, never remote token ({locator})"
            );

            let token = login(locator, "s3cr3t").await.unwrap();
            let ok = probe(locator, Some(&token)).await.unwrap();
            assert!(ok.authenticated);
            assert_eq!(ok.protocol, crate::foundation::PROTOCOL_VERSION);
        }

        center.shutdown().await;
    }

    async fn wait_seen(
        seen: &Arc<Mutex<Vec<(String, String)>>>,
        timeout: Duration,
        pred: impl Fn(&[(String, String)]) -> bool,
    ) {
        tokio::time::timeout(timeout, async {
            loop {
                if pred(&seen.lock().unwrap()) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
    }

    async fn assert_usrpwd_blocks_unauthorized_client(locator: &str) {
        let wrong_token = crate::auth::derive_remote_token("wrong-secret").unwrap();
        let wrong_auth = ClientCredential::Token(Arc::from(wrong_token))
            .client_auth()
            .unwrap();
        let raw_cfg =
            protocol::build_client_config(locator, &wrong_auth, 0, true, 100, 500).unwrap();
        assert!(
            zenoh::open(raw_cfg).await.is_err(),
            "unauthorized client must be rejected at auth_usrpwd handshake"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn center_and_peer_bus_rpc_gather_pubsub_and_liveliness() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = RidePaths::new(tmp.path());
        let gate = AuthGate::open(&paths).unwrap();
        let cred = ClientCredential::key(&paths).unwrap();

        use futures::StreamExt;
        let center_seen = Arc::new(Mutex::new(Vec::new()));
        let opened_center = ZenohCenter::open_router("127.0.0.1:0".parse().unwrap(), &[], &gate)
            .await
            .unwrap();
        let center_orch = Orchestrator::with_session(
            NodeRole::Center,
            opened_center.session.clone(),
            protocol::CENTER_NODE_SEG.to_string(),
            fresh_connect_id(),
            true,
        );
        center_orch
            .bus()
            .mount_local(Arc::new(TestModule {
                id: "local/center-a",
                subs: vec!["local/test#echo", "local/test#fan", "local/test#pub"],
                seen: Arc::clone(&center_seen),
                reply_tag: "ca",
            }))
            .unwrap();
        center_orch
            .bus()
            .mount_local(Arc::new(TestModule {
                id: "local/center-b",
                subs: vec!["local/test#echo"],
                seen: Arc::new(Mutex::new(Vec::new())),
                reply_tag: "cb",
            }))
            .unwrap();
        let center = ZenohCenter::attach(center_orch.clone(), opened_center)
            .await
            .unwrap();

        let mut guest_live = center_orch
            .bus()
            .subscribe_liveliness("local/peer#*", true)
            .await
            .unwrap();

        let peer_seen = Arc::new(Mutex::new(Vec::new()));
        let opened_peer = ZenohPeer::open_session(center.locator(), &cred)
            .await
            .unwrap();
        let peer_orch = Orchestrator::with_session(
            NodeRole::Peer,
            opened_peer.session.clone().unwrap(),
            protocol::peer_node_seg("node-1@abc12345"),
            "abc12345".into(),
            true,
        );
        peer_orch
            .bus()
            .mount_local(Arc::new(TestModule {
                id: "local/peer-worker",
                subs: vec![
                    "local/peer#op",
                    "local/test#fan",
                    "local/test#pub",
                    "local/test#events/live/*",
                ],
                seen: Arc::clone(&peer_seen),
                reply_tag: "pw",
            }))
            .unwrap();

        let offline_err = peer_orch
            .bus()
            .gather_from(
                ModuleKey::new("local/peer-worker"),
                None,
                "local/test#fan",
                b"offline".to_vec(),
                crate::wasm::GatherOptions {
                    scope: crate::wasm::GatherScope::Center,
                    timeout_ms: Some(2_000),
                },
            )
            .await
            .expect_err("center-scoped gather fails while peer link is offline");
        assert!(offline_err.contains("offline"), "got: {offline_err}");

        let peer =
            ZenohPeer::attach(peer_orch.bus(), opened_peer, "node-1@abc12345".into(), None).await;

        peer.wait_linked(Duration::from_secs(5)).await.unwrap();

        let online_token = peer_orch
            .bus()
            .declare_liveliness(
                &crate::wasm::ModuleManifest::new("local/peer"),
                &ModuleKey::new("local/peer"),
                "local/peer#online",
            )
            .await
            .unwrap();
        let joined = tokio::time::timeout(Duration::from_secs(3), guest_live.next())
            .await
            .unwrap()
            .unwrap();
        assert!(joined.alive);
        assert_eq!(joined.peer.as_deref(), Some("node-1@abc12345"));
        assert_eq!(joined.channel, "local/peer#online");

        let req_reply = peer_orch
            .bus()
            .request_typed(
                ModuleKey::new("local/peer-worker"),
                None,
                "local/test#echo",
                b"ping".to_vec(),
                RequestOptions {
                    node: RequestNode::Center,
                    ..RequestOptions::default()
                },
                false,
            )
            .await
            .unwrap();
        assert_eq!(req_reply, b"ca:ping");

        let gathered = peer_orch
            .bus()
            .gather_from(
                ModuleKey::new("local/peer-worker"),
                None,
                "local/test#echo",
                b"fan".to_vec(),
                crate::wasm::GatherOptions {
                    scope: crate::wasm::GatherScope::All,
                    timeout_ms: Some(2_000),
                },
            )
            .await
            .unwrap();
        assert_eq!(gathered.len(), 2);

        let local_only_gather = peer_orch
            .bus()
            .gather_from(
                ModuleKey::new("local/peer-worker"),
                None,
                "local/test#fan",
                b"local-only".to_vec(),
                crate::wasm::GatherOptions {
                    scope: crate::wasm::GatherScope::Local,
                    timeout_ms: Some(2_000),
                },
            )
            .await
            .unwrap();
        assert_eq!(local_only_gather.len(), 1);
        assert_eq!(local_only_gather[0].source.as_str(), "local/peer-worker");
        assert!(
            !center_seen
                .lock()
                .unwrap()
                .iter()
                .any(|(ch, _)| ch == "local/test#fan"),
            "GatherScope::Local must not dispatch to center"
        );

        let center_only_gather = peer_orch
            .bus()
            .gather_from(
                ModuleKey::new("local/peer-worker"),
                None,
                "local/test#fan",
                b"center-only".to_vec(),
                crate::wasm::GatherOptions {
                    scope: crate::wasm::GatherScope::Center,
                    timeout_ms: Some(2_000),
                },
            )
            .await
            .unwrap();
        assert_eq!(center_only_gather.len(), 1);
        assert_eq!(center_only_gather[0].source.as_str(), "local/center-a");
        assert!(
            !peer_seen
                .lock()
                .unwrap()
                .iter()
                .any(|(ch, body)| ch == "local/test#fan" && body == "center-only"),
            "GatherScope::Center must not dispatch to peer"
        );

        let all_gather = peer_orch
            .bus()
            .gather_from(
                ModuleKey::new("local/peer-worker"),
                None,
                "local/test#fan",
                b"both".to_vec(),
                crate::wasm::GatherOptions {
                    scope: crate::wasm::GatherScope::All,
                    timeout_ms: Some(2_000),
                },
            )
            .await
            .unwrap();
        let sources: Vec<&str> = all_gather.iter().map(|c| c.source.as_str()).collect();
        assert_eq!(sources, vec!["local/center-a", "local/peer-worker"]);

        let flush_err = peer_orch
            .bus()
            .gather_from(
                ModuleKey::new("local/peer-worker"),
                None,
                crate::foundation::KERNEL_FLUSH_CHANNEL,
                b"\"Flush\"".to_vec(),
                crate::wasm::GatherOptions {
                    scope: crate::wasm::GatherScope::Center,
                    timeout_ms: Some(2_000),
                },
            )
            .await
            .expect_err("local-only channel must be rejected for GatherScope::Center");
        assert!(flush_err.contains("local-only"), "got: {flush_err}");

        let peer_reply = center_orch
            .bus()
            .request_typed(
                ModuleKey::host("host"),
                None,
                "local/peer#op",
                b"run".to_vec(),
                RequestOptions {
                    node: RequestNode::Peer("node-1@abc12345".into()),
                    ..RequestOptions::default()
                },
                false,
            )
            .await
            .unwrap();
        assert_eq!(peer_reply, b"pw:run");

        // Verify unauthorized client cannot attach via auth_usrpwd.
        assert_usrpwd_blocks_unauthorized_client(center.locator()).await;

        // Verify segment-preserving wildcard Pub/Sub (`*` and `**`) across Center -> Peer.
        center_orch
            .bus()
            .publish_from(
                ModuleKey::host("host"),
                None,
                "local/test#events/live/agent-1",
                b"wild-delta".to_vec(),
                PublishOptions {
                    congestion: crate::wasm::BusCongestion::Block,
                    priority: crate::wasm::BusPriority::InteractiveHigh,
                    express: true,
                    ..PublishOptions::default()
                },
            )
            .await
            .unwrap();
        wait_seen(&peer_seen, Duration::from_secs(3), |items| {
            items
                .iter()
                .any(|(ch, body)| ch == "local/test#events/live/agent-1" && body == "wild-delta")
        })
        .await;

        // Verify guest-scoped Liveliness across Center <-> Peer directly via Zenoh stream.
        let mut center_live = center_orch
            .bus()
            .subscribe_liveliness("local/peer-worker#status/*", true)
            .await
            .unwrap();
        let peer_token = peer_orch
            .bus()
            .declare_liveliness(
                &ModuleManifest::new("local/peer-worker"),
                &ModuleKey::new("local/peer-worker"),
                "local/peer-worker#status/a",
            )
            .await
            .unwrap();
        let born = tokio::time::timeout(Duration::from_secs(3), center_live.next())
            .await
            .unwrap()
            .unwrap();
        assert!(born.alive);
        assert_eq!(born.channel, "local/peer-worker#status/a");
        assert_eq!(born.peer.as_deref(), Some("node-1@abc12345"));
        drop(peer_token);
        let gone = tokio::time::timeout(Duration::from_secs(3), center_live.next())
            .await
            .unwrap()
            .unwrap();
        assert!(!gone.alive);
        assert_eq!(gone.channel, "local/peer-worker#status/a");
        drop(center_live);

        // Verify Peer A Broadcast fans out to BOTH Center AND Peer B,
        // while Peer A Center-only publish reaches Center ONLY.
        let peer_b_seen = Arc::new(Mutex::new(Vec::new()));
        let peer_b_cred = ClientCredential::key(&paths).unwrap();
        let opened_peer_b = ZenohPeer::open_session(center.locator(), &peer_b_cred)
            .await
            .unwrap();
        let peer_b_orch = Orchestrator::with_session(
            NodeRole::Peer,
            opened_peer_b.session.clone().unwrap(),
            protocol::peer_node_seg("node-2@def67890"),
            "def67890".into(),
            true,
        );
        peer_b_orch
            .bus()
            .mount_local(Arc::new(TestModule {
                id: "local/peer-b",
                subs: vec!["local/test#pub"],
                seen: Arc::clone(&peer_b_seen),
                reply_tag: "pb",
            }))
            .unwrap();
        let peer_b = ZenohPeer::attach(
            peer_b_orch.bus(),
            opened_peer_b,
            "node-2@def67890".into(),
            None,
        )
        .await;
        peer_b.wait_linked(Duration::from_secs(5)).await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;

        peer_orch
            .bus()
            .publish_from(
                ModuleKey::new("local/peer-worker"),
                Some("node-1@abc12345".into()),
                "local/test#pub",
                b"peer-broadcast".to_vec(),
                PublishOptions {
                    target: PublishTarget::Broadcast,
                    ..PublishOptions::default()
                },
            )
            .await
            .unwrap();
        wait_seen(&center_seen, Duration::from_secs(3), |items| {
            items
                .iter()
                .any(|(ch, body)| ch == "local/test#pub" && body == "peer-broadcast")
        })
        .await;
        wait_seen(&peer_b_seen, Duration::from_secs(3), |items| {
            items
                .iter()
                .any(|(ch, body)| ch == "local/test#pub" && body == "peer-broadcast")
        })
        .await;

        peer_orch
            .bus()
            .publish_from(
                ModuleKey::new("local/peer-worker"),
                Some("node-1@abc12345".into()),
                "local/test#pub",
                b"center-only".to_vec(),
                PublishOptions {
                    target: PublishTarget::Center,
                    ..PublishOptions::default()
                },
            )
            .await
            .unwrap();
        wait_seen(&center_seen, Duration::from_secs(3), |items| {
            items
                .iter()
                .any(|(ch, body)| ch == "local/test#pub" && body == "center-only")
        })
        .await;
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(
            !peer_b_seen
                .lock()
                .unwrap()
                .iter()
                .any(|(_, body)| body == "center-only")
        );
        peer_b.shutdown().await;

        drop(online_token);
        peer.shutdown().await;
        let left = tokio::time::timeout(Duration::from_secs(5), guest_live.next())
            .await
            .unwrap()
            .unwrap();
        assert!(!left.alive);
        assert_eq!(left.peer.as_deref(), Some("node-1@abc12345"));
        drop(guest_live);

        center.shutdown().await;
    }
}
