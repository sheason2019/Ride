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
        crate::platform::rt::pump_forever().await;
    }
}

impl WorkspaceGuest for StdComponent {
    async fn open(init: WorkspaceInit) -> Result<(), BusError> {
        crate::server::open_workspace(init).await
    }
}

impl HttpGatewayGuest for StdComponent {
    async fn handle(req: HttpRequest) -> Result<HttpResponse, BusError> {
        crate::server::handle_http(req).await
    }

    async fn exec_line(task_id: String, line: Vec<u8>) -> Result<ExecStep, BusError> {
        crate::server::exec_line(task_id, line)
    }

    async fn exec_eof(task_id: String, rest: Vec<u8>) -> Result<Vec<u8>, BusError> {
        crate::server::exec_eof(task_id, rest)
    }
}

impl WsGatewayGuest for StdComponent {
    async fn open(
        req: WsOpen,
    ) -> Result<wit_bindgen::StreamReader<Result<String, BusError>>, BusError> {
        crate::server::open_ws(req).await
    }

    async fn inbound(conn_id: String, text: String) -> Result<(), BusError> {
        crate::server::ws_inbound(conn_id, text)
    }

    async fn close(conn_id: String) -> Result<(), BusError> {
        crate::server::ws_close(conn_id)
    }
}

impl crate::exports::ride::kernel::client::Guest for StdComponent {
    async fn meta() -> crate::exports::ride::kernel::client::ClientMeta {
        crate::client::meta()
    }

    async fn menu_matching(input: String) -> crate::exports::ride::kernel::client::MenuMatches {
        crate::client::menu_matching(input)
    }

    async fn resolve_slash(
        line: String,
        selected: u64,
    ) -> Option<crate::exports::ride::kernel::client::SlashResolution> {
        crate::client::resolve_slash(line, selected)
    }

    async fn config_issues(raw_config: String) -> Result<String, BusError> {
        crate::client::config_issues(raw_config)
    }

    async fn is_safe_relative(path: String) -> bool {
        crate::client::is_safe_relative(path)
    }

    async fn token_count(n: u64) -> String {
        crate::client::token_count(n)
    }

    async fn content_path(bytes: Vec<u8>) -> String {
        crate::client::content_path(bytes)
    }

    async fn fixture_create(
        spec_json: String,
    ) -> Result<crate::exports::ride::kernel::client::HistorySummary, BusError> {
        crate::client::fixture_create(spec_json)
    }

    async fn fixture_set_state(
        doc_id: u64,
        state_json: String,
    ) -> Result<crate::exports::ride::kernel::client::FixtureState, BusError> {
        crate::client::fixture_set_state(doc_id, state_json)
    }

    async fn fixture_slot_at(
        doc_id: u64,
        index: u64,
    ) -> Option<crate::exports::ride::kernel::client::RowSlot> {
        crate::client::fixture_slot_at(doc_id, index)
    }

    async fn init(
        cfg: crate::exports::ride::kernel::client::ClientInit,
    ) -> Result<String, BusError> {
        crate::client::init(cfg).await
    }

    async fn select(agent_id: String) -> Result<(), BusError> {
        crate::client::select(agent_id)
    }

    async fn unselect() -> Result<(), BusError> {
        crate::client::unselect()
    }

    async fn rescreen(agent_id: String) -> Result<(), BusError> {
        crate::client::rescreen(agent_id)
    }

    async fn refresh_pending(agent_id: String) -> Result<(), BusError> {
        crate::client::refresh_pending(agent_id)
    }

    async fn slot_at(
        agent_id: String,
        index: u64,
    ) -> Result<Option<crate::exports::ride::kernel::client::RowSlot>, BusError> {
        crate::client::slot_at(agent_id, index)
    }

    async fn media_size(context: String, path: String) -> Result<Option<(u32, u32)>, BusError> {
        crate::client::media_size(context, path)
    }

    async fn media_path(context: String, path: String) -> Result<String, BusError> {
        crate::client::media_path(context, path).await
    }

    async fn media_read(context: String, path: String) -> Result<Vec<u8>, BusError> {
        crate::client::media_read(context, path).await
    }

    async fn export_agent(agent_id: String) -> Result<Vec<u8>, BusError> {
        crate::client::export_agent(agent_id).await
    }

    async fn import_bundle(bytes: Vec<u8>) -> Result<String, BusError> {
        crate::client::import_bundle(bytes).await
    }

    async fn prompts_apply(agent_id: String, update: String) -> Result<(), BusError> {
        crate::client::prompts_apply(agent_id, update).await
    }

    async fn command(cmd_json: String) -> Result<String, BusError> {
        crate::client::command(cmd_json).await
    }

    async fn watch() -> Result<
        wit_bindgen::StreamReader<
            Result<crate::exports::ride::kernel::client::WatchEvent, BusError>,
        >,
        BusError,
    > {
        crate::client::watch()
    }

    async fn watch_row(
        agent_id: String,
        index: u64,
    ) -> Result<wit_bindgen::StreamReader<bool>, BusError> {
        crate::client::watch_row(agent_id, index)
    }

    async fn agents_stream() -> Result<wit_bindgen::StreamReader<Result<String, BusError>>, BusError>
    {
        crate::client::agents_stream()
    }

    async fn prompts_stream(
        agent_id: String,
    ) -> Result<wit_bindgen::StreamReader<Result<String, BusError>>, BusError> {
        crate::client::prompts_stream(agent_id)
    }
}
