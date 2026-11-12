//! Strongly-typed lifecycle and gateway exports implemented over the existing
//! server handlers while the legacy bus is still present.

use crate::exports::ride::kernel::http_gateway::{
    ExecStep, Guest as HttpGatewayGuest, HttpRequest, HttpResponse,
};
use crate::exports::ride::kernel::task::Guest as TaskGuest;
use crate::exports::ride::kernel::workspace::{Guest as WorkspaceGuest, WorkspaceInit};
use crate::exports::ride::kernel::ws_gateway::{Guest as WsGatewayGuest, WsOpen};
use crate::{BusError, CallContext, Frame, StdComponent, wit_stream};
use base64::Engine;

impl TaskGuest for StdComponent {
    async fn pump() {
        crate::rt::pump_forever().await;
    }
}

impl WorkspaceGuest for StdComponent {
    async fn open(init: WorkspaceInit) -> Result<(), BusError> {
        let config = serde_json::from_str(&init.config_json)
            .map_err(|err| BusError::invalid(err.to_string()))?;
        let open = crate::daemon::WorkspaceOpenInit {
            config,
            bundle_host_dir: std::path::PathBuf::from(init.bundle_host_dir),
            machine_code: init.machine_code,
            host_os: init.host_os,
            host_arch: init.host_arch,
        };
        let frame = Frame::json("workspace.open", &open)?;
        crate::wasm_server::handle_call(CallContext::default(), "workspace.open".into(), frame)
            .await
            .map(drop)
    }
}

impl HttpGatewayGuest for StdComponent {
    async fn handle(req: HttpRequest) -> Result<HttpResponse, BusError> {
        let wire = crate::wasm_server::WireHttpRequest {
            method: req.method,
            path: req.path,
            query: req.query,
            headers: req.headers,
            body_b64: base64::engine::general_purpose::STANDARD.encode(req.body),
        };
        let frame = Frame::json("http.handle", &wire)?;
        let out =
            crate::wasm_server::handle_call(CallContext::default(), "http.handle".into(), frame)
                .await?;
        let wire: crate::wasm_server::WireHttpResponse = out.decode()?;
        let body = base64::engine::general_purpose::STANDARD
            .decode(wire.body_b64.as_bytes())
            .map_err(|err| BusError::invalid(err.to_string()))?;
        Ok(HttpResponse {
            status: wire.status,
            headers: wire.headers,
            body,
        })
    }

    async fn exec_line(task_id: String, line: Vec<u8>) -> Result<ExecStep, BusError> {
        let out = crate::wasm_server::handle_call(
            CallContext::default(),
            "http.exec.line".into(),
            Frame::new(task_id, line),
        )
        .await?;
        Ok(ExecStep {
            done: out.head == "done",
            body: out.body,
        })
    }

    async fn exec_eof(task_id: String, rest: Vec<u8>) -> Result<Vec<u8>, BusError> {
        let out = crate::wasm_server::handle_call(
            CallContext::default(),
            "http.exec.eof".into(),
            Frame::new(task_id, rest),
        )
        .await?;
        Ok(out.body)
    }
}

impl WsGatewayGuest for StdComponent {
    async fn open(
        req: WsOpen,
    ) -> Result<wit_bindgen::StreamReader<Result<String, BusError>>, BusError> {
        let wire = crate::rt::WireWsOpen {
            conn_id: req.conn_id,
            path: req.path,
            query: req.query,
            headers: req.headers,
        };
        let frame = Frame::json("http.ws", &wire)?;
        let mut source = crate::wasm_server::handle_open("http.ws".into(), frame).await?;
        let (mut writer, reader) = wit_stream::new::<Result<String, BusError>>();
        crate::rt::spawn(async move {
            while let Some(item) = source.next().await {
                let item = item.map(|frame| String::from_utf8_lossy(&frame.body).into_owned());
                if writer.write_one(item).await.is_some() {
                    break;
                }
            }
        });
        Ok(reader)
    }

    async fn inbound(conn_id: String, text: String) -> Result<(), BusError> {
        crate::wasm_server::handle_call(
            CallContext::default(),
            "http.ws.in".into(),
            Frame::new(conn_id, text.into_bytes()),
        )
        .await
        .map(drop)
    }

    async fn close(conn_id: String) -> Result<(), BusError> {
        crate::wasm_server::handle_call(
            CallContext::default(),
            "http.ws.close".into(),
            Frame::new(conn_id, Vec::new()),
        )
        .await
        .map(drop)
    }
}

async fn client_call<T: serde::de::DeserializeOwned>(
    target: &str,
    frame: Frame,
) -> Result<T, BusError> {
    let out = crate::wasm_client::handle_call(target.into(), frame).await?;
    out.decode()
}

async fn client_unit(target: &str, frame: Frame) -> Result<(), BusError> {
    crate::wasm_client::handle_call(target.into(), frame)
        .await
        .map(drop)
}

