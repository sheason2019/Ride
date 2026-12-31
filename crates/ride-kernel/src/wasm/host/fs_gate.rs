//! Dynamic runtime permission gate for `wasi:filesystem` `/host` preopens.
//!
//! Modules that declare `kernel/host/fs` always receive `/` preopened as
//! `/host` at instantiation time, while every operation on `/host` (and any
//! descendant descriptor opened through it) is checked dynamically against live
//! `kernel/host/fs` grants without ever restarting or swapping the module.

use std::iter;

use wasmtime::AsContextMut;
use wasmtime::component::{
    Access, Accessor, FutureReader, HasSelf, Linker, Resource, StreamProducer, StreamReader,
};
use wasmtime_wasi::filesystem::{Descriptor, WasiFilesystem, WasiFilesystemView};
use wasmtime_wasi::p3::bindings::filesystem::preopens;
use wasmtime_wasi::p3::bindings::filesystem::types::{
    self, Advice, DescriptorFlags, DescriptorStat, DescriptorType, DirectoryEntry, ErrorCode,
    Filesize, MetadataHashValue, NewTimestamp, OpenFlags, PathFlags,
};
use wasmtime_wasi::p3::filesystem::{FilesystemError, FilesystemResult};

use super::HostState;
use crate::foundation::VIRTUAL_HOST_FS;

pub(super) fn add_to_linker(linker: &mut Linker<HostState>) -> wasmtime::Result<()> {
    types::add_to_linker::<_, HasSelf<HostState>>(linker, |state| state)?;
    preopens::add_to_linker::<_, HasSelf<HostState>>(linker, |state| state)?;
    Ok(())
}

fn is_host_guest_path(path: &str) -> bool {
    path == "/host" || path.starts_with("/host/")
}

fn get_wasi_fs(
    state: &mut HostState,
) -> <WasiFilesystem as wasmtime::component::HasData>::Data<'_> {
    state.filesystem()
}

fn fs_accessor(
    store: &Accessor<HostState, HasSelf<HostState>>,
) -> Accessor<HostState, WasiFilesystem> {
    store.with_getter::<WasiFilesystem>(get_wasi_fs)
}

fn fs_access<'a>(
    store: &'a mut Access<'_, HostState, HasSelf<HostState>>,
) -> Access<'a, HostState, WasiFilesystem> {
    Access::<HostState, WasiFilesystem>::new(store.as_context_mut(), get_wasi_fs)
}

fn has_active_once_fs(state: &HostState) -> bool {
    state.active_traces.len() == 1
        && state
            .active_traces
            .keys()
            .all(|trace_id| state.once_fs_traces.contains(trace_id))
}

fn pin_active_traces_for_once_fs(state: &mut HostState) {
    if state.active_traces.len() == 1
        && let Some(&trace_id) = state.active_traces.keys().next()
    {
        state.once_fs_traces.insert(trace_id);
    }
}

const ONCE_FD_TTL: std::time::Duration = std::time::Duration::from_secs(30);

fn prune_once_allowed_fds(state: &mut HostState) {
    let now = std::time::Instant::now();
    state.once_allowed_fds.retain(|_, (tid, exp)| {
        *exp > now && tid.is_none_or(|id| state.active_traces.contains_key(&id))
    });
}

fn check_host_fs_sync(state: &mut HostState, fd_rep: Option<u32>) -> bool {
    let caller = state.caller_key();
    if state
        .bus
        .authorize_virtual_persisted(&caller, VIRTUAL_HOST_FS)
    {
        return true;
    }
    if state
        .bus
        .is_virtual_explicitly_denied(&caller, VIRTUAL_HOST_FS)
    {
        return false;
    }
    prune_once_allowed_fds(state);
    if fd_rep.is_some_and(|rep| state.once_allowed_fds.contains_key(&rep)) {
        return true;
    }
    if has_active_once_fs(state) {
        return true;
    }
    if state.bus.take_once_permit(caller.as_str(), VIRTUAL_HOST_FS) {
        pin_active_traces_for_once_fs(state);
        return true;
    }
    false
}

async fn authorize_host_fs(
    store: &Accessor<HostState, HasSelf<HostState>>,
    fd_rep: Option<u32>,
    detail: Option<String>,
) -> FilesystemResult<()> {
    let pending = store.with(|mut s| {
        let state = s.data_mut();
        if check_host_fs_sync(state, fd_rep) {
            return None;
        }
        let caller = state.caller_key();
        let chain = state.resolve_call_chain(None, &caller);
        Some((state.bus.clone(), caller, chain))
    });
    let Some((bus, caller, chain)) = pending else {
        return Ok(());
    };
    if bus
        .authorize_virtual(&caller, VIRTUAL_HOST_FS, detail, &chain)
        .await
        .is_err()
    {
        return Err(ErrorCode::NotPermitted.into());
    }
    Ok(())
}

