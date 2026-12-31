//! Unified Bus AsyncAPI policy enforcement:
//! 1. Closed-World operation declaration check (caller must declare the exact
//!    `(action, mode, channel)` in its own `module.json` `asyncapi.operations`).
//! 2. Authority-side ACL check (`state.json` override > `x-allow-list` > `x-default-permissions`).
//! 3. Pre-compiled payload schema validation (`PayloadValidator`).
//! 4. Central/Peer `ApprovalBroker` bridging for `approve` channels.

use std::sync::Arc;
use std::time::Duration;

use crate::asyncapi::kernel_spec::{
    builtin_provider_name, is_reserved_namespace, lookup_builtin_rule,
};
use crate::asyncapi::{
    ChannelLocality, CompiledAsyncApi, DefaultPermission, OperationAction, OperationMode,
    PayloadValidator,
};
use crate::foundation::KernelError;
use crate::identity::pattern_specificity_key;
use crate::permission_broker::{DEFAULT_PROMPT_TIMEOUT, PermissionOp, PromptOutcome};
use crate::permissions::{
    MAX_CALL_CHAIN_DEPTH, PERMISSIONS_CHANNEL, PERMISSIONS_ENSURE_CHANNEL, PermissionDecision,
    PermissionDefinitionView, RuntimeApprovalDecision, builtin_kernel_definitions, lookup_grant,
};

use super::{Bus, ModuleKey, NodeRole, PermissionGrants, RequestNode, RequestOptions};

pub(super) fn check_call_chain_depth(call_chain: &[ModuleKey]) -> Result<(), KernelError> {
    if call_chain.len() > MAX_CALL_CHAIN_DEPTH {
        return Err(KernelError::Forbidden(format!(
            "call chain depth {} exceeds limit ({MAX_CALL_CHAIN_DEPTH})",
            call_chain.len()
        )));
    }
    Ok(())
}

/// Resolved authority metadata for a channel (either a built-in kernel/host rule
/// or the single mounted guest module claiming authority over the channel).
pub(crate) struct ChannelAuthority {
    pub provider: String,
    pub mode: OperationMode,
    pub locality: ChannelLocality,
    pub default_permission: DefaultPermission,
    pub allow_list: Vec<String>,
    pub request_validator: PayloadValidator,
    pub reply_validator: PayloadValidator,
}

pub(crate) struct OutboundCallCtx<'a> {
    pub(crate) caller: &'a ModuleKey,
    pub(crate) action: OperationAction,
    pub(crate) mode: OperationMode,
    pub(crate) channel: &'a str,
    pub(crate) payload: &'a [u8],
    pub(crate) call_chain: &'a [ModuleKey],
    pub(crate) timeout: Option<Duration>,
    pub(crate) from_network: bool,
}

struct AuthCheckCtx<'a> {
    caller: &'a ModuleKey,
    auth: &'a ChannelAuthority,
    grants: &'a PermissionGrants,
    channel: &'a str,
    detail: Option<String>,
    call_chain: &'a [ModuleKey],
    timeout: Option<Duration>,
}

