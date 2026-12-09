//! `TuiView` implementation for `ride-std-chat-tui` (`/chat`).

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ride_tui_sdk::host_api;
use ride_tui_sdk::types::{KeyEvent, LogLevel, MouseEvent, TuiEvent};
use ride_tui_sdk::view::{RenderContext, TuiView};
use ride_tui_widgets::text::clip_display_width;
use ride_tui_widgets::theme::{BG, BORDER_FG, RIDE_ORANGE, TEXT_FG};
use serde_json::{Value, json};

use crate::composer::{ComposerAction, ComposerState};
use crate::history::HistoryState;
use crate::model::{
    AgentInfo, CLIENT_BUNDLE, CLIENT_MODULE, CLIENT_STREAM, ClientSnapshot, ClientStreamEvent,
    LiveState, SlashCommandItem, TOPIC_ACTIVE_AGENT, WithdrawReply, translate_agent_status,
};

const ROUTE_WORKSPACE: &str = "/m/ride-std/ride-std-workspace-ui/workspace";
const ROUTE_MODELS: &str = "/m/ride-std/ride-std-workspace/models";
const ROUTE_PERSONA: &str = "/m/ride-std/ride-std-persona/persona";

#[derive(Default)]
pub struct ChatView {
    stream_sub: Option<u64>,
    agents: Vec<AgentInfo>,
    commands: Vec<SlashCommandItem>,
    active_agent_id: Option<String>,
    live_state: LiveState,
    history: HistoryState,
    composer: ComposerState,
    chip_spans: Vec<(u16, u16, HeaderAction)>,
}

#[derive(Clone, Copy)]
enum HeaderAction {
    OpenWorkspace,
    OpenModels,
    OpenPersona,
    NewChat,
}

