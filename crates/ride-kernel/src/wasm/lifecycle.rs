//! The module table's lifecycle: starting, probing, mounting, swapping,
//! draining, and retiring modules without stopping the bus.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use tokio::sync::mpsc;
use zenoh::pubsub::Subscriber;
use zenoh::query::Queryable;
use zenoh::sample::Locality;

use super::bus::{
    DrainingEntry, ModuleEntry, PatternDecl, check_authority_conflict, module_key_of,
    next_instance_id, spawn_observer_queue,
};
use super::{
    Bus, BusModule, DRAIN_TIMEOUT, Delivery, DeliveryMeta, Lifecycle, ModuleKey, ModuleManifest,
    NodeRole, TEARDOWN_TIMEOUT,
};
use crate::zenoh_proto::{
    KEY_BUS_PUB_PREFIX, ZenohGuard, bus_pub_key, gather_decl_key, node_pub_key, node_pub_prefix,
    node_query_prefix, node_query_sub, run_zenoh_sync, wasm_executor,
};

struct Busy<'a> {
    bus: &'a Bus,
    key: ModuleKey,
}

impl<'a> Busy<'a> {
    fn mark(bus: &'a Bus, key: &ModuleKey, stage: Lifecycle) -> Result<Self, String> {
        let mut table = bus.0.table.write().expect("orchestrator lock");
        if let Some(stage) = table.lifecycle.get(key) {
            let what = match stage {
                Lifecycle::Installing => "installing",
                Lifecycle::Draining => "draining",
            };
            return Err(format!(
                "module `{key}` is {what}; try again when it settles"
            ));
        }
        table.lifecycle.insert(key.clone(), stage);
        Ok(Self {
            bus,
            key: key.clone(),
        })
    }
}

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.bus
            .0
            .table
            .write()
            .expect("orchestrator lock")
            .lifecycle
            .remove(&self.key);
    }
}

pub(super) async fn mount(bus: &Bus, module: Arc<dyn BusModule>) -> Result<ModuleKey, String> {
    let manifest = module.manifest();
    let key = module_key_of(module.as_ref());
    bus.fits(&key)?;
    let busy = Busy::mark(bus, &key, Lifecycle::Installing)?;
    let instance_id = next_instance_id();
    let grants = module.grants();
    let scoped = bus.scoped_for_module(
        &key,
        Some(instance_id),
        manifest.compiled_asyncapi(),
        &grants,
    );
    if let Err(err) = module.start(&scoped).await {
        return Err(format!("module `{key}` start failed: {err}"));
    }
    match insert_entry(bus, instance_id, Arc::clone(&module), manifest, grants).await {
        Ok(placed) => {
            drop(busy);
            Ok(placed)
        }
        Err(err) => {
            drop(busy);
            abort_candidate(&module).await;
            Err(err)
        }
    }
}

async fn insert_entry(
    bus: &Bus,
    instance_id: u64,
    module: Arc<dyn BusModule>,
    manifest: ModuleManifest,
    grants: crate::wasm::PermissionGrants,
) -> Result<ModuleKey, String> {
    let key = ModuleKey::new(&manifest.id);
    let pub_tx = spawn_observer_queue(
        bus,
        key.clone(),
        Some(instance_id),
        Arc::clone(&module),
        &grants,
    );
    let zenoh_subs = bus
        .build_decls_for_async(&key, Some(instance_id), &module, &grants, &pub_tx)
        .await;
    let (retired, _) = tokio::sync::watch::channel(false);
    let mut table = bus.0.table.write().expect("orchestrator lock");
    if table.modules.iter().any(|entry| entry.key == key) {
        return Err(format!("module `{key}` is already mounted"));
    }
    check_authority_conflict(&table, &key, &manifest)?;
    table.modules.push(ModuleEntry {
        instance_id,
        key: key.clone(),
        module,
        manifest,
        grants,
        retired,
        zenoh_subs,
        pub_tx,
    });
    Ok(key)
}

