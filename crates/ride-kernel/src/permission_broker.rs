//! Central-owned runtime permission approval broker and `host/kernel#permissions`
//! control plane (single Zenoh bus, zero polling).

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{broadcast, oneshot, watch};
use zenoh::pubsub::Subscriber;

use crate::foundation::KernelError;
use crate::identity::parse_channel_pattern;
use crate::module::{ModuleReport, bus_loader};
use crate::permission_ensure::evaluate_and_ensure;
use crate::permissions::{
    PERMISSIONS_CHANNEL, PERMISSIONS_ENSURE_CHANNEL, PERMISSIONS_GUIDE_CHANNEL,
    PERMISSIONS_PENDING_CHANNEL, PendingApprovalRequest, PermissionDecision,
    PermissionDefinitionView, PermissionEnsureRequest, PermissionEnsureResponse,
    PermissionGuideNotice, RuntimeApprovalDecision, resolve_channel_definition,
};
use crate::wasm::{
    Bus, BusCongestion, BusModule, BusPriority, Delivery, ModuleKey, ModuleManifest, NodeRole,
    PublishOptions, RequestNode, RequestOptions, WeakBus, ZenohGuard, wasm_executor,
};
use crate::zenoh_proto::subscribe_host_pub;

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
    Ensure {
        package_id: String,
        request: PermissionEnsureRequest,
    },
    Guide(PermissionGuideNotice),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct PromptOutcome {
    pub(crate) allowed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) decision: Option<RuntimeApprovalDecision>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) reason: Option<String>,
}

struct PendingEntry {
    request: PendingApprovalRequest,
    tx: oneshot::Sender<RuntimeApprovalDecision>,
}

#[derive(Clone)]
enum CoalescedError {
    Forbidden(String),
    Internal(String),
}
type CoalescedOutcome = Result<RuntimeApprovalDecision, CoalescedError>;
struct InFlightPrompt {
    rx: watch::Receiver<Option<CoalescedOutcome>>,
    waiters: Arc<AtomicUsize>,
    abort: tokio::task::AbortHandle,
}
type InFlightMap = BTreeMap<(String, String), InFlightPrompt>;

