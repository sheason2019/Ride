//! Self-service permission evaluation and `ensure` flow for `kernel/permissions/ensure`
//! and host-initiated `PermissionOp::Ensure`.

use std::sync::Arc;
use std::time::Duration;

use crate::asyncapi::CompiledAsyncApi;
use crate::foundation::KernelError;
use crate::identity::{channel_pattern_matches, parse_channel_pattern};
use crate::module::{ModuleDirs, ModuleState, bus_loader};
use crate::permission_broker::{
    DEFAULT_PROMPT_TIMEOUT, PermissionOp, PermissionPrompt, PromptOutcome, collect_all_definitions,
    now_unix_ms,
};
use crate::permissions::{
    DefaultPermission, EnsureMode, PERMISSIONS_CHANNEL, PermissionDecision,
    PermissionEnsureRequest, PermissionEnsureResponse, PermissionEnsureStatus, PermissionGrants,
    PermissionGuideNotice, RuntimeApprovalDecision, lookup_grant, module_permission_settings_route,
    resolve_channel_definition,
};
use crate::wasm::{Bus, ModuleKey, NodeRole, RequestNode, RequestOptions};

async fn emit_permission_guide(bus: &Bus, notice: PermissionGuideNotice) {
    if bus.role() == NodeRole::Central {
        bus.approval_broker().broadcast_guide(notice);
        return;
    }
    let Ok(payload) = serde_json::to_vec(&PermissionOp::Guide(notice)) else {
        return;
    };
    let _ = bus
        .request_typed(
            ModuleKey::host("peer"),
            None,
            PERMISSIONS_CHANNEL,
            payload,
            RequestOptions {
                node: RequestNode::Central,
                allow_draining: false,
                target: None,
                timeout_ms: Some(5_000),
                trace_id: None,
            },
            false,
        )
        .await;
}

async fn prompt_via_central_or_local(
    bus: &Bus,
    req: PermissionPrompt,
) -> Result<RuntimeApprovalDecision, KernelError> {
    if bus.role() == NodeRole::Central {
        return Box::pin(bus.approval_broker().prompt(bus, req)).await;
    }
    let payload = serde_json::to_vec(&PermissionOp::Prompt(req))
        .map_err(|err| KernelError::internal(err.to_string()))?;
    let raw = Box::pin(
        bus.request_typed(
            ModuleKey::host("peer"),
            None,
            PERMISSIONS_CHANNEL,
            payload,
            RequestOptions {
                node: RequestNode::Central,
                allow_draining: false,
                target: None,
                timeout_ms: Some(
                    u64::try_from(
                        DEFAULT_PROMPT_TIMEOUT
                            .saturating_add(Duration::from_secs(5))
                            .as_millis(),
                    )
                    .unwrap_or(125_000),
                ),
                trace_id: None,
            },
            false,
        ),
    )
    .await?;
    let outcome: PromptOutcome =
        serde_json::from_slice(&raw).map_err(|err| KernelError::internal(err.to_string()))?;
    if let Some(decision) = outcome.decision {
        return Ok(decision);
    }
    if outcome.allowed {
        Ok(RuntimeApprovalDecision::AllowOnce)
    } else {
        Err(KernelError::Forbidden(
            outcome
                .reason
                .unwrap_or_else(|| "permission denied by user".to_string()),
        ))
    }
}

pub(crate) fn apply_ensure_response_locally(
    bus: &Bus,
    caller: &str,
    resp: &PermissionEnsureResponse,
) {
    let key = ModuleKey::new(caller);
    match resp.decision {
        Some(PermissionDecision::Allow) => {
            bus.update_module_grant(&key, &resp.permission, PermissionDecision::Allow);
            return;
        }
        Some(PermissionDecision::Deny) => {
            bus.update_module_grant(&key, &resp.permission, PermissionDecision::Deny);
            return;
        }
        Some(PermissionDecision::Ask) => {
            bus.update_module_grant(&key, &resp.permission, PermissionDecision::Ask);
            if resp.granted {
                bus.grant_once_permit(caller, &resp.permission);
            }
            return;
        }
        None => {}
    }
    if resp.granted
        && resp.default_permission != DefaultPermission::Allow
        && !bus
            .find_channel_authority(&resp.permission)
            .is_some_and(|a| a.allow_list.iter().any(|id| id == caller))
        && !bus.authorize_virtual_persisted(&key, &resp.permission)
    {
        bus.grant_once_permit(caller, &resp.permission);
    }
}

