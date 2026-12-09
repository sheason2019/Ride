//! Wasmtime 51 sandbox pool: empty `WasiCtx`, `.cwasm` disk precompile cache,
//! 50ms epoch ticker (250ms deadline), 100M fuel/call, and 32 MiB `StoreLimits`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use ride_client::SyncedTuiModule;
use ride_kernel::bundle::sha256_hex;
use ride_tui_sdk::types::{
    FramePatch, KeyEvent, MouseEvent, RouteMode, Size, ThemePalette, TuiEvent,
};
use wasmtime::component::{Component, Instance, Linker};
use wasmtime::{Config, Engine, Store, StoreLimitsBuilder};
use wasmtime_wasi::WasiCtxBuilder;

use super::proxy::bindings::TuiModule;
use super::proxy::bindings::exports::ride::tui_view::view as wit_view;
use super::proxy::bindings::ride::tui_view::types as wit_types;
use super::proxy::{GuestHostState, HostServices, RouterCommand};

pub const DEFAULT_FUEL_PER_CALL: u64 = 100_000_000;
pub const EPOCH_TICK_MS: u64 = 50;
pub const DEFAULT_EPOCH_DEADLINE_TICKS: u64 = 5; // 5 * 50ms = 250ms
pub const DEFAULT_MEMORY_LIMIT_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug, Clone, Copy)]
pub struct SandboxLimits {
    pub fuel_per_call: u64,
    pub epoch_deadline_ticks: u64,
    pub max_memory_bytes: usize,
}

impl Default for SandboxLimits {
    fn default() -> Self {
        Self {
            fuel_per_call: DEFAULT_FUEL_PER_CALL,
            epoch_deadline_ticks: DEFAULT_EPOCH_DEADLINE_TICKS,
            max_memory_bytes: DEFAULT_MEMORY_LIMIT_BYTES,
        }
    }
}

pub struct WasmTuiEngine {
    engine: Engine,
    linker: Linker<GuestHostState>,
    cache_dir: PathBuf,
    components: Mutex<HashMap<String, Component>>,
    limits: SandboxLimits,
    next_instance_id: AtomicU64,
    ticker_stop: Arc<AtomicBool>,
    ticker_thread: Option<JoinHandle<()>>,
}