impl Bus {
    /// Returns the effective `(compiled_asyncapi, grants)` snapshot for `key`.
    pub fn module_contract_snapshot(
        &self,
        key: &ModuleKey,
    ) -> Option<(Option<Arc<CompiledAsyncApi>>, PermissionGrants)> {
        if let Some(scoped) = &self.1
            && scoped.key == *key
        {
            if let Some(inst_id) = scoped.instance_id {
                let table = self.0.table.read().expect("orchestrator lock");
                if let Some(entry) = table
                    .modules
                    .iter()
                    .find(|e| e.key == *key && e.instance_id == inst_id)
                {
                    return Some((entry.manifest.compiled_asyncapi(), entry.grants.clone()));
                }
            }
            return Some((scoped.asyncapi.clone(), (*scoped.grants).clone()));
        }
        if let Some(found) = self
            .0
            .table
            .read()
            .expect("orchestrator lock")
            .modules
            .iter()
            .find(|entry| entry.key == *key)
            .map(|entry| (entry.manifest.compiled_asyncapi(), entry.grants.clone()))
        {
            return Some(found);
        }
        if let Some(found) = self
            .0
            .draining
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|e| e.module.manifest().id == key.0)
            .map(|e| (e.module.manifest().compiled_asyncapi(), e.module.grants()))
        {
            return Some(found);
        }
        if let Some(loader) = crate::module::bus_loader(self) {
            let dirs = crate::module::ModuleDirs::new(&loader.context().paths, key.as_str());
            if let Ok(Some(state)) = crate::module::ModuleState::load(&dirs.state())
                && !state.disabled
                && let Ok(manifest) = loader.installed_manifest(&dirs)
            {
                return Some((manifest.compiled_asyncapi(), state.permission_grants));
            }
        }
        None
    }

    /// Updates a live mounted module's in-memory grant immediately without restarting.
    pub fn update_module_grant(
        &self,
        key: &ModuleKey,
        channel: &str,
        decision: PermissionDecision,
    ) {
        let mut table = self.0.table.write().expect("orchestrator lock");
        if let Some(entry) = table.modules.iter_mut().find(|e| e.key == *key) {
            entry.grants.insert(channel.to_string(), decision);
        }
    }

    /// Replaces a live mounted module's in-memory grants map.
    pub fn replace_module_grants(&self, key: &ModuleKey, grants: PermissionGrants) {
        let mut table = self.0.table.write().expect("orchestrator lock");
        if let Some(entry) = table.modules.iter_mut().find(|e| e.key == *key) {
            entry.grants = grants;
        }
    }

    /// Finds the authoritative policy owner for `channel` (built-in host rule first
    /// for reserved namespaces, otherwise the most specific mounted module authority).
    pub(crate) fn find_channel_authority(&self, channel: &str) -> Option<ChannelAuthority> {
        if is_reserved_namespace(channel) {
            let rule = lookup_builtin_rule(channel)?;
            return Some(ChannelAuthority {
                provider: builtin_provider_name().to_string(),
                mode: rule.mode,
                locality: rule.locality,
                default_permission: rule.default_permission,
                allow_list: rule.allow_list,
                request_validator: PayloadValidator::Any,
                reply_validator: PayloadValidator::Any,
            });
        }
        let table = self.0.table.read().expect("orchestrator lock");
        let mut best: Option<(String, ChannelAuthority)> = None;
        for entry in &table.modules {
            let Some(spec) = entry.manifest.compiled_asyncapi() else {
                continue;
            };
            // Find best matching authority inside this module.
            let Some((op, ch)) = spec.find_authority(channel) else {
                continue;
            };
            let take = best.as_ref().is_none_or(|(prev_pat, _)| {
                pattern_specificity_key(&op.pattern) < pattern_specificity_key(prev_pat)
            });
            if take {
                best = Some((
                    op.pattern.clone(),
                    ChannelAuthority {
                        provider: entry.manifest.id.clone(),
                        mode: op.mode,
                        locality: op.locality,
                        default_permission: ch.default_permission,
                        allow_list: ch.allow_list.clone(),
                        request_validator: op.request_validator.clone(),
                        reply_validator: op.reply_validator.clone(),
                    },
                ));
            }
        }
        best.map(|(_, auth)| auth)
    }

    /// Returns every mounted authority (plus built-in reserved rule) whose pattern
    /// intersects `pattern`.
    pub(crate) fn find_overlapping_authorities(&self, pattern: &str) -> Vec<ChannelAuthority> {
        if !pattern.contains('*') {
            return self.find_channel_authority(pattern).into_iter().collect();
        }
        let mut out = Vec::new();
        for rule in crate::asyncapi::kernel_spec::builtin_kernel_rules() {
            if super::bus::patterns_overlap(&rule.pattern, pattern) {
                out.push(ChannelAuthority {
                    provider: builtin_provider_name().to_string(),
                    mode: rule.mode,
                    locality: rule.locality,
                    default_permission: rule.default_permission,
                    allow_list: rule.allow_list,
                    request_validator: PayloadValidator::Any,
                    reply_validator: PayloadValidator::Any,
                });
            }
        }
        if is_reserved_namespace(pattern)
            && let Some(rule) = lookup_builtin_rule(pattern)
            && !out.iter().any(|existing| {
                existing.provider == builtin_provider_name()
                    && existing.default_permission == rule.default_permission
                    && existing.mode == rule.mode
                    && existing.locality == rule.locality
            })
        {
            out.push(ChannelAuthority {
                provider: builtin_provider_name().to_string(),
                mode: rule.mode,
                locality: rule.locality,
                default_permission: rule.default_permission,
                allow_list: rule.allow_list,
                request_validator: PayloadValidator::Any,
                reply_validator: PayloadValidator::Any,
            });
        }
        let table = self.0.table.read().expect("orchestrator lock");
        for entry in &table.modules {
            let Some(spec) = entry.manifest.compiled_asyncapi() else {
                continue;
            };
            for op in &spec.operations {
                if !op.is_authority() || !super::bus::patterns_overlap(&op.pattern, pattern) {
                    continue;
                }
                let ch = &spec.channels[op.channel_idx];
                out.push(ChannelAuthority {
                    provider: entry.manifest.id.clone(),
                    mode: op.mode,
                    locality: op.locality,
                    default_permission: ch.default_permission,
                    allow_list: ch.allow_list.clone(),
                    request_validator: op.request_validator.clone(),
                    reply_validator: op.reply_validator.clone(),
                });
            }
        }
        out.sort_by_key(|a| match a.default_permission {
            DefaultPermission::Reject => 0,
            DefaultPermission::Approve => 1,
            DefaultPermission::Allow => 2,
        });
        out
    }

    pub(super) fn validate_reply_payload(
        auth: &Option<ChannelAuthority>,
        channel: &str,
        reply: &[u8],
    ) -> Result<(), KernelError> {
        if let Some(a) = auth {
            a.reply_validator.validate_bytes(reply).map_err(|err| {
                KernelError::invalid(format!("invalid reply payload on `{channel}`: {err}"))
            })?;
        }
        Ok(())
    }

    pub(super) fn effective_channel_locality(&self, channel: &str) -> ChannelLocality {
        if crate::asyncapi::kernel_spec::is_local_only_builtin(channel) {
            return ChannelLocality::Local;
        }
        self.find_channel_authority(channel)
            .map_or(ChannelLocality::Any, |a| a.locality)
    }

    /// Synchronously checks whether `caller` has a persistent/allow-list/default-allow
    /// grant for virtual host capability channel `channel` (without consuming one-shot permits).
    pub(crate) fn authorize_virtual_persisted(&self, caller: &ModuleKey, channel: &str) -> bool {
        if caller.is_host() {
            return true;
        }
        let Some((Some(spec), grants)) = self.module_contract_snapshot(caller) else {
            return false;
        };
        if spec
            .find_operation(OperationAction::Send, OperationMode::Virtual, channel)
            .is_none()
        {
            return false;
        }
        let Some(auth) = self.find_channel_authority(channel) else {
            return false;
        };
        self.eval_authority_sync(caller.as_str(), &auth, &grants, channel)
    }

    /// Returns `true` when `caller` is unmounted or has an explicit
    /// `PermissionDecision::Deny` grant covering virtual capability `channel`.
    pub(crate) fn is_virtual_explicitly_denied(&self, caller: &ModuleKey, channel: &str) -> bool {
        if caller.is_host() {
            return false;
        }
        let Some((_, grants)) = self.module_contract_snapshot(caller) else {
            return true;
        };
        matches!(
            lookup_grant(&grants, channel),
            Some(PermissionDecision::Deny)
        )
    }

    /// Synchronously checks whether `caller` currently holds permission for virtual
    /// host capability channel `channel` (no prompting).
    pub fn authorize_virtual_sync(&self, caller: &ModuleKey, channel: &str) -> bool {
        if self.authorize_virtual_persisted(caller, channel) {
            return true;
        }
        self.take_once_permit(caller.as_str(), channel)
    }

    /// Asynchronously authorizes a virtual host capability channel (e.g. `process.spawn`),
    /// prompting the user when `x-default-permissions == "approve"` and no grant exists.
    pub async fn authorize_virtual(
        &self,
        caller: &ModuleKey,
        channel: &str,
        detail: Option<String>,
        call_chain: &[ModuleKey],
    ) -> Result<(), KernelError> {
        check_call_chain_depth(call_chain)?;
        if caller.is_host() {
            return Ok(());
        }
        let Some((Some(spec), grants)) = self.module_contract_snapshot(caller) else {
            return Err(KernelError::Forbidden(format!(
                "module `{caller}` is not active or has no asyncapi contract"
            )));
        };
        if spec
            .find_operation(OperationAction::Send, OperationMode::Virtual, channel)
            .is_none()
        {
            return Err(KernelError::Forbidden(format!(
                "module `{caller}` did not declare virtual channel `{channel}` in asyncapi"
            )));
        }
        let auth = self.find_channel_authority(channel).ok_or_else(|| {
            KernelError::Forbidden(format!("unknown virtual channel `{channel}`"))
        })?;
        self.enforce_authority(AuthCheckCtx {
            caller,
            auth: &auth,
            grants: &grants,
            channel,
            detail,
            call_chain,
            timeout: None,
        })
        .await
    }

    fn eval_authority_sync(
        &self,
        caller_id: &str,
        auth: &ChannelAuthority,
        grants: &PermissionGrants,
        channel: &str,
    ) -> bool {
        if auth.provider == caller_id {
            return true;
        }
        if let Some(decision) = lookup_grant(grants, channel) {
            return decision == PermissionDecision::Allow;
        }
        if auth.allow_list.iter().any(|id| id == caller_id) {
            return true;
        }
        auth.default_permission == DefaultPermission::Allow
    }

    async fn enforce_authority(&self, ctx: AuthCheckCtx<'_>) -> Result<(), KernelError> {
        let AuthCheckCtx {
            caller,
            auth,
            grants,
            channel,
            detail,
            call_chain,
            timeout,
        } = ctx;
        if auth.provider == caller.as_str() {
            return Ok(());
        }
        match lookup_grant(grants, channel) {
            Some(PermissionDecision::Allow) => return Ok(()),
            Some(PermissionDecision::Deny) => {
                return Err(KernelError::Forbidden(format!(
                    "access to channel `{channel}` was denied for module `{caller}`"
                )));
            }
            Some(PermissionDecision::Ask) => {
                return self
                    .enforce_runtime_prompt(caller, channel, detail, call_chain, timeout)
                    .await;
            }
            None => {}
        }
        if auth.allow_list.iter().any(|id| id == caller.as_str()) {
            return Ok(());
        }
        match auth.default_permission {
            DefaultPermission::Allow => Ok(()),
            DefaultPermission::Reject => Err(KernelError::Forbidden(format!(
                "channel `{channel}` rejects caller `{caller}`"
            ))),
            DefaultPermission::Approve => {
                self.enforce_runtime_prompt(caller, channel, detail, call_chain, timeout)
                    .await
            }
        }
    }

    async fn enforce_runtime_prompt(
        &self,
        caller: &ModuleKey,
        channel: &str,
        detail: Option<String>,
        call_chain: &[ModuleKey],
        timeout: Option<Duration>,
    ) -> Result<(), KernelError> {
        if self.take_once_permit(caller.as_str(), channel) {
            return Ok(());
        }
        if self.is_module_installing(caller) {
            return Err(KernelError::Forbidden(format!(
                "permission `{channel}` requires user approval (deferred during module startup)"
            )));
        }
        let chain_strings: Vec<String> = if call_chain.is_empty() {
            vec![caller.0.clone()]
        } else {
            call_chain.iter().map(|k| k.0.clone()).collect()
        };
        let wait = timeout.unwrap_or(DEFAULT_PROMPT_TIMEOUT);
        self.prompt_runtime_approval(
            caller.as_str(),
            channel,
            Some(channel.to_string()),
            detail,
            chain_strings,
            wait,
        )
        .await
    }

    fn validate_declared_caller_op(
        caller: &ModuleKey,
        spec_opt: Option<&Arc<CompiledAsyncApi>>,
        action: OperationAction,
        mode: OperationMode,
        channel: &str,
        payload: &[u8],
    ) -> Result<(), KernelError> {
        // Every active module may self-check/ensure its own declared permissions
        // on `kernel/permissions/ensure` without redundant manifest boilerplate.
        if action == OperationAction::Send
            && mode == OperationMode::Request
            && channel == PERMISSIONS_ENSURE_CHANNEL
        {
            return Ok(());
        }
        let Some(spec) = spec_opt else {
            return Err(KernelError::Forbidden(format!(
                "module `{caller}` has no `asyncapi` contract declaring `{channel}`"
            )));
        };
        let Some((caller_op, _)) = spec.find_operation(action, mode, channel) else {
            return Err(KernelError::Forbidden(format!(
                "module `{caller}` did not declare {action:?} ({mode:?}) on `{channel}` in asyncapi"
            )));
        };
        if mode != OperationMode::Liveliness {
            caller_op
                .request_validator
                .validate_bytes(payload)
                .map_err(|err| {
                    KernelError::invalid(format!(
                        "payload on `{channel}` violated caller schema: {err}"
                    ))
                })?;
        }
        Ok(())
    }

    /// Validates a local caller's closed-world AsyncAPI operation declaration
    /// and outbound payload schema before dispatch (so undeclared calls always
    /// fail with `Forbidden`, even when no listener is mounted).
    pub(crate) fn validate_local_caller_outbound(
        &self,
        caller: &ModuleKey,
        action: OperationAction,
        mode: OperationMode,
        channel: &str,
        payload: &[u8],
    ) -> Result<(), KernelError> {
        if caller.is_host() {
            return Ok(());
        }
        let Some((spec_opt, _)) = self.module_contract_snapshot(caller) else {
            return Err(KernelError::Forbidden(format!(
                "module `{caller}` is not active"
            )));
        };
        Self::validate_declared_caller_op(caller, spec_opt.as_ref(), action, mode, channel, payload)
    }

    /// Checks closed-world caller declaration, channel mode, locality, authority ACL,
    /// and validates the outbound payload bytes against the compiled JSON/Binary schema.
    pub(crate) async fn authorize_and_validate_outbound(
        &self,
        ctx: OutboundCallCtx<'_>,
    ) -> Result<Option<ChannelAuthority>, KernelError> {
        let OutboundCallCtx {
            caller,
            action,
            mode,
            channel,
            payload,
            call_chain,
            timeout,
            from_network,
        } = ctx;
        check_call_chain_depth(call_chain)?;
        if from_network && self.effective_channel_locality(channel) == ChannelLocality::Local {
            return Err(KernelError::Forbidden(format!(
                "channel `{channel}` is local-only and rejects remote callers"
            )));
        }
        if caller.is_host() {
            return Ok(self.find_channel_authority(channel));
        }
        let snapshot = self.module_contract_snapshot(caller);
        let grants = match &snapshot {
            Some((spec_opt, grants)) => {
                Self::validate_declared_caller_op(
                    caller,
                    spec_opt.as_ref(),
                    action,
                    mode,
                    channel,
                    payload,
                )?;
                grants.clone()
            }
            None if from_network => PermissionGrants::new(),
            None => {
                return Err(KernelError::Forbidden(format!(
                    "module `{caller}` is not active"
                )));
            }
        };
        let auth = self.find_channel_authority(channel);
        if action == OperationAction::Send && mode == OperationMode::Gather {
            let allowed = auth.as_ref().is_some_and(|a| a.provider == caller.as_str());
            if !allowed {
                return Err(KernelError::Forbidden(format!(
                    "only the mounted authority for gather channel `{channel}` may initiate gather"
                )));
            }
        }
        if let Some(a) = &auth {
            if a.mode != mode {
                return Err(KernelError::Forbidden(format!(
                    "channel `{channel}` expects mode {:?}, got {mode:?}",
                    a.mode
                )));
            }
            if mode != OperationMode::Liveliness {
                a.request_validator.validate_bytes(payload).map_err(|err| {
                    KernelError::invalid(format!(
                        "payload on `{channel}` violated authority schema: {err}"
                    ))
                })?;
            }
            if a.provider != caller.as_str() {
                self.enforce_authority(AuthCheckCtx {
                    caller,
                    auth: a,
                    grants: &grants,
                    channel,
                    detail: None,
                    call_chain,
                    timeout,
                })
                .await?;
            }
        }
        Ok(auth)
    }

    /// Validates that `caller` is permitted to subscribe to `pattern` (either as
    /// an authority receiver, a `gather` responder, a `publish` subscriber, or
    /// a `liveliness` subscriber).
    pub(crate) async fn authorize_subscribe(
        &self,
        caller: &ModuleKey,
        pattern: &str,
    ) -> Result<(), KernelError> {
        if caller.is_host() {
            return Ok(());
        }
        let Some((spec_opt, grants)) = self.module_contract_snapshot(caller) else {
            return Err(KernelError::Forbidden(format!(
                "module `{caller}` is not active"
            )));
        };
        let Some(spec) = spec_opt else {
            return Err(KernelError::Forbidden(format!(
                "module `{caller}` has no `asyncapi` contract declaring subscription `{pattern}`"
            )));
        };
        let matching: Vec<_> = spec
            .operations
            .iter()
            .filter(|op| {
                op.action == OperationAction::Receive
                    && matches!(
                        op.mode,
                        OperationMode::Request
                            | OperationMode::RequestStream
                            | OperationMode::Gather
                            | OperationMode::Publish
                    )
                    && crate::identity::channel_pattern_matches(&op.pattern, pattern)
            })
            .collect();
        if matching.is_empty() {
            return Err(KernelError::Forbidden(format!(
                "module `{caller}` did not declare receive operation for `{pattern}` in asyncapi"
            )));
        }
        if matching.iter().any(|op| {
            op.is_authority()
                && self.role() == NodeRole::Peer
                && op.locality == ChannelLocality::Central
        }) {
            return Err(KernelError::Forbidden(format!(
                "channel `{pattern}` has central locality and cannot be served by a peer node"
            )));
        }
        // Any non-authority receive (publish subscriber or gather contributor) must pass
        // every overlapping authority's ACL (prevents wildcard `svc/**` bypassing `svc/secret`).
        if matching.iter().any(|op| !op.is_authority()) {
            for auth in self.find_overlapping_authorities(pattern) {
                self.enforce_authority(AuthCheckCtx {
                    caller,
                    auth: &auth,
                    grants: &grants,
                    channel: pattern,
                    detail: None,
                    call_chain: std::slice::from_ref(caller),
                    timeout: None,
                })
                .await?;
            }
        }
        Ok(())
    }

    /// Validates that `caller` may declare or subscribe to a liveliness token on `channel`.
    pub(crate) async fn authorize_liveliness(
        &self,
        caller: &ModuleKey,
        action: OperationAction,
        channel: &str,
    ) -> Result<(), KernelError> {
        if caller.is_host() {
            return Ok(());
        }
        if is_reserved_namespace(channel) && action == OperationAction::Send {
            return Err(KernelError::Forbidden(format!(
                "module `{caller}` cannot declare liveliness on reserved channel `{channel}`"
            )));
        }
        let Some((spec_opt, grants)) = self.module_contract_snapshot(caller) else {
            return Err(KernelError::Forbidden(format!(
                "module `{caller}` is not active"
            )));
        };
        let Some(spec) = spec_opt else {
            return Err(KernelError::Forbidden(format!(
                "module `{caller}` has no `asyncapi` contract for liveliness `{channel}`"
            )));
        };
        if spec
            .find_operation(action, OperationMode::Liveliness, channel)
            .is_none()
        {
            return Err(KernelError::Forbidden(format!(
                "module `{caller}` did not declare {action:?} liveliness `{channel}` in asyncapi"
            )));
        }
        if action == OperationAction::Receive {
            for auth in self.find_overlapping_authorities(channel) {
                self.enforce_authority(AuthCheckCtx {
                    caller,
                    auth: &auth,
                    grants: &grants,
                    channel,
                    detail: None,
                    call_chain: std::slice::from_ref(caller),
                    timeout: None,
                })
                .await?;
            }
        }
        Ok(())
    }

    /// Collects built-in kernel channel definitions plus every mounted module's
    /// authoritative AsyncAPI channels.
    pub fn all_permission_definitions(&self) -> Vec<PermissionDefinitionView> {
        let mut defs = builtin_kernel_definitions();
        let table = self.0.table.read().expect("orchestrator lock");
        for entry in &table.modules {
            defs.extend(crate::module::module_defined_permissions(&entry.manifest));
        }
        defs
    }

    fn prompt_runtime_approval<'a>(
        &'a self,
        caller: &'a str,
        perm_id: &'a str,
        channel: Option<String>,
        detail: Option<String>,
        call_chain: Vec<String>,
        timeout: Duration,
    ) -> futures::future::BoxFuture<'a, Result<(), KernelError>> {
        Box::pin(async move {
            let req = crate::permission_broker::PermissionPrompt {
                caller: caller.to_string(),
                permission: perm_id.to_string(),
                channel,
                detail,
                call_chain,
                timeout_ms: u64::try_from(timeout.as_millis()).ok(),
            };
            if self.role() == NodeRole::Central {
                let decision = Box::pin(self.approval_broker().prompt(self, req)).await?;
                match decision {
                    RuntimeApprovalDecision::AllowOnce | RuntimeApprovalDecision::AllowAlways => {
                        Ok(())
                    }
                    RuntimeApprovalDecision::DenyOnce | RuntimeApprovalDecision::DenyAlways => Err(
                        KernelError::Forbidden(format!("permission `{perm_id}` denied by user")),
                    ),
                }
            } else {
                let payload = serde_json::to_vec(&PermissionOp::Prompt(req))
                    .map_err(|err| KernelError::internal(err.to_string()))?;
                let raw = Box::pin(
                    self.request_typed(
                        ModuleKey::host("peer"),
                        None,
                        PERMISSIONS_CHANNEL,
                        payload,
                        RequestOptions {
                            node: RequestNode::Central,
                            allow_draining: false,
                            target: None,
                            timeout_ms: u64::try_from(
                                timeout.saturating_add(Duration::from_secs(5)).as_millis(),
                            )
                            .ok(),
                            trace_id: None,
                        },
                        false,
                    ),
                )
                .await?;
                let outcome: PromptOutcome = serde_json::from_slice(&raw)
                    .map_err(|err| KernelError::internal(err.to_string()))?;
                match outcome.decision {
                    Some(RuntimeApprovalDecision::AllowAlways) => {
                        self.update_module_grant(
                            &ModuleKey::new(caller),
                            perm_id,
                            PermissionDecision::Allow,
                        );
                    }
                    Some(RuntimeApprovalDecision::DenyAlways) => {
                        self.update_module_grant(
                            &ModuleKey::new(caller),
                            perm_id,
                            PermissionDecision::Deny,
                        );
                    }
                    _ => {}
                }
                if outcome.allowed {
                    Ok(())
                } else {
                    Err(KernelError::Forbidden(outcome.reason.unwrap_or_else(
                        || format!("permission `{perm_id}` denied by user"),
                    )))
                }
            }
        })
    }
}
