//! Host-side bindings for the `ride:std` KOA context slices exported by
//! `ride_std.wasm`.

use futures::future::BoxFuture;
use futures::stream::{BoxStream, StreamExt};
use ride_kernel::wasm::{Bus, BusError, HostState, pipe_stream};
use std::any::Any;
use wasmtime::component::{Accessor, Instance};

wasmtime::component::bindgen!({
    path: ["../../ride-kernel/wit", "../wit"],
    world: "ride:std/std-host@0.1.0",
    exports: { default: async },
    with: {
        "ride:kernel/types@0.1.0": ride_kernel::bindings::ride::kernel::types,
        "ride:kernel/sys@0.1.0": ride_kernel::bindings::ride::kernel::sys,
    },
    additional_derives: [
        PartialEq,
        serde::Serialize,
        serde::Deserialize,
    ],
});

pub use self::exports::ride::std::session_stream::WatchEvent;
pub use self::ride::std::context::*;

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