async fn guard_fd(
    store: &Accessor<HostState, HasSelf<HostState>>,
    fd: &Resource<Descriptor>,
    detail: Option<String>,
) -> FilesystemResult<bool> {
    let is_host = store.with(|mut s| s.data_mut().host_fds.contains(&fd.rep()));
    if is_host {
        let fd_rep = if detail.is_none() {
            Some(fd.rep())
        } else {
            None
        };
        authorize_host_fs(store, fd_rep, detail).await?;
    }
    Ok(is_host)
}

async fn guard_two_fds(
    store: &Accessor<HostState, HasSelf<HostState>>,
    a: &Resource<Descriptor>,
    b: &Resource<Descriptor>,
    detail: Option<String>,
) -> FilesystemResult<()> {
    let is_host = store.with(|mut s| {
        let fds = &s.data_mut().host_fds;
        fds.contains(&a.rep()) || fds.contains(&b.rep())
    });
    if is_host {
        authorize_host_fs(store, None, detail).await?;
    }
    Ok(())
}

impl preopens::Host for HostState {
    fn get_directories(&mut self) -> wasmtime::Result<Vec<(Resource<Descriptor>, String)>> {
        let dirs = preopens::Host::get_directories(&mut self.filesystem())?;
        for (fd, guest_path) in &dirs {
            if is_host_guest_path(guest_path) {
                self.host_fds.insert(fd.rep());
            }
        }
        Ok(dirs)
    }
}

impl types::Host for HostState {
    fn convert_error_code(&mut self, error: FilesystemError) -> wasmtime::Result<ErrorCode> {
        error.downcast()
    }
}

impl types::HostDescriptor for HostState {
    fn drop(&mut self, fd: Resource<Descriptor>) -> wasmtime::Result<()> {
        let rep = fd.rep();
        self.host_fds.remove(&rep);
        self.once_allowed_fds.remove(&rep);
        types::HostDescriptor::drop(&mut self.filesystem(), fd)
    }
}

type StreamStatusFuture = FutureReader<Result<(), ErrorCode>>;

fn deny_read_stream_if_unauthorized<T>(
    store: &mut Access<'_, HostState, HasSelf<HostState>>,
    fd: &Resource<Descriptor>,
) -> wasmtime::Result<Option<(StreamReader<T>, StreamStatusFuture)>>
where
    iter::Empty<T>: StreamProducer<HostState, Item = T>,
    T: wasmtime::component::Lift + wasmtime::component::Lower + 'static,
{
    let rep = fd.rep();
    let is_host = store.data_mut().host_fds.contains(&rep);
    if !is_host || check_host_fs_sync(store.data_mut(), Some(rep)) {
        return Ok(None);
    }
    let mut ctx = store.as_context_mut();
    Ok(Some((
        StreamReader::new(&mut ctx, iter::empty())?,
        FutureReader::new(&mut ctx, async {
            wasmtime::error::Ok(Err(ErrorCode::NotPermitted))
        })?,
    )))
}

fn deny_write_stream_if_unauthorized(
    store: &mut Access<'_, HostState, HasSelf<HostState>>,
    fd: &Resource<Descriptor>,
    data: &mut StreamReader<u8>,
) -> wasmtime::Result<Option<StreamStatusFuture>> {
    let rep = fd.rep();
    let is_host = store.data_mut().host_fds.contains(&rep);
    if !is_host || check_host_fs_sync(store.data_mut(), Some(rep)) {
        return Ok(None);
    }
    let mut ctx = store.as_context_mut();
    data.close(&mut ctx)?;
    Ok(Some(FutureReader::new(&mut ctx, async {
        wasmtime::error::Ok(Err(ErrorCode::NotPermitted))
    })?))
}

impl types::HostDescriptorWithStore<HostState> for HasSelf<HostState> {
    fn read_via_stream(
        mut store: Access<HostState, Self>,
        fd: Resource<Descriptor>,
        offset: Filesize,
    ) -> wasmtime::Result<(StreamReader<u8>, FutureReader<Result<(), ErrorCode>>)> {
        if let Some(denied) = deny_read_stream_if_unauthorized(&mut store, &fd)? {
            return Ok(denied);
        }
        <WasiFilesystem as types::HostDescriptorWithStore<HostState>>::read_via_stream(
            fs_access(&mut store),
            fd,
            offset,
        )
    }

    fn write_via_stream(
        mut store: Access<'_, HostState, Self>,
        fd: Resource<Descriptor>,
        mut data: StreamReader<u8>,
        offset: Filesize,
    ) -> wasmtime::Result<FutureReader<Result<(), ErrorCode>>> {
        if let Some(denied) = deny_write_stream_if_unauthorized(&mut store, &fd, &mut data)? {
            return Ok(denied);
        }
        <WasiFilesystem as types::HostDescriptorWithStore<HostState>>::write_via_stream(
            fs_access(&mut store),
            fd,
            data,
            offset,
        )
    }

