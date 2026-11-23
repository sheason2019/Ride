//! The code-bundle door on the client side, delegated to the kernel's native
//! HTTP client. The request shape, session, and error handling live in
//! `ride_kernel::http_client`, so a shell and a Wasm-backed client knock on the
//! same door with one implementation.

use crate::client::KernelClient;
use ride_kernel::BusError;
use ride_kernel::http_client::KernelHttpClient;

impl KernelClient {
    fn kernel_http(&self) -> KernelHttpClient {
        KernelHttpClient::new(self.url(), self.credential().clone())
    }

    /// One request to the daemon this client is attached to.
    pub async fn bundle_request(
        &self,
        method: &str,
        path: &str,
        body: Option<Vec<u8>>,
    ) -> Result<serde_json::Value, BusError> {
        self.kernel_http().request(method, path, body).await
    }

    pub async fn bundles(&self) -> Result<serde_json::Value, BusError> {
        self.kernel_http().bundles().await
    }

    pub async fn bundles_install(
        &self,
        zip: Vec<u8>,
        approve: &[String],
    ) -> Result<serde_json::Value, BusError> {
        self.kernel_http().bundles_install(zip, approve).await
    }

    pub async fn bundles_set_enabled(
        &self,
        name: &str,
        enabled: bool,
    ) -> Result<serde_json::Value, BusError> {
        self.kernel_http().bundles_set_enabled(name, enabled).await
    }

    pub async fn bundles_remove(
        &self,
        name: &str,
        purge: bool,
    ) -> Result<serde_json::Value, BusError> {
        self.kernel_http().bundles_remove(name, purge).await
    }
}
