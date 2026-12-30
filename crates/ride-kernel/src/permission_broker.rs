//! Central-owned runtime permission approval broker and `host/kernel#permissions`
//! control plane (single Zenoh bus, zero polling).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{oneshot, watch};
use zenoh::pubsub::Subscriber;
use zenoh::sample::Locality;

use crate::foundation::KernelError;
use crate::identity::parse_channel_pattern;
use crate::module::{ModuleReport, bus_loader};
use crate::permissions::{
    PERMISSIONS_CHANNEL, PERMISSIONS_PENDING_CHANNEL, PendingApprovalRequest, PermissionDecision,
    PermissionDefinitionView, RuntimeApprovalDecision, resolve_channel_definition,
};
use crate::wasm::{
    Bus, BusCongestion, BusModule, BusPriority, Delivery, ModuleKey, ModuleManifest, NodeRole,
    PublishOptions, RequestNode, RequestOptions, WeakBus, ZenohGuard, run_zenoh_sync,
    wasm_executor,
};
use crate::zenoh_proto::{WirePubMeta, bus_pub_key};

/// Default timeout for an interactive runtime permission prompt (2 minutes).
pub const DEFAULT_PROMPT_TIMEOUT: Duration = Duration::from_secs(120);
const PERMISSION_RPC_TIMEOUT: Duration = Duration::from_secs(130);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PermissionPrompt {
    pub caller: String,
    pub permission: String,
    #[serde(default)]
    pub channel: Option<String>,
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default)]
    pub call_chain: Vec<String>,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum PermissionOp {
    ListPending,
    Resolve {
        request_id: String,
        decision: RuntimeApprovalDecision,
    },
    SetGrant {
        package_id: String,
        permission: String,
        decision: PermissionDecision,
    },
    ListDefinitions,
    Prompt(PermissionPrompt),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct PromptOutcome {
    pub(crate) allowed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) reason: Option<String>,
}

struct PendingEntry {
    request: PendingApprovalRequest,
    tx: oneshot::Sender<RuntimeApprovalDecision>,
}

/// Central-side broker coordinating live runtime approval prompts across all
/// connected GUI / TUI / CLI shells.
pub struct ApprovalBroker {
    pending: Mutex<BTreeMap<String, PendingEntry>>,
    bus: OnceLock<WeakBus>,
}

impl Default for ApprovalBroker {
    fn default() -> Self {
        Self::new()
    }
}

impl ApprovalBroker {
    pub fn new() -> Self {
        Self {
            pending: Mutex::new(BTreeMap::new()),
            bus: OnceLock::new(),
        }
    }

    pub(crate) fn attach_bus(&self, bus: &Bus) {
        let _ = self.bus.set(bus.downgrade());
    }

    pub fn list_pending(&self) -> Vec<PendingApprovalRequest> {
        let mut items: Vec<PendingApprovalRequest> = self
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .map(|e| e.request.clone())
            .collect();
        items.sort_by_key(|r| r.created_at_ms);
        items
    }

    /// Resolves one pending runtime prompt. Returns `true` if the request was
    /// still waiting and received the decision.
    pub fn resolve(&self, request_id: &str, decision: RuntimeApprovalDecision) -> bool {
        let entry = self
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(request_id);
        let Some(entry) = entry else {
            return false;
        };
        let sent = entry.tx.send(decision).is_ok();
        self.broadcast_pending();
        sent
    }

