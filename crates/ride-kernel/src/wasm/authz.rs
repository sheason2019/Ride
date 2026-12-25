//! Unified Bus permission enforcement: channel-level automatic gating,
//! owner-scoped WIT permission checks, and Central/Peer `ApprovalBroker` bridging.

use std::time::Duration;

use crate::foundation::KernelError;
use crate::identity::channel_origin;
use crate::permission_broker::{DEFAULT_PROMPT_TIMEOUT, PermissionOp, PromptOutcome};
use crate::permissions::{
    ApprovalPolicy, MAX_CALL_CHAIN_DEPTH, PERMISSIONS_CHANNEL, PermissionDecision,
    PermissionDefinitionView, RuntimeApprovalDecision, lookup_grant, resolve_permission_definition,
};

use super::{
    Bus, ModuleKey, ModulePermissions, NodeRole, PermissionGrants, RequestNode, RequestOptions,
};

pub(super) fn check_call_chain_depth(call_chain: &[ModuleKey]) -> Result<(), KernelError> {
    if call_chain.len() > MAX_CALL_CHAIN_DEPTH {
        return Err(KernelError::Forbidden(format!(
            "call chain depth {} exceeds limit ({MAX_CALL_CHAIN_DEPTH})",
            call_chain.len()
        )));
    }
    Ok(())
}