impl TuiView for ChatView {
    fn handle_event(&mut self, event: TuiEvent) -> Result<bool, String> {
        match event {
            TuiEvent::Mount { .. } => {
                self.init_session();
                Ok(true)
            }
            TuiEvent::Activate(_) => {
                self.sync_active_topic();
                Ok(true)
            }
            TuiEvent::TopicChanged {
                topic,
                payload_json,
            } => {
                if topic == TOPIC_ACTIVE_AGENT {
                    let next = serde_json::from_str::<Option<String>>(&payload_json)
                        .ok()
                        .flatten()
                        .filter(|s| !s.is_empty());
                    if next != self.active_agent_id {
                        self.switch_selected_agent(next);
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            TuiEvent::StreamData {
                sub_id,
                payload_json,
            } => {
                if Some(sub_id) == self.stream_sub {
                    return Ok(self.apply_stream_payload(&payload_json));
                }
                Ok(false)
            }
            TuiEvent::Key(key) => Ok(self.on_key(&key)),
            TuiEvent::Paste(text) => {
                if self.composer.focused && !text.is_empty() {
                    self.composer.editor.insert(&text);
                    return Ok(true);
                }
                Ok(false)
            }
            TuiEvent::Mouse(mouse) => Ok(self.on_mouse(&mouse)),
            TuiEvent::Resize(_) | TuiEvent::ThemeChanged(_) => Ok(true),
            TuiEvent::Deactivate | TuiEvent::Tick(_) => Ok(false),
        }
    }

    fn render(&mut self, frame: &mut Frame, ctx: &mut RenderContext) -> Result<(), String> {
        ctx.capturing_text_input = self.composer.focused;
        let area = frame.area();
        if area.width < 12 || area.height < 6 {
            return Ok(());
        }

        let slash = self.composer.matching_slash_commands(&self.commands);
        let composer_h = self
            .composer
            .desired_height(area.width, &self.live_state.inbox, !slash.is_empty())
            .min(area.height.saturating_sub(4));
        let chunks = Layout::vertical([
            Constraint::Length(2),
            Constraint::Min(2),
            Constraint::Length(composer_h),
        ])
        .split(area);

        self.render_header(frame.buffer_mut(), chunks[0]);
        self.history.render_viewport(
            frame.buffer_mut(),
            chunks[1],
            self.active_agent_id.as_deref(),
        );
        if let Some(pos) = self.composer.render(
            frame.buffer_mut(),
            chunks[2],
            &self.live_state.inbox,
            self.live_state.busy,
            self.live_state.state_label.as_deref(),
            &slash,
        ) {
            frame.set_cursor_position(pos);
        }
        Ok(())
    }
}

impl ChatView {
    fn init_session(&mut self) {
        if self.stream_sub.is_none()
            && let Ok(sub_id) =
                host_api::stream_open(CLIENT_BUNDLE, CLIENT_MODULE, CLIENT_STREAM, None)
        {
            self.stream_sub = Some(sub_id);
        }
        if let Ok(snap) = host_api::rpc_call_json::<_, ClientSnapshot>(
            CLIENT_BUNDLE,
            CLIENT_MODULE,
            "kernel::module_rpc",
            &json!({ "op": "snapshot" }),
        ) {
            self.agents = snap.agents;
            self.commands = snap.commands;
            self.active_agent_id = snap.selected;
            self.live_state = snap.live_state;
            self.history.reset(self.live_state.row_count);
        }
        self.sync_active_topic();
    }

    fn sync_active_topic(&mut self) {
        if let Ok(Some(Some(id))) = host_api::topic_get_json::<Option<String>>(TOPIC_ACTIVE_AGENT)
            && !id.is_empty()
            && Some(&id) != self.active_agent_id.as_ref()
        {
            self.switch_selected_agent(Some(id));
            return;
        }
        if let Some(id) = self.active_agent_id.as_deref() {
            let _ = host_api::topic_set_json(TOPIC_ACTIVE_AGENT, &id);
        }
    }

    fn switch_selected_agent(&mut self, next: Option<String>) {
        self.active_agent_id = next.clone();
        match next {
            Some(id) => {
                let _ = host_api::rpc_call_json::<_, Value>(
                    CLIENT_BUNDLE,
                    CLIENT_MODULE,
                    "kernel::module_rpc",
                    &json!({ "op": "select", "agent_id": id }),
                );
            }
            None => {
                let _ = host_api::rpc_call_json::<_, Value>(
                    CLIENT_BUNDLE,
                    CLIENT_MODULE,
                    "kernel::module_rpc",
                    &json!({ "op": "unselect" }),
                );
            }
        }
        self.refresh_live_state();
        self.history.reset(self.live_state.row_count);
    }

    fn refresh_live_state(&mut self) {
        if let Ok(live) = host_api::rpc_call_json::<_, LiveState>(
            CLIENT_BUNDLE,
            CLIENT_MODULE,
            "kernel::module_rpc",
            &json!({ "op": "live_state" }),
        ) {
            self.live_state = live;
        }
    }

    fn apply_stream_payload(&mut self, payload_json: &str) -> bool {
        let Ok(ev) = serde_json::from_str::<ClientStreamEvent>(payload_json) else {
            return false;
        };
        match ev {
            ClientStreamEvent::Agents { data } => {
                self.agents = data;
                true
            }
            ClientStreamEvent::Models => false,
            ClientStreamEvent::Commands { data } => {
                self.commands = data;
                true
            }
            ClientStreamEvent::ConversationStep {
                selected,
                step,
                live,
            } => {
                if selected != self.active_agent_id {
                    self.active_agent_id = selected;
                    self.history.reset(live.row_count);
                } else {
                    self.history.apply_step(live.row_count, &step);
                }
                self.live_state = live;
                true
            }
            ClientStreamEvent::Error { error } => {
                if let Some(msg) = error.message {
                    host_api::toast(LogLevel::Error, &msg);
                }
                false
            }
        }
    }

    fn on_key(&mut self, key: &KeyEvent) -> bool {
        match key.code.as_str() {
            "F2" => {
                let _ = host_api::open_modal(ROUTE_WORKSPACE, None);
                return true;
            }
            "F3" => {
                let _ = host_api::open_modal(ROUTE_MODELS, None);
                return true;
            }
            "F4" => {
                let _ = host_api::open_modal(ROUTE_PERSONA, None);
                return true;
            }
            "F6" => {
                self.composer.focused = !self.composer.focused;
                return true;
            }
            "PageUp" => {
                self.history.scroll_up(8);
                return true;
            }
            "PageDown" => {
                self.history.scroll_down(8);
                return true;
            }
            "t" if key.has_ctrl() => return self.history.toggle_latest_visible().is_some(),
            "n" if key.has_ctrl() => {
                self.switch_selected_agent(None);
                let _ = host_api::topic_set_json(TOPIC_ACTIVE_AGENT, &serde_json::Value::Null);
                return true;
            }
            "Esc" => return self.handle_escape(),
            _ => {}
        }

        if !self.composer.focused {
            return self.handle_history_key(key);
        }

        match self.composer.handle_key(key) {
            ComposerAction::Ignored => false,
            ComposerAction::Redraw => true,
            ComposerAction::Submit(text) => {
                self.submit_prompt(&text);
                true
            }
            ComposerAction::WithdrawInbox => {
                self.withdraw_inbox();
                true
            }
        }
    }

    fn handle_escape(&mut self) -> bool {
        if self.live_state.busy {
            let _ = host_api::rpc_call_json::<_, Value>(
                CLIENT_BUNDLE,
                CLIENT_MODULE,
                "kernel::module_rpc",
                &json!({ "op": "interrupt", "agent_id": self.active_agent_id }),
            );
            host_api::toast(LogLevel::Info, "已中断当前回复");
            return true;
        }
        if !self.composer.focused {
            self.composer.focused = true;
            return true;
        }
        false
    }

    fn handle_history_key(&mut self, key: &KeyEvent) -> bool {
        match key.code.as_str() {
            "Up" | "k" => {
                self.history.scroll_up(2);
                true
            }
            "Down" | "j" => {
                self.history.scroll_down(2);
                true
            }
            "Enter" | " " => self.history.toggle_latest_visible().is_some(),
            "i" => {
                self.composer.focused = true;
                true
            }
            _ => false,
        }
    }

    fn on_mouse(&mut self, mouse: &MouseEvent) -> bool {
        match mouse.kind.as_str() {
            "scroll-up" => {
                self.history.scroll_up(3);
                true
            }
            "scroll-down" => {
                self.history.scroll_down(3);
                true
            }
            "down" if mouse.button == "left" => {
                if mouse.y == 0 {
                    for &(x0, x1, action) in &self.chip_spans {
                        if mouse.x >= x0 && mouse.x < x1 {
                            self.run_header_action(action);
                            return true;
                        }
                    }
                }
                self.history.toggle_at_y(mouse.y).is_some()
            }
            _ => false,
        }
    }

    fn run_header_action(&mut self, action: HeaderAction) {
        match action {
            HeaderAction::OpenWorkspace => {
                let _ = host_api::open_modal(ROUTE_WORKSPACE, None);
            }
            HeaderAction::OpenModels => {
                let _ = host_api::open_modal(ROUTE_MODELS, None);
            }
            HeaderAction::OpenPersona => {
                let _ = host_api::open_modal(ROUTE_PERSONA, None);
            }
            HeaderAction::NewChat => {
                self.switch_selected_agent(None);
                let _ = host_api::topic_set_json(TOPIC_ACTIVE_AGENT, &serde_json::Value::Null);
            }
        }
    }

    fn submit_prompt(&mut self, text: &str) {
        self.history.jump_to_bottom();
        if text.starts_with('/') {
            let res = host_api::rpc_call_json::<_, Value>(
                CLIENT_BUNDLE,
                CLIENT_MODULE,
                "kernel::module_rpc",
                &json!({ "op": "run_slash", "agent_id": self.active_agent_id, "line": text }),
            );
            if let Err(err) = res {
                host_api::toast(LogLevel::Error, &err);
            }
            return;
        }
        if let Some(id) = self.active_agent_id.clone() {
            if let Err(err) = host_api::rpc_call_json::<_, Value>(
                CLIENT_BUNDLE,
                CLIENT_MODULE,
                "kernel::module_rpc",
                &json!({ "op": "send_chat", "agent_id": id, "text": text, "media": [] }),
            ) {
                host_api::toast(LogLevel::Error, &err);
                return;
            }
            self.refresh_live_state();
            self.history
                .apply_step(self.live_state.row_count, &crate::model::StepMove::Live);
            return;
        }
        match host_api::rpc_call_json::<_, AgentInfo>(
            CLIENT_BUNDLE,
            CLIENT_MODULE,
            "kernel::module_rpc",
            &json!({ "op": "start_agent", "name": "", "model": null, "effort": null, "text": text, "media": [] }),
        ) {
            Ok(agent) => {
                let id = agent.id;
                self.active_agent_id = Some(id.clone());
                let _ = host_api::topic_set_json(TOPIC_ACTIVE_AGENT, &id);
                self.refresh_live_state();
                self.history.reset(self.live_state.row_count);
            }
            Err(err) => host_api::toast(LogLevel::Error, &err),
        }
    }

    fn withdraw_inbox(&mut self) {
        let Some(id) = self.active_agent_id.as_deref() else {
            return;
        };
        if let Ok(Some(reply)) = host_api::rpc_call_json::<_, Option<WithdrawReply>>(
            CLIENT_BUNDLE,
            CLIENT_MODULE,
            "kernel::module_rpc",
            &json!({ "op": "withdraw", "agent_id": id }),
        ) {
            self.composer.editor.set_text(reply.text);
            self.refresh_live_state();
        }
    }

    fn render_header(&mut self, buf: &mut ratatui::buffer::Buffer, area: Rect) {
        self.chip_spans.clear();
        let active = self
            .active_agent_id
            .as_deref()
            .and_then(|id| self.agents.iter().find(|a| a.id == id));

        let title = active.map_or("新对话", |a| a.name.as_str());
        let model = active.and_then(|a| a.model.as_deref()).unwrap_or("默认");
        let status = active
            .map(|a| translate_agent_status(&a.state_label))
            .unwrap_or("空闲");
        let tail = if self.history.is_following_tail() {
            ""
        } else {
            " [已滚动]"
        };

        let raw_left = format!("  {title} · {model} · {status}{tail}");
        let left_cap = if area.width >= 66 {
            (area.width as usize).saturating_sub(46).max(20)
        } else {
            area.width as usize
        };
        let left = clip_display_width(&raw_left, left_cap);
        let chips = [
            ("[F2 工作区]", HeaderAction::OpenWorkspace),
            ("[F3 模型]", HeaderAction::OpenModels),
            ("[F4 人设]", HeaderAction::OpenPersona),
            ("[新对话]", HeaderAction::NewChat),
        ];

        let mut spans = vec![Span::styled(
            left.clone(),
            Style::new().fg(TEXT_FG).bg(BG).bold(),
        )];
        let mut cur_x = unicode_width::UnicodeWidthStr::width(left.as_str()) as u16 + 2;
        for (label, action) in chips {
            let w = unicode_width::UnicodeWidthStr::width(label) as u16;
            if cur_x + w < area.width {
                spans.push(Span::raw("  "));
                self.chip_spans.push((cur_x, cur_x + w, action));
                spans.push(Span::styled(
                    label,
                    Style::new().fg(RIDE_ORANGE).bg(BG).bold(),
                ));
                cur_x += w + 2;
            }
        }

        buf.set_line(area.x, area.y, &Line::from(spans), area.width);
        if area.height > 1 {
            buf.set_stringn(
                area.x,
                area.y + 1,
                "─".repeat(area.width as usize),
                area.width as usize,
                Style::new().fg(BORDER_FG).bg(BG),
            );
        }
    }
}