    /// Enqueues a runtime approval prompt, broadcasts to all connected shells,
    /// and awaits a decision (or timeout / caller cancellation).
    pub(crate) async fn prompt(
        self: &Arc<Self>,
        bus: &Bus,
        req: PermissionPrompt,
    ) -> Result<RuntimeApprovalDecision, KernelError> {
        let PermissionPrompt {
            caller,
            permission,
            channel,
            detail,
            call_chain,
            timeout_ms,
        } = req;
        let timeout = timeout_ms
            .map(Duration::from_millis)
            .unwrap_or(DEFAULT_PROMPT_TIMEOUT)
            .min(DEFAULT_PROMPT_TIMEOUT);
        let defs = collect_all_definitions(bus);
        let def = resolve_channel_definition(&permission, &defs);
        let provider = def.as_ref().map(|d| d.provider.clone()).unwrap_or_default();
        let description = def
            .as_ref()
            .map(|d| d.description.clone())
            .unwrap_or_default();
        let reason = bus
            .module_contract_snapshot(&ModuleKey::new(&caller))
            .and_then(|(spec, _)| spec)
            .and_then(|spec| {
                spec.operations
                    .iter()
                    .find(|op| crate::identity::channel_pattern_matches(&op.pattern, &permission))
                    .map(|op| op.summary.clone())
            })
            .unwrap_or_default();

        let now_ms = now_unix_ms();
        let expires_at_ms =
            now_ms.saturating_add(u64::try_from(timeout.as_millis()).unwrap_or(120_000));
        let request_id = uuid::Uuid::new_v4().to_string();

        let request = PendingApprovalRequest {
            request_id: request_id.clone(),
            caller: caller.clone(),
            provider,
            permission: permission.clone(),
            description,
            reason,
            detail,
            call_chain,
            channel,
            created_at_ms: now_ms,
            expires_at_ms,
        };

        let (tx, rx) = oneshot::channel();
        {
            let mut guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            let caller_count = guard
                .values()
                .filter(|entry| entry.request.caller == caller)
                .count();
            if caller_count >= 32 {
                return Err(KernelError::Unavailable(format!(
                    "too many pending permission approvals for `{caller}`"
                )));
            }
            guard.insert(request_id.clone(), PendingEntry { request, tx });
        }
        let _cleanup = PendingCleanupGuard {
            broker: Arc::clone(self),
            request_id: request_id.clone(),
        };
        self.broadcast_pending();

        let decision = match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(decision)) => decision,
            Ok(Err(_)) => {
                return Err(KernelError::Forbidden(format!(
                    "permission `{permission}` prompt was cancelled"
                )));
            }
            Err(_) => {
                return Err(KernelError::Forbidden(format!(
                    "permission `{permission}` approval timed out"
                )));
            }
        };

        // Persist `AllowAlways` / `DenyAlways` on Central and update live Bus grants.
        match decision {
            RuntimeApprovalDecision::AllowAlways => {
                persist_runtime_decision(bus, &caller, &permission, PermissionDecision::Allow)
                    .await
                    .map_err(|err| {
                        KernelError::internal(format!(
                            "failed to persist `AllowAlways` for `{caller}` on `{permission}`: {err}"
                        ))
                    })?;
            }
            RuntimeApprovalDecision::DenyAlways => {
                persist_runtime_decision(bus, &caller, &permission, PermissionDecision::Deny)
                    .await
                    .map_err(|err| {
                        KernelError::internal(format!(
                            "failed to persist `DenyAlways` for `{caller}` on `{permission}`: {err}"
                        ))
                    })?;
            }
            RuntimeApprovalDecision::AllowOnce | RuntimeApprovalDecision::DenyOnce => {}
        }

        Ok(decision)
    }

    fn broadcast_pending(&self) {
        let Some(bus) = self.bus.get().and_then(WeakBus::upgrade) else {
            return;
        };
        let snapshot = self.list_pending();
        let Ok(payload) = serde_json::to_vec(&snapshot) else {
            return;
        };
        wasm_executor().spawn(async move {
            let _ = bus
                .publish_from(
                    ModuleKey::host("kernel"),
                    None,
                    PERMISSIONS_PENDING_CHANNEL,
                    payload,
                    PublishOptions {
                        congestion: BusCongestion::Block,
                        priority: BusPriority::InteractiveHigh,
                        ..Default::default()
                    },
                )
                .await;
        });
    }
}

struct PendingCleanupGuard {
    broker: Arc<ApprovalBroker>,
    request_id: String,
}

impl Drop for PendingCleanupGuard {
    fn drop(&mut self) {
        let removed = self
            .broker
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.request_id)
            .is_some();
        if removed {
            self.broker.broadcast_pending();
        }
    }
}

async fn persist_runtime_decision(
    bus: &Bus,
    caller: &str,
    permission: &str,
    decision: PermissionDecision,
) -> Result<(), String> {
    if let Some(loader) = bus_loader(bus) {
        Box::pin(loader.set_permission_grant(bus, caller, permission, decision)).await?;
        crate::module::channel::notify_modules_changed(bus, vec![caller.to_string()]);
    } else {
        bus.update_module_grant(&ModuleKey::new(caller), permission, decision);
    }
    Ok(())
}

