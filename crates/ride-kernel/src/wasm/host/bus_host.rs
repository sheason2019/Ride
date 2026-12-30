//! Host implementation of `ride:kernel/bus` (`request`, `request-stream`,
//! `gather`, `publish`, `subscribe`, and direct Zenoh liveliness streams),
//! including unforgeable call-chain propagation via `trace-id`.

use super::*;

struct PreparedBusCall {
    bus: Bus,
    caller: ModuleKey,
    call_chain: Vec<ModuleKey>,
    channel: String,
    telemetry: Arc<ModuleTelemetry>,
}

fn prepare_bus_call(
    accessor: &Accessor<HostState, HasSelf<HostState>>,
    channel: &str,
    trace_id: Option<u64>,
) -> Result<PreparedBusCall, String> {
    let (bus, caller, call_chain, resolved, telemetry) = accessor.with(|mut access| {
        let state = access.get();
        let caller = state.caller_key();
        let call_chain = state.resolve_call_chain(trace_id, &caller);
        let resolved = crate::identity::canonicalize_channel(channel);
        (
            state.bus.clone(),
            caller,
            call_chain,
            resolved,
            Arc::clone(&state.telemetry),
        )
    });
    Ok(PreparedBusCall {
        bus,
        caller,
        call_chain,
        channel: resolved?,
        telemetry,
    })
}

fn convert_req_opts(opts: bindings::ride::kernel::bus::RequestOptions) -> RequestOptions {
    use bindings::ride::kernel::bus::RequestNode as WitNode;
    let node = match opts.node {
        WitNode::Auto => RequestNode::Auto,
        WitNode::Local => RequestNode::Local,
        WitNode::Central => RequestNode::Central,
        WitNode::Peer(uid) => RequestNode::Peer(uid),
    };
    RequestOptions {
        node,
        allow_draining: opts.allow_draining,
        target: opts.target.map(ModuleKey::new),
        timeout_ms: opts.timeout_ms,
        trace_id: opts.trace_id,
    }
}

fn convert_pub_opts(opts: bindings::ride::kernel::bus::PublishOptions) -> PublishOptions {
    use bindings::ride::kernel::bus::{
        CongestionControl as WitCc, Priority as WitPrio, PublishTarget as WitTarget,
    };
    let target = match opts.target {
        WitTarget::Broadcast => PublishTarget::Broadcast,
        WitTarget::Local => PublishTarget::Local,
        WitTarget::Central => PublishTarget::Central,
        WitTarget::Peer(uid) => PublishTarget::Peer(uid),
    };
    let congestion = match opts.congestion {
        WitCc::Drop => BusCongestion::Drop,
        WitCc::Block => BusCongestion::Block,
    };
    let priority = match opts.priority {
        WitPrio::RealTime => BusPriority::RealTime,
        WitPrio::InteractiveHigh => BusPriority::InteractiveHigh,
        WitPrio::InteractiveLow => BusPriority::InteractiveLow,
        WitPrio::DataHigh => BusPriority::DataHigh,
        WitPrio::Data => BusPriority::Data,
        WitPrio::DataLow => BusPriority::DataLow,
        WitPrio::Background => BusPriority::Background,
    };
    PublishOptions {
        target,
        ordering_key: opts.ordering_key,
        congestion,
        priority,
        express: opts.express,
        trace_id: opts.trace_id,
    }
}

fn convert_gather_opts(opts: bindings::ride::kernel::bus::GatherOptions) -> GatherOptions {
    use bindings::ride::kernel::bus::GatherScope as WitScope;
    let scope = match opts.scope {
        WitScope::All => GatherScope::All,
        WitScope::Local => GatherScope::Local,
        WitScope::Central => GatherScope::Central,
    };
    GatherOptions {
        scope,
        timeout_ms: opts.timeout_ms,
        trace_id: opts.trace_id,
    }
}

impl bindings::ride::kernel::bus::HostWithStore<HostState> for HasSelf<HostState> {
    async fn request(
        accessor: &Accessor<HostState, Self>,
        channel: String,
        payload: Vec<u8>,
        opts: bindings::ride::kernel::bus::RequestOptions,
    ) -> Result<Vec<u8>, String> {
        let converted = convert_req_opts(opts);
        let PreparedBusCall {
            bus,
            caller,
            call_chain,
            channel,
            telemetry,
        } = prepare_bus_call(accessor, &channel, converted.trace_id)?;
        telemetry.record_bus_tx(payload.len());
        let reply = bus
            .request_from_chain(caller, call_chain, None, &channel, payload, converted)
            .await?;
        telemetry.record_bus_rx(reply.len());
        Ok(reply)
    }