/// Central-side broker coordinating live runtime approval prompts across all
/// connected GUI / TUI / CLI shells.
pub struct ApprovalBroker {
    pending: Mutex<BTreeMap<String, PendingEntry>>,
    in_flight: Mutex<InFlightMap>,
    guide_dedup: Mutex<BTreeMap<(String, String), Instant>>,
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
            in_flight: Mutex::new(BTreeMap::new()),
            guide_dedup: Mutex::new(BTreeMap::new()),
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
        // Re-check latest persisted grant before enqueuing to avoid cross-node race double-prompts.
        if let Some((_, grants)) = bus.module_contract_snapshot(&ModuleKey::new(&caller)) {
            match crate::permissions::lookup_grant(&grants, &permission) {
                Some(PermissionDecision::Allow) => return Ok(RuntimeApprovalDecision::AllowAlways),
                Some(PermissionDecision::Deny) => {
                    return Err(KernelError::Forbidden(format!(
                        "access to channel `{permission}` was denied for module `{caller}`"
                    )));
                }
                _ => {}
            }
        }
        let caller_timeout = timeout_ms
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
                spec.external_access_operations()
                    .into_iter()
                    .find(|(op, _)| {
                        crate::identity::channel_pattern_matches(&op.pattern, &permission)
                    })
                    .map(|(op, _)| op.summary.clone())
            })
            .unwrap_or_default();

        let now_ms = now_unix_ms();
        let expires_at_ms = now_ms
            .saturating_add(u64::try_from(DEFAULT_PROMPT_TIMEOUT.as_millis()).unwrap_or(120_000));
        let request_id = uuid::Uuid::new_v4().to_string();
        let inflight_key = (caller.clone(), permission.clone());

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

        let mut waiter = {
            let mut inflight = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = inflight
                .get(&inflight_key)
                .filter(|e| e.rx.borrow().is_none())
            {
                existing.waiters.fetch_add(1, Ordering::AcqRel);
                PromptWaiterGuard {
                    broker: Arc::clone(self),
                    inflight_key: inflight_key.clone(),
                    waiters: Arc::clone(&existing.waiters),
                    rx: existing.rx.clone(),
                    abort: existing.abort.clone(),
                }
            } else {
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
                let (tx, rx) = oneshot::channel();
                let (done_tx, done_rx) = watch::channel(None);
                let waiters = Arc::new(AtomicUsize::new(1));
                guard.insert(request_id.clone(), PendingEntry { request, tx });
                drop(guard);
                let driver_args = PromptDriverArgs {
                    bus: bus.clone(),
                    request_id,
                    inflight_key: inflight_key.clone(),
                    waiters: Arc::clone(&waiters),
                    rx,
                    done_tx,
                    timeout: DEFAULT_PROMPT_TIMEOUT,
                };
                let broker_drv = Arc::clone(self);
                let abort = wasm_executor()
                    .spawn(async move {
                        broker_drv.await_leader_prompt(driver_args).await;
                    })
                    .abort_handle();
                inflight.insert(
                    inflight_key.clone(),
                    InFlightPrompt {
                        rx: done_rx.clone(),
                        waiters: Arc::clone(&waiters),
                        abort: abort.clone(),
                    },
                );
                PromptWaiterGuard {
                    broker: Arc::clone(self),
                    inflight_key: inflight_key.clone(),
                    waiters,
                    rx: done_rx,
                    abort,
                }
            }
        };

        let cancelled_msg = format!("permission `{permission}` prompt was cancelled");
        let awaited = tokio::time::timeout(caller_timeout, async {
            loop {
                if let Some(outcome) = waiter.rx.borrow_and_update().clone() {
                    return outcome;
                }
                if waiter.rx.changed().await.is_err() {
                    return Err(CoalescedError::Forbidden(cancelled_msg));
                }
            }
        })
        .await;
        match awaited {
            Ok(Ok(decision)) => Ok(decision),
            Ok(Err(CoalescedError::Forbidden(msg))) => Err(KernelError::Forbidden(msg)),
            Ok(Err(CoalescedError::Internal(msg))) => Err(KernelError::internal(msg)),
            Err(_) => Err(KernelError::Forbidden(format!(
                "permission `{permission}` approval timed out"
            ))),
        }
    }

    async fn await_leader_prompt(self: &Arc<Self>, args: PromptDriverArgs) {
        let PromptDriverArgs {
            bus,
            request_id,
            inflight_key,
            waiters,
            rx,
            done_tx,
            timeout,
        } = args;
        let (caller, permission) = inflight_key.clone();
        let mut cleanup = PendingCleanupGuard {
            broker: Arc::clone(self),
            request_id,
            inflight_key,
            waiters,
            done_tx: Some(done_tx),
        };
        self.broadcast_pending();

        let decision = match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(decision)) => decision,
            Ok(Err(_)) => {
                let msg = format!("permission `{permission}` prompt was cancelled");
                cleanup.finish(Err(CoalescedError::Forbidden(msg)));
                return;
            }
            Err(_) => {
                let msg = format!("permission `{permission}` approval timed out");
                cleanup.finish(Err(CoalescedError::Forbidden(msg)));
                return;
            }
        };

        // Persist `AllowAlways` / `DenyAlways` on Central and update live Bus grants.
        let persist_res = match decision {
            RuntimeApprovalDecision::AllowAlways => persist_runtime_decision(
                &bus,
                &caller,
                &permission,
                PermissionDecision::Allow,
            )
            .await
            .map_err(|err| {
                format!("failed to persist `AllowAlways` for `{caller}` on `{permission}`: {err}")
            }),
            RuntimeApprovalDecision::DenyAlways => {
                persist_runtime_decision(&bus, &caller, &permission, PermissionDecision::Deny)
                    .await
                    .map_err(|err| {
                        format!(
                            "failed to persist `DenyAlways` for `{caller}` on `{permission}`: {err}"
                        )
                    })
            }
            RuntimeApprovalDecision::AllowOnce | RuntimeApprovalDecision::DenyOnce => Ok(()),
        };
        if let Err(msg) = persist_res {
            cleanup.finish(Err(CoalescedError::Internal(msg)));
            return;
        }

        cleanup.finish(Ok(decision));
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

    /// Broadcasts a non-blocking settings guidance notice to all connected shells,
    /// deduplicating identical `(caller, permission)` notices within a short cooldown.
    pub fn broadcast_guide(&self, notice: PermissionGuideNotice) {
        const GUIDE_COOLDOWN: Duration = Duration::from_secs(3);
        let now = Instant::now();
        {
            let mut dedup = self.guide_dedup.lock().unwrap_or_else(|e| e.into_inner());
            dedup.retain(|_, ts| now.saturating_duration_since(*ts) < GUIDE_COOLDOWN);
            let key = (notice.caller.clone(), notice.permission.clone());
            if dedup.contains_key(&key) {
                return;
            }
            dedup.insert(key, now);
        }
        let Some(bus) = self.bus.get().and_then(WeakBus::upgrade) else {
            return;
        };
        let Ok(payload) = serde_json::to_vec(&notice) else {
            return;
        };
        wasm_executor().spawn(async move {
            let _ = bus
                .publish_from(
                    ModuleKey::host("kernel"),
                    None,
                    PERMISSIONS_GUIDE_CHANNEL,
                    payload,
                    PublishOptions {
                        congestion: BusCongestion::Drop,
                        priority: BusPriority::InteractiveHigh,
                        ..Default::default()
                    },
                )
                .await;
        });
    }
}