pub(crate) fn collect_all_definitions(bus: &Bus) -> Vec<PermissionDefinitionView> {
    if let Some(loader) = bus_loader(bus)
        && let Ok(defs) = loader.list_permission_definitions()
    {
        return defs;
    }
    bus.all_permission_definitions()
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| u64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

/// Host-owned control module serving `host/kernel#permissions` on Central.
pub(crate) struct PermissionControlModule;

impl BusModule for PermissionControlModule {
    fn manifest(&self) -> ModuleManifest {
        ModuleManifest::new("host/permissions")
    }

    fn subscriptions(&self) -> Vec<String> {
        vec![PERMISSIONS_CHANNEL.to_string()]
    }

    fn deliver_publish(
        &self,
        _bus: &Bus,
        _delivery: Delivery,
    ) -> futures::future::BoxFuture<'_, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    fn deliver_kernel(
        &self,
        bus: &Bus,
        delivery: Delivery,
    ) -> futures::future::BoxFuture<'_, Result<Vec<u8>, KernelError>> {
        let bus = bus.clone();
        Box::pin(async move {
            if !delivery.meta.caller.is_host() {
                return Err(KernelError::Forbidden(
                    "permission control plane requires host caller".into(),
                ));
            }
            let op: PermissionOp = serde_json::from_slice(&delivery.payload)
                .map_err(|err| KernelError::invalid(format!("permission request: {err}")))?;
            let data = handle_permission_op(&bus, op).await?;
            serde_json::to_vec(&data).map_err(|err| KernelError::internal(err.to_string()))
        })
    }
}

async fn handle_permission_op(bus: &Bus, op: PermissionOp) -> Result<Value, KernelError> {
    let broker = bus.approval_broker();
    match op {
        PermissionOp::ListPending => Ok(json!(broker.list_pending())),
        PermissionOp::Resolve {
            request_id,
            decision,
        } => Ok(json!({ "resolved": broker.resolve(&request_id, decision) })),
        PermissionOp::ListDefinitions => Ok(json!(collect_all_definitions(bus))),
        PermissionOp::SetGrant {
            package_id,
            permission,
            decision,
        } => {
            let canonical_perm =
                parse_channel_pattern(&permission).map_err(KernelError::invalid)?;
            let Some(loader) = bus_loader(bus) else {
                return Err(KernelError::Refused(
                    "this bus cannot modify module grants: no loader attached".into(),
                ));
            };
            let report = loader
                .set_permission_grant(bus, &package_id, &canonical_perm, decision)
                .await
                .map_err(KernelError::Refused)?;
            crate::module::channel::notify_modules_changed(bus, vec![report.id.clone()]);
            Ok(json!(report))
        }
        PermissionOp::Prompt(mut req) => {
            let canonical_perm =
                parse_channel_pattern(&req.permission).map_err(KernelError::invalid)?;
            req.permission = canonical_perm.clone();
            match broker.prompt(bus, req).await {
                Ok(RuntimeApprovalDecision::AllowOnce | RuntimeApprovalDecision::AllowAlways) => {
                    Ok(json!(PromptOutcome {
                        allowed: true,
                        reason: None,
                    }))
                }
                Ok(RuntimeApprovalDecision::DenyOnce | RuntimeApprovalDecision::DenyAlways) => {
                    Ok(json!(PromptOutcome {
                        allowed: false,
                        reason: Some(format!("permission `{canonical_perm}` denied by user")),
                    }))
                }
                Err(err) => Ok(json!(PromptOutcome {
                    allowed: false,
                    reason: Some(err.reason()),
                })),
            }
        }
    }
}

/// Mounts the host-owned `host/permissions` control module on Central buses.
pub fn mount_permission_control(orch: &crate::wasm::Orchestrator) {
    orch.approval_broker().attach_bus(&orch.bus());
    if orch.role() == NodeRole::Central && !orch.is_mounted("host/permissions") {
        let _ = orch.mount_local(Arc::new(PermissionControlModule));
    }
}

/// Peer-side live watch state for pending runtime approval prompts.
pub(crate) struct PermissionChannelState {
    pending: watch::Sender<Vec<PendingApprovalRequest>>,
    _sub: Option<ZenohGuard<Subscriber<()>>>,
}

impl PermissionChannelState {
    pub(crate) fn new(bus: &Bus) -> Self {
        let (pending, _) = watch::channel(Vec::new());
        let sub = bus_pub_key(PERMISSIONS_PENDING_CHANNEL)
            .ok()
            .and_then(|key| {
                let session = bus.session().clone();
                let allowed_origin = match bus.role() {
                    NodeRole::Central => Locality::SessionLocal,
                    NodeRole::Peer => Locality::Any,
                };
                let pending_tx = pending.clone();
                run_zenoh_sync(async move {
                    session
                        .declare_subscriber(&key)
                        .allowed_origin(allowed_origin)
                        .callback(move |sample| {
                            let Some(att) = sample.attachment() else {
                                return;
                            };
                            let Ok(meta) = serde_json::from_slice::<WirePubMeta>(&att.to_bytes())
                            else {
                                return;
                            };
                            if !ModuleKey::new(&meta.caller).is_host() {
                                return;
                            }
                            let Ok(items) = serde_json::from_slice::<Vec<PendingApprovalRequest>>(
                                &sample.payload().to_bytes(),
                            ) else {
                                return;
                            };
                            pending_tx.send_replace(items);
                        })
                        .await
                        .ok()
                        .map(ZenohGuard::new)
                })
            });
        Self { pending, _sub: sub }
    }
}

