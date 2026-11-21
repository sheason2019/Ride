//! The host's answer on the `sys` interface. `wasm.rs` includes this file as
//! `mod sys_env` (`sys` is taken by the bindgen module of that name) so it
//! lands inside the same module as `HostState`, whose bundle context and
//! connection hub it reads, while the frozen file keeps shrinking.

use super::*;

impl<T: 'static> bindings::ride::kernel::sys::HostWithStore<T> for HasSelf<HostState> {
    /// What this instance can say about the machine it runs on. Everything
    /// here is either the process's own answer (cwd, os, arch) or the
    /// connection the call arrived on; which engine this instance is has
    /// moved to the kernel's `/api/version`, the one door that answers it.
    async fn env(accessor: &Accessor<T, Self>) -> sys::SysEnv {
        let (host_env, connect_id) = accessor.with(|mut access| {
            let state = access.get();
            (
                state.bundle_ctx.allows(DangerousPermission::HostEnv),
                state.connections.connect_id().to_string(),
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
        }
    }
}
