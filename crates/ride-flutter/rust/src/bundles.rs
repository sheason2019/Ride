//! The bundle surface as the Flutter layer reads it: the listing the daemon
//! broadcasts, and the four commands a screen sends back.
//!
//! Every shape here is plain JSON, like the rest of this bridge: what a screen
//! draws is shaped in Dart, and the Rust side only turns a typed kernel value
//! into the fields a screen names.

use std::sync::Arc;

use tokio::runtime::Handle;

use crate::api::{Failure, Inner};
use crate::engine::DaemonClient;
use ride_kernel::bundle::{BundleReport, BundleView};
use serde_json::{Value, json};

/// What one bridge call answers with: JSON text, or the failure a screen shows.
pub(crate) type BundleReply = Result<String, Failure>;

/// One bundle as the settings page reads it.
pub(crate) fn view_json(view: &BundleView) -> Value {
    serde_json::to_value(view).unwrap_or(Value::Null)
}

/// The whole listing, or `null` before the first one arrives.
pub(crate) fn views(list: &Option<Vec<BundleView>>) -> Value {
    list.as_ref()
        .map(|bundles| Value::Array(bundles.iter().map(view_json).collect()))
        .unwrap_or(Value::Null)
}

fn report_json(report: &BundleReport) -> Value {
    serde_json::to_value(report).unwrap_or(Value::Null)
}

fn approves(cmd: &Value) -> Vec<String> {
    cmd["approve"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect()
}

/// One bundle command: list, enable, disable, or remove.
pub(crate) async fn run(client: &DaemonClient, kind: &str, cmd: &Value) -> Result<String, Failure> {
    match kind {
        "bundles_list" => {
            let bundles = client.bundles().await?;
            let list: Vec<Value> = bundles.iter().map(view_json).collect();
            Ok(json!({ "bundles": list }).to_string())
        }
        "bundle_enable" => {
            let name = cmd["name"].as_str().unwrap_or_default();
            let report = client
                .bundles_set_enabled(name, true, &approves(cmd))
                .await?;
            Ok(json!({ "report": report_json(&report) }).to_string())
        }
        "bundle_disable" => {
            let name = cmd["name"].as_str().unwrap_or_default();
            let report = client.bundles_set_enabled(name, false, &[]).await?;
            Ok(json!({ "report": report_json(&report) }).to_string())
        }
        "bundle_remove" => {
            let name = cmd["name"].as_str().unwrap_or_default();
            let purge = cmd["purge"].as_bool().unwrap_or(false);
            let removed = client.bundles_remove(name, purge).await?;
            Ok(json!({ "removed": removed }).to_string())
        }
        "bundle_install_url" => {
            let spec = cmd["spec"].as_str().unwrap_or_default();
            let report = client.bundles_install_url(spec, &approves(cmd)).await?;
            Ok(json!({ "report": report_json(&report) }).to_string())
        }
        "bundle_upgrade" => {
            let name = cmd["name"].as_str().unwrap_or_default();
            let report = client.bundles_upgrade(name, &approves(cmd)).await?;
            Ok(json!({ "report": report_json(&report) }).to_string())
        }
        "bundle_version" => {
            let daemon = client.version().await.ok();
            Ok(json!({
                "client": ride_kernel::BUILD_INFO,
                "daemon": daemon,
            })
            .to_string())
        }
        other => Err(Failure::invalid(format!("unknown bundle command {other}"))),
    }
}

/// Subscribes the screen to the bundle listing and engine readiness state.
pub(crate) fn watch_bundles(handle: &Handle, inner: &Arc<Inner>) {
    crate::api::forward(
        handle,
        inner,
        inner.client.bundles_stream(),
        "bundles",
        views,
    );
    crate::api::forward(
        handle,
        inner,
        inner.client.engine_ready_stream(),
        "engine_ready",
        |ready| Value::Bool(*ready),
    );
}

/// Installing a bundle the screen picked: the zip's bytes, and nothing else.
pub(crate) async fn install(
    client: &DaemonClient,
    bytes: Vec<u8>,
    approve: Vec<String>,
) -> BundleReply {
    let report = client.bundles_install(bytes, &approve).await?;
    Ok(json!({ "report": report_json(&report) }).to_string())
}