/// Typed peer/central client for `host/kernel#permissions`.
#[derive(Clone)]
pub struct PermissionChannel {
    bus: Bus,
    state: Arc<PermissionChannelState>,
}

impl PermissionChannel {
    pub(crate) fn new(bus: Bus, state: Arc<PermissionChannelState>) -> Self {
        Self { bus, state }
    }

    pub fn watch_pending(&self) -> watch::Receiver<Vec<PendingApprovalRequest>> {
        self.state.pending.subscribe()
    }

    pub async fn list_pending(&self) -> Result<Vec<PendingApprovalRequest>, KernelError> {
        let items = PermissionRpcExt::list_pending(self).await?;
        self.state.pending.send_replace(items.clone());
        Ok(items)
    }
}

impl PermissionRpcExt for PermissionChannel {
    async fn call_permission_raw(&self, payload: Vec<u8>) -> Result<Vec<u8>, KernelError> {
        self.bus
            .request_typed(
                ModuleKey::host("peer"),
                None,
                PERMISSIONS_CHANNEL,
                payload,
                RequestOptions {
                    node: RequestNode::Auto,
                    allow_draining: false,
                    target: None,
                    timeout_ms: Some(
                        u64::try_from(PERMISSION_RPC_TIMEOUT.as_millis()).unwrap_or(130_000),
                    ),
                    trace_id: None,
                },
                false,
            )
            .await
    }
}

impl PermissionRpcExt for crate::zenoh_net::ZenohRpc {
    async fn call_permission_raw(&self, payload: Vec<u8>) -> Result<Vec<u8>, KernelError> {
        self.request(PERMISSIONS_CHANNEL, payload, PERMISSION_RPC_TIMEOUT)
            .await
    }
}

/// Shared typed RPC facade for `host/kernel#permissions` across Peer & CLI.
pub trait PermissionRpcExt {
    fn call_permission_raw(
        &self,
        payload: Vec<u8>,
    ) -> impl std::future::Future<Output = Result<Vec<u8>, KernelError>> + Send;

    fn call_permission_typed<T: serde::de::DeserializeOwned>(
        &self,
        op: PermissionOp,
    ) -> impl std::future::Future<Output = Result<T, KernelError>> + Send
    where
        Self: Sync,
    {
        async move {
            let payload =
                serde_json::to_vec(&op).map_err(|err| KernelError::internal(err.to_string()))?;
            let raw = self.call_permission_raw(payload).await?;
            serde_json::from_slice(&raw).map_err(|err| KernelError::internal(err.to_string()))
        }
    }

    fn list_pending(
        &self,
    ) -> impl std::future::Future<Output = Result<Vec<PendingApprovalRequest>, KernelError>> + Send
    where
        Self: Sync,
    {
        self.call_permission_typed(PermissionOp::ListPending)
    }

    fn resolve_permission(
        &self,
        request_id: &str,
        decision: RuntimeApprovalDecision,
    ) -> impl std::future::Future<Output = Result<bool, KernelError>> + Send
    where
        Self: Sync,
    {
        let request_id = request_id.to_string();
        async move {
            #[derive(Deserialize)]
            struct Resp {
                resolved: bool,
            }
            let resp: Resp = self
                .call_permission_typed(PermissionOp::Resolve {
                    request_id,
                    decision,
                })
                .await?;
            Ok(resp.resolved)
        }
    }

    fn set_permission_grant(
        &self,
        package_id: &str,
        permission: &str,
        decision: PermissionDecision,
    ) -> impl std::future::Future<Output = Result<ModuleReport, KernelError>> + Send
    where
        Self: Sync,
    {
        let package_id = package_id.to_string();
        let permission = permission.to_string();
        self.call_permission_typed(PermissionOp::SetGrant {
            package_id,
            permission,
            decision,
        })
    }

