use std::collections::BTreeMap;
use std::sync::Arc;

use jni::JNIEnv;
use jni::objects::{GlobalRef, JByteArray, JClass, JObject, JString, JValue};
use jni::sys::{jbyteArray, jlong, jstring};
use ride_kernel::auth::load_central_prefs;
use ride_kernel::{PermissionDecision, RuntimeApprovalDecision};
use serde_json::{Value, json};
use tokio::sync::watch;

use crate::commands::HostState;
use crate::commands::boot::{boot_retry_inner, ensure_booted, patch_shell_state};
use crate::commands::modules::{
    module_version_json, module_web_target_inner, ui_modules_list_inner,
};
use crate::error::Failure;
use crate::events::spawn_host_event_stream_with_sink;
use crate::shell_assets;

fn get_string(env: &mut JNIEnv<'_>, value: &JString<'_>) -> Result<String, Failure> {
    env.get_string(value)
        .map(Into::into)
        .map_err(|e| Failure::invalid(format!("failed to read JNI string: {e}")))
}

fn new_jstring(env: &mut JNIEnv<'_>, value: &str) -> jstring {
    env.new_string(value)
        .map(|s| s.into_raw())
        .unwrap_or_else(|e| {
            eprintln!("error: failed to allocate JNI string: {e}");
            std::ptr::null_mut()
        })
}

fn encode_failure(err: Failure) -> String {
    serde_json::to_string(&err)
        .unwrap_or_else(|_| r#"{"code":"internal","message":"serialization failed"}"#.to_string())
}

fn parse_args(args_json: &str) -> Result<Value, Failure> {
    if args_json.trim().is_empty() {
        Ok(Value::Object(Default::default()))
    } else {
        serde_json::from_str(args_json)
            .map_err(|e| Failure::invalid(format!("invalid entry rpc args json: {e}")))
    }
}

fn call_rpc_callback(
    jvm: &jni::JavaVM,
    callback: &GlobalRef,
    req_id: jlong,
    ok: bool,
    payload: &str,
) {
    let Ok(mut env) = jvm.attach_current_thread() else {
        eprintln!("error: failed to attach thread for entry RPC callback {req_id}");
        return;
    };
    let Ok(jpayload) = env.new_string(payload) else {
        eprintln!("error: failed to allocate RPC callback payload for {req_id}");
        return;
    };
    if let Err(err) = env.call_method(
        callback.as_obj(),
        "onResult",
        "(JZLjava/lang/String;)V",
        &[
            JValue::Long(req_id),
            JValue::Bool(if ok { 1 } else { 0 }),
            JValue::Object(&jpayload),
        ],
    ) {
        eprintln!("error: failed to invoke entry RPC callback {req_id}: {err}");
    }
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_clear();
    }
}

fn call_string_listener(
    jvm: &jni::JavaVM,
    listener: &GlobalRef,
    method: &str,
    payload: &str,
) -> bool {
    let Ok(mut env) = jvm.attach_current_thread() else {
        eprintln!("error: failed to attach thread for JNI listener {method}");
        return false;
    };
    let Ok(jpayload) = env.new_string(payload) else {
        eprintln!("error: failed to allocate JNI string for listener {method}");
        return false;
    };
    let res = env.call_method(
        listener.as_obj(),
        method,
        "(Ljava/lang/String;)V",
        &[JValue::Object(&jpayload)],
    );
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_clear();
        return false;
    }
    if let Err(err) = &res {
        eprintln!("error: failed to call JNI listener {method}: {err}");
    }
    res.is_ok()
}

fn required_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, Failure> {
    args.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| Failure::invalid(format!("missing `{key}`")))
}

