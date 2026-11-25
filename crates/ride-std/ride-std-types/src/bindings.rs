use futures::future::BoxFuture;
use futures::stream::{BoxStream, StreamExt};
use ride_kernel::KernelError;
use ride_kernel::wasm::{Bus, HostState, pipe_stream};
use std::any::Any;
pub type Fut<T> = BoxFuture<'static, Result<T, ClientError>>;
use wasmtime::component::{Accessor, Instance};
wasmtime::component::bindgen!({
    path: ["../../ride-kernel/wit", "../wit/protocol.wit", "../wit/wasi/clocks.wit", "../ride-std-client/wit"],
    world: "ride:std-client/client-host@0.1.0",
    exports: { default: async },
    with: {
        "ride:kernel/sys@0.1.0": ride_kernel::bindings::ride::kernel::sys,
    },
    additional_derives: [PartialEq, serde::Serialize, serde::Deserialize],
});
pub use self::exports::ride::std_client::view::*;

const API: &str = "ride:std-client/api@0.1.0";
const SESSION: &str = "ride:std-client/session@0.1.0";
fn api_guest(
    acc: &Accessor<HostState>,
    instance: &Instance,
) -> Option<exports::ride::std_client::api::Guest> {
    acc.with(|mut access| {
        let pre = instance.instance_pre(&access);
        exports::ride::std_client::api::GuestIndices::new(&pre)
            .ok()
            .and_then(|indices| indices.load(&mut access, instance).ok())
    })
}
fn session_guest(
    acc: &Accessor<HostState>,
    instance: &Instance,
) -> Option<exports::ride::std_client::session::Guest> {
    acc.with(|mut access| {
        let pre = instance.instance_pre(&access);
        exports::ride::std_client::session::GuestIndices::new(&pre)
            .ok()
            .and_then(|indices| indices.load(&mut access, instance).ok())
    })
}
fn call_typed<T>(result: wasmtime::Result<Result<T, ClientError>>) -> Result<T, ClientError> {
    match result {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(err)) => Err(err),
        Err(err) => Err(ClientError::from(KernelError::trapped(
            "ride-std-client",
            err.to_string(),
        ))),
    }
}
macro_rules! typed_call {
    ($bus:expr, $iface:expr, $load:path, $t:ty, $method:ident($($arg:expr),*)) => {{
        let bus = $bus.clone();
        Box::pin(async move {
            let outcome: Result<Result<$t, ClientError>, KernelError> = bus.run_instance(
                $iface,
                Box::new(move |acc, instance| {
                    Box::pin(async move {
                        let g = $load(acc, instance)
                            .ok_or_else(|| KernelError::not_found($iface))?;
                        let result = call_typed(g.$method(acc, $($arg),*).await);
                        Ok(Box::new(result) as Box<dyn Any + Send>)
                    })
                }),
            )
            .await;
            outcome.unwrap_or_else(|err| Err(err.into()))
        }) as Fut<$t>
    }};
}
pub fn init(bus: &Bus, mode: InitMode, url: Option<String>) -> Fut<String> {
    typed_call!(bus, SESSION, session_guest, String, call_init(mode, url))
}
pub fn select(bus: &Bus, id: String) -> BoxFuture<'_, Result<(), ClientError>> {
    typed_call!(bus, SESSION, session_guest, (), call_select(id))
}
pub fn unselect(bus: &Bus) -> BoxFuture<'_, Result<(), ClientError>> {
    typed_call!(bus, SESSION, session_guest, (), call_unselect())
}
pub fn watch(bus: &Bus) -> Fut<BoxStream<'static, Result<WatchEvent, ClientError>>> {
    let bus = bus.clone();
    Box::pin(async move {
        let outcome: Result<
            Result<BoxStream<'static, Result<WatchEvent, ClientError>>, ClientError>,
            KernelError,
        > = bus
            .run_instance(
                SESSION,
                Box::new(move |acc, instance| {
                    Box::pin(async move {
                        // The guest's own error is boxed into the result, not
                        // turned into a host error: an auth refusal must reach
                        // the screen as `Unauthorized`, not a transport string.
                        let result: Result<
                            BoxStream<'static, Result<WatchEvent, ClientError>>,
                            ClientError,
                        > = match session_guest(acc, instance) {
                            Some(guest) => match call_typed(guest.call_watch(acc).await) {
                                Ok(reader) => pipe_stream(acc, reader).map_err(ClientError::from),
                                Err(err) => Err(err),
                            },
                            None => Err(ClientError::from(KernelError::not_found(SESSION))),
                        };
                        Ok(Box::new(result) as Box<dyn Any + Send>)
                    })
                }),
            )
            .await;
        outcome.unwrap_or_else(|err| Err(ClientError::from(err)))
    })
}
pub fn watch_row(bus: &Bus, agent_id: String, index: u64) -> Fut<BoxStream<'static, ()>> {
    let bus = bus.clone();
    Box::pin(async move {
        let outcome: Result<Result<BoxStream<'static, ()>, ClientError>, KernelError> = bus
            .run_instance(
                SESSION,
                Box::new(move |acc, instance| {
                    Box::pin(async move {
                        let result: Result<BoxStream<'static, ()>, ClientError> =
                            match session_guest(acc, instance) {
                                Some(guest) => {
                                    match call_typed(
                                        guest.call_watch_row(acc, agent_id, index).await,
                                    ) {
                                        Ok(reader) => match pipe_stream(acc, reader) {
                                            Ok(stream) => Ok(stream.map(|_| ()).boxed()),
                                            Err(err) => Err(ClientError::from(err)),
                                        },
                                        Err(err) => Err(err),
                                    }
                                }
                                None => Err(ClientError::from(KernelError::not_found(SESSION))),
                            };
                        Ok(Box::new(result) as Box<dyn Any + Send>)
                    })
                }),
            )
            .await;
        outcome.unwrap_or_else(|err| Err(ClientError::from(err)))
    })
}
pub fn send_chat(
    bus: &Bus,
    id: String,
    draft: MessageDraft,
) -> BoxFuture<'_, Result<(), ClientError>> {
    typed_call!(bus, API, api_guest, (), call_send_chat(id, draft))
}
pub fn interrupt(bus: &Bus, id: String) -> BoxFuture<'_, Result<(), ClientError>> {
    typed_call!(bus, API, api_guest, (), call_interrupt(id))
}
pub fn compact(bus: &Bus, id: String) -> BoxFuture<'_, Result<(), ClientError>> {
    typed_call!(bus, API, api_guest, (), call_compact(id))
}
pub fn withdraw(bus: &Bus, id: String) -> Fut<Option<MessageDraft>> {
    typed_call!(bus, API, api_guest, Option<MessageDraft>, call_withdraw(id))
}
pub fn prompt_at(bus: &Bus, id: String, index: u64) -> Fut<Option<PromptView>> {
    typed_call!(
        bus,
        API,
        api_guest,
        Option<PromptView>,
        call_prompt_at(id, index)
    )
}
pub fn run_slash(bus: &Bus, id: String, line: String) -> BoxFuture<'_, Result<(), ClientError>> {
    typed_call!(bus, API, api_guest, (), call_run_slash(id, line))
}
pub fn menu_matching(bus: &Bus, input: String) -> Fut<Vec<SlashCommand>> {
    typed_call!(
        bus,
        API,
        api_guest,
        Vec<SlashCommand>,
        call_menu_matching(input)
    )
}
pub fn resolve_slash(bus: &Bus, line: String, selected: u32) -> Fut<Option<SlashAnswer>> {
    typed_call!(
        bus,
        API,
        api_guest,
        Option<SlashAnswer>,
        call_resolve_slash(line, selected)
    )
}
pub fn start_agent(bus: &Bus, req: StartAgentRequest) -> Fut<AgentView> {
    typed_call!(bus, API, api_guest, AgentView, call_start_agent(req))
}
pub fn create_agent(bus: &Bus, req: CreateAgentRequest) -> Fut<AgentView> {
    typed_call!(bus, API, api_guest, AgentView, call_create_agent(req))
}
pub fn get_agent(bus: &Bus, id: String) -> Fut<AgentView> {
    typed_call!(bus, API, api_guest, AgentView, call_get_agent(id))
}
pub fn delete_agent(bus: &Bus, id: String) -> Fut<Vec<String>> {
    typed_call!(bus, API, api_guest, Vec<String>, call_delete_agent(id))
}
pub fn self_state(bus: &Bus, id: String) -> Fut<AgentSelf> {
    typed_call!(bus, API, api_guest, AgentSelf, call_self_state(id))
}
pub fn set_model(bus: &Bus, assignment: ModelAssignment) -> BoxFuture<'_, Result<(), ClientError>> {
    typed_call!(bus, API, api_guest, (), call_set_model(assignment))
}
pub fn set_effort(
    bus: &Bus,
    assignment: EffortAssignment,
) -> BoxFuture<'_, Result<(), ClientError>> {
    typed_call!(bus, API, api_guest, (), call_set_effort(assignment))
}
pub fn export_bundle(bus: &Bus, id: String) -> Fut<Vec<u8>> {
    typed_call!(bus, API, api_guest, Vec<u8>, call_export_bundle(id))
}
pub fn import_bundle(bus: &Bus, bytes: Vec<u8>) -> Fut<ImportSummary> {
    typed_call!(
        bus,
        API,
        api_guest,
        ImportSummary,
        call_import_bundle(bytes)
    )
}
pub fn meta(bus: &Bus) -> Fut<ClientMeta> {
    typed_call!(bus, API, api_guest, ClientMeta, call_meta())
}
pub fn config_issues(bus: &Bus, raw: String) -> Fut<Vec<String>> {
    typed_call!(bus, API, api_guest, Vec<String>, call_config_issues(raw))
}
pub fn get_config(bus: &Bus) -> Fut<String> {
    typed_call!(bus, API, api_guest, String, call_get_config())
}
pub fn save_config(bus: &Bus, patch: String) -> Fut<Vec<ModelView>> {
    typed_call!(bus, API, api_guest, Vec<ModelView>, call_save_config(patch))
}
pub fn reload_config(bus: &Bus) -> Fut<ReloadOutcome> {
    typed_call!(bus, API, api_guest, ReloadOutcome, call_reload_config())
}
pub fn export_settings(bus: &Bus) -> Fut<String> {
    typed_call!(bus, API, api_guest, String, call_export_settings())
}
pub fn import_settings(bus: &Bus, raw: String) -> Fut<Vec<ModelView>> {
    typed_call!(
        bus,
        API,
        api_guest,
        Vec<ModelView>,
        call_import_settings(raw)
    )
}
pub fn upload_media(bus: &Bus, scope: String, path: String) -> Fut<String> {
    typed_call!(bus, API, api_guest, String, call_upload_media(scope, path))
}
pub fn upload_media_bytes(bus: &Bus, upload: MediaUploadBytes, bytes: Vec<u8>) -> Fut<String> {
    typed_call!(
        bus,
        API,
        api_guest,
        String,
        call_upload_media_bytes(upload, bytes)
    )
}
pub fn media_size(bus: &Bus, scope: String, path: String) -> Fut<Option<(u32, u32)>> {
    typed_call!(
        bus,
        API,
        api_guest,
        Option<(u32, u32)>,
        call_media_size(scope, path)
    )
}
pub fn media_path(bus: &Bus, scope: String, path: String) -> Fut<String> {
    typed_call!(bus, API, api_guest, String, call_media_path(scope, path))
}