struct PromptDriverArgs {
    bus: Bus,
    request_id: String,
    inflight_key: (String, String),
    waiters: Arc<AtomicUsize>,
    rx: oneshot::Receiver<RuntimeApprovalDecision>,
    done_tx: watch::Sender<Option<CoalescedOutcome>>,
    timeout: Duration,
}

struct PromptWaiterGuard {
    broker: Arc<ApprovalBroker>,
    inflight_key: (String, String),
    waiters: Arc<AtomicUsize>,
    rx: watch::Receiver<Option<CoalescedOutcome>>,
    abort: tokio::task::AbortHandle,
}

impl Drop for PromptWaiterGuard {
    fn drop(&mut self) {
        let mut inflight = self
            .broker
            .in_flight
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if self.waiters.fetch_sub(1, Ordering::AcqRel) == 1 && self.rx.borrow().is_none() {
            if inflight
                .get(&self.inflight_key)
                .is_some_and(|e| Arc::ptr_eq(&e.waiters, &self.waiters))
            {
                inflight.remove(&self.inflight_key);
            }
            self.abort.abort();
        }
    }
}

struct PendingCleanupGuard {
    broker: Arc<ApprovalBroker>,
    request_id: String,
    inflight_key: (String, String),
    waiters: Arc<AtomicUsize>,
    done_tx: Option<watch::Sender<Option<CoalescedOutcome>>>,
}

impl PendingCleanupGuard {
    fn remove_inflight_if_current(&self) {
        let mut inflight = self
            .broker
            .in_flight
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if inflight
            .get(&self.inflight_key)
            .is_some_and(|e| Arc::ptr_eq(&e.waiters, &self.waiters))
        {
            inflight.remove(&self.inflight_key);
        }
    }

    fn finish(&mut self, outcome: CoalescedOutcome) {
        self.remove_inflight_if_current();
        if let Some(tx) = self.done_tx.take() {
            let _ = tx.send(Some(outcome));
        }
    }
}

