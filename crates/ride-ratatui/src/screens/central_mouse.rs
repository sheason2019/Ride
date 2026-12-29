//! First-class mouse click and wheel dispatch for [`super::CentralScreen`]
//! driven by Taffy-computed [`crate::engine::HostHitMap`] regions.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ride_kernel::PermissionDecision;

use crate::engine::HostMouseHit;

use super::central::{
    CentralAction, CentralScreen, CentralSubView, DetailZone, ModuleDetailFocus, decision_to_choice,
};
use super::central_forms::{Panel, PanelOutcome, handle_panel_key};
use super::central_resources::{ResourceScopeFilter, monitor_entry_count};

impl CentralScreen {
    pub fn handle_mouse(&mut self, mouse: MouseEvent, connection_ready: bool) -> CentralAction {
        self.hover_pos.set(Some((mouse.column, mouse.row)));
        if matches!(
            mouse.kind,
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
        ) {
            return self.handle_mouse_scroll(mouse.kind == MouseEventKind::ScrollUp);
        }
        if !matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) {
            return CentralAction::None;
        }
        let hit = self.hit_map.borrow().hit_test(mouse.column, mouse.row);
        if self.busy.is_some() {
            if let HostMouseHit::Target(ref id) = hit
                && id == "keybar:Esc"
            {
                match self.sub_view {
                    CentralSubView::Detail => self.sub_view = CentralSubView::List,
                    CentralSubView::Module => self.sub_view = CentralSubView::Detail,
                    CentralSubView::List => {}
                }
                self.busy = None;
                self.notice = None;
            }
            return CentralAction::None;
        }
        match hit {
            HostMouseHit::ModalDismiss => {
                self.panel = None;
                CentralAction::None
            }
            HostMouseHit::ModalAbsorbed | HostMouseHit::None | HostMouseHit::ListItem(_) => {
                CentralAction::None
            }
            HostMouseHit::Target(id) => self.handle_mouse_target(&id, connection_ready),
        }
    }

    fn handle_mouse_scroll(&mut self, up: bool) -> CentralAction {
        if let Some(panel) = &mut self.panel {
            match panel {
                Panel::Approve {
                    pending, cursor, ..
                } => {
                    if up {
                        *cursor = cursor.saturating_sub(1);
                    } else if *cursor + 1 < pending.len() {
                        *cursor += 1;
                    }
                }
                Panel::ConfirmRemove { choice, .. } => {
                    if up {
                        *choice = choice.saturating_sub(1);
                    } else {
                        *choice = (*choice + 1).min(2);
                    }
                }
                Panel::ResourceMonitor { scope, cursor } => {
                    let count = monitor_entry_count(self.resource_stats.as_ref(), *scope);
                    if up {
                        *cursor = cursor.saturating_sub(1);
                    } else if *cursor + 1 < count {
                        *cursor += 1;
                    }
                }
                _ => {}
            }
            return CentralAction::None;
        }
        match self.sub_view {
            CentralSubView::List => {
                self.list_add_focused = false;
                let max = self.saved_centrals.len();
                if up {
                    self.list_cursor = self.list_cursor.saturating_sub(1);
                } else {
                    self.list_cursor = (self.list_cursor + 1).min(max);
                }
            }
            CentralSubView::Detail => {
                let count = self.filtered_modules().len();
                if count > 0 && self.detail_matches_active() {
                    self.detail_zone = DetailZone::Modules;
                    if up {
                        self.module_cursor = self.module_cursor.saturating_sub(1);
                    } else {
                        self.module_cursor = (self.module_cursor + 1).min(count - 1);
                    }
                }
            }
            CentralSubView::Module => {
                self.module_follow_focus.set(false);
                let s = self.module_detail_scroll.get();
                self.module_detail_scroll.set(if up {
                    s.saturating_sub(3)
                } else {
                    s.saturating_add(3)
                });
            }
        }
        CentralAction::None
    }

    fn handle_mouse_target(&mut self, id: &str, connection_ready: bool) -> CentralAction {
        if let Some(rest) = id.strip_prefix("modal:") {
            return self.handle_modal_target(rest);
        }
        if self.panel.is_some() {
            return CentralAction::None;
        }
        if id == "top:settings" {
            self.open_settings_panel();
            return CentralAction::None;
        }
        if let Some(key_label) = id.strip_prefix("keybar:") {
            return self.handle_keybar_target(key_label, connection_ready);
        }
        if let Some(rest) = id.strip_prefix("list:") {
            return self.handle_list_target(rest);
        }
        if let Some(rest) = id.strip_prefix("detail:") {
            return self.handle_detail_target(rest, connection_ready);
        }
        if let Some(rest) = id.strip_prefix("module:") {
            return self.handle_module_target(rest);
        }
        CentralAction::None
    }

    fn handle_modal_target(&mut self, rest: &str) -> CentralAction {
        let Some(panel) = self.panel.as_mut() else {
            return CentralAction::None;
        };
        match rest {
            "input:url" => {
                if let Panel::AddCentral { focus_secret, .. } = panel {
                    *focus_secret = false;
                }
                CentralAction::None
            }
            "input:secret" => {
                if let Panel::AddCentral { focus_secret, .. } = panel {
                    *focus_secret = true;
                }
                CentralAction::None
            }
            "input:main" => CentralAction::None,
            "btn:submit" => {
                if let Panel::ConfirmDisable { module, .. } = panel {
                    let m = module.clone();
                    return self.handle_panel_outcome(PanelOutcome::Disable(m));
                }
                let ev = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
                let out = handle_panel_key(panel, ev);
                self.handle_panel_outcome(out)
            }
            "btn:confirm" => {
                if let Panel::ConfirmDisable { module, .. } = panel {
                    let m = module.clone();
                    return self.handle_panel_outcome(PanelOutcome::Disable(m));
                }
                CentralAction::None
            }
            "btn:cancel" | "btn:close" => {
                self.panel = None;
                CentralAction::None
            }
            "btn:tab" => {
                let ev = KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE);
                let out = handle_panel_key(panel, ev);
                self.handle_panel_outcome(out)
            }
            "btn:toggle" => {
                let ev = KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE);
                let out = handle_panel_key(panel, ev);
                self.handle_panel_outcome(out)
            }
            "btn:all" => {
                let ev = KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE);
                let out = handle_panel_key(panel, ev);
                self.handle_panel_outcome(out)
            }
            "btn:refresh" => {
                if matches!(panel, Panel::ResourceMonitor { .. }) {
                    CentralAction::RefreshResourceStats
                } else {
                    CentralAction::None
                }
            }
            other => {
                if let Some(idx_str) = other.strip_prefix("res:scope:")
                    && let Ok(idx) = idx_str.parse::<usize>()
                    && let Some(next_scope) = ResourceScopeFilter::from_index(idx)
                    && let Panel::ResourceMonitor { scope, cursor } = panel
                {
                    *scope = next_scope;
                    *cursor = 0;
                    return CentralAction::None;
                }
                if let Some(idx_str) = other.strip_prefix("res:row:")
                    && let Ok(idx) = idx_str.parse::<usize>()
                    && let Panel::ResourceMonitor { scope, cursor } = panel
                {
                    let count = monitor_entry_count(self.resource_stats.as_ref(), *scope);
                    if idx < count {
                        *cursor = idx;
                    }
                    return CentralAction::None;
                }
                if let Some(idx_str) = other.strip_prefix("approve:")
                    && let Ok(idx) = idx_str.parse::<usize>()
                    && let Panel::Approve {
                        checked, cursor, ..
                    } = panel
                    && idx < checked.len()
                {
                    *cursor = idx;
                    checked[idx] = !checked[idx];
                    return CentralAction::None;
                }
                if let Some(idx_str) = other.strip_prefix("remove:")
                    && let Ok(idx) = idx_str.parse::<usize>()
                    && let Panel::ConfirmRemove { choice, .. } = panel
                {
                    *choice = idx.min(2);
                    return CentralAction::None;
                }
                CentralAction::None
            }
        }
    }

    fn handle_list_target(&mut self, rest: &str) -> CentralAction {
        if rest == "add" {
            self.list_add_focused = true;
            self.open_add_central_panel();
            return CentralAction::None;
        }
        if let Some(idx_str) = rest.strip_prefix("central:")
            && let Ok(idx) = idx_str.parse::<usize>()
            && idx <= self.saved_centrals.len()
        {
            self.list_add_focused = false;
            self.list_cursor = idx;
            return self.enter_selected_list_central();
        }
        CentralAction::None
    }

    fn handle_detail_target(&mut self, rest: &str, connection_ready: bool) -> CentralAction {
        let ready = connection_ready && self.detail_matches_active();
        match rest {
            "back" => {
                self.sub_view = CentralSubView::List;
                self.notice = None;
                CentralAction::None
            }
            "cta" => {
                self.detail_zone = DetailZone::Node;
                self.trigger_enter_or_reconnect(ready)
            }
            "install" => {
                self.detail_zone = DetailZone::Install;
                self.open_install_panel()
            }
            "resources" if self.detail_matches_active() => {
                self.open_resource_monitor_panel();
                CentralAction::RefreshResourceStats
            }
            "filter" if self.detail_matches_active() => {
                self.detail_zone = DetailZone::Filter;
                CentralAction::None
            }
            "filter:clear" if self.detail_matches_active() => {
                self.filter_query.clear();
                self.module_cursor = 0;
                self.module_scroll.set(0);
                self.detail_zone = DetailZone::Filter;
                self.clamp_module_cursor();
                CentralAction::None
            }
            "settings:auth" if !self.detail_is_local && self.detail_auth_failed() => {
                self.detail_zone = DetailZone::Settings;
                self.settings_cursor = 0;
                self.open_auth_secret_panel()
            }
            "settings:forget" if !self.detail_is_local => {
                self.detail_zone = DetailZone::Settings;
                self.forget_detail_central()
            }
            other => {
                if let Some(pos_str) = other.strip_prefix("module:")
                    && let Ok(pos) = pos_str.parse::<usize>()
                    && pos < self.filtered_modules().len()
                {
                    self.detail_zone = DetailZone::Modules;
                    self.module_cursor = pos;
                    return self.open_selected_module_detail();
                }
                CentralAction::None
            }
        }
    }

    fn handle_module_target(&mut self, rest: &str) -> CentralAction {
        if rest == "back" {
            self.sub_view = CentralSubView::Detail;
            self.notice = None;
            return CentralAction::None;
        }
        if let Some(idx_str) = rest.strip_prefix("act:")
            && let Ok(idx) = idx_str.parse::<usize>()
            && let Some(act) = self.module_detail_actions().get(idx).cloned()
        {
            self.module_focus = ModuleDetailFocus::Actions;
            self.module_action_idx = idx;
            return self.execute_module_detail_action(act);
        }
        if let Some(idx_str) = rest.strip_prefix("dep:")
            && let Ok(idx) = idx_str.parse::<usize>()
        {
            self.module_follow_focus.set(false);
            self.module_focus = ModuleDetailFocus::Dep(idx);
            return self.activate_module_dep(idx);
        }
        if let Some(dep_id) = rest.strip_prefix("dep-approve:") {
            return self.open_approve_for_id(dep_id);
        }
        if let Some(grant_rest) = rest.strip_prefix("grant:")
            && let Some((idx_str, dec_str)) = grant_rest.split_once(':')
            && let Ok(idx) = idx_str.parse::<usize>()
            && let Some(view) = self.detail_module()
            && let Some(grant) = view.required_permissions.get(idx)
        {
            let decision = match dec_str {
                "allow" => PermissionDecision::Allow,
                "ask" => PermissionDecision::Ask,
                "deny" => PermissionDecision::Deny,
                _ => return CentralAction::None,
            };
            let module = view.id.clone();
            let permission = grant.permission.clone();
            self.module_follow_focus.set(false);
            self.module_focus = ModuleDetailFocus::Permission {
                idx,
                choice: decision_to_choice(decision),
            };
            self.begin_busy(format!("正在更新权限 {permission}…"));
            return CentralAction::SetPermissionGrant {
                module,
                permission,
                decision,
            };
        }
        CentralAction::None
    }

    fn handle_keybar_target(&mut self, key_label: &str, connection_ready: bool) -> CentralAction {
        let key_code = match key_label {
            "Esc" => KeyCode::Esc,
            "↵" => KeyCode::Enter,
            "Space" => KeyCode::Char(' '),
            "Tab" => KeyCode::Tab,
            "a" => KeyCode::Char('a'),
            "r" => KeyCode::Char('r'),
            "x" => KeyCode::Char('x'),
            "s" => KeyCode::Char('s'),
            "i" => KeyCode::Char('i'),
            "m" => KeyCode::Char('m'),
            "u" => KeyCode::Char('u'),
            "w" => KeyCode::Char('w'),
            "p" => KeyCode::Char('p'),
            "Ctrl+U" => {
                return self.handle_key(
                    KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
                    connection_ready,
                );
            }
            _ => return CentralAction::None,
        };
        self.handle_key(
            KeyEvent::new(key_code, KeyModifiers::NONE),
            connection_ready,
        )
    }
}