    fn append_via_stream(
        mut store: Access<'_, HostState, Self>,
        fd: Resource<Descriptor>,
        mut data: StreamReader<u8>,
    ) -> wasmtime::Result<FutureReader<Result<(), ErrorCode>>> {
        if let Some(denied) = deny_write_stream_if_unauthorized(&mut store, &fd, &mut data)? {
            return Ok(denied);
        }
        <WasiFilesystem as types::HostDescriptorWithStore<HostState>>::append_via_stream(
            fs_access(&mut store),
            fd,
            data,
        )
    }

    async fn advise(
        store: &Accessor<HostState, Self>,
        fd: Resource<Descriptor>,
        offset: Filesize,
        length: Filesize,
        advice: Advice,
    ) -> FilesystemResult<()> {
        guard_fd(store, &fd, None).await?;
        let acc = fs_accessor(store);
        <WasiFilesystem as types::HostDescriptorWithStore<HostState>>::advise(
            &acc, fd, offset, length, advice,
        )
        .await
    }

    async fn sync_data(
        store: &Accessor<HostState, Self>,
        fd: Resource<Descriptor>,
    ) -> FilesystemResult<()> {
        guard_fd(store, &fd, None).await?;
        let acc = fs_accessor(store);
        <WasiFilesystem as types::HostDescriptorWithStore<HostState>>::sync_data(&acc, fd).await
    }

    async fn get_flags(
        store: &Accessor<HostState, Self>,
        fd: Resource<Descriptor>,
    ) -> FilesystemResult<DescriptorFlags> {
        guard_fd(store, &fd, None).await?;
        let acc = fs_accessor(store);
        <WasiFilesystem as types::HostDescriptorWithStore<HostState>>::get_flags(&acc, fd).await
    }

    async fn get_type(
        store: &Accessor<HostState, Self>,
        fd: Resource<Descriptor>,
    ) -> FilesystemResult<DescriptorType> {
        guard_fd(store, &fd, None).await?;
        let acc = fs_accessor(store);
        <WasiFilesystem as types::HostDescriptorWithStore<HostState>>::get_type(&acc, fd).await
    }

    async fn set_size(
        store: &Accessor<HostState, Self>,
        fd: Resource<Descriptor>,
        size: Filesize,
    ) -> FilesystemResult<()> {
        guard_fd(store, &fd, None).await?;
        let acc = fs_accessor(store);
        <WasiFilesystem as types::HostDescriptorWithStore<HostState>>::set_size(&acc, fd, size)
            .await
    }

    async fn set_times(
        store: &Accessor<HostState, Self>,
        fd: Resource<Descriptor>,
        data_access_timestamp: NewTimestamp,
        data_modification_timestamp: NewTimestamp,
    ) -> FilesystemResult<()> {
        guard_fd(store, &fd, None).await?;
        let acc = fs_accessor(store);
        <WasiFilesystem as types::HostDescriptorWithStore<HostState>>::set_times(
            &acc,
            fd,
            data_access_timestamp,
            data_modification_timestamp,
        )
        .await
    }

    fn read_directory(
        mut store: Access<'_, HostState, Self>,
        fd: Resource<Descriptor>,
    ) -> wasmtime::Result<(
        StreamReader<DirectoryEntry>,
        FutureReader<Result<(), ErrorCode>>,
    )> {
        if let Some(denied) = deny_read_stream_if_unauthorized(&mut store, &fd)? {
            return Ok(denied);
        }
        <WasiFilesystem as types::HostDescriptorWithStore<HostState>>::read_directory(
            fs_access(&mut store),
            fd,
        )
    }

    async fn sync(
        store: &Accessor<HostState, Self>,
        fd: Resource<Descriptor>,
    ) -> FilesystemResult<()> {
        guard_fd(store, &fd, None).await?;
        let acc = fs_accessor(store);
        <WasiFilesystem as types::HostDescriptorWithStore<HostState>>::sync(&acc, fd).await
    }

    async fn create_directory_at(
        store: &Accessor<HostState, Self>,
        fd: Resource<Descriptor>,
        path: String,
    ) -> FilesystemResult<()> {
        guard_fd(store, &fd, Some(format!("mkdir {path}"))).await?;
        let acc = fs_accessor(store);
        <WasiFilesystem as types::HostDescriptorWithStore<HostState>>::create_directory_at(
            &acc, fd, path,
        )
        .await
    }

    async fn stat(
        store: &Accessor<HostState, Self>,
        fd: Resource<Descriptor>,
    ) -> FilesystemResult<DescriptorStat> {
        guard_fd(store, &fd, None).await?;
        let acc = fs_accessor(store);
        <WasiFilesystem as types::HostDescriptorWithStore<HostState>>::stat(&acc, fd).await
    }