async fn ensure_via_central(
    bus: &Bus,
    caller: &str,
    req: PermissionEnsureRequest,
) -> Result<PermissionEnsureResponse, KernelError> {
    let payload = serde_json::to_vec(&PermissionOp::Ensure {
        package_id: caller.to_string(),
        request: req,
    })
    .map_err(|err| KernelError::internal(err.to_string()))?;
    let raw = Box::pin(
        bus.request_typed(
            ModuleKey::host("peer"),
            None,
            PERMISSIONS_CHANNEL,
            payload,
            RequestOptions {
                node: RequestNode::Central,
                allow_draining: false,
                target: None,
                timeout_ms: Some(
                    u64::try_from(
                        DEFAULT_PROMPT_TIMEOUT
                            .saturating_add(Duration::from_secs(10))
                            .as_millis(),
                    )
                    .unwrap_or(130_000),
                ),
                trace_id: None,
            },
            false,
        ),
    )
    .await?;
    let resp: PermissionEnsureResponse =
        serde_json::from_slice(&raw).map_err(|err| KernelError::internal(err.to_string()))?;
    apply_ensure_response_locally(bus, caller, &resp);
    Ok(resp)
}

type ModuleContractSnapshot = (Option<Arc<CompiledAsyncApi>>, PermissionGrants);

fn load_module_contract_snapshot(
    bus: &Bus,
    caller: &str,
    caller_key: &ModuleKey,
) -> Result<Option<ModuleContractSnapshot>, KernelError> {
    if let Some(snap) = bus.module_contract_snapshot(caller_key) {
        return Ok(Some(snap));
    }
    let Some(loader) = bus_loader(bus) else {
        return Ok(None);
    };
    let dirs = ModuleDirs::new(&loader.context().paths, caller);
    let state_path = dirs.state();
    if !state_path.is_file() {
        return Ok(None);
    }
    let Some(state) = ModuleState::load(&state_path).map_err(KernelError::internal)? else {
        return Ok(None);
    };
    let manifest = loader
        .installed_manifest(&dirs)
        .map_err(KernelError::internal)?;
    Ok(Some((
        manifest.compiled_asyncapi(),
        state.permission_grants,
    )))
}

async fn prompt_for_ensure(
    bus: &Bus,
    caller_key: &ModuleKey,
    prompt_req: PermissionPrompt,
    decision: Option<PermissionDecision>,
    default_permission: DefaultPermission,
    settings_route: String,
) -> Result<PermissionEnsureResponse, KernelError> {
    let caller = prompt_req.caller.clone();
    let perm = prompt_req.permission.clone();
    let (granted, status, final_decision) = match prompt_via_central_or_local(bus, prompt_req).await
    {
        Ok(RuntimeApprovalDecision::AllowOnce) => {
            bus.grant_once_permit(&caller, &perm);
            (true, PermissionEnsureStatus::Granted, decision)
        }
        Ok(RuntimeApprovalDecision::AllowAlways) => {
            bus.update_module_grant(caller_key, &perm, PermissionDecision::Allow);
            (
                true,
                PermissionEnsureStatus::Granted,
                Some(PermissionDecision::Allow),
            )
        }
        Ok(RuntimeApprovalDecision::DenyOnce) | Err(KernelError::Forbidden(_)) => {
            (false, PermissionEnsureStatus::Denied, decision)
        }
        Ok(RuntimeApprovalDecision::DenyAlways) => {
            bus.update_module_grant(caller_key, &perm, PermissionDecision::Deny);
            (
                false,
                PermissionEnsureStatus::NeedsSettings,
                Some(PermissionDecision::Deny),
            )
        }
        Err(err) => return Err(err),
    };
    Ok(PermissionEnsureResponse {
        granted,
        status,
        permission: perm,
        decision: final_decision,
        default_permission,
        settings_route,
    })
}