impl Drop for PendingCleanupGuard {
    fn drop(&mut self) {
        self.remove_inflight_if_current();
        if let Some(tx) = self.done_tx.take() {
            let _ = tx.send(Some(Err(CoalescedError::Forbidden(format!(
                "permission `{}` prompt was cancelled",
                self.inflight_key.1
            )))));
        }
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
    let mut defs = bus.all_permission_definitions();
    if bus.role() == NodeRole::Central
        && let Some(loader) = bus_loader(bus)
        && let Ok(extra) = loader.list_permission_definitions()
    {
        for def in extra {
            if !defs.iter().any(|existing| existing.id == def.id) {
                defs.push(def);
            }
        }
    }
    defs
}

pub(crate) fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| u64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

/// Host-owned control module serving `kernel/permissions` (Central only)
/// and `kernel/permissions/ensure` (Central and Peer).
pub(crate) struct PermissionControlModule {
    role: NodeRole,
}

impl BusModule for PermissionControlModule {
    fn manifest(&self) -> ModuleManifest {
        ModuleManifest::new("host/permissions")
    }

    fn subscriptions(&self) -> Vec<String> {
        match self.role {
            NodeRole::Central => vec![
                PERMISSIONS_CHANNEL.to_string(),
                PERMISSIONS_ENSURE_CHANNEL.to_string(),
            ],
            NodeRole::Peer => vec![PERMISSIONS_ENSURE_CHANNEL.to_string()],
        }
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
            if delivery.meta.channel == PERMISSIONS_ENSURE_CHANNEL {
                let req: PermissionEnsureRequest = serde_json::from_slice(&delivery.payload)
                    .map_err(|err| KernelError::invalid(format!("permission ensure: {err}")))?;
                let resp = evaluate_and_ensure(&bus, delivery.meta.caller.as_str(), req).await?;
                return serde_json::to_vec(&resp)
                    .map_err(|err| KernelError::internal(err.to_string()));
            }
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
                Ok(
                    decision @ (RuntimeApprovalDecision::AllowOnce
                    | RuntimeApprovalDecision::AllowAlways),
                ) => Ok(json!(PromptOutcome {
                    allowed: true,
                    decision: Some(decision),
                    reason: None,
                })),
                Ok(
                    decision @ (RuntimeApprovalDecision::DenyOnce
                    | RuntimeApprovalDecision::DenyAlways),
                ) => Ok(json!(PromptOutcome {
                    allowed: false,
                    decision: Some(decision),
                    reason: Some(format!("permission `{canonical_perm}` denied by user")),
                })),
                Err(err) => Ok(json!(PromptOutcome {
                    allowed: false,
                    decision: None,
                    reason: Some(err.reason()),
                })),
            }
        }
        PermissionOp::Ensure {
            package_id,
            request,
        } => {
            let resp = evaluate_and_ensure(bus, &package_id, request).await?;
            Ok(json!(resp))
        }
        PermissionOp::Guide(notice) => {
            broker.broadcast_guide(notice);
            Ok(json!({ "ok": true }))
        }
    }
}

/// Mounts the host-owned `host/permissions` control module (`kernel/permissions`
/// on Central, plus `kernel/permissions/ensure` on both Central and Peer).
pub fn mount_permission_control(orch: &crate::wasm::Orchestrator) {
    orch.approval_broker().attach_bus(&orch.bus());
    if !orch.is_mounted("host/permissions") {
        let _ = orch.mount_local(Arc::new(PermissionControlModule { role: orch.role() }));
    }
}

/// Peer-side live watch state for pending runtime approval prompts and guidance notices.
pub(crate) struct PermissionChannelState {
    pending: watch::Sender<Vec<PendingApprovalRequest>>,
    guides: broadcast::Sender<PermissionGuideNotice>,
    _sub: Option<ZenohGuard<Subscriber<()>>>,
    _guide_sub: Option<ZenohGuard<Subscriber<()>>>,
}