    fn list_permission_definitions(
        &self,
    ) -> impl std::future::Future<Output = Result<Vec<PermissionDefinitionView>, KernelError>> + Send
    where
        Self: Sync,
    {
        self.call_permission_typed(PermissionOp::ListDefinitions)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::RidePaths;
    use crate::module::{LoaderContext, ModuleLoader, mount_module_loader};
    use crate::permissions::PermissionGrants;
    use crate::wasm::{AsyncApiSpec, Orchestrator, WasmRuntime};

    #[tokio::test(flavor = "multi_thread")]
    async fn permission_channel_state_drops_non_host_pending_publication() {
        let orch = Orchestrator::default();
        let bus = orch.bus();
        let state = PermissionChannelState::new(&bus);
        let rx = state.pending.subscribe();

        let forged = vec![PendingApprovalRequest {
            request_id: "forged-1".into(),
            caller: "local/evil".into(),
            provider: "local/victim".into(),
            permission: "local/victim:op".into(),
            description: String::new(),
            reason: String::new(),
            detail: None,
            call_chain: vec!["local/evil".into()],
            channel: None,
            created_at_ms: 0,
            expires_at_ms: 0,
        }];
        let payload = serde_json::to_vec(&forged).unwrap();
        let key = bus_pub_key(PERMISSIONS_PENDING_CHANNEL).unwrap();
        let bad_att = serde_json::to_vec(&WirePubMeta {
            caller: "local/evil".into(),
            call_chain: vec!["local/evil".into()],
            peer: None,
        })
        .unwrap();
        bus.session()
            .put(&key, payload.clone())
            .attachment(bad_att)
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(
            rx.borrow().is_empty(),
            "non-host publication on PERMISSIONS_PENDING_CHANNEL must be dropped"
        );

        let host_att = serde_json::to_vec(&WirePubMeta {
            caller: "host/kernel".into(),
            call_chain: vec!["host/kernel".into()],
            peer: None,
        })
        .unwrap();
        bus.session()
            .put(&key, payload)
            .attachment(host_att)
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            let mut watch = rx.clone();
            loop {
                if watch.borrow().len() == 1 {
                    break;
                }
                watch.changed().await.unwrap();
            }
        })
        .await
        .expect("host publication must update PermissionChannelState");
        assert_eq!(rx.borrow()[0].request_id, "forged-1");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn persist_runtime_decision_updates_live_grants_without_loader_and_fails_closed_with_uninstalled_caller()
     {
        // 1. Bus without attached loader: AllowAlways updates live Bus grants directly.
        let orch = Orchestrator::default();
        let caller_key = ModuleKey::new("local/mem-caller");
        let spec: AsyncApiSpec = serde_json::from_value(serde_json::json!({
            "asyncapi": "3.0.0",
            "info": { "title": "caller", "version": "0.1.0" },
            "channels": {
                "exec": { "address": "prov/exec/run" }
            },
            "operations": {
                "callExec": {
                    "action": "send",
                    "channel": { "$ref": "#/channels/exec" },
                    "x-mode": "request"
                }
            }
        }))
        .unwrap();
        let manifest = ModuleManifest::new("local/mem-caller")
            .with_asyncapi(spec.clone())
            .unwrap();
        crate::wasm::tests::mount_stub_manifest(&orch, manifest, PermissionGrants::default());
        persist_runtime_decision(
            &orch.bus(),
            "local/mem-caller",
            "prov/exec/run",
            PermissionDecision::Allow,
        )
        .await
        .expect("without loader, live grant update succeeds");
        assert_eq!(
            orch.bus()
                .module_contract_snapshot(&caller_key)
                .and_then(|(_, g)| g.get("prov/exec/run").copied()),
            Some(PermissionDecision::Allow)
        );

        // 2. Bus with attached loader: uninstalled caller fails closed without mutating live grants.
        let tmp = tempfile::tempdir().unwrap();
        let paths = RidePaths::new(tmp.path().to_path_buf());
        let loader = Arc::new(ModuleLoader::new(LoaderContext {
            paths,
            runtime: WasmRuntime::new().unwrap(),
            role: NodeRole::Central,
        }));
        let orch_with_loader = Orchestrator::default();
        mount_module_loader(&orch_with_loader, Arc::clone(&loader));
        let ghost_manifest = ModuleManifest::new("local/ghost")
            .with_asyncapi(spec)
            .unwrap();
        crate::wasm::tests::mount_stub_manifest(
            &orch_with_loader,
            ghost_manifest,
            PermissionGrants::default(),
        );
        let err = persist_runtime_decision(
            &orch_with_loader.bus(),
            "local/ghost",
            "prov/exec/run",
            PermissionDecision::Allow,
        )
        .await
        .expect_err("uninstalled caller with attached loader must return Err");
        assert!(err.contains("not installed"), "{err}");
        assert!(
            orch_with_loader
                .bus()
                .module_contract_snapshot(&ModuleKey::new("local/ghost"))
                .unwrap()
                .1
                .is_empty(),
            "failed persistence must not mutate live Bus grants"
        );
    }
}
