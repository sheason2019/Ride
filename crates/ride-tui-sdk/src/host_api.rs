//! Ergonomic Rust wrappers around the `ride:tui-view/host-api` WIT imports.

use serde::Serialize;
use serde::de::DeserializeOwned;

#[cfg(target_arch = "wasm32")]
mod imp {
    use crate::types::{HostAction, LogLevel};
    use crate::wit_guest::ride::tui_view::host_api as wit;

    impl From<LogLevel> for wit::LogLevel {
        fn from(value: LogLevel) -> Self {
            match value {
                LogLevel::Debug => Self::Debug,
                LogLevel::Info => Self::Info,
                LogLevel::Warn => Self::Warn,
                LogLevel::Error => Self::Error,
            }
        }
    }

    impl From<HostAction> for wit::HostAction {
        fn from(value: HostAction) -> Self {
            match value {
                HostAction::OpenManager => Self::OpenManager,
                HostAction::Quit => Self::Quit,
            }
        }
    }

    pub fn log(level: LogLevel, msg: &str) {
        wit::log(level.into(), msg);
    }

    pub fn rpc_call(
        target_bundle: &str,
        target_module: &str,
        channel: &str,
        payload_json: &str,
    ) -> Result<String, String> {
        wit::rpc_call(target_bundle, target_module, channel, payload_json)
    }

    pub fn ext_http(
        target_bundle: &str,
        target_module: &str,
        method: &str,
        path: &str,
        query: &[(String, String)],
        body: &[u8],
    ) -> Result<(u16, Vec<u8>), String> {
        wit::ext_http(target_bundle, target_module, method, path, query, body)
    }

    pub fn stream_open(
        target_bundle: &str,
        target_module: &str,
        channel: &str,
        filter_json: Option<&str>,
    ) -> Result<u64, String> {
        wit::stream_open(target_bundle, target_module, channel, filter_json)
    }

    pub fn stream_close(sub_id: u64) {
        wit::stream_close(sub_id);
    }

    pub fn storage_get(key: &str) -> Result<Option<String>, String> {
        wit::storage_get(key)
    }

    pub fn storage_set(key: &str, value: &str) -> Result<(), String> {
        wit::storage_set(key, value)
    }

    pub fn storage_remove(key: &str) -> Result<(), String> {
        wit::storage_remove(key)
    }

    pub fn topic_get(topic: &str) -> Result<Option<String>, String> {
        wit::topic_get(topic)
    }

    pub fn topic_set(topic: &str, payload_json: &str) -> Result<(), String> {
        wit::topic_set(topic, payload_json)
    }

    pub fn navigate(route_path: &str, params_json: Option<&str>) -> Result<(), String> {
        wit::navigate(route_path, params_json)
    }

    pub fn open_modal(route_path: &str, params_json: Option<&str>) -> Result<(), String> {
        wit::open_modal(route_path, params_json)
    }

    pub fn close_modal() -> Result<(), String> {
        wit::close_modal()
    }

    pub fn go_back() -> Result<(), String> {
        wit::go_back()
    }

    pub fn toast(level: LogLevel, msg: &str) {
        wit::toast(level.into(), msg);
    }

    pub fn clipboard_write(text: &str) -> Result<(), String> {
        wit::clipboard_write(text)
    }

    pub fn clipboard_read_text() -> Result<Option<String>, String> {
        wit::clipboard_read_text()
    }

    pub fn clipboard_read_image() -> Result<Option<Vec<u8>>, String> {
        wit::clipboard_read_image()
    }

    pub fn request_host_action(action: HostAction) -> Result<(), String> {
        wit::request_host_action(action.into())
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod imp {
    use crate::types::{HostAction, LogLevel};

    fn unavailable() -> String {
        "host-api is only available inside a wasm32-wasip2 TUI guest".to_string()
    }

    pub fn log(_level: LogLevel, _msg: &str) {}

    pub fn rpc_call(
        _target_bundle: &str,
        _target_module: &str,
        _channel: &str,
        _payload_json: &str,
    ) -> Result<String, String> {
        Err(unavailable())
    }

    pub fn ext_http(
        _target_bundle: &str,
        _target_module: &str,
        _method: &str,
        _path: &str,
        _query: &[(String, String)],
        _body: &[u8],
    ) -> Result<(u16, Vec<u8>), String> {
        Err(unavailable())
    }

    pub fn stream_open(
        _target_bundle: &str,
        _target_module: &str,
        _channel: &str,
        _filter_json: Option<&str>,
    ) -> Result<u64, String> {
        Err(unavailable())
    }

    pub fn stream_close(_sub_id: u64) {}

    pub fn storage_get(_key: &str) -> Result<Option<String>, String> {
        Err(unavailable())
    }

    pub fn storage_set(_key: &str, _value: &str) -> Result<(), String> {
        Err(unavailable())
    }

    pub fn storage_remove(_key: &str) -> Result<(), String> {
        Err(unavailable())
    }

    pub fn topic_get(_topic: &str) -> Result<Option<String>, String> {
        Err(unavailable())
    }

    pub fn topic_set(_topic: &str, _payload_json: &str) -> Result<(), String> {
        Err(unavailable())
    }

    pub fn navigate(_route_path: &str, _params_json: Option<&str>) -> Result<(), String> {
        Err(unavailable())
    }

    pub fn open_modal(_route_path: &str, _params_json: Option<&str>) -> Result<(), String> {
        Err(unavailable())
    }

    pub fn close_modal() -> Result<(), String> {
        Err(unavailable())
    }

    pub fn go_back() -> Result<(), String> {
        Err(unavailable())
    }

    pub fn toast(_level: LogLevel, _msg: &str) {}

    pub fn clipboard_write(_text: &str) -> Result<(), String> {
        Err(unavailable())
    }

    pub fn clipboard_read_text() -> Result<Option<String>, String> {
        Err(unavailable())
    }

    pub fn clipboard_read_image() -> Result<Option<Vec<u8>>, String> {
        Err(unavailable())
    }

    pub fn request_host_action(_action: HostAction) -> Result<(), String> {
        Err(unavailable())
    }
}

pub use imp::{
    clipboard_read_image, clipboard_read_text, clipboard_write, close_modal, ext_http, go_back,
    log, navigate, open_modal, request_host_action, rpc_call, storage_get, storage_remove,
    storage_set, stream_close, stream_open, toast, topic_get, topic_set,
};

pub fn rpc_call_json<Req: Serialize, Resp: DeserializeOwned>(
    target_bundle: &str,
    target_module: &str,
    channel: &str,
    payload: &Req,
) -> Result<Resp, String> {
    let raw = serde_json::to_string(payload).map_err(|err| err.to_string())?;
    let reply = rpc_call(target_bundle, target_module, channel, &raw)?;
    serde_json::from_str(&reply).map_err(|err| err.to_string())
}

pub fn topic_get_json<T: DeserializeOwned>(topic: &str) -> Result<Option<T>, String> {
    match topic_get(topic)? {
        Some(raw) => serde_json::from_str(&raw)
            .map(Some)
            .map_err(|e| e.to_string()),
        None => Ok(None),
    }
}

pub fn topic_set_json<T: Serialize>(topic: &str, payload: &T) -> Result<(), String> {
    let raw = serde_json::to_string(payload).map_err(|err| err.to_string())?;
    topic_set(topic, &raw)
}
