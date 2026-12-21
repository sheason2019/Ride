//! Pure WIT `ride:ratatui@0.1.2` view controller for `ride-std-chat` (`/chat`).

use serde_json::{Value, json};

use crate::composer::{ComposerAction, ComposerState};
use crate::dom::ChatDom;
use crate::help_card::HelpCard;
use crate::history::HistoryState;
use crate::model::{
    AgentView, CHAT_EXT_PASTE, CLIENT_TARGET, ChromeSlotItem, ClientSnapshot, ClientStreamEvent,
    LiveState, ROUTE_AGENTS, ROUTE_MODELS, SlashCommand, chrome_slot_text, empty_live_state,
};
use crate::panel_slot::{BottomPanelSlot, PanelAction};
use crate::pending_model;
use crate::ride::kernel::bus;
use crate::ride::ratatui::dom::Surface;
use crate::ride::ratatui::host;
use crate::ride::ratatui::types::{KeyEvent, LogLevel, Tone, UiEvent};
use crate::ui;

const MOD_CTRL: u8 = 1 << 1;

pub struct ChatView {
    pub(crate) agents: Vec<AgentView>,
    pub(crate) commands: Vec<SlashCommand>,
    pub(crate) active_agent_id: Option<String>,
    pub(crate) pending_model: Option<String>,
    pub(crate) chrome_slots: Vec<ChromeSlotItem>,
    pub(crate) live_state: LiveState,
    pub(crate) history: HistoryState,
    pub(crate) composer: ComposerState,
    pub(crate) bottom_panel: BottomPanelSlot,
    pub(crate) optimistic_busy: bool,
    pub(crate) esc_armed: bool,
    pub(crate) show_help: bool,
    pub(crate) last_error: Option<String>,
}

impl Default for ChatView {
    fn default() -> Self {
        Self {
            agents: Vec::new(),
            commands: Vec::new(),
            active_agent_id: None,
            pending_model: None,
            chrome_slots: Vec::new(),
            live_state: empty_live_state(),
            history: HistoryState::default(),
            composer: ComposerState::default(),
            bottom_panel: BottomPanelSlot::default(),
            optimistic_busy: false,
            esc_armed: false,
            show_help: false,
            last_error: None,
        }
    }
}

pub async fn run_surface(surface: Surface) {
    let mut view = ChatView::default();
    let mut dom = ChatDom::mount(&surface, &view);
    let mux = ui::SurfaceMux::open(&surface, true, true).await;
    let mut pending_ver = pending_model::version();
    loop {
        match mux.next(Some(pending_ver)).await {
            ui::SurfaceWake::Closed => break,
            ui::SurfaceWake::Event(ev) => {
                let handled = view.on_event(&surface, &mut dom, ev).await;
                pending_ver = pending_model::version();
                surface.commit();
                surface.ack(handled);
            }
            ui::SurfaceWake::ClientStream(json) => {
                if view.apply_stream_payload(&surface, &mut dom, &json).await {
                    surface.commit();
                }
            }
            ui::SurfaceWake::StateChanged(bytes) => {
                if view.on_state_changed(&surface, &mut dom, &bytes).await {
                    view.sync_all(&surface, &mut dom).await;
                    surface.commit();
                }
            }
            ui::SurfaceWake::PendingModel => {
                pending_ver = pending_model::version();
                if view.sync_pending_model() {
                    view.sync_all(&surface, &mut dom).await;
                    surface.commit();
                }
            }
        }
    }
}