impl WasmTuiEngine {
    pub fn new(cache_dir: PathBuf, limits: SandboxLimits) -> Result<Self, String> {
        let mut config = Config::new();
        config.wasm_component_model(true);
        config.epoch_interruption(true);
        config.consume_fuel(true);
        let engine = Engine::new(&config).map_err(|err| err.to_string())?;

        let mut linker = Linker::<GuestHostState>::new(&engine);
        wasmtime_wasi::p2::add_to_linker_async(&mut linker).map_err(|err| err.to_string())?;
        TuiModule::add_to_linker::<GuestHostState, wasmtime::component::HasSelf<GuestHostState>>(
            &mut linker,
            |state| state,
        )
        .map_err(|err| err.to_string())?;

        let ticker_stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&ticker_stop);
        let weak_engine = engine.weak();
        let ticker_thread = std::thread::Builder::new()
            .name("ride-tui-epoch".to_string())
            .spawn(move || {
                while !stop_flag.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(EPOCH_TICK_MS));
                    let Some(eng) = weak_engine.upgrade() else {
                        break;
                    };
                    eng.increment_epoch();
                }
            })
            .ok();

        Ok(Self {
            engine,
            linker,
            cache_dir,
            components: Mutex::new(HashMap::new()),
            limits,
            next_instance_id: AtomicU64::new(1),
            ticker_stop,
            ticker_thread,
        })
    }

    pub fn load_component(
        &self,
        wasm_path: &Path,
        sha_hint: Option<&str>,
    ) -> Result<Component, String> {
        let raw =
            std::fs::read(wasm_path).map_err(|err| format!("{}: {err}", wasm_path.display()))?;
        let sha = sha_hint
            .filter(|s| s.len() == 64)
            .map(str::to_string)
            .unwrap_or_else(|| sha256_hex(&raw));

        if let Some(comp) = self
            .components
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&sha)
            .cloned()
        {
            return Ok(comp);
        }

        let comp = self.compile_or_load_cwasm(&raw, &sha)?;
        self.components
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(sha, comp.clone());
        Ok(comp)
    }

    fn cwasm_path(&self, sha: &str) -> PathBuf {
        self.cache_dir.join(format!(
            "ride-tui-v51-{}-{sha}.cwasm",
            std::env::consts::ARCH
        ))
    }

    fn compile_or_load_cwasm(&self, raw: &[u8], sha: &str) -> Result<Component, String> {
        let path = self.cwasm_path(sha);
        if path.is_file() {
            // SAFETY: `path` is written atomically by this engine under the content SHA256
            // key and engine config; invalid or mismatched files are evicted below.
            match unsafe { Component::deserialize_file(&self.engine, &path) } {
                Ok(comp) => return Ok(comp),
                Err(_) => {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
        if let Ok(precompiled) = self.engine.precompile_component(raw) {
            let _ = std::fs::create_dir_all(&self.cache_dir);
            let tmp = path.with_extension(format!("tmp.{}.{sha}", std::process::id()));
            if std::fs::write(&tmp, &precompiled).is_ok() && std::fs::rename(&tmp, &path).is_ok() {
                // SAFETY: `precompiled` was just emitted by `self.engine.precompile_component`
                // on this exact engine configuration and atomically moved into `path`.
                if let Ok(comp) = unsafe { Component::deserialize_file(&self.engine, &path) } {
                    return Ok(comp);
                }
                let _ = std::fs::remove_file(&path);
            }
            let _ = std::fs::remove_file(&tmp);
        }
        Component::new(&self.engine, raw).map_err(|err| err.to_string())
    }

    pub async fn instantiate(
        &self,
        module: &SyncedTuiModule,
        wasm_path: &Path,
        services: Arc<HostServices>,
    ) -> Result<WasmRouteInstance, String> {
        let component = self.load_component(wasm_path, module.tui_sha256.as_deref())?;
        let limits = StoreLimitsBuilder::new()
            .memory_size(self.limits.max_memory_bytes)
            .table_elements(10_000)
            .instances(16)
            .tables(16)
            .memories(4)
            .build();
        let instance_id = self.next_instance_id.fetch_add(1, Ordering::Relaxed);
        let wasi = WasiCtxBuilder::new().build();
        let host_state = GuestHostState::new(instance_id, module, limits, services, wasi);

        let mut store = Store::new(&self.engine, host_state);
        store.limiter(|state| &mut state.limits);
        store.epoch_deadline_callback(|mut ctx| {
            let grace = std::mem::take(&mut ctx.data_mut().host_grace_ticks);
            if grace > 0 {
                Ok(wasmtime::UpdateDeadline::Continue(grace))
            } else {
                Err(wasmtime::Error::msg(
                    "wasm execution exceeded epoch deadline",
                ))
            }
        });
        store.set_epoch_deadline(self.limits.epoch_deadline_ticks);
        store
            .set_fuel(self.limits.fuel_per_call)
            .map_err(|err| err.to_string())?;

        let instance = self
            .linker
            .instantiate_async(&mut store, &component)
            .await
            .map_err(|err| err.to_string())?;
        let bindings = TuiModule::new(&mut store, &instance).map_err(|err| err.to_string())?;

        Ok(WasmRouteInstance {
            instance_id,
            store,
            instance,
            bindings,
            limits: self.limits,
        })
    }
}

impl Drop for WasmTuiEngine {
    fn drop(&mut self) {
        self.ticker_stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.ticker_thread.take() {
            let _ = handle.join();
        }
    }
}

pub struct WasmRouteInstance {
    pub instance_id: u64,
    store: Store<GuestHostState>,
    #[allow(
        dead_code,
        reason = "kept alive alongside typed bindings for the store lifetime"
    )]
    instance: Instance,
    bindings: TuiModule,
    limits: SandboxLimits,
}

impl WasmRouteInstance {
    fn reset_budgets(&mut self) -> Result<(), String> {
        self.store.data_mut().host_grace_ticks = 0;
        self.store
            .set_epoch_deadline(self.limits.epoch_deadline_ticks);
        self.store
            .set_fuel(self.limits.fuel_per_call)
            .map_err(|err| err.to_string())
    }

    fn drain_commands(&mut self) -> Vec<RouterCommand> {
        std::mem::take(&mut self.store.data_mut().pending_commands)
    }