    async fn stat_at(
        store: &Accessor<HostState, Self>,
        fd: Resource<Descriptor>,
        path_flags: PathFlags,
        path: String,
    ) -> FilesystemResult<DescriptorStat> {
        guard_fd(store, &fd, Some(format!("stat {path}"))).await?;
        let acc = fs_accessor(store);
        <WasiFilesystem as types::HostDescriptorWithStore<HostState>>::stat_at(
            &acc, fd, path_flags, path,
        )
        .await
    }

    async fn set_times_at(
        store: &Accessor<HostState, Self>,
        fd: Resource<Descriptor>,
        path_flags: PathFlags,
        path: String,
        data_access_timestamp: NewTimestamp,
        data_modification_timestamp: NewTimestamp,
    ) -> FilesystemResult<()> {
        guard_fd(store, &fd, Some(format!("set_times {path}"))).await?;
        let acc = fs_accessor(store);
        <WasiFilesystem as types::HostDescriptorWithStore<HostState>>::set_times_at(
            &acc,
            fd,
            path_flags,
            path,
            data_access_timestamp,
            data_modification_timestamp,
        )
        .await
    }

    async fn link_at(
        store: &Accessor<HostState, Self>,
        fd: Resource<Descriptor>,
        old_path_flags: PathFlags,
        old_path: String,
        new_fd: Resource<Descriptor>,
        new_path: String,
    ) -> FilesystemResult<()> {
        guard_two_fds(
            store,
            &fd,
            &new_fd,
            Some(format!("link {old_path} -> {new_path}")),
        )
        .await?;
        let acc = fs_accessor(store);
        <WasiFilesystem as types::HostDescriptorWithStore<HostState>>::link_at(
            &acc,
            fd,
            old_path_flags,
            old_path,
            new_fd,
            new_path,
        )
        .await
    }

    async fn open_at(
        store: &Accessor<HostState, Self>,
        fd: Resource<Descriptor>,
        path_flags: PathFlags,
        path: String,
        open_flags: OpenFlags,
        flags: DescriptorFlags,
    ) -> FilesystemResult<Resource<Descriptor>> {
        let is_host = guard_fd(store, &fd, Some(format!("open {path}"))).await?;
        let acc = fs_accessor(store);
        let child = <WasiFilesystem as types::HostDescriptorWithStore<HostState>>::open_at(
            &acc, fd, path_flags, path, open_flags, flags,
        )
        .await?;
        if is_host {
            store.with(|mut s| {
                let state = s.data_mut();
                let rep = child.rep();
                state.host_fds.insert(rep);
                let caller = state.caller_key();
                if !state
                    .bus
                    .authorize_virtual_persisted(&caller, VIRTUAL_HOST_FS)
                {
                    let sole_trace = (state.active_traces.len() == 1)
                        .then(|| state.active_traces.keys().next().copied())
                        .flatten();
                    state
                        .once_allowed_fds
                        .insert(rep, (sole_trace, std::time::Instant::now() + ONCE_FD_TTL));
                }
            });
        }
        Ok(child)
    }

    async fn readlink_at(
        store: &Accessor<HostState, Self>,
        fd: Resource<Descriptor>,
        path: String,
    ) -> FilesystemResult<String> {
        guard_fd(store, &fd, Some(format!("readlink {path}"))).await?;
        let acc = fs_accessor(store);
        <WasiFilesystem as types::HostDescriptorWithStore<HostState>>::readlink_at(&acc, fd, path)
            .await
    }

    async fn remove_directory_at(
        store: &Accessor<HostState, Self>,
        fd: Resource<Descriptor>,
        path: String,
    ) -> FilesystemResult<()> {
        guard_fd(store, &fd, Some(format!("rmdir {path}"))).await?;
        let acc = fs_accessor(store);
        <WasiFilesystem as types::HostDescriptorWithStore<HostState>>::remove_directory_at(
            &acc, fd, path,
        )
        .await
    }

    async fn rename_at(
        store: &Accessor<HostState, Self>,
        fd: Resource<Descriptor>,
        old_path: String,
        new_fd: Resource<Descriptor>,
        new_path: String,
    ) -> FilesystemResult<()> {
        guard_two_fds(
            store,
            &fd,
            &new_fd,
            Some(format!("rename {old_path} -> {new_path}")),
        )
        .await?;
        let acc = fs_accessor(store);
        <WasiFilesystem as types::HostDescriptorWithStore<HostState>>::rename_at(
            &acc, fd, old_path, new_fd, new_path,
        )
        .await
    }

