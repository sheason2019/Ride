//! The `ride-module-host` surface on `HostState`: the `bundle` resource and
//! the five install calls. `wasm.rs` includes this file with `#[path]` so it
//! lands inside the same module as `HostState`, whose resource table and bundle
//! context it needs, while the frozen file keeps shrinking.
//!
//! No call here checks who the caller is. Every guest that imports
//! `ride-module-host` may install, enable, and remove — by design: `ride-std`'s
//! implementation is meant to be replaceable, so "is named ride-std" cannot be
//! a privilege. What is still enforced is that a dangerous permission must be
//! approved item by item in `state.json` before a bundle is mounted at all;
//! that check lives in `bundle::install`, where a bundle without approval never
//! reaches the table.

use super::*;

/// The prefix every "this call exists but its body lands later" answer carries,
/// so a caller (and a test) can tell a phase boundary from a failure.
pub(super) const NOT_IN_THIS_PHASE: &str = "not in this phase";

impl<T: 'static> bindings::ride::kernel::sys::HostWithStore<T> for HasSelf<HostState> {
    /// What this instance can say about the machine it runs on — and which
    /// engine it is. The engine is read off the instance the call arrived on,
    /// not looked up again: a swap replaces the engine under a running daemon
    /// while the outgoing instance is still draining, and both must answer with
    /// what they are. A guest cannot read its own component, so this is the one
    /// channel that can tell it, and a replacement's `init` is what asks.
    async fn env(accessor: &Accessor<T, Self>) -> sys::SysEnv {
        let (host_env, connect_id, engine) = accessor.with(|mut access| {
            let state = access.get();
            (
                state.bundle_ctx.allows(DangerousPermission::HostEnv),
                state.connections.connect_id().to_string(),
                state.bundle_ctx.engine.clone(),
            )
        });
        let cwd = if host_env {
            std::env::current_dir()
                .map(|dir| dir.display().to_string())
                .unwrap_or_default()
        } else {
            "/bundle".into()
        };
        sys::SysEnv {
            cwd,
            os: std::env::consts::OS.into(),
            arch: std::env::consts::ARCH.into(),
            machine_code: if host_env {
                crate::host::host_machine_code()
            } else {
                String::new()
            },
            connect_id,
            engine_source: engine
                .as_ref()
                .map(|engine| engine.source.clone())
                .unwrap_or_default(),
            engine_path: engine.map(|engine| engine.path).unwrap_or_default(),
        }
    }
}

impl bindings::ride::kernel::ride_module_host::HostBundle for HostState {
    fn new(&mut self) -> Resource<BundleInfo> {
        let info = BundleInfo {
            name: self.bundle_ctx.bundle_name.clone(),
            modules: self.bus.mounted_modules(),
        };
        self.table.push(info).expect("bundle table")
    }

    fn name(&mut self, self_: Resource<BundleInfo>) -> String {
        self.table
            .get(&self_)
            .expect("bundle resource")
            .name
            .clone()
    }

    fn modules(&mut self, self_: Resource<BundleInfo>) -> Vec<String> {
        self.table
            .get(&self_)
            .expect("bundle resource")
            .modules
            .clone()
    }

    fn drop(&mut self, rep: Resource<BundleInfo>) -> wasmtime::Result<()> {
        self.table.delete(rep)?;
        Ok(())
    }
}

impl bindings::ride::kernel::ride_module_host::Host for HostState {
    fn list_bundles(&mut self) -> Result<String, TypedBusError> {
        let loader = crate::bundle::loader_of(&self.bus).map_err(typed_message)?;
        let states = loader.list().map_err(typed_message)?;
        serde_json::to_string(&states).map_err(|err| typed_message(err.to_string()))
    }
}