pub(crate) async fn evaluate_and_ensure(
    bus: &Bus,
    caller: &str,
    req: PermissionEnsureRequest,
) -> Result<PermissionEnsureResponse, KernelError> {
    let perm = parse_channel_pattern(&req.permission).map_err(KernelError::invalid)?;
    let caller_key = ModuleKey::new(caller);
    let settings_route = module_permission_settings_route(caller, Some(&perm));

    if caller_key.is_host() {
        return Ok(PermissionEnsureResponse {
            granted: true,
            status: PermissionEnsureStatus::Granted,
            permission: perm,
            decision: Some(PermissionDecision::Allow),
            default_permission: DefaultPermission::Allow,
            settings_route,
        });
    }

    if bus.role() == NodeRole::Peer && bus.peer_link().is_some_and(|l| l.is_linked()) {
        return ensure_via_central(
            bus,
            caller,
            PermissionEnsureRequest {
                permission: perm,
                ..req
            },
        )
        .await;
    }

    let Some((spec_opt, grants)) = load_module_contract_snapshot(bus, caller, &caller_key)? else {
        return Err(KernelError::NotFound(format!(
            "module `{caller}` is not installed or active"
        )));
    };
    let declared_reason = spec_opt.as_ref().and_then(|spec| {
        spec.external_access_operations()
            .into_iter()
            .find(|(op, _)| op.pattern == perm || channel_pattern_matches(&op.pattern, &perm))
            .map(|(op, _)| op.summary.clone())
    });
    let Some(reason) = declared_reason else {
        return Ok(PermissionEnsureResponse {
            granted: false,
            status: PermissionEnsureStatus::Undeclared,
            permission: perm,
            decision: None,
            default_permission: DefaultPermission::Reject,
            settings_route,
        });
    };

    let defs = collect_all_definitions(bus);
    let def = resolve_channel_definition(&perm, &defs);
    let (default_permission, in_allow_list, description) = match def {
        Some(d) => (
            d.default_permission,
            d.allow_list.iter().any(|id| id == caller),
            d.description,
        ),
        None => (DefaultPermission::Reject, false, String::new()),
    };
    let decision = lookup_grant(&grants, &perm);

    let already_allowed = decision == Some(PermissionDecision::Allow)
        || (decision.is_none()
            && (in_allow_list || default_permission == DefaultPermission::Allow));
    if already_allowed {
        return Ok(PermissionEnsureResponse {
            granted: true,
            status: PermissionEnsureStatus::Granted,
            permission: perm,
            decision,
            default_permission,
            settings_route,
        });
    }

    let needs_settings = decision == Some(PermissionDecision::Deny)
        || (decision.is_none() && default_permission == DefaultPermission::Reject);
    if needs_settings {
        if req.guide {
            emit_permission_guide(
                bus,
                PermissionGuideNotice {
                    caller: caller.to_string(),
                    permission: perm.clone(),
                    description,
                    reason,
                    detail: req.detail,
                    settings_route: settings_route.clone(),
                    created_at_ms: now_unix_ms(),
                },
            )
            .await;
        }
        return Ok(PermissionEnsureResponse {
            granted: false,
            status: PermissionEnsureStatus::NeedsSettings,
            permission: perm,
            decision,
            default_permission,
            settings_route,
        });
    }

    if req.mode == EnsureMode::Check || bus.is_module_installing(&caller_key) {
        return Ok(PermissionEnsureResponse {
            granted: false,
            status: PermissionEnsureStatus::Promptable,
            permission: perm,
            decision,
            default_permission,
            settings_route,
        });
    }

    let prompt_req = PermissionPrompt {
        caller: caller.to_string(),
        permission: perm.clone(),
        channel: Some(perm),
        detail: req.detail,
        call_chain: vec![caller.to_string()],
        timeout_ms: None,
    };
    prompt_for_ensure(
        bus,
        &caller_key,
        prompt_req,
        decision,
        default_permission,
        settings_route,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::permission_broker::{PermissionChannelState, mount_permission_control};
    use crate::permissions::{
        PERMISSIONS_ENSURE_CHANNEL, PermissionGrants, VIRTUAL_CLIPBOARD_READ, VIRTUAL_HOST_EXEC,
        VIRTUAL_HOST_FS,
    };
    use crate::wasm::Orchestrator;
    use crate::wasm::tests::virtual_manifest as caller_manifest;

    #[tokio::test(flavor = "multi_thread")]
    async fn ensure_wasi_fs_prompts_and_coalesces_concurrent_calls_and_guides_when_denied() {
        let orch = Orchestrator::default();
        mount_permission_control(&orch);
        let bus = orch.bus();
        let state = PermissionChannelState::new(&bus);
        let mut guide_rx = state.subscribe_guides();

        let manifest = caller_manifest("local/fs-mod", &[VIRTUAL_HOST_FS]);
        crate::wasm::tests::mount_stub_manifest(&orch, manifest, PermissionGrants::default());

        // Ungranted `kernel/host/fs` prompts via the unified runtime approval dialog
        // and coalesces concurrent callers into a single pending request.
        let broker = bus.approval_broker();
        let resolver = tokio::spawn(async move {
            loop {
                let items = broker.list_pending();
                if let Some(first) = items.first() {
                    assert_eq!(items.len(), 1);
                    broker.resolve(&first.request_id, RuntimeApprovalDecision::AllowAlways);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        });
        let req_payload = || {
            serde_json::to_vec(&PermissionEnsureRequest {
                permission: VIRTUAL_HOST_FS.into(),
                mode: EnsureMode::Ensure,
                detail: Some("read /etc/hosts".into()),
                guide: true,
            })
            .unwrap()
        };
        let call_a = bus.request_typed(
            ModuleKey::new("local/fs-mod"),
            None,
            PERMISSIONS_ENSURE_CHANNEL,
            req_payload(),
            RequestOptions::default(),
            false,
        );
        let call_b = bus.request_typed(
            ModuleKey::new("local/fs-mod"),
            None,
            PERMISSIONS_ENSURE_CHANNEL,
            req_payload(),
            RequestOptions::default(),
            false,
        );
        let (raw_a, raw_b) = tokio::join!(call_a, call_b);
        resolver.await.unwrap();
        for raw in [raw_a.expect("ensure a"), raw_b.expect("ensure b")] {
            let resp: PermissionEnsureResponse = serde_json::from_slice(&raw).unwrap();
            assert!(resp.granted);
            assert_eq!(resp.status, PermissionEnsureStatus::Granted);
        }

        // Explicitly denied `kernel/host/fs` returns NeedsSettings and emits guide notice.
        bus.update_module_grant(
            &ModuleKey::new("local/fs-mod"),
            VIRTUAL_HOST_FS,
            PermissionDecision::Deny,
        );
        let raw_denied = bus
            .request_typed(
                ModuleKey::new("local/fs-mod"),
                None,
                PERMISSIONS_ENSURE_CHANNEL,
                req_payload(),
                RequestOptions::default(),
                false,
            )
            .await
            .expect("ensure denied rpc succeeds");
        let resp: PermissionEnsureResponse = serde_json::from_slice(&raw_denied).unwrap();
        assert!(!resp.granted);
        assert_eq!(resp.status, PermissionEnsureStatus::NeedsSettings);
        assert_eq!(
            resp.settings_route,
            "/central/modules/local%2Ffs-mod?permission=kernel%2Fhost%2Ffs"
        );

        let notice = tokio::time::timeout(Duration::from_secs(2), guide_rx.recv())
            .await
            .expect("guide broadcast arrives")
            .expect("guide ok");
        assert_eq!(notice.caller, "local/fs-mod");
        assert_eq!(notice.permission, VIRTUAL_HOST_FS);
        assert_eq!(notice.settings_route, resp.settings_route);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn ensure_allow_once_grants_one_shot_permit_for_sync_clipboard_and_runtime_calls() {
        let orch = Orchestrator::default();
        mount_permission_control(&orch);
        let bus = orch.bus();

        let manifest = caller_manifest(
            "local/tui-mod",
            &[VIRTUAL_CLIPBOARD_READ, VIRTUAL_HOST_EXEC],
        );
        crate::wasm::tests::mount_stub_manifest(&orch, manifest, PermissionGrants::default());

        // Check mode does not block and reports Promptable.
        let check_resp = evaluate_and_ensure(
            &bus,
            "local/tui-mod",
            PermissionEnsureRequest {
                permission: VIRTUAL_CLIPBOARD_READ.into(),
                mode: EnsureMode::Check,
                detail: None,
                guide: false,
            },
        )
        .await
        .unwrap();
        assert!(!check_resp.granted);
        assert_eq!(check_resp.status, PermissionEnsureStatus::Promptable);

        // Ensure mode prompts live and AllowOnce mints a one-shot permit consumed by sync clipboard.
        let broker = bus.approval_broker();
        let resolve_task = tokio::spawn(async move {
            loop {
                let items = broker.list_pending();
                if let Some(first) = items.first() {
                    broker.resolve(&first.request_id, RuntimeApprovalDecision::AllowOnce);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        });
        let ensure_resp = evaluate_and_ensure(
            &bus,
            "local/tui-mod",
            PermissionEnsureRequest {
                permission: VIRTUAL_CLIPBOARD_READ.into(),
                mode: EnsureMode::Ensure,
                detail: None,
                guide: false,
            },
        )
        .await
        .unwrap();
        resolve_task.await.unwrap();
        assert!(ensure_resp.granted);
        assert_eq!(ensure_resp.status, PermissionEnsureStatus::Granted);

        assert!(
            bus.authorize_virtual_sync(&ModuleKey::new("local/tui-mod"), VIRTUAL_CLIPBOARD_READ),
            "first sync check consumes AllowOnce permit"
        );
        assert!(
            !bus.authorize_virtual_sync(&ModuleKey::new("local/tui-mod"), VIRTUAL_CLIPBOARD_READ),
            "second sync check requires new approval"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn ensure_undeclared_permission_fails_closed() {
        let orch = Orchestrator::default();
        mount_permission_control(&orch);
        let bus = orch.bus();
        let manifest = caller_manifest("local/min-mod", &[]);
        crate::wasm::tests::mount_stub_manifest(&orch, manifest, PermissionGrants::default());
        let resp = evaluate_and_ensure(
            &bus,
            "local/min-mod",
            PermissionEnsureRequest {
                permission: VIRTUAL_HOST_FS.into(),
                mode: EnsureMode::Ensure,
                detail: None,
                guide: false,
            },
        )
        .await
        .unwrap();
        assert!(!resp.granted);
        assert_eq!(resp.status, PermissionEnsureStatus::Undeclared);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn peer_collect_all_definitions_reads_live_bus_and_apply_syncs_grants_and_once_permit() {
        let peer_orch = Orchestrator::for_role(NodeRole::Peer);
        let peer_bus = peer_orch.bus();
        let tmp = tempfile::tempdir().unwrap();
        let loader = std::sync::Arc::new(crate::module::ModuleLoader::new(
            crate::module::LoaderContext::new(
                crate::wasm::WasmRuntime::new().unwrap(),
                crate::host::RidePaths::new(tmp.path()),
                NodeRole::Peer,
            ),
        ));
        crate::module::mount_module_loader(&peer_orch, loader);

        let prov_spec: crate::wasm::AsyncApiSpec = serde_json::from_value(serde_json::json!({
            "asyncapi": "3.0.0",
            "info": { "title": "prov", "version": "0.1.0" },
            "channels": {
                "svc": {
                    "address": "prov/svc/op",
                    "x-default-permissions": "approve",
                    "x-allow-list": ["local/caller-mod"]
                }
            },
            "operations": {
                "serve": {
                    "action": "receive",
                    "channel": { "$ref": "#/channels/svc" },
                    "x-mode": "request"
                }
            }
        }))
        .unwrap();
        let prov_manifest = crate::wasm::ModuleManifest::new("local/prov-mod")
            .with_asyncapi(prov_spec)
            .unwrap();
        crate::wasm::tests::mount_stub_manifest(
            &peer_orch,
            prov_manifest,
            PermissionGrants::default(),
        );
        let defs = collect_all_definitions(&peer_bus);
        assert!(
            defs.iter().any(|d| d.id == "prov/svc/op"),
            "Peer collect_all_definitions must include mounted synced modules even when local modules dir is empty"
        );

        let caller_manifest = caller_manifest("local/caller-mod", &[VIRTUAL_CLIPBOARD_READ]);
        crate::wasm::tests::mount_stub_manifest(
            &peer_orch,
            caller_manifest,
            PermissionGrants::default(),
        );

        // AllowOnce response mints local once permit immediately.
        apply_ensure_response_locally(
            &peer_bus,
            "local/caller-mod",
            &PermissionEnsureResponse {
                granted: true,
                status: PermissionEnsureStatus::Granted,
                permission: VIRTUAL_CLIPBOARD_READ.into(),
                decision: None,
                default_permission: DefaultPermission::Approve,
                settings_route: String::new(),
            },
        );
        assert!(
            peer_bus.authorize_virtual_sync(
                &ModuleKey::new("local/caller-mod"),
                VIRTUAL_CLIPBOARD_READ,
            )
        );
        assert!(
            !peer_bus.authorize_virtual_sync(
                &ModuleKey::new("local/caller-mod"),
                VIRTUAL_CLIPBOARD_READ,
            )
        );

        // AllowAlways response updates live peer bus grant immediately (no sync wait).
        apply_ensure_response_locally(
            &peer_bus,
            "local/caller-mod",
            &PermissionEnsureResponse {
                granted: true,
                status: PermissionEnsureStatus::Granted,
                permission: VIRTUAL_CLIPBOARD_READ.into(),
                decision: Some(PermissionDecision::Allow),
                default_permission: DefaultPermission::Approve,
                settings_route: String::new(),
            },
        );
        assert!(peer_bus.authorize_virtual_persisted(
            &ModuleKey::new("local/caller-mod"),
            VIRTUAL_CLIPBOARD_READ,
        ));

        // Explicit Ask override on a default-allow channel syncs Ask (overwriting stale Allow)
        // and still mints a single-use AllowOnce permit when granted.
        apply_ensure_response_locally(
            &peer_bus,
            "local/caller-mod",
            &PermissionEnsureResponse {
                granted: true,
                status: PermissionEnsureStatus::Granted,
                permission: VIRTUAL_CLIPBOARD_READ.into(),
                decision: Some(PermissionDecision::Ask),
                default_permission: DefaultPermission::Allow,
                settings_route: String::new(),
            },
        );
        let (_, grants) = peer_bus
            .module_contract_snapshot(&ModuleKey::new("local/caller-mod"))
            .unwrap();
        assert_eq!(
            lookup_grant(&grants, VIRTUAL_CLIPBOARD_READ),
            Some(PermissionDecision::Ask)
        );
        assert!(!peer_bus.authorize_virtual_persisted(
            &ModuleKey::new("local/caller-mod"),
            VIRTUAL_CLIPBOARD_READ,
        ));
        assert!(
            peer_bus.authorize_virtual_sync(
                &ModuleKey::new("local/caller-mod"),
                VIRTUAL_CLIPBOARD_READ,
            )
        );
        assert!(
            !peer_bus.authorize_virtual_sync(
                &ModuleKey::new("local/caller-mod"),
                VIRTUAL_CLIPBOARD_READ,
            )
        );

        // Explicit Ask override on an allow-listed channel (`prov/svc/op`) also syncs Ask
        // and mints a single-use permit.
        apply_ensure_response_locally(
            &peer_bus,
            "local/caller-mod",
            &PermissionEnsureResponse {
                granted: true,
                status: PermissionEnsureStatus::Granted,
                permission: "prov/svc/op".into(),
                decision: Some(PermissionDecision::Ask),
                default_permission: DefaultPermission::Approve,
                settings_route: String::new(),
            },
        );
        let (_, grants) = peer_bus
            .module_contract_snapshot(&ModuleKey::new("local/caller-mod"))
            .unwrap();
        assert_eq!(
            lookup_grant(&grants, "prov/svc/op"),
            Some(PermissionDecision::Ask)
        );
        assert!(peer_bus.take_once_permit("local/caller-mod", "prov/svc/op"));
        assert!(!peer_bus.take_once_permit("local/caller-mod", "prov/svc/op"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn ensure_propagates_internal_persistence_failure_instead_of_denied() {
        let tmp = tempfile::tempdir().unwrap();
        let loader = std::sync::Arc::new(crate::module::ModuleLoader::new(
            crate::module::LoaderContext::new(
                crate::wasm::WasmRuntime::new().unwrap(),
                crate::host::RidePaths::new(tmp.path()),
                NodeRole::Central,
            ),
        ));
        let orch = Orchestrator::default();
        crate::module::mount_module_loader(&orch, loader);
        mount_permission_control(&orch);
        let bus = orch.bus();
        let manifest = caller_manifest("local/uninstalled-ghost", &[VIRTUAL_HOST_FS]);
        crate::wasm::tests::mount_stub_manifest(&orch, manifest, PermissionGrants::default());

        let broker = bus.approval_broker();
        let resolver = tokio::spawn(async move {
            loop {
                if let Some(first) = broker.list_pending().into_iter().next() {
                    broker.resolve(&first.request_id, RuntimeApprovalDecision::AllowAlways);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        });
        let err = evaluate_and_ensure(
            &bus,
            "local/uninstalled-ghost",
            PermissionEnsureRequest {
                permission: VIRTUAL_HOST_FS.into(),
                mode: EnsureMode::Ensure,
                detail: None,
                guide: false,
            },
        )
        .await
        .expect_err("AllowAlways persistence failure must propagate as Err");
        resolver.await.unwrap();
        assert!(
            matches!(err, KernelError::Internal(_)),
            "expected Internal error, got {err:?}"
        );
    }
}
