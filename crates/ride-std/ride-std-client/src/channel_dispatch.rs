//! One network `handle(channel, ctx)` fans out to the client's own slices.
//! The client answers its domain calls (`session`, `slash`, `chat`,
//! `agents`, `settings`) off its own state — a replica of the conversation,
//! the catalogs, the settings it last read. Both paths carry the same JSON:
//! request bytes under `frame`, reply under `response`.

use crate::BusError;
use crate::ride::kernel::ride_network_host::Context;

/// The frame shapes and the moves on them are `ride-std-core`'s: every module
/// that speaks a chain reads a request, writes a reply, and treats a refusal
/// the same way, and one copy of those rules is the one that cannot drift.
use ride_std_core::frame::{call, emit_slice as emit_slice_via, refuse};

/// Start the pump before anything that might need it: a slice may be the
/// first thing that runs in this instance.
pub async fn dispatch(channel: &str, ctx: &Context) -> Result<(), String> {
    crate::platform::rt::ensure_pump_started();
    let request = ctx.get_value("frame").unwrap_or_default();
    let outcome = match channel {
        ride_std_core::channels::CLIENT_SESSION => call(request, crate::client::core_session).await,
        ride_std_core::channels::CLIENT_SLASH => call(request, crate::client::core_slash).await,
        ride_std_core::channels::CLIENT_CHAT => call(request, crate::client::core_chat).await,
        ride_std_core::channels::CLIENT_AGENTS => {
            // Zip bytes travel in the chain's `bytes` value, never through a
            // host temp file named by the caller.
            let typed: crate::ride::std::context::AgentsContext =
                serde_json::from_slice(&request).map_err(|err| err.to_string())?;
            let answer = |action, state, output| {
                let reply = crate::ride::std::context::AgentsContext {
                    state,
                    action,
                    output: Some(output),
                };
                serde_json::to_vec(&reply).map_err(|err| err.to_string())
            };
            match typed.action {
                crate::ride::std::context::AgentsAction::ExportBundle(ref export) => {
                    let bytes = crate::client::export_bundle_bytes(&export.agent_id)
                        .await
                        .map_err(|err| err.message)?;
                    ctx.set_value(ride_std_core::frame::BYTES, &bytes);
                    answer(
                        typed.action,
                        typed.state,
                        crate::ride::std::context::AgentsOutput::Exported("in-memory".into()),
                    )
                    .map_err(BusError::internal)
                }
                crate::ride::std::context::AgentsAction::ImportBundle(_) => {
                    let bytes = ctx
                        .get_value(ride_std_core::frame::BYTES)
                        .unwrap_or_default();
                    let summary = crate::client::import_bundle_bytes(bytes)
                        .await
                        .map_err(|err| err.message)?;
                    answer(
                        typed.action,
                        typed.state,
                        crate::ride::std::context::AgentsOutput::Imported(summary),
                    )
                    .map_err(BusError::internal)
                }
                _ => call(request, crate::client::core_agents).await,
            }
        }
        ride_std_core::channels::CLIENT_SETTINGS => {
            let typed: crate::ride::std::context::SettingsContext =
                serde_json::from_slice(&request).map_err(|err| err.to_string())?;
            if let crate::ride::std::context::SettingsAction::UploadMediaBytes(ref upload) =
                typed.action
            {
                let bytes = ctx
                    .get_value(ride_std_core::frame::BYTES)
                    .unwrap_or_default();
                let url = crate::client::upload_media_bytes(upload.scope.clone(), bytes)
                    .await
                    .map_err(|err| err.message)?;
                let reply = crate::ride::std::context::SettingsContext {
                    state: typed.state,
                    action: typed.action,
                    output: Some(crate::ride::std::context::SettingsOutput::UploadedUrl(url)),
                };
                let data = serde_json::to_vec(&reply).map_err(|err| err.to_string())?;
                Ok(data)
            } else {
                call(request, crate::client::core_settings).await
            }
        }
        other => {
            let err = BusError::new("not_found", format!("no slice channel `{other}`"));
            ctx.set_value("error", refuse(&err)?.as_slice());
            return Ok(());
        }
    };
    match outcome {
        Ok(response) => ctx.set_value("response", response.as_slice()),
        // Carry the full BusError (code/status/detail), not just its reason:
        // an auth refusal is a 401, and flattening it to a string loses that.
        Err(err) => ctx.set_value("error", refuse(&err)?.as_slice()),
    }
    Ok(())
}

/// Whether `name` is one of this module's slice channels (as opposed to
/// the network channels `models`/`agents`/`rpc`/... that still route through
/// `network::handle`).
pub fn is_slice(name: &str) -> bool {
    name.starts_with("ride-std::client::")
}

/// Ask one of this client's own slices, over the bus.
///
/// The path an action that re-enters the onion takes — an agent created from a
/// start request, a settings screen that reads the slash catalog. It travels
/// like any other frame, so whatever wraps the slice sees both rings of it: a
/// call made in process opens no chain and reaches no middleware.
pub async fn emit_slice<C>(channel: &str, ctx: C) -> Result<C, BusError>
where
    C: serde::de::DeserializeOwned + serde::Serialize,
{
    let chain = Context::new();
    emit_slice_via(channel, &ctx, &chain).await
}