    async fn request_stream(
        accessor: &Accessor<HostState, Self>,
        channel: String,
        payload: Vec<u8>,
        opts: bindings::ride::kernel::bus::RequestOptions,
    ) -> Result<StreamReader<Result<Vec<u8>, String>>, String> {
        use futures::StreamExt;
        let converted = convert_req_opts(opts);
        let PreparedBusCall {
            bus,
            caller,
            call_chain,
            channel,
            telemetry,
        } = prepare_bus_call(accessor, &channel, converted.trace_id)?;
        telemetry.record_bus_tx(payload.len());
        let inner = bus
            .request_stream_from_chain(caller, call_chain, None, &channel, payload, converted)
            .await?;
        let wrapped = inner
            .map(move |item| {
                if let Ok(ref bytes) = item {
                    telemetry.record_bus_rx(bytes.len());
                }
                Ok(item)
            })
            .boxed();
        accessor
            .with(|mut access| {
                StreamReader::new(
                    &mut access,
                    TypedProducer {
                        stream: wrapped,
                        on_error: None,
                    },
                )
            })
            .map_err(|err| err.to_string())
    }

    async fn gather(
        accessor: &Accessor<HostState, Self>,
        channel: String,
        payload: Vec<u8>,
        opts: bindings::ride::kernel::bus::GatherOptions,
    ) -> Result<Vec<bindings::ride::kernel::bus::Contribution>, String> {
        let converted = convert_gather_opts(opts);
        let PreparedBusCall {
            bus,
            caller,
            call_chain,
            channel,
            telemetry,
        } = prepare_bus_call(accessor, &channel, converted.trace_id)?;
        telemetry.record_bus_tx(payload.len());
        let items = bus
            .gather_from_chain(caller, call_chain, None, &channel, payload, converted)
            .await?;
        for item in &items {
            if let Ok(bytes) = &item.outcome {
                telemetry.record_bus_rx(bytes.len());
            }
        }
        Ok(to_wit_contributions(items))
    }

    async fn publish(
        accessor: &Accessor<HostState, Self>,
        channel: String,
        payload: Vec<u8>,
        opts: bindings::ride::kernel::bus::PublishOptions,
    ) -> Result<(), String> {
        let converted = convert_pub_opts(opts);
        let PreparedBusCall {
            bus,
            caller,
            call_chain,
            channel,
            telemetry,
        } = prepare_bus_call(accessor, &channel, converted.trace_id)?;
        telemetry.record_bus_tx(payload.len());
        bus.publish_from_chain(caller, call_chain, None, &channel, payload, converted)
            .await
    }

    async fn subscribe(
        accessor: &Accessor<HostState, Self>,
        channel: String,
    ) -> Result<StreamReader<Resource<HostDelivery>>, String> {
        subscribe_channel(accessor, None, channel).await
    }

    async fn declare_liveliness(
        accessor: &Accessor<HostState, Self>,
        channel: String,
    ) -> Result<Resource<HostLivelinessToken>, String> {
        let (bus, caller) = accessor.with(|mut access| {
            let state = access.get();
            (state.bus.clone(), state.caller_key())
        });
        let token = bus.declare_liveliness(&caller, &channel).await?;
        accessor
            .with(|mut access| {
                access
                    .get()
                    .table
                    .push(HostLivelinessToken { token: Some(token) })
            })
            .map_err(|err| err.to_string())
    }

    async fn subscribe_liveliness(
        accessor: &Accessor<HostState, Self>,
        pattern: String,
        history: bool,
    ) -> Result<StreamReader<bindings::ride::kernel::bus::LivelinessEvent>, String> {
        use futures::StreamExt;
        let (bus, caller, resolved) = accessor.with(|mut access| {
            let state = access.get();
            let caller = state.caller_key();
            let resolved = crate::identity::parse_channel_pattern(&pattern);
            (state.bus.clone(), caller, resolved)
        });
        let resolved = resolved?;
        bus.authorize_liveliness(
            &caller,
            crate::asyncapi::OperationAction::Receive,
            &resolved,
        )
        .await
        .map_err(|err| err.guest_error())?;
        let local_only =
            bus.effective_channel_locality(&resolved) == crate::asyncapi::ChannelLocality::Local;
        let stream = bus
            .subscribe_liveliness(&resolved, history)
            .await?
            .filter_map(move |ev| {
                let drop_remote = local_only && ev.peer.is_some();
                std::future::ready((!drop_remote).then_some(Ok(
                    bindings::ride::kernel::bus::LivelinessEvent {
                        channel: ev.channel,
                        caller: ev.caller.0,
                        peer: ev.peer,
                        alive: ev.alive,
                    },
                )))
            })
            .boxed();
        accessor
            .with(|mut access| {
                StreamReader::new(
                    &mut access,
                    TypedProducer {
                        stream,
                        on_error: None,
                    },
                )
            })
            .map_err(|err| err.to_string())
    }
}