async fn abort_candidate(module: &Arc<dyn BusModule>) {
    let _ = tokio::time::timeout(DRAIN_TIMEOUT, module.drain()).await;
    let _ = tokio::time::timeout(TEARDOWN_TIMEOUT, module.teardown()).await;
    module.abort_actor().await;
}

pub(super) async fn swap(
    bus: &Bus,
    key: &ModuleKey,
    module: Arc<dyn BusModule>,
) -> Result<(), String> {
    let candidate_key = module_key_of(module.as_ref());
    if candidate_key != *key {
        return Err(format!(
            "replacement is named `{candidate_key}`, not `{key}`"
        ));
    }
    let busy = Busy::mark(bus, key, Lifecycle::Installing)?;
    let manifest = module.manifest();
    let detached = {
        let mut table = bus.0.table.write().expect("orchestrator lock");
        check_authority_conflict(&table, key, &manifest).and_then(|()| {
            table
                .modules
                .iter()
                .position(|entry| entry.key == *key)
                .map(|pos| table.modules.remove(pos))
                .ok_or_else(|| format!("module `{key}` is not mounted"))
        })
    }?;
    let pubsub_guards = detached
        .zenoh_subs
        .into_values()
        .flat_map(|decl| decl.subs)
        .collect();
    let _ = detached.retired.send_replace(true);
    let old = detached.module;
    let old_manifest = detached.manifest;
    let old_grants = detached.grants;
    bus.0
        .draining
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push(DrainingEntry {
            module: Arc::clone(&old),
            _pubsub_guards: pubsub_guards,
            _pub_tx: detached.pub_tx,
        });
    // Retire the outgoing instance completely (drain in-flight calls, run
    // teardown, drop its Store and close all WASI `/module` SQLite handles)
    // before starting the replacement, so two instances never touch
    // `/module/*.db` concurrently under `unix-none`.
    retire_instance(bus, key.as_str(), Arc::clone(&old)).await;

    let instance_id = next_instance_id();
    let grants = module.grants();
    let scoped = bus.scoped_for_module(
        key,
        Some(instance_id),
        manifest.compiled_asyncapi(),
        &grants,
    );
    let result = match module.start(&scoped).await {
        Ok(()) => insert_entry(bus, instance_id, Arc::clone(&module), manifest, grants).await,
        Err(err) => Err(format!("module `{key}` start failed: {err}")),
    };
    if let Err(err) = result {
        abort_candidate(&module).await;
        let old_id = next_instance_id();
        let old_scoped = bus.scoped_for_module(
            key,
            Some(old_id),
            old_manifest.compiled_asyncapi(),
            &old_grants,
        );
        match old.start(&old_scoped).await {
            Ok(()) => {
                if let Err(re_err) =
                    insert_entry(bus, old_id, Arc::clone(&old), old_manifest, old_grants).await
                {
                    eprintln!("module `{key}` rollback mount failed: {re_err}");
                    abort_candidate(&old).await;
                }
            }
            Err(re_err) => {
                eprintln!("module `{key}` rollback start failed: {re_err}");
                abort_candidate(&old).await;
            }
        }
        drop(busy);
        return Err(err);
    }
    drop(busy);
    Ok(())
}

pub(super) async fn unmount(bus: &Bus, key: &ModuleKey) -> Result<(), String> {
    let busy = Busy::mark(bus, key, Lifecycle::Draining)?;
    let removed = {
        let mut table = bus.0.table.write().expect("orchestrator lock");
        let Some(at) = table.modules.iter().position(|entry| entry.key == *key) else {
            return Err(format!("module `{key}` is not mounted"));
        };
        table.modules.remove(at)
    };
    let _ = removed.retired.send_replace(true);
    let old = removed.module;
    drop(removed.zenoh_subs);
    drop(removed.pub_tx);
    retire_instance(bus, key.as_str(), old).await;
    drop(busy);
    Ok(())
}