impl ChatView {
    async fn on_event(&mut self, surface: &Surface, dom: &mut ChatDom, event: UiEvent) -> bool {
        match event {
            UiEvent::Mount(_) => {
                self.init_session(surface, dom).await;
                self.sync_all(surface, dom).await;
                surface.focus(&dom.composer.input);
                true
            }
            UiEvent::Activate(_) => {
                self.sync_topics(surface, dom).await;
                self.sync_all(surface, dom).await;
                if self.composer.focused && !self.bottom_panel.is_focused() {
                    surface.focus(&dom.composer.input);
                }
                true
            }
            UiEvent::Mouse(m) => {
                if self.show_help {
                    return false;
                }
                let delta = match m.kind.as_str() {
                    "scroll-up" => -3,
                    "scroll-down" => 3,
                    _ => return false,
                };
                if m.target.as_deref() != Some("history") {
                    return false;
                }
                self.history
                    .scroll_by(
                        surface,
                        dom.history_box.as_ref(),
                        self.active_agent_id.as_deref(),
                        delta,
                    )
                    .await;
                dom.sync_status(self);
                true
            }
            UiEvent::Toggle((id, collapsed)) => {
                self.history
                    .set_activity_open(
                        surface,
                        dom.history_box.as_ref(),
                        self.active_agent_id.as_deref(),
                        &id,
                        collapsed,
                    )
                    .await
            }
            UiEvent::Select((id, index)) => {
                if id == "slash-menu" {
                    self.composer.slash_selected = index as usize;
                    dom.composer.sync(
                        surface,
                        &self.composer,
                        &self.commands,
                        self.composer_top_meta(),
                    );
                    return true;
                }
                false
            }
            UiEvent::ActivateItem((id, index)) => {
                if id == "slash-menu" {
                    self.composer.slash_selected = index as usize;
                    self.submit_composer(surface, dom).await;
                    dom.sync_chrome(surface, self);
                    return true;
                }
                false
            }
            UiEvent::Change((id, value)) => {
                if id == "composer" {
                    self.esc_armed = false;
                    self.composer.apply_input_change(value, &self.commands);
                    dom.composer.sync(
                        surface,
                        &self.composer,
                        &self.commands,
                        self.composer_top_meta(),
                    );
                    return true;
                }
                false
            }
            UiEvent::Submit((id, value)) => {
                if id == "composer" {
                    self.esc_armed = false;
                    self.composer.apply_input_change(value, &self.commands);
                    self.submit_composer(surface, dom).await;
                    self.sync_all(surface, dom).await;
                    return true;
                }
                false
            }
            UiEvent::Key(key) => {
                let h = self.on_key(surface, dom, &key).await;
                if h {
                    self.sync_all(surface, dom).await;
                }
                h
            }
            UiEvent::Paste(text) => {
                let h = self.on_paste(surface, dom, &text).await;
                if h {
                    self.sync_all(surface, dom).await;
                }
                h
            }
            UiEvent::Resize(_) => {
                self.history
                    .sync_viewport(
                        surface,
                        dom.history_box.as_ref(),
                        self.active_agent_id.as_deref(),
                    )
                    .await;
                dom.sync_status(self);
                true
            }
            _ => false,
        }
    }

    async fn sync_all(&mut self, surface: &Surface, dom: &mut ChatDom) {
        dom.sync_chrome(surface, self);
        self.history
            .sync_viewport(
                surface,
                dom.history_box.as_ref(),
                self.active_agent_id.as_deref(),
            )
            .await;
        dom.sync_status(self);
    }

    async fn init_session(&mut self, surface: &Surface, dom: &mut ChatDom) {
        if let Ok(snap) =
            ui::rpc_json::<_, ClientSnapshot>(CLIENT_TARGET, &json!({ "op": "snapshot" })).await
        {
            self.agents = snap.agents;
            self.commands = snap.commands;
            self.chrome_slots = snap.chrome_slots;
            self.bottom_panel.sync(snap.panel_rows);
            self.active_agent_id = snap.selected;
            self.live_state = snap.live_state;
            self.reset_history_with_list(surface, dom).await;
        }
        self.sync_topics(surface, dom).await;
    }

    async fn reset_history_with_list(&mut self, surface: &Surface, dom: &mut ChatDom) {
        let count = self.live_state.row_count as usize;
        self.history.row_count = count;
        let box_node = (count > 0).then(|| dom.ensure_history_box(surface));
        self.history
            .reset(surface, box_node, self.active_agent_id.as_deref(), count)
            .await;
    }

    fn sync_pending_model(&mut self) -> bool {
        let next = pending_model::get();
        if next != self.pending_model {
            self.pending_model = next;
            true
        } else {
            false
        }
    }

    async fn sync_topics(&mut self, surface: &Surface, dom: &mut ChatDom) {
        self.sync_pending_model();
        if let Some(id) = ui::state_get_active_agent().await
            && Some(&id) != self.active_agent_id.as_ref()
        {
            self.switch_selected_agent(surface, dom, Some(id)).await;
            return;
        }
        if let Some(id) = self.active_agent_id.as_deref() {
            ui::state_set_active_agent(Some(id)).await;
        }
    }

