//! The code-bundle door on the client side, over the shared socket.
//!
//! Every call rides `kernel::bundles` on the one WebSocket this client already
//! holds: the request shape, the auth, and the reply routing all live in
//! `ride_kernel::bundle::channel`, so a shell and a Wasm-backed client knock on
//! the same door with one implementation — and so does `ride bundle`.

use crate::client::KernelClient;
use ride_kernel::BusError;
use ride_kernel::bundle::channel::BundleChannel;
use ride_kernel::bundle::{BundleReport, BundleView};
use serde_json::Value;
use tokio::sync::watch;

impl KernelClient {
    /// The client orchestrator always carries the near end of the bundle
    /// channel; its absence is a boot bug, not a state a caller handles.
    fn bundle_channel(&self) -> BundleChannel {
        self.orchestrator()
            .bundle_channel()
            .expect("a client orchestrator carries the bundle channel")
    }

    /// The latest listing, pushed whenever the daemon broadcasts a change.
    pub fn bundles_stream(&self) -> watch::Receiver<Option<Vec<BundleView>>> {
        self.bundle_channel().watch()
    }

    /// The protocol version, what is mounted, and every installed bundle.
    pub async fn version(&self) -> Result<Value, BusError> {
        self.bundle_channel().version().await
    }

    pub async fn bundles(&self) -> Result<Vec<BundleView>, BusError> {
        self.bundle_channel().list().await
    }

    pub async fn bundles_install(
        &self,
        zip: Vec<u8>,
        approve: &[String],
    ) -> Result<BundleReport, BusError> {
        self.bundle_channel().install(zip, approve).await
    }

    pub async fn bundles_set_enabled(
        &self,
        name: &str,
        enabled: bool,
        approve: &[String],
    ) -> Result<BundleReport, BusError> {
        self.bundle_channel()
            .set_enabled(name, enabled, approve)
            .await
    }

    pub async fn bundles_remove(&self, name: &str, purge: bool) -> Result<Value, BusError> {
        self.bundle_channel().remove(name, purge).await
    }
}
