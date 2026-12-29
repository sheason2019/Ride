//! Pure Router state: WorkspaceTab stack, Page Keep-Alive pool, per-tab Modal Stack,
//! Split Route, and navigation history.

use std::collections::{HashMap, HashSet};

use crate::types::{Presentation, RouteMode, Size};
use ratatui::layout::Rect;
use ride_kernel::SyncedModule;

use crate::engine::SurfaceLayout;
use crate::runtime::{InFlightAck, RegisteredRouteEntry, RouteHandle, TuiRouteRegistry};

pub use crate::types::RouteId;

#[derive(Clone)]
pub struct RegisteredRoute {
    pub id: RouteId,
    pub label: String,
    pub presentation: Presentation,
    pub order: i32,
    pub is_default: bool,
    pub entry: RegisteredRouteEntry,
}

pub enum SlotState {
    Running {
        wasm: RouteHandle,
        layout: Box<SurfaceLayout>,
        cursor: Option<(u16, u16)>,
        last_area: Rect,
        in_flight: Option<InFlightAck>,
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

    pub fn is_busy(&self) -> bool {
        matches!(
            &self.state,
            SlotState::Running {
                in_flight: Some(_),
                ..
            }
        )
    }

    pub fn is_capturing_text(&self) -> bool {
        matches!(&self.state, SlotState::Running { wasm, .. } if wasm.is_capturing_text())
    }

    pub fn has_non_empty_focused_input(&self) -> bool {
        matches!(&self.state, SlotState::Running { wasm, .. } if wasm.has_non_empty_focused_input())
    }

    pub fn cursor(&self) -> Option<(u16, u16)> {
        match &self.state {
            SlotState::Running { cursor, .. } => *cursor,
            SlotState::Faulted { .. } => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabStatus {
    Normal,
    Busy,
    Faulted,
}

pub struct WorkspaceTab {
    pub entry_id: RouteId,
    pub active_page: RouteId,
    pub history: Vec<RouteId>,
    pub modal_stack: Vec<RouteSlot>,
    pub opener: Option<usize>,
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
    pub keep_alive: HashMap<RouteId, RouteSlot>,
    pub tabs: Vec<WorkspaceTab>,
    pub active_tab: Option<usize>,
    pub split: Option<SplitView>,
    pub pending_toasts: Vec<(crate::types::LogLevel, String)>,
    pub pending_host_actions: Vec<crate::types::HostAction>,
    pub(crate) deferred_upgrades: HashMap<RouteId, RegisteredRoute>,
}

impl Router {
    pub fn has_modules(&self) -> bool {
        self.routes
            .iter()
            .any(|r| r.presentation == Presentation::Page)
    }

    pub fn active_tab_ref(&self) -> Option<&WorkspaceTab> {
        self.active_tab.and_then(|idx| self.tabs.get(idx))
    }

    pub fn active_tab_mut(&mut self) -> Option<&mut WorkspaceTab> {
        let idx = self.active_tab?;
        self.tabs.get_mut(idx)
    }

    pub fn active_page_id(&self) -> Option<&RouteId> {
        self.active_tab_ref().map(|t| &t.active_page)
    }

    pub fn active_modals(&self) -> &[RouteSlot] {
        self.active_tab_ref()
            .map_or(&[], |t| t.modal_stack.as_slice())
    }

    pub fn active_modals_mut(&mut self) -> Option<&mut Vec<RouteSlot>> {
        self.active_tab_mut().map(|t| &mut t.modal_stack)
    }

    pub fn active_is_busy(&self) -> bool {
        if let Some(top) = self.active_modals().last() {
            return top.is_busy();
        }
        if let Some(split) = &self.split {
            let target = if split.focus_right {
                &split.right
            } else {
                &split.left
            };
            return self.keep_alive.get(target).is_some_and(RouteSlot::is_busy);
        }
        self.active_page_id()
            .and_then(|id| self.keep_alive.get(id))
            .is_some_and(RouteSlot::is_busy)
    }

    pub fn tab_status(&self, idx: usize) -> TabStatus {
        let Some(tab) = self.tabs.get(idx) else {
            return TabStatus::Normal;
        };
        if let Some(modal) = tab.modal_stack.last() {
            if modal.is_faulted() {
                return TabStatus::Faulted;
            }
            if modal.is_busy() {
                return TabStatus::Busy;
            }
        }
        match self.keep_alive.get(&tab.active_page) {
            Some(slot) if slot.is_faulted() => TabStatus::Faulted,
            Some(slot) if slot.is_busy() => TabStatus::Busy,
            _ => TabStatus::Normal,
        }
    }

    pub fn tab_label(&self, idx: usize) -> &str {
        let Some(tab) = self.tabs.get(idx) else {
            return "";
        };
        self.find_route(&tab.active_page)
            .or_else(|| self.find_route(&tab.entry_id))
            .map(|r| r.label.as_str())
            .unwrap_or(tab.entry_id.path.as_str())
    }

    pub fn next_in_flight_deadline(&self) -> Option<tokio::time::Instant> {
        let modal_iter = self.tabs.iter().flat_map(|t| t.modal_stack.iter());
        self.keep_alive
            .values()
            .chain(modal_iter)
            .filter_map(|slot| match &slot.state {
                SlotState::Running {
                    in_flight: Some(ack),
                    ..
                } => Some(ack.deadline),
                _ => None,
            })
            .min()
    }

    pub fn clear_all_tabs(&mut self) {
        self.tabs.clear();
        self.active_tab = None;
        self.keep_alive.clear();
        self.split = None;
        self.deferred_upgrades.clear();
    }

    pub fn owner_entry_for(&self, id: &RouteId) -> Option<RouteId> {
        if self
            .routes
            .iter()
            .any(|r| &r.id == id && r.presentation == Presentation::Page)
        {
            return Some(id.clone());
        }
        if let Some(tab) = self.active_tab_ref()
            && tab.entry_id.id == id.id
        {
            return Some(tab.entry_id.clone());
        }
        self.routes
            .iter()
            .find(|r| r.id.id == id.id && r.presentation == Presentation::Page)
            .map(|r| r.id.clone())
    }

    pub(crate) fn prune_unused_keep_alive(&mut self) {
        let mut live: HashSet<&RouteId> = HashSet::new();
        for tab in &self.tabs {
            live.insert(&tab.entry_id);
            live.insert(&tab.active_page);
            for h in &tab.history {
                live.insert(h);
            }
        }
        if let Some(split) = &self.split {
            live.insert(&split.left);
            live.insert(&split.right);
        }
        let drop_ids: Vec<RouteId> = self
            .keep_alive
            .keys()
            .filter(|id| !live.contains(*id))
            .cloned()
            .collect();
        for id in drop_ids {
            self.keep_alive.remove(&id);
            self.deferred_upgrades.remove(&id);
        }
    }

    pub fn page_routes(&self) -> Vec<&RegisteredRoute> {
        self.routes
            .iter()
            .filter(|r| {
                r.presentation == Presentation::Page
                    && r.entry.spec.placement == crate::types::RoutePlacement::TopBar
            })
            .collect()
    }

    pub fn default_page_id(&self) -> Option<RouteId> {
        self.routes
            .iter()
            .find(|r| r.presentation == Presentation::Page && r.is_default)
            .or_else(|| {
                self.routes.iter().find(|r| {
                    r.presentation == Presentation::Page
                        && r.entry.spec.placement == crate::types::RoutePlacement::TopBar
                })
            })
            .or_else(|| {
                self.routes
                    .iter()
                    .find(|r| r.presentation == Presentation::Page)
            })
            .map(|r| r.id.clone())
    }

    pub fn find_route(&self, id: &RouteId) -> Option<&RegisteredRoute> {
        self.routes.iter().find(|r| &r.id == id)
    }

    pub fn resolve_route(&self, caller_id: &str, path: &str) -> Option<RegisteredRoute> {
        let trimmed = path.trim();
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

    /// Synchronizes route catalog from live `ride:ratatui@0.1.2`
    /// host registrations matched against active synchronized peer modules.
    pub fn sync_routes(&mut self, registry: &TuiRouteRegistry, synced: &[SyncedModule]) {
        use crate::types::LogLevel;

        let mut new_routes = Vec::new();
        for entry in registry.snapshot_routes() {
            let Some(meta) = synced.iter().find(|m| m.id == entry.id) else {
                continue;
            };
            new_routes.push(build_registered_route(entry, meta));
        }
        // Keep routes of synced modules that are currently faulted (e.g. panicked/trapped)
        // so the tab strip and `[R] 重新加载路由` remain intact until restarted or disabled.
        for slot in self
            .keep_alive
            .values()
            .chain(self.tabs.iter().flat_map(|t| t.modal_stack.iter()))
        {
            let crashed_while_synced = (slot.is_faulted() || slot.route.entry.tx.is_closed())
                && synced.iter().any(|m| m.id == slot.route.id.id);
            if crashed_while_synced && !new_routes.iter().any(|r| r.id == slot.route.id) {
                new_routes.push(slot.route.clone());
            }
        }
        new_routes
            .sort_by(|a, b| (a.order, &a.id.id, &a.id.path).cmp(&(b.order, &b.id.id, &b.id.path)));

        let route_map: HashMap<&RouteId, &RegisteredRoute> =
            new_routes.iter().map(|r| (&r.id, r)).collect();

        let focused_id = self.focused_route_id().cloned();
        let mut deferred_notified = Vec::new();
        let mut next_deferred = HashMap::new();
        let mut next_keep_alive = HashMap::with_capacity(self.keep_alive.len());
        for (id, mut slot) in self.keep_alive.drain() {
            if let Some(&next) = route_map.get(&id) {
                if slot_matches_route(&slot, Some(next)) {
                    slot.route = next.clone();
                    next_keep_alive.insert(id, slot);
                } else if focused_id.as_ref() == Some(&id) && slot.has_non_empty_focused_input() {
                    if !self.deferred_upgrades.contains_key(&id) {
                        deferred_notified.push(next.id.id.clone());
                    }
                    next_deferred.insert(id.clone(), next.clone());
                    next_keep_alive.insert(id, slot);
                }
            }
        }
        self.keep_alive = next_keep_alive;

        let mut dropped_modal_modules = Vec::new();
        let mut dropped_tab_modules = Vec::new();
        let prev_active = self.active_tab;
        let prev_opener = prev_active
            .and_then(|idx| self.tabs.get(idx))
            .and_then(|t| t.opener);
        let mut index_map: Vec<Option<usize>> = Vec::with_capacity(self.tabs.len());
        let mut next_tabs = Vec::with_capacity(self.tabs.len());

        for mut tab in self.tabs.drain(..) {
            let entry_valid = route_map
                .get(&tab.entry_id)
                .is_some_and(|r| r.presentation == Presentation::Page);
            if !entry_valid {
                dropped_tab_modules.push(tab.entry_id.id);
                index_map.push(None);
                continue;
            }
            let mut next_modals = Vec::with_capacity(tab.modal_stack.len());
            for mut slot in tab.modal_stack.drain(..) {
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
                    dropped_modal_modules.push(slot.route.id.id);
                }
            }
            tab.modal_stack = next_modals;
            if !route_map
                .get(&tab.active_page)
                .is_some_and(|r| r.presentation == Presentation::Page)
            {
                tab.active_page = tab.entry_id.clone();
            }
            tab.history.retain(|id| route_map.contains_key(id));
            let new_idx = next_tabs.len();
            index_map.push(Some(new_idx));
            next_tabs.push(tab);
        }
        for tab in &mut next_tabs {
            tab.opener = tab
                .opener
                .and_then(|op| index_map.get(op).copied().flatten());
        }
        self.tabs = next_tabs;
        self.deferred_upgrades = next_deferred;

        for module in deferred_notified {
            self.pending_toasts.push((
                LogLevel::Info,
                format!("「{module}」新版本已就绪，Esc 或提交输入后自动更新"),
            ));
        }
        for module in dropped_modal_modules {
            self.pending_toasts.push((
                LogLevel::Warn,
                format!("弹窗所属模块「{module}」已停用，已关闭弹窗"),
            ));
        }
        for module in dropped_tab_modules {
            self.pending_toasts.push((
                LogLevel::Warn,
                format!("标签页所属模块「{module}」已停用，已关闭标签页"),
            ));
        }

        self.routes = new_routes;

        if let Some(split) = &self.split
            && (self.find_route(&split.left).is_none() || self.find_route(&split.right).is_none())
        {
            self.split = None;
            self.pending_toasts.push((
                LogLevel::Warn,
                "分屏中的模块已停用，已退回单页视图".to_string(),
            ));
        }

        self.active_tab = if self.tabs.is_empty() {
            None
        } else if let Some(prev) = prev_active {
            index_map
                .get(prev)
                .copied()
                .flatten()
                .or_else(|| prev_opener.and_then(|op| index_map.get(op).copied().flatten()))
                .or_else(|| Some(prev.min(self.tabs.len() - 1)))
        } else {
            Some(0)
        };
        self.prune_unused_keep_alive();
    }

    pub fn flush_deferred_upgrades(&mut self) {
        if self.deferred_upgrades.is_empty() {
            return;
        }
        let focused_id = self.focused_route_id().cloned();
        let ready_ids: Vec<RouteId> = self
            .deferred_upgrades
            .keys()
            .filter(|id| {
                let ka_capturing = focused_id.as_ref() == Some(*id)
                    && self
                        .keep_alive
                        .get(*id)
                        .is_some_and(RouteSlot::has_non_empty_focused_input);
                let modal_capturing = self.tabs.iter().any(|t| {
                    t.modal_stack
                        .iter()
                        .any(|s| &s.route.id == *id && s.is_capturing_text())
                });
                !ka_capturing && !modal_capturing
            })
            .cloned()
            .collect();
        for id in ready_ids {
            if let Some(next_route) = self.deferred_upgrades.remove(&id) {
                self.keep_alive.remove(&id);
                for tab in &mut self.tabs {
                    for slot in &mut tab.modal_stack {
                        if slot.route.id == id {
                            slot.route = next_route.clone();
                            slot.needs_remount = true;
                        }
                    }
                }
            }
        }
    }

    pub fn has_deferred_upgrades(&self) -> bool {
        !self.deferred_upgrades.is_empty()
    }

    pub fn focused_route_id(&self) -> Option<&RouteId> {
        if let Some(top) = self.active_modals().last() {
            return Some(&top.route.id);
        }
        if let Some(split) = &self.split {
            return Some(if split.focus_right {
                &split.right
            } else {
                &split.left
            });
        }
        self.active_page_id()
    }

    pub fn active_capturing_text_input(&self) -> bool {
        if let Some(top) = self.active_modals().last() {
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
        self.active_page_id()
            .and_then(|id| self.keep_alive.get(id))
            .is_some_and(RouteSlot::is_capturing_text)
    }

    pub fn active_is_faulted(&self) -> bool {
        if let Some(top) = self.active_modals().last() {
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
        self.active_page_id()
            .and_then(|id| self.keep_alive.get(id))
            .is_some_and(RouteSlot::is_faulted)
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

fn slot_matches_route(slot: &RouteSlot, next: Option<&RegisteredRoute>) -> bool {
    let Some(next) = next else {
        return false;
    };
    slot.route.entry.instance_id == next.entry.instance_id && !slot.is_faulted()
}

fn build_registered_route(entry: RegisteredRouteEntry, meta: &SyncedModule) -> RegisteredRoute {
    RegisteredRoute {
        id: RouteId {
            id: entry.id.clone(),
            storage_key: meta.storage_key.clone(),
            path: entry.spec.path.clone(),
        },
        label: entry.spec.label.clone(),
        presentation: entry.spec.presentation,
        order: entry.spec.order,
        is_default: entry.spec.is_default,
        entry,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{RoutePlacement, RouteSpec};
    use tokio::sync::mpsc;

    fn sample_route(path: &str, presentation: Presentation) -> RegisteredRoute {
        let (tx, _rx) = mpsc::unbounded_channel();
        let placement = match presentation {
            Presentation::Page => RoutePlacement::TopBar,
            Presentation::Modal => RoutePlacement::Hidden,
        };
        RegisteredRoute {
            id: RouteId {
                id: "local/test".to_string(),
                storage_key: "test".to_string(),
                path: path.to_string(),
            },
            label: path.to_string(),
            presentation,
            order: 0,
            is_default: false,
            entry: RegisteredRouteEntry {
                instance_id: 1,
                id: "local/test".to_string(),
                spec: RouteSpec {
                    path: path.to_string(),
                    label: path.to_string(),
                    placement,
                    presentation,
                    order: 0,
                    is_default: false,
                    hide_chrome: false,
                },
                tx,
            },
        }
    }

    #[test]
    fn has_modules_requires_at_least_one_page_route() {
        let mut router = Router::default();
        assert!(!router.has_modules());

        router
            .routes
            .push(sample_route("/modal", Presentation::Modal));
        assert!(
            !router.has_modules(),
            "modal-only routes must not enable workspace entry"
        );

        router
            .routes
            .push(sample_route("/page", Presentation::Page));
        assert!(router.has_modules());
    }

    #[test]
    fn hidden_page_route_is_excluded_from_top_bar_tabs_and_default_fallback() {
        let mut router = Router::default();
        let mut hidden_page = sample_route("/agents", Presentation::Page);
        hidden_page.entry.spec.placement = RoutePlacement::Hidden;
        let top_page = sample_route("/chat", Presentation::Page);

        router.routes.push(hidden_page.clone());
        assert!(router.has_modules());
        assert!(router.page_routes().is_empty());
        assert_eq!(router.default_page_id(), Some(hidden_page.id.clone()));

        router.routes.push(top_page.clone());
        let tabs: Vec<&str> = router
            .page_routes()
            .into_iter()
            .map(|r| r.id.path.as_str())
            .collect();
        assert_eq!(tabs, vec!["/chat"]);
        assert_eq!(router.default_page_id(), Some(top_page.id));
    }

    #[test]
    fn empty_or_unfocused_keep_alive_page_never_defers_hot_swap() {
        use crate::engine::{InputProps, NodeKind, Style};
        use std::path::PathBuf;
        use std::sync::Arc;

        let registry = Arc::new(TuiRouteRegistry::new());
        let inst1 = registry.alloc_instance("local/test".into());
        let (tx1, _rx1) = mpsc::unbounded_channel();
        registry
            .register_route(
                inst1,
                RouteSpec {
                    path: "/chat".into(),
                    label: "Chat".into(),
                    placement: RoutePlacement::TopBar,
                    presentation: Presentation::Page,
                    order: 1,
                    is_default: true,
                    hide_chrome: true,
                },
                tx1,
            )
            .unwrap();
        let synced = vec![SyncedModule {
            id: "local/test".into(),
            storage_key: "test".into(),
            version: "0.1.0".into(),
            wasm_sha256: "abc".into(),
            assets_sha256: None,
            peer_origin_url: None,
            central_origin_url: None,
            sandbox_dir: PathBuf::from("/tmp"),
        }];
        let mut router = Router::default();
        router.sync_routes(&registry, &synced);
        let chat_route = router.routes[0].clone();
        let chat_id = chat_route.id.clone();
        router.tabs.push(WorkspaceTab {
            entry_id: chat_id.clone(),
            active_page: chat_id.clone(),
            history: Vec::new(),
            modal_stack: Vec::new(),
            opener: None,
        });
        router.active_tab = Some(0);

        let make_slot = |value: &str| {
            let wasm = registry.mount_view(&chat_route.entry);
            {
                let mut dom = wasm.session.dom.lock().unwrap();
                let input = dom.create_node(
                    NodeKind::Input(InputProps {
                        value: value.into(),
                        ..InputProps::default()
                    }),
                    Style::col(),
                );
                dom.set_root(input);
                dom.focus(input);
                dom.commit();
            }
            RouteSlot {
                route: chat_route.clone(),
                mode: RouteMode::Page,
                last_size: Size {
                    width: 80,
                    height: 24,
                },
                state: SlotState::Running {
                    wasm,
                    layout: Box::new(SurfaceLayout::default()),
                    cursor: None,
                    last_area: Rect::new(0, 0, 80, 24),
                    in_flight: None,
                },
                params_json: None,
                needs_remount: false,
            }
        };

        // Case 1: empty focused input must swap immediately without deferring.
        router.keep_alive.insert(chat_id.clone(), make_slot(""));
        let inst2 = registry.alloc_instance("local/test".into());
        let (tx2, _rx2) = mpsc::unbounded_channel();
        registry
            .register_route(inst2, chat_route.entry.spec.clone(), tx2)
            .unwrap();
        router.sync_routes(&registry, &synced);
        assert!(router.deferred_upgrades.is_empty());
        assert!(!router.keep_alive.contains_key(&chat_id));

        // Case 2: non-empty focused input defers while focused, then flushes on navigation away.
        let mut chat_v2 = router.routes[0].clone();
        let wasm_v2 = registry.mount_view(&chat_v2.entry);
        {
            let mut dom = wasm_v2.session.dom.lock().unwrap();
            let input = dom.create_node(
                NodeKind::Input(InputProps {
                    value: "draft".into(),
                    ..InputProps::default()
                }),
                Style::col(),
            );
            dom.set_root(input);
            dom.focus(input);
            dom.commit();
        }
        router.keep_alive.insert(
            chat_id.clone(),
            RouteSlot {
                route: chat_v2.clone(),
                mode: RouteMode::Page,
                last_size: Size {
                    width: 80,
                    height: 24,
                },
                state: SlotState::Running {
                    wasm: wasm_v2,
                    layout: Box::new(SurfaceLayout::default()),
                    cursor: None,
                    last_area: Rect::new(0, 0, 80, 24),
                    in_flight: None,
                },
                params_json: None,
                needs_remount: false,
            },
        );
        let inst3 = registry.alloc_instance("local/test".into());
        let (tx3, _rx3) = mpsc::unbounded_channel();
        chat_v2.entry.spec.label = "Chat v3".into();
        registry
            .register_route(inst3, chat_v2.entry.spec.clone(), tx3)
            .unwrap();
        router.sync_routes(&registry, &synced);
        assert!(router.deferred_upgrades.contains_key(&chat_id));
        assert!(router.keep_alive.contains_key(&chat_id));

        // Switching active page to /agents flushes the deferred /chat slot immediately.
        let agents_route = sample_route("/agents", Presentation::Page);
        router.routes.push(agents_route.clone());
        router.tabs[0].active_page = agents_route.id;
        router.flush_deferred_upgrades();
        assert!(router.deferred_upgrades.is_empty());
        assert!(!router.keep_alive.contains_key(&chat_id));
    }
}
