//! Host-side bindings for the `ride:std` KOA context slices exported by
//! `ride_std.wasm`.

use crate::wasm::{Bus, BusError, ChannelConsumer, HostState};
use futures::future::BoxFuture;
use futures::stream::{self, BoxStream, StreamExt};
use std::any::Any;
use wasmtime::component::{Accessor, Instance};

wasmtime::component::bindgen!({
    path: "../ride-std/wit",
    world: "std-host",
    exports: { default: async },
    with: {
        "ride:kernel/types@0.1.0": crate::wasm::bindings::ride::kernel::types,
        "ride:kernel/sys@0.1.0": crate::wasm::bindings::ride::kernel::sys,
    },
    additional_derives: [
        PartialEq,
        serde::Serialize,
        serde::Deserialize,
    ],
});

pub use self::exports::ride::std::session_stream::WatchEvent;
pub use self::ride::std::context::*;

/// A typed call into the client's exported slice: no JSON, no `Val` tree.
///
/// This is the path a client with no middleware takes. One with a mounted
/// onion still goes through the dynamic slice so the middleware sees it.
macro_rules! direct_slice {
    ($name:ident, $module:ident, $ctx:ty, $iface:literal) => {
        pub(crate) async fn $name(bus: &Bus, ctx: $ctx) -> Result<$ctx, BusError> {
            bus.run_instance(
                $iface,
                Box::new(move |acc, instance| {
                    Box::pin(async move {
                        let guest = acc
                            .with(|mut access| {
                                let pre = instance.instance_pre(&access);
                                exports::ride::std::$module::GuestIndices::new(&pre)
                                    .ok()
                                    .and_then(|indices| indices.load(&mut access, instance).ok())
                            })
                            .ok_or_else(|| BusError::not_found($iface))?;
                        let ctx = call_typed(guest.call_handle(acc, ctx).await)?;
                        Ok(Box::new(ctx) as Box<dyn Any + Send>)
                    })
                }),
            )
            .await
        }
    };
}

direct_slice!(
    call_session,
    session,
    SessionContext,
    "ride:std/session@0.1.0"
);
direct_slice!(call_slash, slash, SlashContext, "ride:std/slash@0.1.0");
direct_slice!(call_chat, chat, ChatContext, "ride:std/chat@0.1.0");
direct_slice!(call_agents, agents, AgentsContext, "ride:std/agents@0.1.0");
direct_slice!(
    call_settings,
    settings,
    SettingsContext,
    "ride:std/settings@0.1.0"
);

pub(crate) fn workspace_open(
    bus: &Bus,
    ctx: WorkspaceOpenContext,
) -> BoxFuture<'_, Result<(), BusError>> {
    let bus = bus.clone();
    Box::pin(async move {
        bus.call_slice("ride:std/workspace-open@0.1.0", &ctx)
            .await
            .map(drop)
    })
}

pub(crate) fn client_watch(
    bus: &Bus,
) -> BoxFuture<'_, Result<BoxStream<'static, Result<WatchEvent, BusError>>, BusError>> {
    let bus = bus.clone();
    Box::pin(async move {
        bus.run_instance(
            "ride:std/session-stream@0.1.0",
            Box::new(move |acc, instance| {
                Box::pin(async move {
                    let guest = session_stream_guest(acc, instance)
                        .ok_or_else(|| BusError::not_found("session-stream"))?;
                    let reader = call_typed(guest.call_watch(acc).await)?;
                    let stream = pipe_stream(acc, reader)?;
                    Ok(Box::new(stream) as Box<dyn Any + Send>)
                })
            }),
        )
        .await
    })
}

pub(crate) fn client_watch_row(
    bus: &Bus,
    agent_id: String,
    index: u64,
) -> BoxFuture<'_, Result<BoxStream<'static, ()>, BusError>> {
    let bus = bus.clone();
    Box::pin(async move {
        bus.run_instance(
            "ride:std/session-stream@0.1.0",
            Box::new(move |acc, instance| {
                Box::pin(async move {
                    let guest = session_stream_guest(acc, instance)
                        .ok_or_else(|| BusError::not_found("session-stream"))?;
                    let reader = call_typed(guest.call_watch_row(acc, agent_id, index).await)?;
                    let stream = pipe_stream(acc, reader)?;
                    let ticks = stream.map(|_| ()).boxed();
                    Ok(Box::new(ticks) as Box<dyn Any + Send>)
                })
            }),
        )
        .await
    })
}

fn session_stream_guest(
    acc: &Accessor<HostState>,
    instance: &Instance,
) -> Option<exports::ride::std::session_stream::Guest> {
    acc.with(|mut access| {
        let pre = instance.instance_pre(&access);
        exports::ride::std::session_stream::GuestIndices::new(&pre)
            .ok()
            .and_then(|indices| indices.load(&mut access, instance).ok())
    })
}

fn call_typed<T>(result: wasmtime::Result<Result<T, BusError>>) -> Result<T, BusError> {
    match result {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(err)) => Err(err),
        Err(err) => Err(BusError::trapped("ride-std-client", err.to_string())),
    }
}

pub(crate) fn pipe_stream<
    T: wasmtime::component::Lift + Send + Sync + 'static,
    S: 'static,
    D: wasmtime::component::HasData + ?Sized,
>(
    acc: &Accessor<S, D>,
    reader: wasmtime::component::StreamReader<T>,
) -> Result<BoxStream<'static, T>, BusError> {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    acc.with(|mut access| reader.pipe(&mut access, ChannelConsumer { tx }))
        .map_err(|err| BusError::internal(err.to_string()))?;
    Ok(stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    })
    .boxed())
}