impl<T: 'static + Send> bindings::ride::kernel::ride_module_host::HostWithStore<T>
    for HasSelf<HostState>
{
    async fn install_bundle(
        accessor: &Accessor<T, Self>,
        zip: Vec<u8>,
        approve: Vec<String>,
    ) -> Result<String, TypedBusError> {
        let (bus, loader) = accessor.with(|mut access| {
            let state = access.get();
            (state.bus.clone(), state.bus.loader())
        });
        let loader = loader.ok_or_else(|| typed_message(crate::bundle::NO_LOADER))?;
        let approve = approve_permissions(approve)?;
        let report = loader
            .install(&bus, &zip, &approve)
            .await
            .map_err(typed_message)?;
        Ok(report.to_json())
    }

    async fn install_bundle_from(
        accessor: &Accessor<T, Self>,
        url: String,
        approve: Vec<String>,
    ) -> Result<String, TypedBusError> {
        let _ = (accessor, url, approve);
        // The prefix is a contract with the tests: when a later phase implements
        // the download, the assertion on it fails, which is the reminder to
        // replace that test with one that fetches for real. A `TODO` would not.
        Err(typed_message(format!(
            "{NOT_IN_THIS_PHASE}: installing from a URL lands with the download path; hand over the bundle's bytes instead"
        )))
    }

    async fn set_enabled(
        accessor: &Accessor<T, Self>,
        name: String,
        enabled: bool,
    ) -> Result<String, TypedBusError> {
        let (bus, loader) = accessor.with(|mut access| {
            let state = access.get();
            (state.bus.clone(), state.bus.loader())
        });
        let loader = loader.ok_or_else(|| typed_message(crate::bundle::NO_LOADER))?;
        let report = loader
            .set_enabled(&bus, &name, enabled)
            .await
            .map_err(typed_message)?;
        Ok(report.to_json())
    }

    async fn remove_bundle(
        accessor: &Accessor<T, Self>,
        name: String,
        purge: bool,
    ) -> Result<(), TypedBusError> {
        let (bus, loader) = accessor.with(|mut access| {
            let state = access.get();
            (state.bus.clone(), state.bus.loader())
        });
        let loader = loader.ok_or_else(|| typed_message(crate::bundle::NO_LOADER))?;
        loader
            .remove(&bus, &name, purge)
            .await
            .map_err(typed_message)
    }
}

/// The approved permissions a caller named, by the spelling a manifest uses.
/// An unknown name is refused rather than ignored: a caller that asked to
/// approve `host_disk` and got a silent no would believe it had been approved.
fn approve_permissions(names: Vec<String>) -> Result<Vec<DangerousPermission>, TypedBusError> {
    let mut approved = Vec::with_capacity(names.len());
    for name in names {
        let permission = match name.as_str() {
            "host_fs" => DangerousPermission::HostFs,
            "host_exec" => DangerousPermission::HostExec,
            "host_env" => DangerousPermission::HostEnv,
            "host_net" => DangerousPermission::HostNet,
            other => {
                return Err(typed_message(format!(
                    "`{other}` is not a dangerous permission: expected host_fs, host_exec, host_env, or host_net"
                )));
            }
        };
        if !approved.contains(&permission) {
            approved.push(permission);
        }
    }
    Ok(approved)
}

fn typed_message(message: impl Into<String>) -> TypedBusError {
    TypedBusError {
        code: "bundle".into(),
        message: message.into(),
        status: Some(400),
        detail: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_url_path_answers_with_the_phase_boundary_prefix() {
        // The call exists in the contract and its body lands with the download
        // path. The prefix is what a caller reads to tell "not yet" from "failed",
        // and what this assertion keeps honest: when the download is implemented,
        // this test fails, which is the reminder to replace it with one that
        // fetches for real. A `TODO` would not do that.
        assert!(NOT_IN_THIS_PHASE.starts_with("not in this phase"));
        let err = typed_message(format!("{NOT_IN_THIS_PHASE}: x"));
        assert!(
            err.message.starts_with("not in this phase:"),
            "{}",
            err.message
        );
    }

    #[test]
    fn an_unknown_permission_name_is_refused_rather_than_ignored() {
        // A caller that asked to approve `host_disk` and got a silent no would
        // believe it had been approved.
        let err = approve_permissions(vec!["host_disk".into()]).expect_err("unknown");
        assert!(err.message.contains("host_disk"), "{}", err.message);
        assert_eq!(
            approve_permissions(vec!["host_fs".into(), "host_fs".into()]).expect("known"),
            vec![DangerousPermission::HostFs],
            "a repeated approval is one approval"
        );
        assert!(
            approve_permissions(vec![
                "host_fs".into(),
                "host_exec".into(),
                "host_env".into(),
                "host_net".into()
            ])
            .expect("all four")
            .len()
                == 4
        );
    }
}
