//! The module table's lifecycle: starting, mounting, swapping, draining, and
//! retiring modules without stopping the bus, plus remote broadcast topic sync.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::bus::{
    DrainingEntry, ModuleEntry, check_authority_conflict, module_key_of, next_instance_id,
    run_mq_sync, spawn_observer_queue,
};
use super::{
    Bus, BusModule, DRAIN_TIMEOUT, Lifecycle, ModuleKey, ModuleManifest, TEARDOWN_TIMEOUT,
};
use crate::mq::MqSubscription;
use crate::mq::protocol::{KEY_PUB_ALL_PREFIX, pub_all_key};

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
    let remote_subs = bus.build_remote_subs_async(&module, &pub_tx).await;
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
        remote_subs,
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
    let remote_guards: Vec<MqSubscription> = detached.remote_subs.into_values().collect();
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
            _remote_guards: remote_guards,
            pub_tx: detached.pub_tx,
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
    drop(removed.remote_subs);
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

pub(super) fn module_pattern_is_local_only(module: &Arc<dyn BusModule>, pat: &str) -> bool {
    module.manifest().compiled_asyncapi().is_some_and(|spec| {
        spec.operations.iter().any(|op| {
            op.action == crate::asyncapi::OperationAction::Receive
                && op.locality == crate::asyncapi::ChannelLocality::Local
                && crate::identity::channel_pattern_matches(&op.pattern, pat)
        })
    })
}

pub(super) fn pattern_is_local_only(bus: &Bus, module: &Arc<dyn BusModule>, pat: &str) -> bool {
    bus.effective_channel_locality(pat) == crate::asyncapi::ChannelLocality::Local
        || module_pattern_is_local_only(module, pat)
}

/// Declares remote broadcast subscriptions (`ride/v1/pub/all/<pattern>`) on the
/// attached [`crate::mq::MqTransport`]. Patterns whose subscription fails are
/// omitted from the returned map.
pub(crate) async fn declare_remote_patterns_async(
    bus: &Bus,
    module: &Arc<dyn BusModule>,
    pub_tx: &tokio::sync::mpsc::UnboundedSender<crate::wasm::Delivery>,
    patterns: impl IntoIterator<Item = String>,
) -> HashMap<String, MqSubscription> {
    let Some(mq) = bus.mq_transport() else {
        return HashMap::new();
    };
    let mut seen = HashSet::new();
    let list: Vec<String> = patterns
        .into_iter()
        .filter(|pat| seen.insert(pat.clone()) && !pattern_is_local_only(bus, module, pat))
        .collect();
    if list.is_empty() {
        return HashMap::new();
    }
    let decls = futures::future::join_all(list.into_iter().map(|pat| {
        let mq = Arc::clone(&mq);
        let bus = bus.clone();
        let pub_tx = pub_tx.clone();
        async move {
            let Ok(topic_pat) = pub_all_key(&pat) else {
                return None;
            };
            let bus_cb = bus.clone();
            let sub_pat = pat.clone();
            match mq
                .subscribe(
                    &topic_pat,
                    Arc::new(move |topic, raw| {
                        if let Some((meta, payload)) =
                            bus_cb.decode_network_publish(KEY_PUB_ALL_PREFIX, topic, raw)
                        {
                            bus_cb.enqueue_observer(
                                &pub_tx,
                                crate::wasm::Delivery {
                                    meta,
                                    subscription: sub_pat.clone(),
                                    payload,
                                },
                            );
                        }
                    }),
                )
                .await
            {
                Ok(sub) => Some((pat, sub)),
                Err(err) => {
                    eprintln!("warning: remote broadcast subscribe failed for `{pat}`: {err}");
                    None
                }
            }
        }
    }))
    .await;
    decls.into_iter().flatten().collect()
}

pub(super) fn declare_remote_patterns_sync(
    bus: &Bus,
    module: &Arc<dyn BusModule>,
    pub_tx: &tokio::sync::mpsc::UnboundedSender<crate::wasm::Delivery>,
    patterns: Vec<String>,
) -> HashMap<String, MqSubscription> {
    if patterns.is_empty() || bus.mq_transport().is_none() {
        return HashMap::new();
    }
    let bus = bus.clone();
    let module = Arc::clone(module);
    let pub_tx = pub_tx.clone();
    run_mq_sync(
        async move { declare_remote_patterns_async(&bus, &module, &pub_tx, patterns).await },
    )
}