impl PermissionChannelState {
    pub(crate) fn new(bus: &Bus) -> Self {
        let (pending, _) = watch::channel(Vec::new());
        let (guides, _) = broadcast::channel(32);
        let pending_tx = pending.clone();
        let sub = subscribe_host_pub::<Vec<PendingApprovalRequest>, _>(
            bus,
            PERMISSIONS_PENDING_CHANNEL,
            move |items| {
                pending_tx.send_replace(items);
            },
        );
        let guides_tx = guides.clone();
        let guide_sub = subscribe_host_pub::<PermissionGuideNotice, _>(
            bus,
            PERMISSIONS_GUIDE_CHANNEL,
            move |notice| {
                let _ = guides_tx.send(notice);
            },
        );
        Self {
            pending,
            guides,
            _sub: sub,
            _guide_sub: guide_sub,
        }
    }

    #[cfg(test)]
    pub(crate) fn subscribe_guides(&self) -> broadcast::Receiver<PermissionGuideNotice> {
        self.guides.subscribe()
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

    pub fn subscribe_guides(&self) -> broadcast::Receiver<PermissionGuideNotice> {
        self.state.guides.subscribe()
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

    fn ensure_permission(
        &self,
        package_id: &str,
        request: PermissionEnsureRequest,
    ) -> impl std::future::Future<Output = Result<PermissionEnsureResponse, KernelError>> + Send
    where
        Self: Sync,
    {
        let package_id = package_id.to_string();
        self.call_permission_typed(PermissionOp::Ensure {
            package_id,
            request,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::RidePaths;
    use crate::module::{LoaderContext, ModuleLoader, mount_module_loader};
    use crate::permissions::PermissionGrants;
    use crate::wasm::{AsyncApiSpec, Orchestrator, WasmRuntime};
    use crate::zenoh_proto::{WirePubMeta, bus_pub_key};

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

    #[tokio::test(flavor = "multi_thread")]
    async fn coalesced_prompt_survives_first_caller_cancellation_and_fast_paths_allow() {
        let orch = Orchestrator::default();
        let bus = orch.bus();
        let broker = bus.approval_broker();
        let manifest = crate::wasm::tests::virtual_manifest(
            "local/coalesce-mod",
            &[crate::permissions::VIRTUAL_HOST_FS],
        );
        crate::wasm::tests::mount_stub_manifest(&orch, manifest, PermissionGrants::default());

        let mk_req = |timeout_ms| PermissionPrompt {
            caller: "local/coalesce-mod".into(),
            permission: crate::permissions::VIRTUAL_HOST_FS.into(),
            channel: Some(crate::permissions::VIRTUAL_HOST_FS.into()),
            detail: None,
            call_chain: vec!["local/coalesce-mod".into()],
            timeout_ms: Some(timeout_ms),
        };

        let first = {
            let broker = Arc::clone(&broker);
            let bus = bus.clone();
            tokio::spawn(async move { broker.prompt(&bus, mk_req(80)).await })
        };
        let second = {
            let broker = Arc::clone(&broker);
            let bus = bus.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(20)).await;
                broker.prompt(&bus, mk_req(5_000)).await
            })
        };

        // First caller times out at 80ms; second caller MUST keep the pending request alive.
        let first_res = first.await.unwrap();
        assert!(matches!(first_res, Err(KernelError::Forbidden(_))));
        let pending = broker.list_pending();
        assert_eq!(
            pending.len(),
            1,
            "pending prompt must stay alive for follower"
        );
        assert!(broker.resolve(&pending[0].request_id, RuntimeApprovalDecision::AllowOnce));
        assert_eq!(
            second.await.unwrap().expect("follower receives AllowOnce"),
            RuntimeApprovalDecision::AllowOnce
        );

        // Once Allow is live on the bus, prompt() fast-paths without enqueuing a duplicate dialog.
        bus.update_module_grant(
            &ModuleKey::new("local/coalesce-mod"),
            crate::permissions::VIRTUAL_HOST_FS,
            PermissionDecision::Allow,
        );
        let fast = broker.prompt(&bus, mk_req(5_000)).await.unwrap();
        assert_eq!(fast, RuntimeApprovalDecision::AllowAlways);
        assert!(broker.list_pending().is_empty());
    }
}
