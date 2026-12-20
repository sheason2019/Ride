//! Pure WIT `ride:ratatui@0.1.2` view controller for `ride-std-chat` (`/chat`).

use serde_json::{Value, json};

use crate::composer::{ComposerAction, ComposerState, StagedAttachment};
use crate::dom::ChatDom;
use crate::help_card::HelpCard;
use crate::history::HistoryState;
use crate::model::{
    AgentInfo, CHAT_EXT_PASTE, CLIENT_STREAM, CLIENT_TARGET, ChromeSlotItem, ClientSnapshot,
    ClientStreamEvent, LiveState, ROUTE_AGENTS, ROUTE_MODELS, SlashAnswer, SlashCommandItem,
    SlashRouteDecision, StepMove, TOPIC_ACTIVE_AGENT, WithdrawReply, chrome_slot_text,
    route_slash_answer,
};
use crate::panel_slot::{BottomPanelSlot, PanelAction};
use crate::pending_model;
use crate::ride::kernel::bus;
use crate::ride::ratatui::dom::Surface;
use crate::ride::ratatui::host;
use crate::ride::ratatui::types::{HostAction, KeyEvent, LogLevel, Tone, UiEvent};
use crate::ui;

const MOD_CTRL: u8 = 1 << 1;

#[derive(Default)]
pub struct ChatView {
    pub(crate) stream_sub: Option<u64>,
    pub(crate) agents: Vec<AgentInfo>,
    pub(crate) commands: Vec<SlashCommandItem>,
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

pub async fn run_surface(surface: Surface) {
    let mut view = ChatView::default();
    let mut dom = ChatDom::mount(&surface, &view);
    let mut events = surface.events().await;
    let mut pending_ver = pending_model::version();
    'outer: loop {
        let mut ev_fut = std::pin::pin!(events.next());
        loop {
            let wake = std::future::poll_fn(|cx| {
                if let std::task::Poll::Ready(ev) = ev_fut.as_mut().poll(cx) {
                    return std::task::Poll::Ready(Some(ev));
                }
                if pending_model::poll_changed(pending_ver, cx.waker()) {
                    return std::task::Poll::Ready(None);
                }
                std::task::Poll::Pending
            })
            .await;
            match wake {
                Some(None) => break 'outer,
                Some(Some(ev)) => {
                    let handled = view.on_event(&surface, &mut dom, ev).await;
                    pending_ver = pending_model::version();
                    surface.commit();
                    surface.ack(handled);
                    break;
                }
                None => {
                    pending_ver = pending_model::version();
                    if view.sync_pending_model() {
                        view.sync_all(&surface, &mut dom);
                        surface.commit();
                    }
                }
            }
        }
    }
}

