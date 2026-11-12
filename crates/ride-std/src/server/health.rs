//! Server-side process resource sampling and WebSocket stream.

use crate::platform::rt::{ResourceSnapshot, sleep, spawn, sys_info};
use crate::platform::wire::json_stream;
use futures::Stream;
use futures::stream::BoxStream;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;

pub struct ResourceHub {
    sender: watch::Sender<ResourceSnapshot>,
}

impl ResourceHub {
    pub fn new() -> Arc<Self> {
        let (sender, mut receiver) = watch::channel(ResourceSnapshot::default());
        let hub = Arc::new(Self { sender });
        let weak_hub = Arc::downgrade(&hub);
        spawn(async move {
            if let Some(hub) = weak_hub.upgrade() {
                hub.publish(sys_info().await);
            }
            loop {
                tokio::select! {
                    _ = sleep(Duration::from_secs(1)) => {
                        let Some(hub) = weak_hub.upgrade() else {
                            break;
                        };
                        hub.publish(sys_info().await);
                    }
                    changed = receiver.changed() => {
                        if changed.is_err() {
                            break;
                        }
                    }
                }
            }
        });
        hub
    }

    pub fn subscribe(&self) -> watch::Receiver<ResourceSnapshot> {
        self.sender.subscribe()
    }

    fn publish(&self, snapshot: ResourceSnapshot) -> bool {
        self.sender.send_if_modified(|current| {
            if *current == snapshot {
                false
            } else {
                *current = snapshot;
                true
            }
        })
    }

    fn snapshots(&self) -> impl Stream<Item = ResourceSnapshot> + Send + use<> {
        let mut resources = self.subscribe();
        async_stream::stream! {
            loop {
                let snapshot = *resources.borrow_and_update();
                yield snapshot;
                if resources.changed().await.is_err() {
                    break;
                }
            }
        }
    }
}

pub(crate) fn ws_events(hub: &Arc<ResourceHub>) -> BoxStream<'static, String> {
    json_stream(hub.snapshots())
}