    async fn symlink_at(
        store: &Accessor<HostState, Self>,
        fd: Resource<Descriptor>,
        old_path: String,
        new_path: String,
    ) -> FilesystemResult<()> {
        guard_fd(store, &fd, Some(format!("symlink {new_path}"))).await?;
        let acc = fs_accessor(store);
        <WasiFilesystem as types::HostDescriptorWithStore<HostState>>::symlink_at(
            &acc, fd, old_path, new_path,
        )
        .await
    }

    async fn unlink_file_at(
        store: &Accessor<HostState, Self>,
        fd: Resource<Descriptor>,
        path: String,
    ) -> FilesystemResult<()> {
        guard_fd(store, &fd, Some(format!("unlink {path}"))).await?;
        let acc = fs_accessor(store);
        <WasiFilesystem as types::HostDescriptorWithStore<HostState>>::unlink_file_at(
            &acc, fd, path,
        )
        .await
    }

    async fn is_same_object(
        store: &Accessor<HostState, Self>,
        fd: Resource<Descriptor>,
        other: Resource<Descriptor>,
    ) -> wasmtime::Result<bool> {
        let is_host = store.with(|mut s| {
            let fds = &s.data_mut().host_fds;
            fds.contains(&fd.rep()) || fds.contains(&other.rep())
        });
        if is_host && authorize_host_fs(store, None, None).await.is_err() {
            return Ok(false);
        }
        let acc = fs_accessor(store);
        <WasiFilesystem as types::HostDescriptorWithStore<HostState>>::is_same_object(
            &acc, fd, other,
        )
        .await
    }

    async fn metadata_hash(
        store: &Accessor<HostState, Self>,
        fd: Resource<Descriptor>,
    ) -> FilesystemResult<MetadataHashValue> {
        guard_fd(store, &fd, None).await?;
        let acc = fs_accessor(store);
        <WasiFilesystem as types::HostDescriptorWithStore<HostState>>::metadata_hash(&acc, fd).await
    }