impl ChatView {
    async fn on_event(&mut self, surface: &Surface, dom: &mut ChatDom, event: UiEvent) -> bool {
        match event {
            UiEvent::Mount(_) => {
                self.init_session(surface, dom);
                self.sync_all(surface, dom);
                surface.focus(&dom.composer.input);
                true
            }
            UiEvent::Activate(_) => {
                self.sync_topics(surface, dom);
                self.sync_all(surface, dom);
                if self.composer.focused && !self.bottom_panel.is_focused() {
                    surface.focus(&dom.composer.input);
                }
                true
            }
            UiEvent::TopicChanged((topic, payload_json)) => {
                let changed = self.on_topic_changed(surface, dom, &topic, &payload_json);
                if changed {
                    self.sync_all(surface, dom);
                }
                changed
            }
            UiEvent::StreamData((sub_id, payload_json)) => {
                Some(sub_id) == self.stream_sub
                    && self.apply_stream_payload(surface, dom, &payload_json)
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
                self.history.scroll_by(
                    surface,
                    dom.history_box.as_ref(),
                    self.active_agent_id.as_deref(),
                    delta,
                );
                dom.sync_status(self);
                true
            }
            UiEvent::Toggle((id, collapsed)) => self.history.set_activity_open(
                surface,
                dom.history_box.as_ref(),
                self.active_agent_id.as_deref(),
                &id,
                collapsed,
            ),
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
                    self.submit_composer(surface, dom);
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
                    self.submit_composer(surface, dom);
                    self.sync_all(surface, dom);
                    return true;
                }
                false
            }
            UiEvent::Key(key) => {
                let h = self.on_key(surface, dom, &key);
                if h {
                    self.sync_all(surface, dom);
                }
                h
            }
            UiEvent::Paste(text) => {
                let h = self.on_paste(surface, dom, &text).await;
                if h {
                    self.sync_all(surface, dom);
                }
                h
            }
            UiEvent::Resize(_) => {
                self.history.sync_viewport(
                    surface,
                    dom.history_box.as_ref(),
                    self.active_agent_id.as_deref(),
                );
                dom.sync_status(self);
                true
            }
            _ => false,
        }
    }

    fn sync_all(&mut self, surface: &Surface, dom: &mut ChatDom) {
        dom.sync_chrome(surface, self);
        self.history.sync_viewport(
            surface,
            dom.history_box.as_ref(),
            self.active_agent_id.as_deref(),
        );
        dom.sync_status(self);
    }

    fn init_session(&mut self, surface: &Surface, dom: &mut ChatDom) {
        if self.stream_sub.is_none()
            && let Ok(sub_id) = surface.stream_open(CLIENT_TARGET, CLIENT_STREAM, None)
        {
            self.stream_sub = Some(sub_id);
        }
        if let Ok(snap) =
            ui::rpc_json::<_, ClientSnapshot>(CLIENT_TARGET, &json!({ "op": "snapshot" }))
        {
            self.agents = snap.agents;
            self.commands = snap.commands;
            self.chrome_slots = snap.chrome_slots;
            self.bottom_panel.sync(snap.panel_rows);
            self.active_agent_id = snap.selected;
            self.live_state = snap.live_state;
            self.reset_history_with_list(surface, dom);
        }
        self.sync_topics(surface, dom);
    }

    fn reset_history_with_list(&mut self, surface: &Surface, dom: &mut ChatDom) {
        let count = self.live_state.row_count;
        self.history.row_count = count;
        if count > 0 {
            let box_node = dom.ensure_history_box(surface);
            self.history.reset(
                surface,
                Some(box_node),
                self.active_agent_id.as_deref(),
                count,
            );
        } else {
            self.history
                .reset(surface, None, self.active_agent_id.as_deref(), 0);
        }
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

    fn sync_topics(&mut self, surface: &Surface, dom: &mut ChatDom) {
        self.sync_pending_model();
        if let Ok(Some(Some(id))) = host::topic_get(TOPIC_ACTIVE_AGENT)
            .map(|o| o.and_then(|raw| serde_json::from_str::<Option<String>>(&raw).ok()))
            && !id.is_empty()
            && Some(&id) != self.active_agent_id.as_ref()
        {
            self.switch_selected_agent(surface, dom, Some(id));
            return;
        }
        if let Some(id) = self.active_agent_id.as_deref() {
            let _ = ui::topic_set_json(surface, TOPIC_ACTIVE_AGENT, &id);
        }
    }

    fn on_topic_changed(
        &mut self,
        surface: &Surface,
        dom: &mut ChatDom,
        topic: &str,
        payload_json: &str,
    ) -> bool {
        if topic == TOPIC_ACTIVE_AGENT {
            let next = ui::parse_opt_string(payload_json);
            if next != self.active_agent_id {
                self.switch_selected_agent(surface, dom, next);
                return true;
            }
        }
        false
    }

    fn switch_selected_agent(
        &mut self,
        surface: &Surface,
        dom: &mut ChatDom,
        next: Option<String>,
    ) {
        self.active_agent_id = next.clone();
        self.show_help = false;
        self.last_error = None;
        self.optimistic_busy = false;
        match next {
            Some(id) => {
                let _ = ui::rpc_json::<_, Value>(
                    CLIENT_TARGET,
                    &json!({ "op": "select", "agent_id": id }),
                );
            }
            None => {
                let _ = ui::rpc_json::<_, Value>(CLIENT_TARGET, &json!({ "op": "unselect" }));
            }
        }
        self.refresh_live_state();
        self.reset_history_with_list(surface, dom);
    }

    fn refresh_live_state(&mut self) {
        if let Ok(live) =
            ui::rpc_json::<_, LiveState>(CLIENT_TARGET, &json!({ "op": "live_state" }))
        {
            self.live_state = live;
        }
    }

    fn apply_stream_payload(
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
                    match &selected {
                        Some(id) => {
                            let _ = ui::topic_set_json(surface, TOPIC_ACTIVE_AGENT, id);
                        }
                        None => {
                            let _ = ui::topic_set_json(surface, TOPIC_ACTIVE_AGENT, &Value::Null);
                        }
                    }
                    self.reset_history_with_list(surface, dom);
                    self.sync_all(surface, dom);
                    return true;
                }
                let count = self.live_state.row_count;
                if count > 0 && dom.history_box.is_none() {
                    let box_node = dom.ensure_history_box(surface);
                    self.history.reset(
                        surface,
                        Some(box_node),
                        self.active_agent_id.as_deref(),
                        count,
                    );
                    self.sync_all(surface, dom);
                    return true;
                }
                let count_changed = self.history.apply_step(
                    surface,
                    dom.history_box.as_ref(),
                    self.active_agent_id.as_deref(),
                    count,
                    &step,
                );
                if live_changed || count_changed {
                    self.sync_all(surface, dom);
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

    fn on_key(&mut self, surface: &Surface, dom: &mut ChatDom, key: &KeyEvent) -> bool {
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
                    self.history.scroll_by(
                        surface,
                        Some(box_node),
                        self.active_agent_id.as_deref(),
                        delta,
                    );
                }
                return true;
            }
            "t" if key.modifiers & MOD_CTRL != 0 => {
                return self.history.toggle_latest_visible(
                    surface,
                    dom.history_box.as_ref(),
                    self.active_agent_id.as_deref(),
                );
            }
            "n" if key.modifiers & MOD_CTRL != 0 => {
                self.start_fresh_view(surface, dom);
                return true;
            }
            _ => {}
        }

        if self.bottom_panel.is_focused() {
            return self.handle_panel_key(surface, dom, key);
        }

        if !self.composer.focused {
            return match key.code.as_str() {
                "Up" | "k" => {
                    self.history.scroll_by(
                        surface,
                        dom.history_box.as_ref(),
                        self.active_agent_id.as_deref(),
                        -3,
                    );
                    true
                }
                "Down" | "j" => {
                    self.history.scroll_by(
                        surface,
                        dom.history_box.as_ref(),
                        self.active_agent_id.as_deref(),
                        3,
                    );
                    true
                }
                "Enter" | " " => self.history.toggle_latest_visible(
                    surface,
                    dom.history_box.as_ref(),
                    self.active_agent_id.as_deref(),
                ),
                "i" | "Esc" => {
                    self.composer.focused = true;
                    surface.focus(&dom.composer.input);
                    true
                }
                _ => false,
            };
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
        match action {
            ComposerAction::Ignored => false,
            ComposerAction::Redraw => true,
            ComposerAction::Submit => {
                self.submit_composer(surface, dom);
                true
            }
            ComposerAction::WithdrawInbox => {
                self.withdraw_inbox(dom);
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
                    self.interrupt_agent(surface, &id);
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

    fn handle_panel_key(&mut self, surface: &Surface, dom: &mut ChatDom, key: &KeyEvent) -> bool {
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
                );
                true
            }
            PanelAction::ScrollUp => {
                self.history.scroll_by(
                    surface,
                    dom.history_box.as_ref(),
                    self.active_agent_id.as_deref(),
                    -12,
                );
                true
            }
            PanelAction::ScrollDown => {
                self.history.scroll_by(
                    surface,
                    dom.history_box.as_ref(),
                    self.active_agent_id.as_deref(),
                    12,
                );
                true
            }
        }
    }

    fn interrupt_agent(&mut self, surface: &Surface, id: &str) {
        if let Err(err) =
            ui::rpc_json::<_, Value>(CLIENT_TARGET, &json!({ "op": "interrupt", "agent_id": id }))
        {
            self.last_error = Some(err.clone());
            surface.toast(LogLevel::Error, &err);
        } else {
            surface.toast(LogLevel::Info, "已中断运行");
        }
    }

    fn start_fresh_view(&mut self, surface: &Surface, dom: &mut ChatDom) {
        self.switch_selected_agent(surface, dom, None);
        let _ = ui::topic_set_json(surface, TOPIC_ACTIVE_AGENT, &Value::Null);
    }

    fn submit_composer(&mut self, surface: &Surface, dom: &mut ChatDom) {
        let slash_sel = self.composer.slash_selected as u32;
        let Some((text, staged)) = self.composer.take_submission() else {
            return;
        };
        dom.composer.set_value("");
        self.last_error = None;
        self.history.scroll_to_bottom(
            surface,
            dom.history_box.as_ref(),
            self.active_agent_id.as_deref(),
        );

        if text.trim_start().starts_with('/') && staged.is_empty() {
            self.dispatch_slash(surface, dom, &text, slash_sel);
            return;
        }

        let scope = self
            .active_agent_id
            .as_deref()
            .unwrap_or("draft")
            .to_string();
        let media = match self.upload_staged(&scope, &staged) {
            Ok(handles) => handles,
            Err(err) => {
                self.last_error = Some(err.clone());
                surface.toast(LogLevel::Error, &err);
                return;
            }
        };

        self.optimistic_busy = true;
        if let Some(id) = self.active_agent_id.clone() {
            if let Err(err) = ui::rpc_json::<_, Value>(
                CLIENT_TARGET,
                &json!({ "op": "send_chat", "agent_id": id, "text": text, "media": media }),
            ) {
                self.optimistic_busy = false;
                self.last_error = Some(err.clone());
                surface.toast(LogLevel::Error, &err);
                return;
            }
            self.refresh_live_state();
            let count = self.live_state.row_count;
            let box_node = dom.ensure_history_box(surface);
            self.history.apply_step(
                surface,
                Some(box_node),
                self.active_agent_id.as_deref(),
                count,
                &StepMove::Live,
            );
            return;
        }

        match ui::rpc_json::<_, AgentInfo>(
            CLIENT_TARGET,
            &json!({
                "op": "start_agent",
                "name": "",
                "model": self.pending_model,
                "effort": null,
                "text": text,
                "media": media,
            }),
        ) {
            Ok(agent) => {
                let id = agent.id;
                if self.pending_model.take().is_some() {
                    pending_model::set(None);
                }
                self.switch_selected_agent(surface, dom, Some(id.clone()));
                self.optimistic_busy = true;
                let _ = ui::topic_set_json(surface, TOPIC_ACTIVE_AGENT, &id);
            }
            Err(err) => {
                self.optimistic_busy = false;
                self.last_error = Some(err.clone());
                surface.toast(LogLevel::Error, &err);
            }
        }
    }

    fn upload_staged(
        &self,
        scope: &str,
        staged: &[StagedAttachment],
    ) -> Result<Vec<String>, String> {
        let mut out = Vec::with_capacity(staged.len());
        for item in staged {
            if let Some(url) = &item.existing_url {
                out.push(url.clone());
            } else if let Some(b64) = &item.bytes_base64 {
                let reply = ui::rpc_json::<_, Value>(
                    CLIENT_TARGET,
                    &json!({
                        "op": "upload_media_bytes",
                        "scope": scope,
                        "bytes_base64": b64,
                    }),
                )?;
                if let Some(handle) = reply["handle"].as_str() {
                    out.push(handle.to_string());
                }
            }
        }
        Ok(out)
    }

    fn dispatch_slash(
        &mut self,
        surface: &Surface,
        dom: &mut ChatDom,
        raw_line: &str,
        selected: u32,
    ) {
        let ans = ui::rpc_json::<_, Option<SlashAnswer>>(
            CLIENT_TARGET,
            &json!({ "op": "resolve_slash", "line": raw_line, "selected": selected }),
        )
        .ok()
        .flatten();

        match route_slash_answer(ans.as_ref(), self.active_agent_id.is_some()) {
            SlashRouteDecision::Unknown => {
                self.last_error = Some("未知指令，输入 /help 查看所有可用指令".into());
            }
            SlashRouteDecision::Help => {
                self.show_help = true;
            }
            SlashRouteDecision::Bundles => {
                let _ = surface.request_host_action(HostAction::OpenManager);
            }
            SlashRouteDecision::Exit => {
                let _ = surface.request_host_action(HostAction::Quit);
            }
            SlashRouteDecision::Reload => {
                match ui::rpc_json::<_, Value>(CLIENT_TARGET, &json!({ "op": "reload_config" })) {
                    Ok(v) => {
                        let summary = v["summary"].as_str().unwrap_or("配置已重载");
                        surface.toast(LogLevel::Info, summary);
                    }
                    Err(err) => self.last_error = Some(err),
                }
            }
            SlashRouteDecision::NewAgent { name } if name.is_empty() => {
                self.start_fresh_view(surface, dom);
            }
            SlashRouteDecision::NewAgent { name } => match ui::rpc_json::<_, AgentInfo>(
                CLIENT_TARGET,
                &json!({
                    "op": "create_agent",
                    "name": name,
                    "model": self.pending_model,
                    "effort": null,
                }),
            ) {
                Ok(agent) => {
                    let id = agent.id;
                    if self.pending_model.take().is_some() {
                        pending_model::set(None);
                    }
                    self.switch_selected_agent(surface, dom, Some(id.clone()));
                    let _ = ui::topic_set_json(surface, TOPIC_ACTIVE_AGENT, &id);
                }
                Err(err) => self.last_error = Some(err),
            },
            SlashRouteDecision::OpenModelsModal => {
                let _ = surface.open_modal(ROUTE_MODELS, None);
            }
            SlashRouteDecision::SetModel { model } => {
                if let Some(id) = self.active_agent_id.clone() {
                    if let Err(err) = ui::rpc_json::<_, Value>(
                        CLIENT_TARGET,
                        &json!({ "op": "set_model", "agent_id": id, "model": model }),
                    ) {
                        self.last_error = Some(err);
                    }
                } else {
                    self.pending_model = Some(model.clone());
                    pending_model::set(Some(model));
                }
            }
            SlashRouteDecision::NeedsAgent(name) => {
                self.last_error = Some(format!("/{name} 需要先选择或创建会话"));
            }
            SlashRouteDecision::RunOnAgent(line) => {
                if let Err(err) = ui::rpc_json::<_, Value>(
                    CLIENT_TARGET,
                    &json!({
                        "op": "run_slash",
                        "agent_id": self.active_agent_id,
                        "line": line,
                    }),
                ) {
                    self.last_error = Some(err);
                }
            }
        }
    }

    fn withdraw_inbox(&mut self, dom: &ChatDom) {
        let Some(id) = self.active_agent_id.as_deref() else {
            return;
        };
        if let Ok(Some(reply)) = ui::rpc_json::<_, Option<WithdrawReply>>(
            CLIENT_TARGET,
            &json!({ "op": "withdraw", "agent_id": id }),
        ) {
            self.composer.clear();
            if !reply.text.is_empty() {
                self.composer.set_text(reply.text, &self.commands);
            }
            for url in reply.media {
                self.composer.attach_existing_url(url);
            }
            dom.composer.set_value(&self.composer.input);
            self.refresh_live_state();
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

    pub(crate) fn active_agent(&self) -> Option<&AgentInfo> {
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
