//! Strongly-typed lifecycle and gateway exports implemented over the existing
//! server handlers while the legacy bus is still present.

use crate::exports::ride::kernel::http_gateway::{
    ExecStep, Guest as HttpGatewayGuest, HttpRequest, HttpResponse,
};
use crate::exports::ride::kernel::task::Guest as TaskGuest;
use crate::exports::ride::kernel::workspace::{Guest as WorkspaceGuest, WorkspaceInit};
use crate::exports::ride::kernel::ws_gateway::{Guest as WsGatewayGuest, WsOpen};
use crate::{BusError, StdComponent};

impl TaskGuest for StdComponent {
    async fn pump() {
        crate::rt::pump_forever().await;
    }
}

impl WorkspaceGuest for StdComponent {
    async fn open(init: WorkspaceInit) -> Result<(), BusError> {
        crate::wasm_server::open_workspace(init).await
    }
}

impl HttpGatewayGuest for StdComponent {
    async fn handle(req: HttpRequest) -> Result<HttpResponse, BusError> {
        crate::wasm_server::handle_http(req).await
    }

    async fn exec_line(task_id: String, line: Vec<u8>) -> Result<ExecStep, BusError> {
        crate::wasm_server::exec_line(task_id, line)
    }

    async fn exec_eof(task_id: String, rest: Vec<u8>) -> Result<Vec<u8>, BusError> {
        crate::wasm_server::exec_eof(task_id, rest)
    }
}

impl WsGatewayGuest for StdComponent {
    async fn open(
        req: WsOpen,
    ) -> Result<wit_bindgen::StreamReader<Result<String, BusError>>, BusError> {
        crate::wasm_server::open_ws(req).await
    }

    async fn inbound(conn_id: String, text: String) -> Result<(), BusError> {
        crate::wasm_server::ws_inbound(conn_id, text)
    }

    async fn close(conn_id: String) -> Result<(), BusError> {
        crate::wasm_server::ws_close(conn_id)
    }
}

impl crate::exports::ride::kernel::client::Guest for StdComponent {
    async fn meta() -> crate::exports::ride::kernel::client::ClientMeta {
        crate::wasm_client::meta()
    }

    async fn menu_matching(input: String) -> crate::exports::ride::kernel::client::MenuMatches {
        crate::wasm_client::menu_matching(input)
    }

    async fn resolve_slash(
        line: String,
        selected: u64,
    ) -> Option<crate::exports::ride::kernel::client::SlashResolution> {
        crate::wasm_client::resolve_slash(line, selected)
    }

    async fn config_issues(raw_config: String) -> Result<String, BusError> {
        crate::wasm_client::config_issues(raw_config)
    }

    async fn is_safe_relative(path: String) -> bool {
        crate::wasm_client::is_safe_relative(path)
    }

    async fn token_count(n: u64) -> String {
        crate::wasm_client::token_count(n)
    }

    async fn content_path(bytes: Vec<u8>) -> String {
        crate::wasm_client::content_path(bytes)
    }

    async fn fixture_create(
        spec_json: String,
    ) -> Result<crate::exports::ride::kernel::client::HistorySummary, BusError> {
        crate::wasm_client::fixture_create(spec_json)
    }

    async fn fixture_set_state(
        doc_id: u64,
        state_json: String,
    ) -> Result<crate::exports::ride::kernel::client::FixtureState, BusError> {
        crate::wasm_client::fixture_set_state(doc_id, state_json)
    }

    async fn fixture_slot_at(
        doc_id: u64,
        index: u64,
    ) -> Option<crate::exports::ride::kernel::client::RowSlot> {
        crate::wasm_client::fixture_slot_at(doc_id, index)
    }

    async fn init(
        cfg: crate::exports::ride::kernel::client::ClientInit,
    ) -> Result<String, BusError> {
        crate::wasm_client::init(cfg).await
    }

    async fn select(agent_id: String) -> Result<(), BusError> {
        crate::wasm_client::select(agent_id)
    }

    async fn unselect() -> Result<(), BusError> {
        crate::wasm_client::unselect()
    }

    async fn rescreen(agent_id: String) -> Result<(), BusError> {
        crate::wasm_client::rescreen(agent_id)
    }

    async fn refresh_pending(agent_id: String) -> Result<(), BusError> {
        crate::wasm_client::refresh_pending(agent_id)
    }

    async fn slot_at(
        agent_id: String,
        index: u64,
    ) -> Result<Option<crate::exports::ride::kernel::client::RowSlot>, BusError> {
        crate::wasm_client::slot_at(agent_id, index)
    }

    async fn media_size(context: String, path: String) -> Result<Option<(u32, u32)>, BusError> {
        crate::wasm_client::media_size(context, path)
    }

    async fn media_path(context: String, path: String) -> Result<String, BusError> {
        crate::wasm_client::media_path(context, path).await
    }

    async fn media_read(context: String, path: String) -> Result<Vec<u8>, BusError> {
        crate::wasm_client::media_read(context, path).await
    }

    async fn export_agent(agent_id: String) -> Result<Vec<u8>, BusError> {
        crate::wasm_client::export_agent(agent_id).await
    }

    async fn import_bundle(bytes: Vec<u8>) -> Result<String, BusError> {
        crate::wasm_client::import_bundle(bytes).await
    }

    async fn prompts_apply(agent_id: String, update: String) -> Result<(), BusError> {
        crate::wasm_client::prompts_apply(agent_id, update).await
    }

    async fn command(cmd_json: String) -> Result<String, BusError> {
        crate::wasm_client::command(cmd_json).await
    }

    async fn watch() -> Result<
        wit_bindgen::StreamReader<
            Result<crate::exports::ride::kernel::client::WatchEvent, BusError>,
        >,
        BusError,
    > {
        crate::wasm_client::watch()
    }

    async fn watch_row(
        agent_id: String,
        index: u64,
    ) -> Result<wit_bindgen::StreamReader<bool>, BusError> {
        crate::wasm_client::watch_row(agent_id, index)
    }

    async fn agents_stream() -> Result<wit_bindgen::StreamReader<Result<String, BusError>>, BusError>
    {
        crate::wasm_client::agents_stream()
    }

    async fn prompts_stream(
        agent_id: String,
    ) -> Result<wit_bindgen::StreamReader<Result<String, BusError>>, BusError> {
        crate::wasm_client::prompts_stream(agent_id)
    }
}