fn watch_event(frame: Frame) -> Option<crate::exports::ride::kernel::client::WatchEvent> {
    use crate::exports::ride::kernel::client::WatchEvent;
    match frame.head.as_str() {
        "agents" => serde_json::from_slice(&frame.body)
            .ok()
            .map(WatchEvent::Agents),
        "models" => serde_json::from_slice(&frame.body)
            .ok()
            .map(WatchEvent::Models),
        "resources" => serde_json::from_slice(&frame.body)
            .ok()
            .map(WatchEvent::Resources),
        "errors" => serde_json::from_slice(&frame.body)
            .ok()
            .map(WatchEvent::Errors),
        "history" => serde_json::from_slice(&frame.body)
            .ok()
            .map(WatchEvent::History),
        "screen" => serde_json::from_slice(&frame.body)
            .ok()
            .map(WatchEvent::Screen),
        _ => None,
    }
}

fn text_event(frame: Frame) -> Option<Result<String, BusError>> {
    Some(Ok(String::from_utf8_lossy(&frame.body).into_owned()))
}

fn map_stream<T: crate::wit_stream::StreamPayload + Send + 'static>(
    mut source: wit_bindgen::StreamReader<Result<Frame, BusError>>,
    map: fn(Frame) -> Option<T>,
    on_error: Option<T>,
) -> wit_bindgen::StreamReader<T> {
    let (mut writer, reader) = crate::wit_stream::new::<T>();
    crate::rt::spawn(async move {
        let mut on_error = on_error;
        while let Some(item) = source.next().await {
            let value = match item {
                Ok(frame) => match map(frame) {
                    Some(value) => value,
                    None => continue,
                },
                Err(_) => match on_error.take() {
                    Some(value) => value,
                    None => break,
                },
            };
            if writer.write_one(value).await.is_some() {
                break;
            }
        }
    });
    reader
}

impl crate::exports::ride::kernel::client::Guest for StdComponent {
    async fn meta() -> crate::exports::ride::kernel::client::ClientMeta {
        client_call("client.meta", Frame::empty())
            .await
            .unwrap_or_else(|_| crate::exports::ride::kernel::client::ClientMeta {
                efforts: Vec::new(),
                api_types: Vec::new(),
                default_api_type: String::new(),
                menu_items: Vec::new(),
                slash_count: 0,
            })
    }

    async fn menu_matching(input: String) -> crate::exports::ride::kernel::client::MenuMatches {
        client_call("client.menu_matching", Frame::new(input, Vec::new()))
            .await
            .unwrap_or_else(|_| crate::exports::ride::kernel::client::MenuMatches {
                raw_json: String::new(),
                items: Vec::new(),
            })
    }

    async fn resolve_slash(
        line: String,
        selected: u64,
    ) -> Option<crate::exports::ride::kernel::client::SlashResolution> {
        let frame = Frame::json(
            "client.resolve_slash",
            &serde_json::json!({ "line": line, "selected": selected }),
        )
        .ok()?;
        client_call("client.resolve_slash", frame)
            .await
            .ok()
            .flatten()
    }

    async fn config_issues(raw_config: String) -> Result<String, BusError> {
        let out = crate::wasm_client::handle_call(
            "client.config_issues".into(),
            Frame::new("", raw_config.into_bytes()),
        )
        .await?;
        String::from_utf8(out.body).map_err(|err| BusError::invalid(err.to_string()))
    }

    async fn is_safe_relative(path: String) -> bool {
        crate::wasm_client::handle_call(
            "client.is_safe_relative".into(),
            Frame::new(path, Vec::new()),
        )
        .await
        .map(|out| out.head == "true")
        .unwrap_or(false)
    }

    async fn token_count(n: u64) -> String {
        crate::wasm_client::handle_call(
            "client.token_count".into(),
            Frame::new(n.to_string(), Vec::new()),
        )
        .await
        .map(|out| String::from_utf8_lossy(&out.body).into_owned())
        .unwrap_or_default()
    }

    async fn content_path(bytes: Vec<u8>) -> String {
        crate::wasm_client::handle_call("client.content_path".into(), Frame::new("", bytes))
            .await
            .map(|out| String::from_utf8_lossy(&out.body).into_owned())
            .unwrap_or_default()
    }

    async fn fixture_create(
        spec_json: String,
    ) -> Result<crate::exports::ride::kernel::client::HistorySummary, BusError> {
        client_call(
            "client.fixture.create",
            Frame::new("", spec_json.into_bytes()),
        )
        .await
    }

    async fn fixture_set_state(
        doc_id: u64,
        state_json: String,
    ) -> Result<crate::exports::ride::kernel::client::FixtureState, BusError> {
        let state: crate::runtime::Status =
            serde_json::from_str(&state_json).map_err(|err| BusError::invalid(err.to_string()))?;
        let frame = Frame::json(
            "client.fixture.set_state",
            &serde_json::json!({ "doc_id": doc_id, "state": state }),
        )?;
        client_call("client.fixture.set_state", frame).await
    }

    async fn fixture_slot_at(
        doc_id: u64,
        index: u64,
    ) -> Option<crate::exports::ride::kernel::client::RowSlot> {
        let frame = Frame::json(
            "client.fixture.slot_at",
            &serde_json::json!({ "doc_id": doc_id, "index": index }),
        )
        .ok()?;
        client_call("client.fixture.slot_at", frame)
            .await
            .ok()
            .flatten()
    }