    async fn on_state_changed(
        &mut self,
        surface: &Surface,
        dom: &mut ChatDom,
        bytes: &[u8],
    ) -> bool {
        let Some(next) = ui::parse_state_changed_active_agent(bytes) else {
            return false;
        };
        if next != self.active_agent_id {
            self.switch_selected_agent(surface, dom, next).await;
            return true;
        }
        false
    }

    pub(super) async fn switch_selected_agent(
        &mut self,
        surface: &Surface,
        dom: &mut ChatDom,
        next: Option<String>,
    ) {
        self.active_agent_id = next.clone();
        self.show_help = false;
        self.last_error = None;
        self.optimistic_busy = false;
        let req = match next {
            Some(id) => json!({ "op": "select", "agent_id": id }),
            None => json!({ "op": "unselect" }),
        };
        let _ = ui::rpc_json::<_, Value>(CLIENT_TARGET, &req).await;
        self.refresh_live_state().await;
        self.reset_history_with_list(surface, dom).await;
    }

    pub(super) async fn refresh_live_state(&mut self) {
        if let Ok(live) =
            ui::rpc_json::<_, LiveState>(CLIENT_TARGET, &json!({ "op": "live_state" })).await
        {
            self.live_state = live;
        }
    }

    async fn apply_stream_payload(
        &mut self,
        surface: &Surface,
        dom: &mut ChatDom,
        payload_json: &str,
    ) -> bool {
        let Ok(ev) = serde_json::from_str::<ClientStreamEvent>(payload_json) else {
            return false;
        };
        match ev {
            ClientStreamEvent::Agents { data } => {
                self.agents = data;
                dom.sync_chrome(surface, self);
                true
            }
            ClientStreamEvent::Models => false,
            ClientStreamEvent::Commands { data } => {
                self.commands = data;
                dom.sync_chrome(surface, self);
                true
            }
            ClientStreamEvent::Chrome { data } => {
                self.chrome_slots = data;
                dom.sync_chrome(surface, self);
                true
            }
            ClientStreamEvent::Panels { data } => {
                self.bottom_panel.sync(data);
                dom.sync_chrome(surface, self);
                true
            }
            ClientStreamEvent::ConversationStep {
                selected,
                step,
                live,
            } => {
                self.optimistic_busy = false;
                if live.row_count > 0 {
                    self.show_help = false;
                }
                let prev_live = std::mem::replace(&mut self.live_state, live);
                let live_changed = prev_live != self.live_state;
                if selected != self.active_agent_id {
                    self.active_agent_id = selected.clone();
                    ui::state_set_active_agent(selected.as_deref()).await;
                    self.reset_history_with_list(surface, dom).await;
                    self.sync_all(surface, dom).await;
                    return true;
                }
                let count = self.live_state.row_count as usize;
                if count > 0 && dom.history_box.is_none() {
                    let box_node = dom.ensure_history_box(surface);
                    self.history
                        .reset(
                            surface,
                            Some(box_node),
                            self.active_agent_id.as_deref(),
                            count,
                        )
                        .await;
                    self.sync_all(surface, dom).await;
                    return true;
                }
                let count_changed = self
                    .history
                    .apply_step(
                        surface,
                        dom.history_box.as_ref(),
                        self.active_agent_id.as_deref(),
                        count,
                        &step,
                    )
                    .await;
                if live_changed || count_changed {
                    self.sync_all(surface, dom).await;
                }
                true
            }
            ClientStreamEvent::Error { error } => {
                if let Some(msg) = error.message {
                    self.last_error = Some(msg.clone());
                    surface.toast(LogLevel::Error, &msg);
                    dom.sync_chrome(surface, self);
                    return true;
                }
                false
            }
        }
    }

    fn is_busy(&self) -> bool {
        self.live_state.busy || self.optimistic_busy
    }

    async fn on_paste(&mut self, _surface: &Surface, dom: &ChatDom, text: &str) -> bool {
        if !self.composer.focused || text.is_empty() {
            return false;
        }
        self.esc_armed = false;
        if let Ok(payload) = serde_json::to_vec(&json!({ "text": text }))
            && let Ok(contributions) =
                bus::gather(CHAT_EXT_PASTE.to_string(), payload, Some(2_000)).await
        {
            let mut attached = false;
            for c in contributions {
                if let Ok(bytes) = c.outcome
                    && let Ok(val) = serde_json::from_slice::<Value>(&bytes)
                    && let Some(items) = val["attachments_base64"].as_array()
                {
                    for b64 in items.iter().filter_map(Value::as_str) {
                        self.composer.attach_base64(b64.to_string());
                        attached = true;
                    }
                }
            }
            if attached {
                dom.composer.set_value(&self.composer.input);
                return true;
            }
        }
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        let mut next = self.composer.input.clone();
        next.push_str(&normalized);
        self.composer.set_text(next, &self.commands);
        dom.composer.set_value(&self.composer.input);
        true
    }