    pub async fn handle_event(
        &mut self,
        ev: TuiEvent,
    ) -> Result<(bool, Vec<RouterCommand>), String> {
        self.reset_budgets()?;
        let wit_ev = to_wit_event(ev);
        let res = self
            .bindings
            .ride_tui_view_view()
            .call_handle_event(&mut self.store, &wit_ev)
            .await
            .map_err(|err| err.to_string())?;
        let dirty = res?;
        Ok((dirty, self.drain_commands()))
    }

    pub async fn render_frame(
        &mut self,
        width: u16,
        height: u16,
        force_full: bool,
    ) -> Result<(FramePatch, Vec<RouterCommand>), String> {
        self.reset_budgets()?;
        let res = self
            .bindings
            .ride_tui_view_view()
            .call_render_frame(&mut self.store, width, height, force_full)
            .await
            .map_err(|err| err.to_string())?;
        let patch = from_wit_patch(res?);
        Ok((patch, self.drain_commands()))
    }
}

fn to_wit_mode(mode: RouteMode) -> wit_types::RouteMode {
    match mode {
        RouteMode::Page => wit_types::RouteMode::Page,
        RouteMode::Modal => wit_types::RouteMode::Modal,
        RouteMode::SplitPane => wit_types::RouteMode::SplitPane,
    }
}

fn to_wit_palette(theme: ThemePalette) -> wit_types::ThemePalette {
    wit_types::ThemePalette {
        bg: theme.bg,
        fg: theme.fg,
        muted: theme.muted,
        accent: theme.accent,
        error: theme.error,
        warning: theme.warning,
        success: theme.success,
        user_fg: theme.user_fg,
        assistant_fg: theme.assistant_fg,
        border: theme.border,
        surface_elevated: theme.surface_elevated,
        card_header_bg: theme.card_header_bg,
        row_focus_bg: theme.row_focus_bg,
        input_bg: theme.input_bg,
        chip_bg: theme.chip_bg,
        cta_bg: theme.cta_bg,
        cta_fg: theme.cta_fg,
        fg_secondary: theme.fg_secondary,
        code_bg: theme.code_bg,
        code_fg: theme.code_fg,
        is_light: theme.is_light,
    }
}

fn to_wit_event(ev: TuiEvent) -> wit_view::TuiEvent {
    match ev {
        TuiEvent::Mount {
            route_path,
            params_json,
            mode,
            size,
            theme,
        } => wit_view::TuiEvent::Mount((
            route_path,
            params_json,
            to_wit_mode(mode),
            wit_types::Size {
                width: size.width,
                height: size.height,
            },
            to_wit_palette(theme),
        )),
        TuiEvent::Activate(params) => wit_view::TuiEvent::Activate(params),
        TuiEvent::Deactivate => wit_view::TuiEvent::Deactivate,
        TuiEvent::ThemeChanged(theme) => wit_view::TuiEvent::ThemeChanged(to_wit_palette(theme)),
        TuiEvent::Resize(Size { width, height }) => {
            wit_view::TuiEvent::Resize(wit_types::Size { width, height })
        }
        TuiEvent::Key(KeyEvent { code, modifiers }) => {
            wit_view::TuiEvent::Key(wit_types::KeyEvent { code, modifiers })
        }
        TuiEvent::Paste(text) => wit_view::TuiEvent::Paste(text),
        TuiEvent::Mouse(MouseEvent {
            kind,
            button,
            x,
            y,
            modifiers,
        }) => wit_view::TuiEvent::Mouse(wit_types::MouseEvent {
            kind,
            button,
            x,
            y,
            modifiers,
        }),
        TuiEvent::StreamData {
            sub_id,
            payload_json,
        } => wit_view::TuiEvent::StreamData((sub_id, payload_json)),
        TuiEvent::TopicChanged {
            topic,
            payload_json,
        } => wit_view::TuiEvent::TopicChanged((topic, payload_json)),
        TuiEvent::Tick(ms) => wit_view::TuiEvent::Tick(ms),
    }
}

fn from_wit_patch(patch: wit_view::FramePatch) -> FramePatch {
    FramePatch {
        width: patch.width,
        height: patch.height,
        full_redraw: patch.full_redraw,
        cursor: patch.cursor,
        capturing_text_input: patch.capturing_text_input,
        cells: patch
            .cells
            .into_iter()
            .map(|c| ride_tui_sdk::types::CellUpdate {
                x: c.x,
                y: c.y,
                symbol: c.symbol,
                fg: c.fg,
                bg: c.bg,
                modifiers: c.modifiers,
            })
            .collect(),
    }
}