    async fn metadata_hash_at(
        store: &Accessor<HostState, Self>,
        fd: Resource<Descriptor>,
        path_flags: PathFlags,
        path: String,
    ) -> FilesystemResult<MetadataHashValue> {
        guard_fd(store, &fd, Some(format!("metadata {path}"))).await?;
        let acc = fs_accessor(store);
        <WasiFilesystem as types::HostDescriptorWithStore<HostState>>::metadata_hash_at(
            &acc, fd, path_flags, path,
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize};

    use wasmtime::component::Resource;
    use wasmtime::{Config, Engine, Store};

    use super::*;
    use crate::permissions::{PermissionDecision, PermissionGrants, RuntimeApprovalDecision};
    use crate::wasm::host::{ActorChannels, ModuleTelemetry};
    use crate::wasm::tests::{mount_stub_manifest, virtual_manifest};
    use crate::wasm::{ModuleContext, ModuleKey, Orchestrator};

    fn test_store_for_fs(
        module_id: &str,
        sandbox_dir: &std::path::Path,
        grants: PermissionGrants,
    ) -> (
        Orchestrator,
        Store<HostState>,
        Resource<Descriptor>,
        Resource<Descriptor>,
    ) {
        let orch = Orchestrator::default();
        let manifest = virtual_manifest(module_id, &[VIRTUAL_HOST_FS]);
        mount_stub_manifest(&orch, manifest.clone(), grants.clone());
        let bus = orch.bus();
        let module_ctx = ModuleContext::new(module_id, sandbox_dir.to_path_buf(), grants);
        let channels = Arc::new(ActorChannels {
            staged_subs: std::sync::Mutex::new(std::collections::HashMap::new()),
            active_subs: Arc::new(std::sync::RwLock::new(std::collections::HashMap::new())),
            ready_done: Arc::new(AtomicBool::new(true)),
            startup_tx: std::sync::Mutex::new(None),
            teardown_flag: Arc::new(AtomicBool::new(false)),
            teardown_notify: Arc::new(tokio::sync::Notify::new()),
            active_deliveries: Arc::new(AtomicUsize::new(0)),
            retired: Arc::new(tokio::sync::Notify::new()),
            draining: Arc::new(AtomicBool::new(false)),
            telemetry: Arc::new(ModuleTelemetry::new()),
        });
        let host_state = HostState::new(bus, module_ctx, manifest, Vec::new(), channels);
        let mut config = Config::new();
        config.wasm_component_model_async(true);
        let engine = Engine::new(&config).expect("async component engine");
        let mut store = Store::new(&engine, host_state);
        let dirs = preopens::Host::get_directories(store.data_mut()).expect("preopens");
        let module_fd = dirs
            .iter()
            .find(|(_, p)| p == "/module")
            .map(|(fd, _)| Resource::new_own(fd.rep()))
            .expect("/module preopen");
        let host_fd = dirs
            .iter()
            .find(|(_, p)| p == "/host")
            .map(|(fd, _)| Resource::new_own(fd.rep()))
            .expect("/host preopen");
        (orch, store, module_fd, host_fd)
    }

    fn grants_with(decision: PermissionDecision) -> PermissionGrants {
        let mut grants = PermissionGrants::new();
        grants.insert(VIRTUAL_HOST_FS.to_string(), decision);
        grants
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn host_fs_gate_enforces_sandbox_live_grant_and_instant_revoke_without_restart() {
        let tmp = tempfile::tempdir().unwrap();
        let sandbox = tmp.path().join("sandbox");
        let host_file = tmp.path().join("host-secret.txt");
        std::fs::write(&host_file, b"hello-host").unwrap();
        let rel_host_path = host_file
            .to_str()
            .unwrap()
            .trim_start_matches('/')
            .to_string();

        let (orch, mut store, module_fd, host_fd) = test_store_for_fs(
            "local/fs-gate-live",
            &sandbox,
            grants_with(PermissionDecision::Deny),
        );
        let module_rep = module_fd.rep();
        let host_rep = host_fd.rep();
        let bus = orch.bus();
        let key = ModuleKey::new("local/fs-gate-live");

        // 1. Denied `/host` fails with NotPermitted while `/module` remains writable.
        let rel_for_step1 = rel_host_path.clone();
        store
            .run_concurrent(async move |acc| {
                let mod_child =
                    <HasSelf<HostState> as types::HostDescriptorWithStore<HostState>>::open_at(
                        acc,
                        Resource::new_borrow(module_rep),
                        PathFlags::empty(),
                        "sandbox.txt".to_string(),
                        OpenFlags::CREATE,
                        DescriptorFlags::READ | DescriptorFlags::WRITE,
                    )
                    .await
                    .expect("/module sandbox stays writable");
                acc.with(|mut s| types::HostDescriptor::drop(s.data_mut(), mod_child))
                    .unwrap();

                let err =
                    <HasSelf<HostState> as types::HostDescriptorWithStore<HostState>>::open_at(
                        acc,
                        Resource::new_borrow(host_rep),
                        PathFlags::empty(),
                        rel_for_step1,
                        OpenFlags::empty(),
                        DescriptorFlags::READ,
                    )
                    .await
                    .expect_err("denied /host open must fail");
                assert!(matches!(err.downcast().unwrap(), ErrorCode::NotPermitted));
            })
            .await
            .unwrap();

        // 2. Grant `kernel/host/fs` dynamically in place (no restart) -> open + stat + read succeed.
        bus.replace_module_grants(&key, grants_with(PermissionDecision::Allow));
        let rel_for_step2 = rel_host_path.clone();
        let opened_rep = store
            .run_concurrent(async move |acc| {
                let child =
                    <HasSelf<HostState> as types::HostDescriptorWithStore<HostState>>::open_at(
                        acc,
                        Resource::new_borrow(host_rep),
                        PathFlags::empty(),
                        rel_for_step2,
                        OpenFlags::empty(),
                        DescriptorFlags::READ,
                    )
                    .await
                    .expect("live Allow permits /host open without restart");
                let rep = child.rep();
                let stat = <HasSelf<HostState> as types::HostDescriptorWithStore<HostState>>::stat(
                    acc,
                    Resource::new_borrow(rep),
                )
                .await
                .expect("stat succeeds while allowed");
                assert_eq!(stat.size, 10);
                let denied = acc.with(|mut s| {
                    deny_read_stream_if_unauthorized::<u8>(&mut s, &Resource::new_borrow(rep))
                        .unwrap()
                });
                assert!(denied.is_none(), "read_via_stream allowed while granted");
                rep
            })
            .await
            .unwrap();

        // 3. Revoke `kernel/host/fs` dynamically -> even the already-opened `/host` fd is blocked immediately.
        bus.replace_module_grants(&key, grants_with(PermissionDecision::Deny));
        store
            .run_concurrent(async move |acc| {
                let err = <HasSelf<HostState> as types::HostDescriptorWithStore<HostState>>::stat(
                    acc,
                    Resource::new_borrow(opened_rep),
                )
                .await
                .expect_err("live Deny blocks already-opened /host fd");
                assert!(matches!(err.downcast().unwrap(), ErrorCode::NotPermitted));
                let denied = acc.with(|mut s| {
                    deny_read_stream_if_unauthorized::<u8>(
                        &mut s,
                        &Resource::new_borrow(opened_rep),
                    )
                    .unwrap()
                });
                assert!(
                    denied.is_some(),
                    "read_via_stream must deny already-opened /host fd after live revoke"
                );
                acc.with(|mut s| {
                    types::HostDescriptor::drop(s.data_mut(), Resource::new_own(opened_rep))
                })
                .unwrap();
            })
            .await
            .unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn allow_once_supports_empty_active_traces_and_never_leaks_across_concurrent_traces() {
        let tmp = tempfile::tempdir().unwrap();
        let sandbox = tmp.path().join("sandbox");
        let host_file = tmp.path().join("once-file.txt");
        std::fs::write(&host_file, b"once-data").unwrap();
        let rel_host_path = host_file
            .to_str()
            .unwrap()
            .trim_start_matches('/')
            .to_string();

        let (orch, mut store, _module_fd, host_fd) =
            test_store_for_fs("local/fs-gate-once", &sandbox, PermissionGrants::default());
        let host_rep = host_fd.rep();
        let bus = orch.bus();
        let broker = bus.approval_broker();
        let key = ModuleKey::new("local/fs-gate-once");

        // Approve the single runtime prompt with `AllowOnce` while `active_traces` is empty.
        let broker_task = {
            let broker = Arc::clone(&broker);
            tokio::spawn(async move {
                loop {
                    if let Some(req) = broker.list_pending().into_iter().next() {
                        assert!(
                            broker.resolve(&req.request_id, RuntimeApprovalDecision::AllowOnce)
                        );
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
            })
        };

        let child_rep = store
            .run_concurrent(async move |acc| {
                let child =
                    <HasSelf<HostState> as types::HostDescriptorWithStore<HostState>>::open_at(
                        acc,
                        Resource::new_borrow(host_rep),
                        PathFlags::empty(),
                        rel_host_path,
                        OpenFlags::empty(),
                        DescriptorFlags::READ,
                    )
                    .await
                    .expect("AllowOnce permits open_at even when active_traces is empty");
                let rep = child.rep();
                // Follow-up stat & read_via_stream on the opened fd MUST succeed without re-prompting.
                let stat = <HasSelf<HostState> as types::HostDescriptorWithStore<HostState>>::stat(
                    acc,
                    Resource::new_borrow(rep),
                )
                .await
                .expect("stat on once-opened fd succeeds with empty active_traces");
                assert_eq!(stat.size, 9);
                let denied = acc.with(|mut s| {
                    deny_read_stream_if_unauthorized::<u8>(&mut s, &Resource::new_borrow(rep))
                        .unwrap()
                });
                assert!(
                    denied.is_none(),
                    "read_via_stream on once-opened fd succeeds with empty active_traces"
                );
                // Synchronous check on the `/host` preopen fd itself must NOT stay allowed.
                let preopen_ok = acc.with(|mut s| check_host_fs_sync(s.data_mut(), Some(host_rep)));
                assert!(
                    !preopen_ok,
                    "AllowOnce must not leak to the /host preopen fd"
                );
                rep
            })
            .await
            .unwrap();
        broker_task.await.unwrap();

        // Explicit live revoke must immediately block even the `once_allowed_fds` descriptor.
        bus.replace_module_grants(&key, grants_with(PermissionDecision::Deny));
        assert!(
            !check_host_fs_sync(store.data_mut(), Some(child_rep)),
            "explicit Deny overrides once_allowed_fds immediately"
        );
        types::HostDescriptor::drop(store.data_mut(), Resource::new_own(child_rep)).unwrap();

        // Concurrent active_traces must never be pinned into `once_fs_traces`.
        bus.replace_module_grants(&key, PermissionGrants::default());
        store.data_mut().active_traces.insert(1, vec![key.clone()]);
        store.data_mut().active_traces.insert(2, vec![key.clone()]);
        bus.grant_once_permit(key.as_str(), VIRTUAL_HOST_FS);
        assert!(check_host_fs_sync(store.data_mut(), None));
        assert!(
            store.data().once_fs_traces.is_empty(),
            "concurrent active_traces must not be pinned into once_fs_traces"
        );
        // Removing trace 2 must NOT leave trace 1 with an inherited AllowOnce grant.
        store.data_mut().active_traces.remove(&2);
        assert!(
            !check_host_fs_sync(store.data_mut(), None),
            "remaining concurrent trace must not inherit AllowOnce"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn interactive_allow_once_scopes_to_opened_fd_and_expires_when_trace_ends() {
        let tmp = tempfile::tempdir().unwrap();
        let sandbox = tmp.path().join("sandbox");
        let file_a = tmp.path().join("a.txt");
        let file_b = tmp.path().join("b.txt");
        std::fs::write(&file_a, b"alpha").unwrap();
        std::fs::write(&file_b, b"bravo").unwrap();
        let rel_a = file_a.to_str().unwrap().trim_start_matches('/').to_string();
        let rel_b = file_b.to_str().unwrap().trim_start_matches('/').to_string();

        let (orch, mut store, _module_fd, host_fd) =
            test_store_for_fs("local/fs-gate-scope", &sandbox, PermissionGrants::default());
        let host_rep = host_fd.rep();
        let bus = orch.bus();
        let broker = bus.approval_broker();
        let key = ModuleKey::new("local/fs-gate-scope");
        store.data_mut().active_traces.insert(42, vec![key.clone()]);

        // First prompt (`open a.txt`) receives AllowOnce; sibling `open b.txt` must prompt again (DenyOnce).
        let broker_task = {
            let broker = Arc::clone(&broker);
            tokio::spawn(async move {
                let mut seen = 0usize;
                loop {
                    if let Some(req) = broker.list_pending().into_iter().next() {
                        seen += 1;
                        if seen == 1 {
                            assert!(req.detail.as_deref().unwrap_or("").contains("a.txt"));
                            assert!(
                                broker.resolve(&req.request_id, RuntimeApprovalDecision::AllowOnce)
                            );
                        } else {
                            assert!(req.detail.as_deref().unwrap_or("").contains("b.txt"));
                            assert!(
                                broker.resolve(&req.request_id, RuntimeApprovalDecision::DenyOnce)
                            );
                            break;
                        }
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
            })
        };

        let child_rep = store
            .run_concurrent(async move |acc| {
                let child =
                    <HasSelf<HostState> as types::HostDescriptorWithStore<HostState>>::open_at(
                        acc,
                        Resource::new_borrow(host_rep),
                        PathFlags::empty(),
                        rel_a,
                        OpenFlags::empty(),
                        DescriptorFlags::READ,
                    )
                    .await
                    .expect("AllowOnce permits opening a.txt");
                let rep = child.rep();
                // Real read_via_stream trait method succeeds on the opened fd within the same trace.
                let (_stream, _status) = acc
                    .with(|s| {
                        <HasSelf<HostState> as types::HostDescriptorWithStore<HostState>>::read_via_stream(
                            s,
                            Resource::new_borrow(rep),
                            0,
                        )
                    })
                    .expect("read_via_stream succeeds on once-opened fd");
                // Sibling path in the SAME trace must NOT be silently authorized.
                let err_b =
                    <HasSelf<HostState> as types::HostDescriptorWithStore<HostState>>::open_at(
                        acc,
                        Resource::new_borrow(host_rep),
                        PathFlags::empty(),
                        rel_b,
                        OpenFlags::empty(),
                        DescriptorFlags::READ,
                    )
                    .await
                    .expect_err("sibling path must re-prompt instead of inheriting AllowOnce");
                assert!(matches!(err_b.downcast().unwrap(), ErrorCode::NotPermitted));
                rep
            })
            .await
            .unwrap();
        broker_task.await.unwrap();

        // Ending trace 42 must immediately revoke the stashed once-allowed descriptor.
        store.data_mut().active_traces.remove(&42);
        assert!(
            !check_host_fs_sync(store.data_mut(), Some(child_rep)),
            "once_allowed_fds must expire once its owning trace ends"
        );
        // Real read_via_stream must also deny once trace 42 is gone.
        store
            .run_concurrent(async move |acc| {
                struct CaptureStatus(Option<tokio::sync::oneshot::Sender<Result<(), ErrorCode>>>);
                impl wasmtime::component::FutureConsumer<HostState> for CaptureStatus {
                    type Item = Result<(), ErrorCode>;
                    fn poll_consume(
                        mut self: std::pin::Pin<&mut Self>,
                        _cx: &mut std::task::Context<'_>,
                        store: wasmtime::StoreContextMut<'_, HostState>,
                        mut source: wasmtime::component::Source<'_, Self::Item>,
                        _finish: bool,
                    ) -> std::task::Poll<wasmtime::Result<()>> {
                        let mut buf = Vec::with_capacity(1);
                        source.read(store, &mut buf)?;
                        if let Some(val) = buf.pop()
                            && let Some(tx) = self.0.take()
                        {
                            let _ = tx.send(val);
                        }
                        std::task::Poll::Ready(Ok(()))
                    }
                }
                let (tx, rx) = tokio::sync::oneshot::channel();
                let (mut stream, status) = acc
                    .with(|s| {
                        <HasSelf<HostState> as types::HostDescriptorWithStore<HostState>>::read_via_stream(
                            s,
                            Resource::new_borrow(child_rep),
                            0,
                        )
                    })
                    .expect("denied read_via_stream returns future");
                acc.with(|mut s| {
                    stream.close(s.as_context_mut()).unwrap();
                    status
                        .pipe(s.as_context_mut(), CaptureStatus(Some(tx)))
                        .unwrap();
                    let _ = types::HostDescriptor::drop(s.data_mut(), Resource::new_own(child_rep));
                });
                let res = rx.await.expect("status future resolves");
                assert!(matches!(res, Err(ErrorCode::NotPermitted)));
            })
            .await
            .unwrap();
    }
}