    async fn on_key(&mut self, surface: &Surface, dom: &mut ChatDom, key: &KeyEvent) -> bool {
        if key.code != "Esc" {
            self.esc_armed = false;
        }
        if self.show_help && self.history.row_count > 0 && key.code == "Esc" {
            self.show_help = false;
            return true;
        }
        match key.code.as_str() {
            "F2" => {
                let _ = surface.open_modal(ROUTE_AGENTS, None);
                return true;
            }
            "F3" => {
                let _ = surface.open_modal(ROUTE_MODELS, None);
                return true;
            }
            "F6" => {
                self.bottom_panel.blur();
                self.composer.focused = !self.composer.focused;
                if self.composer.focused {
                    surface.focus(&dom.composer.input);
                } else {
                    surface.blur();
                }
                return true;
            }
            "PageUp" | "PageDown" => {
                if let Some(box_node) = dom.history_box.as_ref() {
                    let page = box_node.client_size().height.saturating_sub(1).max(1) as i32;
                    let delta = if key.code == "PageUp" { -page } else { page };
                    self.history
                        .scroll_by(
                            surface,
                            Some(box_node),
                            self.active_agent_id.as_deref(),
                            delta,
                        )
                        .await;
                }
                return true;
            }
            "t" if key.modifiers & MOD_CTRL != 0 => {
                return self
                    .history
                    .toggle_latest_visible(
                        surface,
                        dom.history_box.as_ref(),
                        self.active_agent_id.as_deref(),
                    )
                    .await;
            }
            "n" if key.modifiers & MOD_CTRL != 0 => {
                self.start_fresh_view(surface, dom).await;
                return true;
            }
            _ => {}
        }

        if self.bottom_panel.is_focused() {
            return self.handle_panel_key(surface, dom, key).await;
        }

        if !self.composer.focused {
            return self.on_unfocused_key(surface, dom, &key.code).await;
        }

        let prev_input = self.composer.input.clone();
        let has_inbox = !self.live_state.inbox.is_empty();
        let has_panel = self.bottom_panel.height() > 0;
        let action =
            self.composer
                .handle_key(key, &self.commands, self.is_busy(), has_inbox, has_panel);
        if self.composer.input != prev_input {
            dom.composer.set_value(&self.composer.input);
        }
        self.apply_composer_action(surface, dom, action).await
    }

    async fn on_unfocused_key(&mut self, surface: &Surface, dom: &ChatDom, code: &str) -> bool {
        match code {
            "Up" | "k" => {
                self.history
                    .scroll_by(
                        surface,
                        dom.history_box.as_ref(),
                        self.active_agent_id.as_deref(),
                        -3,
                    )
                    .await;
                true
            }
            "Down" | "j" => {
                self.history
                    .scroll_by(
                        surface,
                        dom.history_box.as_ref(),
                        self.active_agent_id.as_deref(),
                        3,
                    )
                    .await;
                true
            }
            "Enter" | " " => {
                self.history
                    .toggle_latest_visible(
                        surface,
                        dom.history_box.as_ref(),
                        self.active_agent_id.as_deref(),
                    )
                    .await
            }
            "i" | "Esc" => {
                self.composer.focused = true;
                surface.focus(&dom.composer.input);
                true
            }
            _ => false,
        }
    }

