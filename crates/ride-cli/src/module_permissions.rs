//! Permission inspection and CLI decision argument adapters for `ride module`.

use clap::ValueEnum;
use ride_kernel::{
    ModuleRpcExt, PermissionDecision, PermissionRpcExt, RuntimeApprovalDecision, ZenohRpc,
};

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(super) enum GrantDecisionArg {
    Allow,
    Ask,
    Deny,
}

impl From<GrantDecisionArg> for PermissionDecision {
    fn from(value: GrantDecisionArg) -> Self {
        match value {
            GrantDecisionArg::Allow => PermissionDecision::Allow,
            GrantDecisionArg::Ask => PermissionDecision::Ask,
            GrantDecisionArg::Deny => PermissionDecision::Deny,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(super) enum RuntimeDecisionArg {
    AllowOnce,
    AllowAlways,
    DenyOnce,
    DenyAlways,
}

impl From<RuntimeDecisionArg> for RuntimeApprovalDecision {
    fn from(value: RuntimeDecisionArg) -> Self {
        match value {
            RuntimeDecisionArg::AllowOnce => RuntimeApprovalDecision::AllowOnce,
            RuntimeDecisionArg::AllowAlways => RuntimeApprovalDecision::AllowAlways,
            RuntimeDecisionArg::DenyOnce => RuntimeApprovalDecision::DenyOnce,
            RuntimeDecisionArg::DenyAlways => RuntimeApprovalDecision::DenyAlways,
        }
    }
}

pub(super) async fn run_permissions(
    peer: &ZenohRpc,
    filter_id: Option<&str>,
) -> Result<(), Box<dyn std::error::Error>> {
    let pending = peer.list_pending().await?;
    if !pending.is_empty() {
        println!("pending runtime approval requests:");
        for req in &pending {
            if let Some(id) = filter_id
                && req.caller != id
                && req.provider != id
            {
                continue;
            }
            let chain = if req.call_chain.len() > 1 {
                format!(" [chain: {}]", req.call_chain.join(" -> "))
            } else {
                String::new()
            };
            println!(
                "  {}  caller={}  perm={}{chain}",
                req.request_id, req.caller, req.permission
            );
            if !req.description.is_empty() {
                println!("    {}", req.description);
            }
            if let Some(detail) = &req.detail {
                println!("    detail: {detail}");
            }
            println!(
                "    `ride module approve {} allow-once|allow-always|deny-once|deny-always`",
                req.request_id
            );
        }
        println!();
    }
    let modules = peer.list().await?;
    let mut matched = false;
    for module in &modules {
        if let Some(id) = filter_id
            && module.id != id
        {
            continue;
        }
        matched = true;
        if module.defined_permissions.is_empty() && module.required_permissions.is_empty() {
            if filter_id.is_some() {
                println!("{}: no defined or requested permissions", module.id);
            }
            continue;
        }
        println!("{} {}", module.id, module.version);
        if !module.defined_permissions.is_empty() {
            println!("  defines:");
            for def in &module.defined_permissions {
                let allow = if def.allow_list.is_empty() {
                    String::new()
                } else {
                    format!(" [allow-list: {}]", def.allow_list.join(", "))
                };
                println!(
                    "    {} ({:?}, default={:?}){allow} — {}",
                    def.id, def.mode, def.default_permission, def.description
                );
            }
        }
        if !module.required_permissions.is_empty() {
            println!("  uses:");
            for grant in &module.required_permissions {
                let decision = grant
                    .decision
                    .map(|d| format!("{d:?}").to_lowercase())
                    .unwrap_or_else(|| "unset".to_string());
                let opt = if grant.optional { " (optional)" } else { "" };
                let wl = if grant.in_allow_list {
                    ", allow-listed"
                } else {
                    ""
                };
                let desc = if !grant.reason.is_empty() {
                    &grant.reason
                } else {
                    &grant.description
                };
                println!(
                    "    {} [{decision}, default={:?}{wl}]{opt} — {desc}",
                    grant.permission, grant.default_permission
                );
            }
        }
    }
    if let Some(id) = filter_id
        && !matched
    {
        return Err(format!("module `{id}` is not installed").into());
    }
    Ok(())
}
