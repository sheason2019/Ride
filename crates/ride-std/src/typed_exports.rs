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

impl crate::exports::ride::kernel::client::Guest for StdComponent {
    async fn meta() -> crate::exports::ride::kernel::client::ClientMeta {
        crate::exports::ride::kernel::client::ClientMeta {
            efforts: Vec::new(),
            api_types: Vec::new(),
            default_api_type: String::new(),
            menu_items: Vec::new(),
            slash_count: 0,
        }
    }

    async fn menu_matching(input: String) -> crate::exports::ride::kernel::client::MenuMatches {
        let _ = input;
        crate::exports::ride::kernel::client::MenuMatches {
            raw_json: String::new(),
            items: Vec::new(),
        }
    }

    async fn resolve_slash(
        line: String,
        selected: u64,
    ) -> Option<crate::exports::ride::kernel::client::SlashResolution> {
        let _ = (line, selected);
        None
    }

    async fn config_issues(raw_config: String) -> Result<String, BusError> {
        let _ = raw_config;
        Err(BusError::not_found("client.config_issues"))
    }

    async fn is_safe_relative(path: String) -> bool {
        let _ = path;
        false
    }

    async fn token_count(n: u64) -> String {
        let _ = n;
        String::new()
    }

    async fn content_path(bytes: Vec<u8>) -> String {
        let _ = bytes;
        String::new()
    }

    async fn fixture_create(
        spec_json: String,
    ) -> Result<crate::exports::ride::kernel::client::HistorySummary, BusError> {
        let _ = spec_json;
        Err(BusError::not_found("client.fixture_create"))
    }

    async fn fixture_set_state(
        doc_id: u64,
        state_json: String,
    ) -> Result<crate::exports::ride::kernel::client::FixtureState, BusError> {
        let _ = (doc_id, state_json);
        Err(BusError::not_found("client.fixture_set_state"))
    }

    async fn fixture_slot_at(
        doc_id: u64,
        index: u64,
    ) -> Option<crate::exports::ride::kernel::client::RowSlot> {
        let _ = (doc_id, index);
        None
    }

    async fn init(
        cfg: crate::exports::ride::kernel::client::ClientInit,
    ) -> Result<String, BusError> {
        let _ = cfg;
        Err(BusError::not_found("client.init"))
    }

    async fn select(agent_id: String) -> Result<(), BusError> {
        let _ = agent_id;
        Err(BusError::not_found("client.select"))
    }

    async fn unselect() -> Result<(), BusError> {
        Err(BusError::not_found("client.unselect"))
    }

    async fn rescreen(agent_id: String) -> Result<(), BusError> {
        let _ = agent_id;
        Err(BusError::not_found("client.rescreen"))
    }

    async fn refresh_pending(agent_id: String) -> Result<(), BusError> {
        let _ = agent_id;
        Err(BusError::not_found("client.refresh_pending"))
    }

    async fn slot_at(
        agent_id: String,
        index: u64,
    ) -> Result<Option<crate::exports::ride::kernel::client::RowSlot>, BusError> {
        let _ = (agent_id, index);
        Err(BusError::not_found("client.slot_at"))
    }

    async fn media_size(context: String, path: String) -> Result<Option<(u32, u32)>, BusError> {
        let _ = (context, path);
        Err(BusError::not_found("client.media_size"))
    }

    async fn media_path(context: String, path: String) -> Result<String, BusError> {
        let _ = (context, path);
        Err(BusError::not_found("client.media_path"))
    }

    async fn media_read(context: String, path: String) -> Result<Vec<u8>, BusError> {
        let _ = (context, path);
        Err(BusError::not_found("client.media_read"))
    }

    async fn export_agent(agent_id: String) -> Result<Vec<u8>, BusError> {
        let _ = agent_id;
        Err(BusError::not_found("client.export_agent"))
    }

    async fn import_bundle(bytes: Vec<u8>) -> Result<String, BusError> {
        let _ = bytes;
        Err(BusError::not_found("client.import_bundle"))
    }

    async fn prompts_apply(agent_id: String, update: String) -> Result<(), BusError> {
        let _ = (agent_id, update);
        Err(BusError::not_found("client.prompts_apply"))
    }

    async fn command(cmd_json: String) -> Result<String, BusError> {
        let _ = cmd_json;
        Err(BusError::not_found("client.command"))
    }

    async fn watch() -> Result<
        wit_bindgen::StreamReader<
            Result<crate::exports::ride::kernel::client::WatchEvent, BusError>,
        >,
        BusError,
    > {
        Err(BusError::not_found("client.watch"))
    }

    async fn watch_row(
        agent_id: String,
        index: u64,
    ) -> Result<wit_bindgen::StreamReader<bool>, BusError> {
        let _ = (agent_id, index);
        Err(BusError::not_found("client.watch_row"))
    }

    async fn agents_stream() -> Result<wit_bindgen::StreamReader<Result<String, BusError>>, BusError>
    {
        Err(BusError::not_found("client.agents_stream"))
    }

    async fn prompts_stream(
        agent_id: String,
    ) -> Result<wit_bindgen::StreamReader<Result<String, BusError>>, BusError> {
        let _ = agent_id;
        Err(BusError::not_found("client.prompts_stream"))
    }
}