async fn retire_instance(bus: &Bus, name: &str, module: Arc<dyn BusModule>) {
    if tokio::time::timeout(DRAIN_TIMEOUT, module.drain())
        .await
        .is_err()
    {
        eprintln!("module `{name}` did not drain within {DRAIN_TIMEOUT:?}; tearing down");
    }
    match tokio::time::timeout(TEARDOWN_TIMEOUT, module.teardown()).await {
        Ok(Some(Err(err))) => eprintln!("module `{name}` teardown failed: {err}"),
        Ok(_) => {}
        Err(_) => {
            eprintln!(
                "module `{name}` did not tear down within {TEARDOWN_TIMEOUT:?}; aborting actor"
            );
            module.abort_actor().await;
        }
    }
    let mut draining = bus
        .0
        .draining
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(pos) = draining
        .iter()
        .position(|e| Arc::ptr_eq(&e.module, &module))
    {
        draining.remove(pos);
    }
}

async fn declare_module_sub(
    session: &zenoh::Session,
    key_expr: &str,
    prefix: String,
    origin: Locality,
    bus: Bus,
    pub_tx: mpsc::UnboundedSender<Delivery>,
    pattern: String,
) -> Result<Subscriber<()>, String> {
    let from_network = matches!(origin, Locality::Remote);
    session
        .declare_subscriber(key_expr)
        .allowed_origin(origin)
        .callback(move |sample| {
            let Some((channel, meta, payload)) =
                bus.decode_pub_sample(&prefix, &sample, from_network)
            else {
                return;
            };
            bus.0.observers_in_flight.fetch_add(1, Ordering::AcqRel);
            let caller = ModuleKey::new(meta.caller);
            let mut call_chain: Vec<ModuleKey> =
                meta.call_chain.into_iter().map(ModuleKey::new).collect();
            if call_chain.last() != Some(&caller) {
                call_chain.push(caller.clone());
            }
            let delivery = Delivery {
                meta: DeliveryMeta {
                    channel,
                    caller,
                    peer: meta.peer,
                    call_chain,
                },
                subscription: pattern.clone(),
                payload,
            };
            if pub_tx.send(delivery).is_err()
                && bus.0.observers_in_flight.fetch_sub(1, Ordering::AcqRel) == 1
            {
                bus.0.observers_drained.notify_waiters();
            }
        })
        .await
        .map_err(|err| err.to_string())
}

async fn handle_gather_query(
    bus: Bus,
    key: ModuleKey,
    module: Arc<dyn BusModule>,
    pattern: String,
    from_network: bool,
    query: zenoh::query::Query,
) {
    let Some(g) = bus.decode_gather_query(&query, from_network) else {
        return;
    };
    if g.from_network
        && let Err(err) = bus
            .authorize_and_validate_outbound(super::authz::OutboundCallCtx {
                caller: &g.caller,
                action: crate::asyncapi::OperationAction::Send,
                mode: crate::asyncapi::OperationMode::Gather,
                channel: &g.channel,
                payload: &g.payload,
                call_chain: &g.call_chain,
                timeout: g.timeout_ms.map(Duration::from_millis),
                from_network: true,
            })
            .await
    {
        let _ = query
            .reply(query.key_expr().clone(), err.guest_error().into_bytes())
            .encoding(zenoh::bytes::Encoding::TEXT_PLAIN)
            .attachment(key.as_str().as_bytes())
            .await;
        return;
    }
    let delivery = Delivery {
        meta: DeliveryMeta {
            channel: g.channel,
            caller: g.caller,
            peer: g.peer,
            call_chain: g.call_chain,
        },
        subscription: pattern,
        payload: g.payload,
    };
    let outcome = match g.timeout_ms.map(Duration::from_millis) {
        Some(dur) => match tokio::time::timeout(dur, module.deliver(&bus, delivery)).await {
            Ok(res) => res,
            Err(_) => Err(format!(
                "gather subscriber `{key}` timed out after {}ms",
                dur.as_millis()
            )),
        },
        None => module.deliver(&bus, delivery).await,
    };
    match outcome {
        Ok(bytes) => {
            let _ = query
                .reply(query.key_expr().clone(), bytes)
                .encoding(zenoh::bytes::Encoding::ZENOH_BYTES)
                .attachment(key.as_str().as_bytes())
                .await;
        }
        Err(err) => {
            let _ = query
                .reply(query.key_expr().clone(), err.into_bytes())
                .encoding(zenoh::bytes::Encoding::TEXT_PLAIN)
                .attachment(key.as_str().as_bytes())
                .await;
        }
    }
}