    async fn init(
        cfg: crate::exports::ride::kernel::client::ClientInit,
    ) -> Result<String, BusError> {
        #[derive(serde::Deserialize)]
        struct InitResult {
            url: String,
        }
        let frame = Frame::json("client.init", &cfg)?;
        let out: InitResult = client_call("client.init", frame).await?;
        Ok(out.url)
    }

    async fn select(agent_id: String) -> Result<(), BusError> {
        client_unit("client.select", Frame::new(agent_id, Vec::new())).await
    }

    async fn unselect() -> Result<(), BusError> {
        client_unit("client.unselect", Frame::empty()).await
    }

    async fn rescreen(agent_id: String) -> Result<(), BusError> {
        client_unit("client.rescreen", Frame::new(agent_id, Vec::new())).await
    }

    async fn refresh_pending(agent_id: String) -> Result<(), BusError> {
        client_unit("client.refresh_pending", Frame::new(agent_id, Vec::new())).await
    }

    async fn slot_at(
        agent_id: String,
        index: u64,
    ) -> Result<Option<crate::exports::ride::kernel::client::RowSlot>, BusError> {
        let frame = Frame::json(
            "client.slot_at",
            &serde_json::json!({ "agent_id": agent_id, "index": index }),
        )?;
        client_call("client.slot_at", frame).await
    }

    async fn media_size(context: String, path: String) -> Result<Option<(u32, u32)>, BusError> {
        let frame = Frame::json(
            "client.media_size",
            &serde_json::json!({ "context": context, "path": path }),
        )?;
        client_call("client.media_size", frame).await
    }

    async fn media_path(context: String, path: String) -> Result<String, BusError> {
        let frame = Frame::json(
            "client.media_path",
            &serde_json::json!({ "context": context, "path": path }),
        )?;
        client_call("client.media_path", frame).await
    }

    async fn media_read(context: String, path: String) -> Result<Vec<u8>, BusError> {
        let frame = Frame::json(
            "client.media_read",
            &serde_json::json!({ "context": context, "path": path }),
        )?;
        let out = crate::wasm_client::handle_call("client.media_read".into(), frame).await?;
        Ok(out.body)
    }

    async fn export_agent(agent_id: String) -> Result<Vec<u8>, BusError> {
        let out = crate::wasm_client::handle_call(
            "client.export_agent".into(),
            Frame::new(agent_id, Vec::new()),
        )
        .await?;
        Ok(out.body)
    }

    async fn import_bundle(bytes: Vec<u8>) -> Result<String, BusError> {
        let out =
            crate::wasm_client::handle_call("client.import_bundle".into(), Frame::new("", bytes))
                .await?;
        String::from_utf8(out.body).map_err(|err| BusError::invalid(err.to_string()))
    }

    async fn prompts_apply(agent_id: String, update: String) -> Result<(), BusError> {
        let frame = Frame::json(
            "client.prompts_apply",
            &serde_json::json!({ "agent_id": agent_id, "update": update }),
        )?;
        client_unit("client.prompts_apply", frame).await
    }

    async fn command(cmd_json: String) -> Result<String, BusError> {
        let out = crate::wasm_client::handle_call(
            "client.command".into(),
            Frame::new("", cmd_json.into_bytes()),
        )
        .await?;
        String::from_utf8(out.body).map_err(|err| BusError::invalid(err.to_string()))
    }

    async fn watch() -> Result<
        wit_bindgen::StreamReader<
            Result<crate::exports::ride::kernel::client::WatchEvent, BusError>,
        >,
        BusError,
    > {
        let source = crate::wasm_client::handle_open("client.watch".into(), Frame::empty()).await?;
        Ok(map_stream(
            source,
            |frame| watch_event(frame).map(Ok),
            Some(Err(BusError::internal("client watch stream failed"))),
        ))
    }

    async fn watch_row(
        agent_id: String,
        index: u64,
    ) -> Result<wit_bindgen::StreamReader<bool>, BusError> {
        let frame = Frame::json(
            "client.watch_row",
            &serde_json::json!({ "agent_id": agent_id, "index": index }),
        )?;
        let source = crate::wasm_client::handle_open("client.watch_row".into(), frame).await?;
        Ok(map_stream(source, |_| Some(true), Some(true)))
    }

    async fn agents_stream() -> Result<wit_bindgen::StreamReader<Result<String, BusError>>, BusError>
    {
        let source =
            crate::wasm_client::handle_open("client.agents_stream".into(), Frame::empty()).await?;
        Ok(map_stream(
            source,
            text_event,
            Some(Err(BusError::internal("client agents stream failed"))),
        ))
    }

    async fn prompts_stream(
        agent_id: String,
    ) -> Result<wit_bindgen::StreamReader<Result<String, BusError>>, BusError> {
        let source = crate::wasm_client::handle_open(
            "client.prompts_stream".into(),
            Frame::new(agent_id, Vec::new()),
        )
        .await?;
        Ok(map_stream(
            source,
            text_event,
            Some(Err(BusError::internal("client prompts stream failed"))),
        ))
    }
}