impl Bus {
    /// Returns the effective `(permissions, grants)` snapshot for `key`.
    ///
    /// For instance-scoped buses (`self.1`), if the scoped instance matches the
    /// live mounted entry (`instance_id`), returns live grants so runtime grant
    /// updates apply immediately; during probe or draining swaps, preserves the
    /// instance's own isolated snapshot.
    pub fn module_permission_snapshot(
        &self,
        key: &ModuleKey,
    ) -> Option<(ModulePermissions, PermissionGrants)> {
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
                    return Some((entry.manifest.permissions.clone(), entry.grants.clone()));
                }
            }
            return Some(((*scoped.permissions).clone(), (*scoped.grants).clone()));
        }
        if let Some(found) = self
            .0
            .table
            .read()
            .expect("orchestrator lock")
            .modules
            .iter()
            .find(|entry| entry.key == *key)
            .map(|entry| (entry.manifest.permissions.clone(), entry.grants.clone()))
        {
            return Some(found);
        }
        self.0
            .draining
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|e| e.module.manifest().id == key.0)
            .map(|e| (e.module.manifest().permissions, e.module.grants()))
    }

    pub fn module_permissions(&self, key: &ModuleKey) -> Option<ModulePermissions> {
        self.module_permission_snapshot(key).map(|(p, _)| p)
    }

    /// Updates a live mounted module's in-memory grant immediately without restarting.
    pub fn update_module_grant(
        &self,
        key: &ModuleKey,
        perm_id: &str,
        decision: PermissionDecision,
    ) {
        let mut table = self.0.table.write().expect("orchestrator lock");
        if let Some(entry) = table.modules.iter_mut().find(|e| e.key == *key) {
            entry.grants.insert(perm_id.to_string(), decision);
        }
    }

    /// Replaces a live mounted module's in-memory grants map.
    pub fn replace_module_grants(&self, key: &ModuleKey, grants: PermissionGrants) {
        let mut table = self.0.table.write().expect("orchestrator lock");
        if let Some(entry) = table.modules.iter_mut().find(|e| e.key == *key) {
            entry.grants = grants;
        }
    }

    /// Synchronously checks whether `caller` currently holds an `Allow` grant
    /// for canonical `perm_id` (`<origin>:<name>`) without prompting.
    pub fn authorize_permission_sync(&self, caller: &ModuleKey, perm_id: &str) -> bool {
        if caller.is_host() {
            return true;
        }
        if perm_id.rsplit_once(':').map(|(o, _)| o) == Some(caller.as_str()) {
            return true;
        }
        let Some((perms, grants)) = self.module_permission_snapshot(caller) else {
            return false;
        };
        perms.declares_use(perm_id)
            && lookup_grant(&grants, perm_id) == Some(PermissionDecision::Allow)
    }

    /// Authorizes `caller` to exercise canonical `perm_id` (`<origin>:<name>`).
    ///
    /// - Enforces strict least privilege: `caller` must declare `perm_id` in
    ///   `permissions.uses` (otherwise `Forbidden` without prompting).
    /// - Enforces direct-caller isolation: never inherits upstream permissions
    ///   from `call_chain`; `call_chain` is carried strictly for prompt display
    ///   and recursion-depth protection.
    /// - For `ApprovalPolicy::Prompt` permissions with no persisted `Allow`/`Deny`,
    ///   suspends and asks the user via Central's `ApprovalBroker`.
    pub async fn authorize_permission(
        &self,
        caller: &ModuleKey,
        perm_id: &str,
        channel: Option<&str>,
        detail: Option<String>,
        call_chain: &[ModuleKey],
        timeout: Option<Duration>,
    ) -> Result<(), KernelError> {
        check_call_chain_depth(call_chain)?;
        if caller.is_host() {
            return Ok(());
        }
        if perm_id.rsplit_once(':').map(|(o, _)| o) == Some(caller.as_str()) {
            return Ok(());
        }
        let Some((perms, grants)) = self.module_permission_snapshot(caller) else {
            return Err(KernelError::Forbidden(format!(
                "module `{caller}` is not active"
            )));
        };
        if !perms.declares_use(perm_id) {
            return Err(KernelError::Forbidden(format!(
                "module `{caller}` did not declare permission `{perm_id}`"
            )));
        }
        match lookup_grant(&grants, perm_id) {
            Some(PermissionDecision::Allow) => return Ok(()),
            Some(PermissionDecision::Deny) => {
                return Err(KernelError::Forbidden(format!(
                    "permission `{perm_id}` was denied for module `{caller}`"
                )));
            }
            Some(PermissionDecision::Ask) | None => {}
        }

        let defs = self.all_permission_definitions();
        let def = resolve_permission_definition(perm_id, &defs);
        if def.approval != ApprovalPolicy::Prompt {
            return Err(KernelError::Forbidden(format!(
                "module `{caller}` lacks approved permission `{perm_id}`"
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
            perm_id,
            channel.map(str::to_string),
            detail,
            chain_strings,
            wait,
        )
        .await
    }

    /// Returns all canonical permission IDs bound to `channel` by its owning module.
    pub fn channel_required_permissions(&self, channel: &str) -> Vec<String> {
        let Some(origin) = channel_origin(channel) else {
            return Vec::new();
        };
        let mut required = Vec::new();
        let table = self.0.table.read().expect("orchestrator lock");
        for entry in &table.modules {
            if entry.manifest.id != origin {
                continue;
            }
            for def in &entry.manifest.permissions.defines {
                if def.matches_channel(origin, channel) {
                    let full = format!("{origin}:{}", def.name);
                    if !required.contains(&full) {
                        required.push(full);
                    }
                }
            }
        }
        required
    }

    /// Enforces all channel-bound permissions declared by `channel`'s owner.
    pub fn authorize_channel<'a>(
        &'a self,
        caller: &'a ModuleKey,
        channel: &'a str,
        call_chain: &'a [ModuleKey],
        timeout: Option<Duration>,
    ) -> futures::future::BoxFuture<'a, Result<(), KernelError>> {
        Box::pin(async move {
            check_call_chain_depth(call_chain)?;
            if caller.is_host() {
                return Ok(());
            }
            let required = self.channel_required_permissions(channel);
            for perm_id in required {
                self.authorize_permission(
                    caller,
                    &perm_id,
                    Some(channel),
                    None,
                    call_chain,
                    timeout,
                )
                .await?;
            }
            Ok(())
        })
    }

    /// Synchronously checks whether `caller` holds relative permission `relative_perm`
    /// owned and defined by `owner`.
    pub fn authorize_owned_permission_sync(
        &self,
        owner: &ModuleKey,
        caller: &ModuleKey,
        relative_perm: &str,
    ) -> bool {
        let Some((owner_perms, _)) = self.module_permission_snapshot(owner) else {
            return false;
        };
        if owner_perms.find_definition(relative_perm).is_none() {
            return false;
        }
        let full = format!("{}:{relative_perm}", owner.as_str());
        self.authorize_permission_sync(caller, &full)
    }

    /// Enforces that `meta.caller` holds relative permission `relative_perm` owned
    /// and defined by `owner` (triggering a runtime approval prompt if `Prompt`).
    pub async fn authorize_owned_permission(
        &self,
        owner: &ModuleKey,
        meta: &super::DeliveryMeta,
        relative_perm: &str,
        detail: Option<String>,
        timeout: Option<Duration>,
    ) -> Result<(), KernelError> {
        let Some((owner_perms, _)) = self.module_permission_snapshot(owner) else {
            return Err(KernelError::Invalid(format!(
                "module `{owner}` is not active"
            )));
        };
        if owner_perms.find_definition(relative_perm).is_none() {
            return Err(KernelError::Invalid(format!(
                "module `{owner}` does not define permission `{relative_perm}`"
            )));
        }
        let full = format!("{}:{relative_perm}", owner.as_str());
        self.authorize_permission(
            &meta.caller,
            &full,
            Some(&meta.channel),
            detail,
            &meta.call_chain,
            timeout,
        )
        .await
    }

    /// Collects built-in kernel permission definitions plus every mounted module's
    /// declared `permissions.defines`.
    pub fn all_permission_definitions(&self) -> Vec<PermissionDefinitionView> {
        let mut defs = crate::permissions::builtin_kernel_definitions();
        let table = self.0.table.read().expect("orchestrator lock");
        for entry in &table.modules {
            defs.extend(crate::permissions::definitions_for_module(
                &entry.manifest.id,
                &entry.manifest.permissions,
            ));
        }
        defs
    }

    async fn prompt_runtime_approval(
        &self,
        caller: &str,
        perm_id: &str,
        channel: Option<String>,
        detail: Option<String>,
        call_chain: Vec<String>,
        timeout: Duration,
    ) -> Result<(), KernelError> {
        let req = crate::permission_broker::PermissionPrompt {
            caller: caller.to_string(),
            permission: perm_id.to_string(),
            channel,
            detail,
            call_chain,
            timeout_ms: u64::try_from(timeout.as_millis()).ok(),
        };
        if self.role() == NodeRole::Central {
            let decision = self.approval_broker().prompt(self, req).await?;
            match decision {
                RuntimeApprovalDecision::AllowOnce | RuntimeApprovalDecision::AllowAlways => Ok(()),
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
            if outcome.allowed {
                Ok(())
            } else {
                Err(KernelError::Forbidden(outcome.reason.unwrap_or_else(
                    || format!("permission `{perm_id}` denied by user"),
                )))
            }
        }
    }
}