pub(super) struct PatternTarget<'a> {
    pub(super) key: &'a ModuleKey,
    pub(super) instance_id: Option<u64>,
    pub(super) module: &'a Arc<dyn BusModule>,
    pub(super) grants: &'a crate::wasm::PermissionGrants,
    pub(super) pub_tx: &'a mpsc::UnboundedSender<Delivery>,
}

async fn declare_one_pattern(
    bus: Bus,
    target: (
        ModuleKey,
        Option<u64>,
        Arc<dyn BusModule>,
        crate::wasm::PermissionGrants,
        mpsc::UnboundedSender<Delivery>,
    ),
    pat: String,
    include_gather: bool,
) -> Option<(String, PatternDecl)> {
    let (key, instance_id, module, grants, pub_tx) = target;
    let session = (*bus.0.session).clone();
    let node_seg = bus.0.node_seg.clone();
    let role = bus.role();
    let (Ok(bk), Ok(nk)) = (bus_pub_key(&pat), node_pub_key(&node_seg, &pat)) else {
        return None;
    };
    let local_only = bus.effective_channel_locality(&pat)
        == crate::asyncapi::ChannelLocality::Local
        || module.manifest().compiled_asyncapi().is_some_and(|spec| {
            spec.operations.iter().any(|op| {
                op.action == crate::asyncapi::OperationAction::Receive
                    && op.locality == crate::asyncapi::ChannelLocality::Local
                    && crate::identity::channel_pattern_matches(&op.pattern, &pat)
            })
        });
    let mut subs = Vec::with_capacity(if local_only { 2 } else { 4 });
    let (bcast_l, node_l) = futures::future::join(
        declare_module_sub(
            &session,
            &bk,
            KEY_BUS_PUB_PREFIX.to_string(),
            Locality::SessionLocal,
            bus.clone(),
            pub_tx.clone(),
            pat.clone(),
        ),
        declare_module_sub(
            &session,
            &nk,
            node_pub_prefix(&node_seg),
            Locality::SessionLocal,
            bus.clone(),
            pub_tx.clone(),
            pat.clone(),
        ),
    )
    .await;
    let (Ok(b_local), Ok(n_local)) = (bcast_l, node_l) else {
        return None;
    };
    subs.push(ZenohGuard::new(b_local));
    subs.push(ZenohGuard::new(n_local));
    if !local_only {
        let (bcast_r, node_r) = futures::future::join(
            declare_module_sub(
                &session,
                &bk,
                KEY_BUS_PUB_PREFIX.to_string(),
                Locality::Remote,
                bus.clone(),
                pub_tx.clone(),
                pat.clone(),
            ),
            declare_module_sub(
                &session,
                &nk,
                node_pub_prefix(&node_seg),
                Locality::Remote,
                bus.clone(),
                pub_tx,
                pat.clone(),
            ),
        )
        .await;
        let (b_rem, n_rem) = match (bcast_r, node_r) {
            (Ok(b), Ok(n)) => (b, n),
            (b_res, n_res) => {
                if let Err(err) = b_res {
                    eprintln!("warning: remote broadcast subscribe failed for `{pat}`: {err}");
                }
                if let Err(err) = n_res {
                    eprintln!("warning: remote node subscribe failed for `{pat}`: {err}");
                }
                return None;
            }
        };
        subs.push(ZenohGuard::new(b_rem));
        subs.push(ZenohGuard::new(n_rem));
    }
    let mut gather_qs = Vec::new();
    if include_gather {
        let is_gather = key.is_host()
            || module.manifest().compiled_asyncapi().is_none_or(|spec| {
                spec.operations.iter().any(|op| {
                    op.mode == crate::asyncapi::OperationMode::Gather
                        && crate::identity::channel_pattern_matches(&op.pattern, &pat)
                })
            });
        if is_gather && let Ok(gk) = gather_decl_key(&node_seg, key.as_str(), &pat) {
            let bus_g = if key.is_host() {
                bus.clone()
            } else {
                bus.scoped_for_module(
                    &key,
                    instance_id,
                    module.manifest().compiled_asyncapi(),
                    &grants,
                )
            };
            let origins: &[(_, bool)] = if role == NodeRole::Central && !local_only {
                &[(Locality::SessionLocal, false), (Locality::Remote, true)]
            } else {
                &[(Locality::SessionLocal, false)]
            };
            for &(g_origin, from_net) in origins {
                let (bg, kg, mg, pg) =
                    (bus_g.clone(), key.clone(), Arc::clone(&module), pat.clone());
                match session
                    .declare_queryable(&gk)
                    .allowed_origin(g_origin)
                    .callback(move |query| {
                        wasm_executor().spawn(handle_gather_query(
                            bg.clone(),
                            kg.clone(),
                            Arc::clone(&mg),
                            pg.clone(),
                            from_net,
                            query,
                        ));
                    })
                    .await
                {
                    Ok(q) => gather_qs.push(ZenohGuard::new(q)),
                    Err(err) => {
                        eprintln!(
                            "warning: gather queryable declaration failed for `{pat}` ({gk}): {err}"
                        );
                        return None;
                    }
                }
            }
        }
    }
    Some((
        pat,
        PatternDecl {
            subs,
            _gather_qs: gather_qs,
        },
    ))
}