async fn dispatch_entry_rpc(
    state: &HostState,
    method: &str,
    args: Value,
) -> Result<Value, Failure> {
    match method {
        "boot_status" => serde_json::to_value(ensure_booted(state).await)
            .map_err(|e| Failure::internal(e.to_string())),
        "boot_retry" => serde_json::to_value(boot_retry_inner(state).await?)
            .map_err(|e| Failure::internal(e.to_string())),
        "state_load" => serde_json::to_value(state.shared_state().snapshot())
            .map_err(|e| Failure::internal(e.to_string())),
        "state_patch" => {
            let raw_patch = args.get("patch").cloned().unwrap_or(Value::Null);
            let patch: BTreeMap<String, Value> =
                serde_json::from_value(raw_patch).map_err(|e| Failure::invalid(e.to_string()))?;
            let updated = patch_shell_state(state, patch).await?;
            serde_json::to_value(updated).map_err(|e| Failure::internal(e.to_string()))
        }
        "centrals_load" => {
            let snapshot = load_central_prefs(state.paths().root()).map_err(|err| Failure {
                code: "pref_io".into(),
                message: err.to_string(),
                detail: None,
            })?;
            serde_json::to_value(snapshot).map_err(|e| Failure::internal(e.to_string()))
        }
        "sync_modules" => {
            let sync = state.peer()?.sync_modules().await.map_err(Failure::from)?;
            serde_json::to_value(sync).map_err(|e| Failure::internal(e.to_string()))
        }
        "modules_list" => {
            let list = state
                .peer()?
                .module_channel()?
                .list()
                .await
                .map_err(Failure::from)?;
            serde_json::to_value(list).map_err(|e| Failure::internal(e.to_string()))
        }
        "ui_modules_list" => serde_json::to_value(ui_modules_list_inner(state).await)
            .map_err(|e| Failure::internal(e.to_string())),
        "module_web_target" => {
            let id = required_str(&args, "id")?;
            serde_json::to_value(module_web_target_inner(state, id))
                .map_err(|e| Failure::internal(e.to_string()))
        }
        "module_version" => Ok(module_version_json(state).await),
        "permissions_pending" => {
            let pending = state
                .peer()?
                .permissions_pending()
                .await
                .map_err(Failure::from)?;
            serde_json::to_value(pending).map_err(|e| Failure::internal(e.to_string()))
        }
        "permission_resolve" => {
            let request_id = required_str(&args, "requestId")?;
            let decision_val = args
                .get("decision")
                .cloned()
                .ok_or_else(|| Failure::invalid("missing `decision`"))?;
            let decision: RuntimeApprovalDecision = serde_json::from_value(decision_val)
                .map_err(|e| Failure::invalid(e.to_string()))?;
            let ok = state
                .peer()?
                .resolve_permission(request_id, decision)
                .await
                .map_err(Failure::from)?;
            Ok(Value::Bool(ok))
        }
        "permission_set_grant" => {
            let package_id = required_str(&args, "packageId")?;
            let permission = required_str(&args, "permission")?;
            let decision_val = args
                .get("decision")
                .cloned()
                .ok_or_else(|| Failure::invalid("missing `decision`"))?;
            let decision: PermissionDecision = serde_json::from_value(decision_val)
                .map_err(|e| Failure::invalid(e.to_string()))?;
            let report = state
                .peer()?
                .set_permission_grant(package_id, permission, decision)
                .await
                .map_err(Failure::from)?;
            serde_json::to_value(report).map_err(|e| Failure::internal(e.to_string()))
        }
        "permission_ensure" => {
            let package_id = required_str(&args, "packageId")?;
            let permission = required_str(&args, "permission")?;
            let mode = match args.get("mode").cloned() {
                Some(v) if !v.is_null() => serde_json::from_value::<ride_kernel::EnsureMode>(v)
                    .map_err(|e| Failure::invalid(e.to_string()))?,
                _ => ride_kernel::EnsureMode::default(),
            };
            let detail = args
                .get("detail")
                .and_then(Value::as_str)
                .map(str::to_string);
            let guide = args.get("guide").and_then(Value::as_bool).unwrap_or(false);
            let resp = state
                .peer()?
                .ensure_permission(
                    package_id,
                    ride_kernel::PermissionEnsureRequest {
                        permission: permission.to_string(),
                        mode,
                        detail,
                        guide,
                    },
                )
                .await
                .map_err(Failure::from)?;
            serde_json::to_value(resp).map_err(|e| Failure::internal(e.to_string()))
        }
        other => Err(Failure::invalid(format!(
            "unsupported entry host method `{other}`"
        ))),
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_ride_app_RideHostJni_nativeBootstrapInfo(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
) -> jstring {
    ride_kernel::ensure_rustls_provider();
    let payload = match HostState::shared().active_central_key() {
        Ok(active_central_key) => json!({
            "devUrl": shell_assets::shell_dev_url(),
            "csp": shell_assets::shell_csp(),
            "activeCentralKey": active_central_key,
            "subframeInitScript": crate::SUBFRAME_ROUTER_INIT_SCRIPT,
        }),
        Err(err) => json!({
            "error": err,
        }),
    };
    new_jstring(&mut env, &payload.to_string())
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_ride_app_RideHostJni_nativeOpenShellAsset(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    path: JString<'_>,
) -> jbyteArray {
    let raw_path = match get_string(&mut env, &path) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("error: nativeOpenShellAsset: {}", err.message);
            return std::ptr::null_mut();
        }
    };
    let Some((mime, body)) = shell_assets::read_embedded_shell_asset(&raw_path) else {
        return std::ptr::null_mut();
    };
    let mime_bytes = mime.as_bytes();
    let Ok(mime_len) = u16::try_from(mime_bytes.len()) else {
        return std::ptr::null_mut();
    };
    let mut packed = Vec::with_capacity(2 + mime_bytes.len() + body.len());
    packed.extend_from_slice(&mime_len.to_be_bytes());
    packed.extend_from_slice(mime_bytes);
    packed.extend_from_slice(&body);
    env.byte_array_from_slice(&packed)
        .map(JByteArray::into_raw)
        .unwrap_or_else(|e| {
            eprintln!("error: failed to allocate asset byte array: {e}");
            std::ptr::null_mut()
        })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_ride_app_RideHostJni_nativeOnEntryResumed(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
) {
    ride_kernel::ensure_rustls_provider();
    HostState::shared().reconnect_if_ready();
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_ride_app_RideHostJni_nativeInvokeAsync(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    req_id: jlong,
    method: JString<'_>,
    args_json: JString<'_>,
    callback: JObject<'_>,
) {
    ride_kernel::ensure_rustls_provider();
    let method = match get_string(&mut env, &method) {
        Ok(s) => s,
        Err(err) => {
            if let (Ok(jvm), Ok(cb)) = (env.get_java_vm(), env.new_global_ref(callback)) {
                call_rpc_callback(&jvm, &cb, req_id, false, &encode_failure(err));
            }
            return;
        }
    };
    let args_json = match get_string(&mut env, &args_json) {
        Ok(s) => s,
        Err(err) => {
            if let (Ok(jvm), Ok(cb)) = (env.get_java_vm(), env.new_global_ref(callback)) {
                call_rpc_callback(&jvm, &cb, req_id, false, &encode_failure(err));
            }
            return;
        }
    };
    let Ok(jvm) = env.get_java_vm() else {
        eprintln!("error: nativeInvokeAsync failed to get JavaVM for req_id={req_id}");
        return;
    };
    let Ok(callback_ref) = env.new_global_ref(callback) else {
        eprintln!("error: nativeInvokeAsync failed to pin callback for req_id={req_id}");
        return;
    };
    let state = HostState::shared();
    tauri::async_runtime::spawn(async move {
        let outcome = match parse_args(&args_json) {
            Ok(args) => dispatch_entry_rpc(&state, &method, args).await,
            Err(err) => Err(err),
        };
        match outcome {
            Ok(value) => {
                let raw = serde_json::to_string(&value).unwrap_or_else(|_| "null".to_string());
                call_rpc_callback(&jvm, &callback_ref, req_id, true, &raw);
            }
            Err(err) => {
                call_rpc_callback(&jvm, &callback_ref, req_id, false, &encode_failure(err));
            }
        }
    });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_ride_app_RideHostJni_nativeSubscribeHostEvents(
    env: JNIEnv<'_>,
    _class: JClass<'_>,
    listener: JObject<'_>,
) -> jlong {
    ride_kernel::ensure_rustls_provider();
    let Ok(jvm) = env.get_java_vm() else {
        eprintln!("error: nativeSubscribeHostEvents failed to get JavaVM");
        return 0;
    };
    let Ok(listener_ref) = env.new_global_ref(listener) else {
        eprintln!("error: nativeSubscribeHostEvents failed to pin listener");
        return 0;
    };
    let state = HostState::shared();
    let (stop_tx, stop_rx) = watch::channel(false);
    let sub_id = state.insert_aux_event_stream(stop_tx, Vec::new());
    let state_for_task = state.clone();
    let starter = tauri::async_runtime::spawn(async move {
        let peer = match state_for_task.optional_peer() {
            Some(peer) => peer,
            None => {
                let status = ensure_booted(&state_for_task).await;
                let Ok(peer) = state_for_task.peer() else {
                    let failure = status
                        .error
                        .unwrap_or_else(|| Failure::internal("central peer is not connected"));
                    let err_frame = json!({ "type": "error", "error": failure }).to_string();
                    let _ = call_string_listener(&jvm, &listener_ref, "onEvent", &err_frame);
                    let end = json!({ "type": "stream_end", "reason": "boot_failed" }).to_string();
                    let _ = call_string_listener(&jvm, &listener_ref, "onEvent", &end);
                    state_for_task.remove_aux_event_stream(sub_id);
                    return;
                };
                peer
            }
        };
        if *stop_rx.borrow() {
            return;
        }
        let jvm_arc = Arc::new(jvm);
        let listener_arc = Arc::new(listener_ref);
        let handles = spawn_host_event_stream_with_sink(
            peer,
            Arc::clone(state_for_task.shared_state()),
            move |frame| {
                let raw = serde_json::to_string(&frame).unwrap_or_else(|_| "{}".to_string());
                call_string_listener(&jvm_arc, &listener_arc, "onEvent", &raw)
            },
            stop_rx,
        );
        state_for_task.attach_aux_event_stream_handles(sub_id, handles);
    });
    state.attach_aux_event_stream_handles(sub_id, vec![starter]);
    sub_id as jlong
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_ride_app_RideHostJni_nativeUnsubscribeHostEvents(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    sub_id: jlong,
) {
    if sub_id > 0 {
        HostState::shared().remove_aux_event_stream(sub_id as u64);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_ride_app_RideHostJni_nativeSubscribeCentralLifecycle(
    env: JNIEnv<'_>,
    _class: JClass<'_>,
    listener: JObject<'_>,
) -> bool {
    ride_kernel::ensure_rustls_provider();
    let Ok(jvm) = env.get_java_vm() else {
        eprintln!("error: nativeSubscribeCentralLifecycle failed to get JavaVM");
        return false;
    };
    let Ok(listener_ref) = env.new_global_ref(listener) else {
        eprintln!("error: nativeSubscribeCentralLifecycle failed to pin listener");
        return false;
    };
    let mut rx = HostState::shared().subscribe_central_lifecycle();
    tauri::async_runtime::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(notice) => {
                    let raw = serde_json::to_string(&notice).unwrap_or_else(|_| "{}".to_string());
                    if !call_string_listener(&jvm, &listener_ref, "onCentralLifecycle", &raw) {
                        eprintln!("warning: central lifecycle listener stopped receiving");
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                    eprintln!("warning: central lifecycle listener lagged by {skipped}");
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });
    true
}
