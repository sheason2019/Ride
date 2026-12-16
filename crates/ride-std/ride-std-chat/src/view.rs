//! Pure WIT `ride:ratatui@0.3.0` view controller for `ride-std-chat` (`/chat`).

use serde_json::{Value, json};

use crate::composer::{ComposerAction, ComposerState, StagedAttachment, detect_image_path};
use crate::dom::ChatDom;
use crate::help_card::HelpCard;
use crate::history::HistoryState;
use crate::model::{
    AgentInfo, CLIENT_BUNDLE, CLIENT_MODULE, CLIENT_STREAM, ClientSnapshot, ClientStreamEvent,
    CommandAction, LiveState, ROUTE_MODELS, ROUTE_PERSONA, ROUTE_WORKSPACE, SlashAnswer,
    SlashCommandItem, StepMove, TOPIC_ACTIVE_AGENT, TOPIC_PENDING_MODEL, WORKSPACE_BUNDLE,
    WORKSPACE_MODULE, WithdrawReply, WorkspaceMeta,
};
use crate::ride::ratatui::dom::Surface;
use crate::ride::ratatui::host;
use crate::ride::ratatui::types::{HostAction, KeyEvent, LogLevel, Tone, UiEvent};
use crate::sub_agent_panel::{SubAgentAction, SubAgentPanel};
use crate::ui;

const MOD_CTRL: u8 = 1 << 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlashRouteDecision {
    Unknown,
    Help,
    Bundles,
    Exit,
    Reload,
    NewAgent { name: String },
    OpenModelsModal,
    SetModel { model: String },
    NeedsAgent(String),
    RunOnAgent(String),
}

pub fn route_slash_answer(
    answer: Option<&SlashAnswer>,
    has_active_agent: bool,
) -> SlashRouteDecision {
    let Some(ans) = answer else {
        return SlashRouteDecision::Unknown;
    };
    if ans.scope.is_none() {
        return SlashRouteDecision::Unknown;
    }
    match ans.action {
        CommandAction::Help => SlashRouteDecision::Help,
        CommandAction::Bundles => SlashRouteDecision::Bundles,
        CommandAction::Exit => SlashRouteDecision::Exit,
        CommandAction::Reload => SlashRouteDecision::Reload,
        CommandAction::NewAgent => SlashRouteDecision::NewAgent {
            name: ans.args.trim().to_string(),
        },
        CommandAction::Models if ans.args.trim().is_empty() => SlashRouteDecision::OpenModelsModal,
        CommandAction::Models => {
            let model = ans
                .args
                .split_whitespace()
                .next()
                .unwrap_or_default()
                .to_string();
            if model.is_empty() {
                SlashRouteDecision::OpenModelsModal
            } else {
                SlashRouteDecision::SetModel { model }
            }
        }
        CommandAction::Agent => {
            if has_active_agent {
                SlashRouteDecision::RunOnAgent(ans.line.clone())
            } else {
                SlashRouteDecision::NeedsAgent(ans.name.clone())
            }
        }
    }
}

#[derive(Default)]
pub struct ChatView {
    pub(crate) stream_sub: Option<u64>,
    pub(crate) agents: Vec<AgentInfo>,
    pub(crate) commands: Vec<SlashCommandItem>,
    pub(crate) active_agent_id: Option<String>,
    pub(crate) pending_model: Option<String>,
    pub(crate) workspace_meta: WorkspaceMeta,
    pub(crate) live_state: LiveState,
    pub(crate) history: HistoryState,
    pub(crate) composer: ComposerState,
    pub(crate) sub_agents: SubAgentPanel,
    pub(crate) optimistic_busy: bool,
    pub(crate) esc_armed: bool,
    pub(crate) show_help: bool,
    pub(crate) last_error: Option<String>,
}

pub async fn run_surface(surface: Surface) {
    let mut view = ChatView::default();
    let mut dom = ChatDom::mount(&surface, &view);
    let mut events = surface.events().await;
    while let Some(ev) = events.next().await {
        let handled = view.on_event(&surface, &mut dom, ev);
        surface.commit();
        surface.ack(handled);
    }
}