    async fn apply_composer_action(
        &mut self,
        surface: &Surface,
        dom: &mut ChatDom,
        action: ComposerAction,
    ) -> bool {
        match action {
            ComposerAction::Ignored => false,
            ComposerAction::Redraw => true,
            ComposerAction::Submit => {
                self.submit_composer(surface, dom).await;
                true
            }
            ComposerAction::WithdrawInbox => {
                self.withdraw_inbox(dom).await;
                true
            }
            ComposerAction::OpenWorkspace => {
                let _ = surface.open_modal(ROUTE_AGENTS, None);
                true
            }
            ComposerAction::FocusBottomPanel => {
                self.bottom_panel.focus();
                self.composer.focused = false;
                surface.blur();
                true
            }
            ComposerAction::Interrupt => {
                if let Some(id) = self.active_agent_id.clone() {
                    self.interrupt_agent(surface, &id).await;
                }
                true
            }
            ComposerAction::ArmEsc => {
                if self.esc_armed {
                    self.composer.clear();
                    dom.composer.set_value("");
                    self.esc_armed = false;
                } else {
                    self.esc_armed = true;
                }
                true
            }
            ComposerAction::AttachClipboardImage => {
                match host::clipboard_read_image() {
                    Ok(Some(bytes)) => {
                        self.composer.attach_bytes(&bytes);
                        dom.composer.set_value(&self.composer.input);
                    }
                    Ok(None) => surface.toast(LogLevel::Info, "剪贴板中无可用图片"),
                    Err(err) => surface.toast(LogLevel::Error, &err),
                }
                true
            }
        }
    }

    async fn handle_panel_key(
        &mut self,
        surface: &Surface,
        dom: &mut ChatDom,
        key: &KeyEvent,
    ) -> bool {
        match self.bottom_panel.handle_key(key) {
            PanelAction::Ignored => false,
            PanelAction::Redraw => true,
            PanelAction::Blur => {
                self.composer.focused = true;
                surface.focus(&dom.composer.input);
                true
            }
            PanelAction::Trigger {
                row_id,
                action,
                blur,
            } => {
                if blur {
                    self.composer.focused = true;
                    surface.focus(&dom.composer.input);
                }
                let _ = ui::rpc_json::<_, Value>(
                    CLIENT_TARGET,
                    &json!({ "op": "panel_action", "row_id": row_id, "action": action }),
                )
                .await;
                true
            }
            PanelAction::ScrollUp => {
                self.history
                    .scroll_by(
                        surface,
                        dom.history_box.as_ref(),
                        self.active_agent_id.as_deref(),
                        -12,
                    )
                    .await;
                true
            }
            PanelAction::ScrollDown => {
                self.history
                    .scroll_by(
                        surface,
                        dom.history_box.as_ref(),
                        self.active_agent_id.as_deref(),
                        12,
                    )
                    .await;
                true
            }
        }
    }

    async fn interrupt_agent(&mut self, surface: &Surface, id: &str) {
        if let Err(err) =
            ui::rpc_json::<_, Value>(CLIENT_TARGET, &json!({ "op": "interrupt", "agent_id": id }))
                .await
        {
            self.last_error = Some(err.clone());
            surface.toast(LogLevel::Error, &err);
        } else {
            surface.toast(LogLevel::Info, "已中断运行");
        }
    }

    pub(crate) fn help_card_data(&self) -> HelpCard {
        let active = self.active_agent();
        let (agent_name, agent_model) = match active {
            Some(a) => (
                a.name.clone(),
                a.model.clone().unwrap_or_else(|| "默认".into()),
            ),
            None => (
                "新会话".into(),
                self.pending_model.clone().unwrap_or_else(|| "默认".into()),
            ),
        };
        HelpCard {
            welcome_meta: chrome_slot_text(&self.chrome_slots, "welcome_meta"),
            agent_name,
            agent_model,
            commands: self
                .commands
                .iter()
                .map(|c| (c.usage.clone(), c.description.clone()))
                .collect(),
        }
    }

    pub(crate) fn active_agent(&self) -> Option<&AgentView> {
        self.active_agent_id
            .as_deref()
            .and_then(|id| self.agents.iter().find(|a| a.id == id))
    }

    pub(crate) fn composer_top_meta(&self) -> Option<(&str, Tone)> {
        if self.esc_armed {
            return Some(("再次按 Esc 清空草稿", Tone::Warning));
        }
        if self.is_busy() {
            let label = match self.live_state.state_label.as_deref() {
                Some("compacting") => "正在压缩上下文…",
                _ => "正在回复…",
            };
            return Some((label, Tone::Accent));
        }
        if !self.composer.focused && !self.bottom_panel.is_focused() {
            return Some(("历史浏览 · 按 i 或 Esc 返回输入", Tone::Muted));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_card_data_and_composer_meta_reflect_session_state() {
        let mut view = ChatView::default();
        assert_eq!(view.help_card_data().agent_name, "新会话");
        view.esc_armed = true;
        assert_eq!(
            view.composer_top_meta(),
            Some(("再次按 Esc 清空草稿", Tone::Warning))
        );
    }
}