pub(super) async fn declare_patterns_async(
    bus: &Bus,
    target: PatternTarget<'_>,
    patterns: impl IntoIterator<Item = String>,
    include_gather: bool,
) -> HashMap<String, PatternDecl> {
    let mut seen = HashSet::new();
    let list: Vec<String> = patterns
        .into_iter()
        .filter(|pat| seen.insert(pat.clone()))
        .collect();
    if list.is_empty() {
        return HashMap::new();
    }
    let decls = futures::future::join_all(list.into_iter().map(|pat| {
        declare_one_pattern(
            bus.clone(),
            (
                target.key.clone(),
                target.instance_id,
                Arc::clone(target.module),
                target.grants.clone(),
                target.pub_tx.clone(),
            ),
            pat,
            include_gather,
        )
    }))
    .await;
    decls.into_iter().flatten().collect()
}

pub(super) fn declare_patterns(
    bus: &Bus,
    target: PatternTarget<'_>,
    patterns: Vec<String>,
    include_gather: bool,
) -> HashMap<String, PatternDecl> {
    if patterns.is_empty() {
        return HashMap::new();
    }
    let bus = bus.clone();
    let key = target.key.clone();
    let instance_id = target.instance_id;
    let module = Arc::clone(target.module);
    let grants = target.grants.clone();
    let pub_tx = target.pub_tx.clone();
    run_zenoh_sync(async move {
        declare_patterns_async(
            &bus,
            PatternTarget {
                key: &key,
                instance_id,
                module: &module,
                grants: &grants,
                pub_tx: &pub_tx,
            },
            patterns,
            include_gather,
        )
        .await
    })
}

pub(super) fn declare_node_queryable(bus: &Bus) -> Option<ZenohGuard<Queryable<()>>> {
    let sub_key = node_query_sub(&bus.0.node_seg);
    let prefix = node_query_prefix(&bus.0.node_seg);
    let session_c = (*bus.0.session).clone();
    let bus_c = bus.clone();
    run_zenoh_sync(async move {
        session_c
            .declare_queryable(&sub_key)
            .complete(true)
            .allowed_origin(Locality::Remote)
            .callback(move |query| {
                let bus = bus_c.clone();
                let prefix = prefix.clone();
                wasm_executor().spawn(async move {
                    super::inbound::handle_inbound_node_query(bus, prefix, query).await;
                });
            })
            .await
            .ok()
            .map(ZenohGuard::new)
    })
}
