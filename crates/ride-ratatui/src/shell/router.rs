//! Pure Router state: Page Keep-Alive pool, Modal Route Stack, Split Route,
//! navigation history, and Command Palette catalog generation.

use std::collections::HashMap;

use crate::types::{Presentation, RouteMode, Size};
use ratatui::layout::Rect;
use ride_kernel::SyncedModule;

use crate::engine::SurfaceLayout;
use crate::runtime::{RegisteredCommandEntry, RegisteredRouteEntry, RouteHandle, TuiRouteRegistry};

use super::overlays::{PaletteAction, PaletteEntry};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RouteId {
    pub id: String,
    pub storage_key: String,
    pub path: String,
}

impl RouteId {
    pub fn canonical_path(&self) -> String {
        format!("/m/{}{}", self.storage_key, self.path)
    }
}

#[derive(Clone)]
pub struct RegisteredRoute {
    pub id: RouteId,
    pub provides: Vec<String>,
    pub label: String,
    pub presentation: Presentation,
    pub order: i32,
    pub is_default: bool,
    pub hide_chrome: bool,
    pub entry: RegisteredRouteEntry,
    pub capabilities: Vec<String>,
    pub topics: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct RegisteredCommand {
    pub id: String,
    pub label: String,
    pub route_id: RouteId,
    pub presentation: Presentation,
    pub shortcut_hint: Option<String>,
}

pub enum SlotState {
    Running {
        wasm: RouteHandle,
        layout: Box<SurfaceLayout>,
        cursor: Option<(u16, u16)>,
        last_area: Rect,
    },
    Faulted {
        message: String,
    },
}

pub struct RouteSlot {
    pub route: RegisteredRoute,
    pub mode: RouteMode,
    pub last_size: Size,
    pub state: SlotState,
    pub(crate) params_json: Option<String>,
    pub(crate) needs_remount: bool,
}

impl RouteSlot {
    pub fn is_faulted(&self) -> bool {
        matches!(self.state, SlotState::Faulted { .. })
    }

    pub fn is_capturing_text(&self) -> bool {
        matches!(&self.state, SlotState::Running { wasm, .. } if wasm.is_capturing_text())
    }