impl ChatView {
    fn on_event(&mut self, surface: &Surface, dom: &mut ChatDom, event: UiEvent) -> bool {
        match event {
            UiEvent::Mount(_) => {
                self.init_session(surface, dom);
                dom.sync_chrome(surface, self);
                surface.focus(&dom.composer.input);
                true
            }
            UiEvent::Activate(_) => {
                self.sync_topics(surface, dom);
                self.fetch_workspace_meta();
                dom.sync_chrome(surface, self);
                if self.composer.focused && !self.sub_agents.is_focused() {
                    surface.focus(&dom.composer.input);
                }
                true
            }
            UiEvent::TopicChanged((topic, payload_json)) => {
                let changed = self.on_topic_changed(surface, dom, &topic, &payload_json);
                if changed {
                    dom.sync_chrome(surface, self);
                }
                changed
            }
            UiEvent::StreamData((sub_id, payload_json)) => {
                Some(sub_id) == self.stream_sub
                    && self.apply_stream_payload(surface, dom, &payload_json)
            }
            UiEvent::ViewportChanged(vr) => {
                if vr.id == "history" {
                    self.history.sync_viewport(
                        surface,
                        dom.history_list.as_ref(),
                        self.active_agent_id.as_deref(),
                        vr.start,
                        vr.end,
                        vr.total,
                    );
                    dom.sync_status(self);
                    return true;
                }
                false
            }
            UiEvent::Toggle((id, collapsed)) => {
                self.history
                    .set_activity_open(surface, dom.history_list.as_ref(), &id, collapsed)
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
                    dom.sync_chrome(surface, self);
                    return true;
                }
                false
            }
            UiEvent::Key(key) => {
                let h = self.on_key(surface, dom, &key);
                if h {
                    dom.sync_chrome(surface, self);
                }
                h
            }
            UiEvent::Paste(text) => {
                let h = self.on_paste(surface, dom, &text);
                if h {
                    dom.sync_chrome(surface, self);
                }
                h
            }
            UiEvent::Resize(_) => true,
            _ => false,
        }
    }

    fn init_session(&mut self, surface: &Surface, dom: &mut ChatDom) {
        if self.stream_sub.is_none()
            && let Ok(sub_id) =
                surface.stream_open(CLIENT_BUNDLE, CLIENT_MODULE, CLIENT_STREAM, None)
        {
            self.stream_sub = Some(sub_id);
        }
        if let Ok(snap) = ui::rpc_json::<_, ClientSnapshot>(
            CLIENT_BUNDLE,
            CLIENT_MODULE,
            &json!({ "op": "snapshot" }),
        ) {
            self.agents = snap.agents;
            self.commands = snap.commands;
            self.active_agent_id = snap.selected;
            self.live_state = snap.live_state;
            self.reset_history_with_list(surface, dom);
            self.sync_sub_agents();
        }
        self.fetch_workspace_meta();
        self.sync_topics(surface, dom);
    }

    fn reset_history_with_list(&mut self, surface: &Surface, dom: &mut ChatDom) {
        let count = self.live_state.row_count;
        self.history.row_count = count;
        if count > 0 {
            let list = dom.ensure_history_list(surface, count as u32, true);
            self.history
                .reset(surface, Some(list), self.active_agent_id.as_deref(), count);
        } else {
            self.history
                .reset(surface, None, self.active_agent_id.as_deref(), 0);
        }
    }

    fn fetch_workspace_meta(&mut self) {
        if let Ok((200, body)) =
            host::ext_http(WORKSPACE_BUNDLE, WORKSPACE_MODULE, "GET", "/meta", &[], &[])
            && let Ok(meta) = serde_json::from_slice::<WorkspaceMeta>(&body)
        {
            self.workspace_meta = meta;
        }
    }

    fn sync_topics(&mut self, surface: &Surface, dom: &mut ChatDom) {
        if let Ok(Some(Some(model))) = host::topic_get(TOPIC_PENDING_MODEL)
            .map(|o| o.and_then(|raw| serde_json::from_str::<Option<String>>(&raw).ok()))
            && !model.is_empty()
        {
            self.pending_model = Some(model);
        }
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
            let next = serde_json::from_str::<Option<String>>(payload_json)
                .ok()
                .flatten()
                .filter(|s| !s.is_empty());
            if next != self.active_agent_id {
                self.switch_selected_agent(surface, dom, next);
                return true;
            }
        } else if topic == TOPIC_PENDING_MODEL {
            let next = serde_json::from_str::<Option<String>>(payload_json)
                .ok()
                .flatten()
                .filter(|s| !s.is_empty());
            if next != self.pending_model {
                self.pending_model = next;
                return true;
            }
        }
        false
    }

    fn sync_sub_agents(&mut self) {
        self.sub_agents
            .sync(self.active_agent_id.as_deref(), &self.agents);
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
                    CLIENT_BUNDLE,
                    CLIENT_MODULE,
                    &json!({ "op": "select", "agent_id": id }),
                );
            }
            None => {
                let _ = ui::rpc_json::<_, Value>(
                    CLIENT_BUNDLE,
                    CLIENT_MODULE,
                    &json!({ "op": "unselect" }),
                );
            }
        }
        self.refresh_live_state();
        self.reset_history_with_list(surface, dom);
        self.sync_sub_agents();
    }

    fn refresh_live_state(&mut self) {
        if let Ok(live) = ui::rpc_json::<_, LiveState>(
            CLIENT_BUNDLE,
            CLIENT_MODULE,
            &json!({ "op": "live_state" }),
        ) {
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
                self.sync_sub_agents();
                dom.sync_chrome(surface, self);
                true
            }
            ClientStreamEvent::Models => false,
            ClientStreamEvent::Commands { data } => {
                self.commands = data;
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
                    self.active_agent_id = selected;
                    self.reset_history_with_list(surface, dom);
                    self.sync_sub_agents();
                    dom.sync_chrome(surface, self);
                    return true;
                }
                let count = self.live_state.row_count;
                if count > 0 && dom.history_list.is_none() {
                    let _ =
                        dom.ensure_history_list(surface, count as u32, self.history.following_tail);
                    self.history.reset(
                        surface,
                        dom.history_list.as_ref(),
                        self.active_agent_id.as_deref(),
                        count,
                    );
                    dom.sync_chrome(surface, self);
                    return true;
                }
                let count_changed = self.history.apply_step(
                    surface,
                    dom.history_list.as_ref(),
                    self.active_agent_id.as_deref(),
                    count,
                    &step,
                );
                if live_changed || count_changed {
                    dom.sync_chrome(surface, self);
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

    fn on_paste(&mut self, _surface: &Surface, dom: &ChatDom, text: &str) -> bool {
        if !self.composer.focused || text.is_empty() {
            return false;
        }
        self.esc_armed = false;
        if let Some(path) = detect_image_path(text)
            && let Ok((200, body)) = host::ext_http(
                WORKSPACE_BUNDLE,
                WORKSPACE_MODULE,
                "POST",
                "/read_image",
                &[],
                serde_json::to_vec(&json!({ "path": path }))
                    .unwrap_or_default()
                    .as_slice(),
            )
            && let Ok(val) = serde_json::from_slice::<Value>(&body)
            && let Some(b64) = val["bytes_base64"].as_str()
        {
            self.composer.attach_base64(b64.to_string());
            dom.composer.set_value(&self.composer.input);
            return true;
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
                let _ = surface.open_modal(ROUTE_WORKSPACE, None);
                return true;
            }
            "F3" => {
                let _ = surface.open_modal(ROUTE_MODELS, None);
                return true;
            }
            "F4" => {
                let _ = surface.open_modal(ROUTE_PERSONA, None);
                return true;
            }
            "F6" => {
                self.sub_agents.blur();
                self.composer.focused = !self.composer.focused;
                if self.composer.focused {
                    surface.focus(&dom.composer.input);
                } else {
                    surface.blur();
                }
                return true;
            }
            "PageUp" => {
                if let Some(list) = dom.history_list.as_ref() {
                    list.scroll_by(-12);
                }
                self.history.following_tail = false;
                return true;
            }
            "PageDown" => {
                if let Some(list) = dom.history_list.as_ref() {
                    list.scroll_by(12);
                }
                return true;
            }
            "t" if key.modifiers & MOD_CTRL != 0 => {
                return self
                    .history
                    .toggle_latest_visible(surface, dom.history_list.as_ref());
            }
            "n" if key.modifiers & MOD_CTRL != 0 => {
                self.start_fresh_view(surface, dom);
                return true;
            }
            _ => {}
        }

        if self.sub_agents.is_focused() {
            return self.handle_subagent_key(surface, dom, key);
        }

        if !self.composer.focused {
            return match key.code.as_str() {
                "Up" | "k" => {
                    if let Some(list) = dom.history_list.as_ref() {
                        list.scroll_by(-3);
                    }
                    self.history.following_tail = false;
                    true
                }
                "Down" | "j" => {
                    if let Some(list) = dom.history_list.as_ref() {
                        list.scroll_by(3);
                    }
                    true
                }
                "Enter" | " " => self
                    .history
                    .toggle_latest_visible(surface, dom.history_list.as_ref()),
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
        let has_panel = self.sub_agents.height() > 0;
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
                let _ = surface.navigate(ROUTE_WORKSPACE, None);
                true
            }
            ComposerAction::FocusSubAgents => {
                self.sub_agents.focus();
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

    fn handle_subagent_key(
        &mut self,
        surface: &Surface,
        dom: &mut ChatDom,
        key: &KeyEvent,
    ) -> bool {
        match self.sub_agents.handle_key(key) {
            SubAgentAction::Ignored => false,
            SubAgentAction::Redraw => true,
            SubAgentAction::Blur => {
                self.composer.focused = true;
                surface.focus(&dom.composer.input);
                true
            }
            SubAgentAction::OpenAgent(id) => {
                self.composer.focused = true;
                surface.focus(&dom.composer.input);
                self.switch_selected_agent(surface, dom, Some(id.clone()));
                let _ = ui::topic_set_json(surface, TOPIC_ACTIVE_AGENT, &id);
                true
            }
            SubAgentAction::InterruptAgent(id) => {
                self.interrupt_agent(surface, &id);
                true
            }
            SubAgentAction::ScrollUp => {
                if let Some(list) = dom.history_list.as_ref() {
                    list.scroll_by(-12);
                }
                true
            }
            SubAgentAction::ScrollDown => {
                if let Some(list) = dom.history_list.as_ref() {
                    list.scroll_by(12);
                }
                true
            }
        }
    }

    fn interrupt_agent(&mut self, surface: &Surface, id: &str) {
        if let Err(err) = ui::rpc_json::<_, Value>(
            CLIENT_BUNDLE,
            CLIENT_MODULE,
            &json!({ "op": "interrupt", "agent_id": id }),
        ) {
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
        if let Some(list) = dom.history_list.as_ref() {
            list.scroll_to_bottom();
        }
        self.history.following_tail = true;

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
                CLIENT_BUNDLE,
                CLIENT_MODULE,
                &json!({ "op": "send_chat", "agent_id": id, "text": text, "media": media }),
            ) {
                self.optimistic_busy = false;
                self.last_error = Some(err.clone());
                surface.toast(LogLevel::Error, &err);
                return;
            }
            self.refresh_live_state();
            let count = self.live_state.row_count;
            let list = dom.ensure_history_list(surface, count as u32, true);
            self.history.apply_step(
                surface,
                Some(list),
                self.active_agent_id.as_deref(),
                count,
                &StepMove::Live,
            );
            return;
        }

        match ui::rpc_json::<_, AgentInfo>(
            CLIENT_BUNDLE,
            CLIENT_MODULE,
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
                    CLIENT_BUNDLE,
                    CLIENT_MODULE,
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
            CLIENT_BUNDLE,
            CLIENT_MODULE,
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
            SlashRouteDecision::Reload => match ui::rpc_json::<_, Value>(
                CLIENT_BUNDLE,
                CLIENT_MODULE,
                &json!({ "op": "reload_config" }),
            ) {
                Ok(v) => {
                    let summary = v["summary"].as_str().unwrap_or("配置已重载");
                    surface.toast(LogLevel::Info, summary);
                }
                Err(err) => self.last_error = Some(err),
            },
            SlashRouteDecision::NewAgent { name } if name.is_empty() => {
                self.start_fresh_view(surface, dom);
            }
            SlashRouteDecision::NewAgent { name } => match ui::rpc_json::<_, AgentInfo>(
                CLIENT_BUNDLE,
                CLIENT_MODULE,
                &json!({
                    "op": "create_agent",
                    "name": name,
                    "model": self.pending_model,
                    "effort": null,
                }),
            ) {
                Ok(agent) => {
                    let id = agent.id;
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
                        CLIENT_BUNDLE,
                        CLIENT_MODULE,
                        &json!({ "op": "set_model", "agent_id": id, "model": model }),
                    ) {
                        self.last_error = Some(err);
                    }
                } else {
                    self.pending_model = Some(model.clone());
                    let _ = ui::topic_set_json(surface, TOPIC_PENDING_MODEL, &model);
                }
            }
            SlashRouteDecision::NeedsAgent(name) => {
                self.last_error = Some(format!("/{name} 需要先选择或创建会话"));
            }
            SlashRouteDecision::RunOnAgent(line) => {
                if let Err(err) = ui::rpc_json::<_, Value>(
                    CLIENT_BUNDLE,
                    CLIENT_MODULE,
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
            CLIENT_BUNDLE,
            CLIENT_MODULE,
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
            workspace: self
                .workspace_meta
                .workspace_dir
                .clone()
                .unwrap_or_default(),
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
        if !self.composer.focused && !self.sub_agents.is_focused() {
            return Some(("历史浏览 · 按 i 或 Esc 返回输入", Tone::Muted));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::CommandScope;

    #[test]
    fn route_slash_answer_distinguishes_local_model_and_agent_actions() {
        assert_eq!(route_slash_answer(None, true), SlashRouteDecision::Unknown);
        let help = SlashAnswer {
            name: "help".into(),
            scope: Some(CommandScope::Local),
            action: CommandAction::Help,
            ..Default::default()
        };
        assert_eq!(
            route_slash_answer(Some(&help), false),
            SlashRouteDecision::Help
        );
        let models = SlashAnswer {
            name: "models".into(),
            args: "gpt-5".into(),
            scope: Some(CommandScope::Local),
            action: CommandAction::Models,
            ..Default::default()
        };
        assert_eq!(
            route_slash_answer(Some(&models), false),
            SlashRouteDecision::SetModel {
                model: "gpt-5".into()
            }
        );
    }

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