    pub fn cursor(&self) -> Option<(u16, u16)> {
        match &self.state {
            SlotState::Running { cursor, .. } => *cursor,
            SlotState::Faulted { .. } => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SplitView {
    pub left: RouteId,
    pub right: RouteId,
    pub left_pct: u16,
    pub focus_right: bool,
}

#[derive(Default)]
pub struct Router {
    pub routes: Vec<RegisteredRoute>,
    pub commands: Vec<RegisteredCommand>,
    pub keep_alive: HashMap<RouteId, RouteSlot>,
    pub active_page: Option<RouteId>,
    pub split: Option<SplitView>,
    pub modal_stack: Vec<RouteSlot>,
    pub history: Vec<RouteId>,
    pub pending_toasts: Vec<(crate::types::LogLevel, String)>,
    pub pending_host_actions: Vec<crate::types::HostAction>,
    pub(crate) deferred_upgrades: HashMap<RouteId, RegisteredRoute>,
}

impl Router {
    pub fn has_modules(&self) -> bool {
        !self.routes.is_empty()
    }

    pub fn show_chrome(&self) -> bool {
        if self.split.is_some() {
            return true;
        }
        !self
            .active_page
            .as_ref()
            .and_then(|id| self.find_route(id))
            .is_some_and(|r| r.hide_chrome)
    }

    pub fn page_routes(&self) -> Vec<&RegisteredRoute> {
        self.routes
            .iter()
            .filter(|r| r.presentation == Presentation::Page)
            .collect()
    }

    pub fn find_route(&self, id: &RouteId) -> Option<&RegisteredRoute> {
        self.routes.iter().find(|r| &r.id == id)
    }

    pub fn resolve_route(&self, caller_id: &str, path: &str) -> Option<RegisteredRoute> {
        let trimmed = path.trim();
        if trimmed.starts_with("/m/interface:") {
            let mut matches = self.routes.iter().filter(|r| {
                r.provides
                    .iter()
                    .any(|p| interface_route_matches(p, &r.id.path, trimmed))
            });
            let first = matches.next()?;
            if matches.next().is_some() {
                return None;
            }
            return Some(first.clone());
        }
        if trimmed.starts_with("/m/") {
            return self
                .routes
                .iter()
                .find(|r| {
                    r.id.canonical_path() == trimmed
                        || format!("/m/{}{}", r.id.id, r.id.path) == trimmed
                })
                .cloned();
        }
        if let Some(own) = self
            .routes
            .iter()
            .find(|r| r.id.id == caller_id && r.id.path == trimmed)
        {
            return Some(own.clone());
        }
        let mut matches = self.routes.iter().filter(|r| r.id.path == trimmed);
        let first = matches.next()?;
        if matches.next().is_some() {
            return None;
        }
        Some(first.clone())
    }

    /// Synchronizes route & command catalogs from live `ride:ratatui@0.4.0`
    /// host registrations matched against active synchronized peer modules.
    pub fn sync_routes(&mut self, registry: &TuiRouteRegistry, synced: &[SyncedModule]) {
        use crate::types::LogLevel;

        let mut new_routes = Vec::new();
        for entry in registry.snapshot_routes() {
            let Some(meta) = synced.iter().find(|m| m.id == entry.id) else {
                continue;
            };
            let topics = registry.topics_for_instance(entry.instance_id);
            new_routes.push(build_registered_route(entry, meta, topics));
        }

        let mut new_commands = Vec::new();
        for cmd in registry.snapshot_commands() {
            if let Some(meta) = synced.iter().find(|m| m.id == cmd.id) {
                new_commands.push(build_registered_command(cmd, meta));
            }
        }
        // Keep routes of synced modules that are currently faulted (e.g. panicked/trapped)
        // so the top bar and `[R] 重新加载路由` remain intact until restarted or disabled.
        for slot in self.keep_alive.values().chain(self.modal_stack.iter()) {
            let crashed_while_synced = (slot.is_faulted() || slot.route.entry.tx.is_closed())
                && synced.iter().any(|m| m.id == slot.route.id.id);
            if crashed_while_synced && !new_routes.iter().any(|r| r.id == slot.route.id) {
                let mut preserved = slot.route.clone();
                if let Some(meta) = synced.iter().find(|m| m.id == preserved.id.id) {
                    preserved.capabilities = meta.capabilities.clone();
                    preserved.provides = meta.provides.clone();
                }
                new_routes.push(preserved);
            }
        }
        new_routes
            .sort_by(|a, b| (a.order, &a.id.id, &a.id.path).cmp(&(b.order, &b.id.id, &b.id.path)));

        let route_map: HashMap<&RouteId, &RegisteredRoute> =
            new_routes.iter().map(|r| (&r.id, r)).collect();

        let mut deferred_notified = Vec::new();
        let mut next_deferred = HashMap::new();
        let mut next_keep_alive = HashMap::with_capacity(self.keep_alive.len());
        for (id, mut slot) in self.keep_alive.drain() {
            if let Some(&next) = route_map.get(&id) {
                if slot_matches_route(&slot, Some(next)) {
                    slot.route = next.clone();
                    next_keep_alive.insert(id, slot);
                } else if slot.is_capturing_text() {
                    if !self.deferred_upgrades.contains_key(&id) {
                        deferred_notified.push(next.id.id.clone());
                    }
                    next_deferred.insert(id.clone(), next.clone());
                    next_keep_alive.insert(id, slot);
                }
            }
        }
        self.keep_alive = next_keep_alive;

        let mut next_modals = Vec::with_capacity(self.modal_stack.len());
        let mut dropped_modal_bundles = Vec::new();
        for mut slot in self.modal_stack.drain(..) {
            if let Some(&next) = route_map.get(&slot.route.id) {
                if slot_matches_route(&slot, Some(next)) {
                    slot.route = next.clone();
                    next_modals.push(slot);
                } else if slot.is_capturing_text() {
                    if !self.deferred_upgrades.contains_key(&slot.route.id) {
                        deferred_notified.push(next.id.id.clone());
                    }
                    next_deferred.insert(slot.route.id.clone(), next.clone());
                    next_modals.push(slot);
                } else {
                    slot.route = next.clone();
                    slot.needs_remount = true;
                    next_modals.push(slot);
                }
            } else {
                dropped_modal_bundles.push(slot.route.id.id);
            }
        }
        self.modal_stack = next_modals;
        self.deferred_upgrades = next_deferred;

        for bundle in deferred_notified {
            self.pending_toasts.push((
                LogLevel::Info,
                format!("「{bundle}」新版本已就绪，Esc 或提交输入后自动更新"),
            ));
        }
        for bundle in dropped_modal_bundles {
            self.pending_toasts.push((
                LogLevel::Warn,
                format!("弹窗所属模块「{bundle}」已停用，已关闭弹窗"),
            ));
        }

        self.routes = new_routes;
        self.commands = new_commands;

        if let Some(split) = &self.split
            && (self.find_route(&split.left).is_none() || self.find_route(&split.right).is_none())
        {
            self.split = None;
            self.pending_toasts.push((
                LogLevel::Warn,
                "分屏中的模块已停用，已退回单页视图".to_string(),
            ));
        }

        let prev_active = self.active_page.clone();
        let active_valid = self.active_page.as_ref().is_some_and(|id| {
            self.routes
                .iter()
                .any(|r| &r.id == id && r.presentation == Presentation::Page)
        });
        if !active_valid {
            self.active_page = self
                .routes
                .iter()
                .find(|r| r.presentation == Presentation::Page && r.is_default)
                .or_else(|| {
                    self.routes
                        .iter()
                        .find(|r| r.presentation == Presentation::Page)
                })
                .map(|r| r.id.clone());
            if let Some(prev) = prev_active
                && self.active_page.is_some()
            {
                self.pending_toasts.push((
                    LogLevel::Warn,
                    format!("「{}」视图已停用，已切换至默认页面", prev.id),
                ));
            }
        }
        self.history
            .retain(|id| self.routes.iter().any(|r| &r.id == id));
    }

    pub fn flush_deferred_upgrades(&mut self) {
        if self.deferred_upgrades.is_empty() {
            return;
        }
        let ready_ids: Vec<RouteId> = self
            .deferred_upgrades
            .keys()
            .filter(|id| {
                let ka_capturing = self
                    .keep_alive
                    .get(*id)
                    .is_some_and(RouteSlot::is_capturing_text);
                let modal_capturing = self
                    .modal_stack
                    .iter()
                    .any(|s| &s.route.id == *id && s.is_capturing_text());
                !ka_capturing && !modal_capturing
            })
            .cloned()
            .collect();
        for id in ready_ids {
            if let Some(next_route) = self.deferred_upgrades.remove(&id) {
                self.keep_alive.remove(&id);
                for slot in &mut self.modal_stack {
                    if slot.route.id == id {
                        slot.route = next_route.clone();
                        slot.needs_remount = true;
                    }
                }
            }
        }
    }

    pub fn has_deferred_upgrades(&self) -> bool {
        !self.deferred_upgrades.is_empty()
    }

    pub fn focused_route_id(&self) -> Option<&RouteId> {
        if let Some(top) = self.modal_stack.last() {
            return Some(&top.route.id);
        }
        if let Some(split) = &self.split {
            return Some(if split.focus_right {
                &split.right
            } else {
                &split.left
            });
        }
        self.active_page.as_ref()
    }

    pub fn active_capturing_text_input(&self) -> bool {
        if let Some(top) = self.modal_stack.last() {
            return top.is_capturing_text();
        }
        if let Some(split) = &self.split {
            let target = if split.focus_right {
                &split.right
            } else {
                &split.left
            };
            return self
                .keep_alive
                .get(target)
                .is_some_and(RouteSlot::is_capturing_text);
        }
        self.active_page
            .as_ref()
            .and_then(|id| self.keep_alive.get(id))
            .is_some_and(RouteSlot::is_capturing_text)
    }

    pub fn active_is_faulted(&self) -> bool {
        if let Some(top) = self.modal_stack.last() {
            return top.is_faulted();
        }
        if let Some(split) = &self.split {
            let target = if split.focus_right {
                &split.right
            } else {
                &split.left
            };
            return self
                .keep_alive
                .get(target)
                .is_some_and(RouteSlot::is_faulted);
        }
        self.active_page
            .as_ref()
            .and_then(|id| self.keep_alive.get(id))
            .is_some_and(RouteSlot::is_faulted)
    }

    pub fn build_palette_entries(&self) -> Vec<PaletteEntry> {
        let mut entries = Vec::new();
        for cmd in &self.commands {
            let action = match cmd.presentation {
                Presentation::Page => PaletteAction::Navigate(cmd.route_id.clone()),
                Presentation::Modal => PaletteAction::OpenModal(cmd.route_id.clone()),
            };
            entries.push(PaletteEntry {
                label: cmd.label.clone(),
                subtitle: cmd.route_id.canonical_path(),
                shortcut_hint: cmd.shortcut_hint.clone(),
                action,
            });
        }
        for route in &self.routes {
            let action = match route.presentation {
                Presentation::Page => PaletteAction::Navigate(route.id.clone()),
                Presentation::Modal => PaletteAction::OpenModal(route.id.clone()),
            };
            entries.push(PaletteEntry {
                label: format!("路由：{}", route.label),
                subtitle: route.id.canonical_path(),
                shortcut_hint: None,
                action,
            });
        }
        if self.split.is_some() {
            entries.push(PaletteEntry {
                label: "宿主：关闭分屏".to_string(),
                subtitle: "恢复单页视图".to_string(),
                shortcut_hint: None,
                action: PaletteAction::CloseSplit,
            });
        }
        if !self.history.is_empty() || !self.modal_stack.is_empty() {
            entries.push(PaletteEntry {
                label: "宿主：返回上一页".to_string(),
                subtitle: "返回上一个路由".to_string(),
                shortcut_hint: None,
                action: PaletteAction::GoBack,
            });
        }
        entries.push(PaletteEntry {
            label: "宿主：Daemon 与 Bundle 管理".to_string(),
            subtitle: "Layer 1 连接与扩展包管理".to_string(),
            shortcut_hint: Some("Ctrl+D".to_string()),
            action: PaletteAction::OpenDaemonScreen,
        });
        entries
    }

    pub fn open_split(
        &mut self,
        left: RouteId,
        right: RouteId,
        left_pct: u16,
    ) -> Result<(), String> {
        if self.find_route(&left).is_none() || self.find_route(&right).is_none() {
            return Err("未找到分屏目标路由".to_string());
        }
        self.split = Some(SplitView {
            left,
            right,
            left_pct: left_pct.clamp(20, 80),
            focus_right: false,
        });
        Ok(())
    }

    pub fn close_split(&mut self) {
        self.split = None;
    }

    pub fn toggle_split_focus(&mut self) {
        if let Some(split) = &mut self.split {
            split.focus_right = !split.focus_right;
        }
    }
}

fn interface_route_matches(provided: &str, route_path: &str, target_uri: &str) -> bool {
    let iface = provided
        .rsplit_once('@')
        .map_or(provided, |(head, _)| head)
        .trim();
    if route_path == "/" {
        target_uri == format!("/m/interface:{iface}")
            || target_uri == format!("/m/interface:{iface}/")
    } else {
        target_uri == format!("/m/interface:{iface}{route_path}")
    }
}

fn slot_matches_route(slot: &RouteSlot, next: Option<&RegisteredRoute>) -> bool {
    let Some(next) = next else {
        return false;
    };
    slot.route.entry.instance_id == next.entry.instance_id && !slot.is_faulted()
}

fn build_registered_route(
    entry: RegisteredRouteEntry,
    meta: &SyncedModule,
    topics: Vec<String>,
) -> RegisteredRoute {
    RegisteredRoute {
        id: RouteId {
            id: entry.id.clone(),
            storage_key: meta.storage_key.clone(),
            path: entry.spec.path.clone(),
        },
        provides: meta.provides.clone(),
        label: entry.spec.label.clone(),
        presentation: entry.spec.presentation,
        order: entry.spec.order,
        is_default: entry.spec.is_default,
        hide_chrome: entry.spec.hide_chrome,
        entry,
        capabilities: meta.capabilities.clone(),
        topics,
    }
}

fn build_registered_command(c: RegisteredCommandEntry, meta: &SyncedModule) -> RegisteredCommand {
    RegisteredCommand {
        id: c.spec.id,
        label: c.spec.label,
        route_id: RouteId {
            id: c.id,
            storage_key: meta.storage_key.clone(),
            path: c.spec.route_path,
        },
        presentation: c.spec.presentation,
        shortcut_hint: None,
    }
}
