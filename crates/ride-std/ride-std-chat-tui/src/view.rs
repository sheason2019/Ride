//! `TuiView` implementation for `ride-std-chat-tui` (`/chat`).

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ride_tui_sdk::host_api;
use ride_tui_sdk::types::{HostAction, KeyEvent, LogLevel, MouseEvent, TuiEvent};
use ride_tui_sdk::view::{RenderContext, TuiView};
use ride_tui_widgets::theme::WidgetTheme;
use serde_json::{Value, json};

use crate::composer::{ComposerAction, ComposerState, StagedAttachment, detect_image_path};
use crate::help_card::HelpCard;
use crate::history::{HistoryState, fetch_prompt_at};
use crate::inbox;
use crate::model::{
    AgentInfo, CLIENT_BUNDLE, CLIENT_MODULE, CLIENT_STREAM, ClientSnapshot, ClientStreamEvent,
    CommandAction, LiveState, PromptView, ROUTE_MODELS, ROUTE_PERSONA, ROUTE_WORKSPACE,
    SlashAnswer, SlashCommandItem, StepMove, TOPIC_ACTIVE_AGENT, TOPIC_PENDING_MODEL,
    WORKSPACE_BUNDLE, WORKSPACE_MODULE, WithdrawReply, WorkspaceMeta, now_utc_ms, spinner_frame,
};
use crate::status_bar::{self, StatusBarInput};
use crate::sub_agent_panel::{SubAgentAction, SubAgentPanel};

const EDITOR_HOLD_MS: u64 = 500;
const OPTIMISTIC_BUSY_MS: u64 = 2_000;
const STATUS_ROWS: u16 = 2;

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

pub struct ChatView {
    stream_sub: Option<u64>,
    theme: WidgetTheme,
    agents: Vec<AgentInfo>,
    commands: Vec<SlashCommandItem>,
    active_agent_id: Option<String>,
    pending_model: Option<String>,
    workspace_meta: WorkspaceMeta,
    live_state: LiveState,
    history: HistoryState,
    composer: ComposerState,
    sub_agents: SubAgentPanel,
    last_area: Rect,
    last_history_height: u16,
    last_composer_height: u16,
    held_editor: Option<(u16, u64)>,
    optimistic_busy_until: Option<u64>,
    tick_ms: u64,
    last_spinner_step: u64,
    esc_armed: bool,
    show_help: bool,
    last_error: Option<String>,
}

impl Default for ChatView {
    fn default() -> Self {
        Self {
            stream_sub: None,
            theme: WidgetTheme::DARK_DEFAULT,
            agents: Vec::new(),
            commands: Vec::new(),
            active_agent_id: None,
            pending_model: None,
            workspace_meta: WorkspaceMeta::default(),
            live_state: LiveState::default(),
            history: HistoryState::default(),
            composer: ComposerState::default(),
            sub_agents: SubAgentPanel::default(),
            last_area: Rect::default(),
            last_history_height: 16,
            last_composer_height: 3,
            held_editor: None,
            optimistic_busy_until: None,
            tick_ms: 0,
            last_spinner_step: 0,
            esc_armed: false,
            show_help: false,
            last_error: None,
        }
    }
}

impl TuiView for ChatView {
    fn handle_event(&mut self, event: TuiEvent) -> Result<bool, String> {
        match event {
            TuiEvent::Mount { theme, .. } => {
                self.theme = WidgetTheme::from_palette(&theme);
                self.history.invalidate_theme();
                self.init_session();
                Ok(true)
            }
            TuiEvent::Activate(_) => {
                self.sync_topics();
                self.fetch_workspace_meta();
                Ok(true)
            }
            TuiEvent::ThemeChanged(theme) => {
                self.theme = WidgetTheme::from_palette(&theme);
                self.history.invalidate_theme();
                Ok(true)
            }
            TuiEvent::TopicChanged {
                topic,
                payload_json,
            } => Ok(self.on_topic_changed(&topic, &payload_json)),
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
            TuiEvent::Paste(text) => Ok(self.on_paste(&text)),
            TuiEvent::Mouse(mouse) => Ok(self.on_mouse(&mouse)),
            TuiEvent::Resize(_) => Ok(true),
            TuiEvent::Tick(ms) => Ok(self.on_tick(ms)),
            TuiEvent::Deactivate => Ok(false),
        }
    }

    fn render(&mut self, frame: &mut Frame, ctx: &mut RenderContext) -> Result<(), String> {
        let aid = self.active_agent_id.clone();
        self.render_frame_with(frame, ctx, &|idx| {
            aid.as_deref().and_then(|id| fetch_prompt_at(id, idx))
        })
    }
}

impl ChatView {
    pub(crate) fn render_frame_with(
        &mut self,
        frame: &mut Frame,
        ctx: &mut RenderContext,
        fetch: &dyn Fn(usize) -> Option<PromptView>,
    ) -> Result<(), String> {
        ctx.capturing_text_input = self.composer.focused && !self.sub_agents.is_focused();
        let area = frame.area();
        self.last_area = area;
        if area.width < 12 || area.height < 6 {
            return Ok(());
        }

        let buf = frame.buffer_mut();

        let queue_lines = inbox::lines(&self.live_state.inbox, area.width as usize, &self.theme);
        let queue_h = queue_lines.len() as u16;
        let panel_h = self.sub_agents.height();
        let max_editor_h = area
            .height
            .saturating_sub(3 + STATUS_ROWS + queue_h + panel_h)
            .max(3);
        let natural_h = self
            .composer
            .desired_height(area.width, max_editor_h, &self.commands);
        let editor_h = match self.held_editor {
            Some((held, until)) if self.tick_ms < until => held.max(natural_h).min(max_editor_h),
            _ => natural_h,
        };
        self.last_composer_height = editor_h;

        let chunks = Layout::vertical([
            Constraint::Min(3),
            Constraint::Length(queue_h),
            Constraint::Length(editor_h),
            Constraint::Length(STATUS_ROWS),
            Constraint::Length(panel_h),
        ])
        .split(area);
        self.last_history_height = chunks[0].height;

        let bottom_fill = Rect::new(
            area.x,
            chunks[0].bottom(),
            area.width,
            area.bottom().saturating_sub(chunks[0].bottom()),
        );
        status_bar::fill_rect(buf, bottom_fill, self.theme.bg);

        let help_card = self.active_help_card();
        self.history.render_viewport_with(
            buf,
            chunks[0],
            self.active_agent_id.as_deref(),
            &self.theme,
            help_card.as_ref(),
            self.tick_ms,
            now_utc_ms(),
            fetch,
        );

        if queue_h > 0 {
            for (dy, line) in queue_lines.iter().enumerate() {
                let y = chunks[1].y + dy as u16;
                if y < chunks[1].y + chunks[1].height {
                    buf.set_line(chunks[1].x, y, line, chunks[1].width);
                }
            }
        }

        let top_meta = self.composer_top_meta();
        let meta_ref = top_meta.as_ref().map(|(txt, st)| (txt.as_str(), *st));
        let cursor_pos =
            self.composer
                .render(buf, chunks[2], &self.theme, meta_ref, &self.commands);

        status_bar::render(
            buf,
            chunks[3],
            &self.theme,
            &StatusBarInput {
                workspace: &self.workspace_meta,
                active_agent: self.active_agent(),
                pending_model: self.pending_model.as_deref(),
                last_error: self.last_error.as_deref(),
                busy_sub_agents: self.sub_agents.busy_count(),
                following_tail: self.history.is_following_tail(),
            },
        );
        if panel_h > 0 {
            self.sub_agents
                .render(buf, chunks[4], &self.theme, self.tick_ms);
        }
        if let Some(pos) = cursor_pos
            && ctx.capturing_text_input
        {
            frame.set_cursor_position(pos);
        }
        Ok(())
    }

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
            self.sync_sub_agents();
        }
        self.fetch_workspace_meta();
        self.sync_topics();
    }

    fn fetch_workspace_meta(&mut self) {
        if let Ok((200, body)) =
            host_api::ext_http(WORKSPACE_BUNDLE, WORKSPACE_MODULE, "GET", "/meta", &[], &[])
            && let Ok(meta) = serde_json::from_slice::<WorkspaceMeta>(&body)
        {
            self.workspace_meta = meta;
        }
    }

    fn sync_topics(&mut self) {
        if let Ok(Some(Some(model))) =
            host_api::topic_get_json::<Option<String>>(TOPIC_PENDING_MODEL)
            && !model.is_empty()
        {
            self.pending_model = Some(model);
        }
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

    fn on_topic_changed(&mut self, topic: &str, payload_json: &str) -> bool {
        if topic == TOPIC_ACTIVE_AGENT {
            let next = serde_json::from_str::<Option<String>>(payload_json)
                .ok()
                .flatten()
                .filter(|s| !s.is_empty());
            if next != self.active_agent_id {
                self.switch_selected_agent(next);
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

    fn switch_selected_agent(&mut self, next: Option<String>) {
        self.active_agent_id = next.clone();
        self.show_help = false;
        self.last_error = None;
        self.optimistic_busy_until = None;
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
        self.sync_sub_agents();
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
                self.sync_sub_agents();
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
                self.held_editor = None;
                self.optimistic_busy_until = None;
                if live.row_count > 0 {
                    self.show_help = false;
                }
                if selected != self.active_agent_id {
                    self.active_agent_id = selected;
                    self.history.reset(live.row_count);
                    self.sync_sub_agents();
                } else {
                    self.history.apply_step(live.row_count, &step);
                }
                self.live_state = live;
                true
            }
            ClientStreamEvent::Error { error } => {
                if let Some(msg) = error.message {
                    self.last_error = Some(msg.clone());
                    host_api::toast(LogLevel::Error, &msg);
                    return true;
                }
                false
            }
        }
    }

    fn is_busy(&self) -> bool {
        self.live_state.busy
            || self
                .optimistic_busy_until
                .is_some_and(|until| self.tick_ms < until)
    }

    fn on_tick(&mut self, ms: u64) -> bool {
        self.tick_ms = ms;
        let mut redraw = false;
        if let Some((_, until)) = self.held_editor
            && ms >= until
        {
            self.held_editor = None;
            redraw = true;
        }
        if let Some(until) = self.optimistic_busy_until
            && ms >= until
        {
            self.optimistic_busy_until = None;
            redraw = true;
        }
        let step = ms / 100;
        let spinner_moved = step != self.last_spinner_step;
        if spinner_moved {
            self.last_spinner_step = step;
        }
        let clock_dirty =
            spinner_moved && self.history.has_live_clock() && self.history.tick_clocks();
        let spinner_dirty =
            spinner_moved && (self.is_busy() || self.sub_agents.is_busy() || clock_dirty);
        redraw || clock_dirty || spinner_dirty
    }

    fn on_paste(&mut self, text: &str) -> bool {
        if !self.composer.focused || text.is_empty() {
            return false;
        }
        self.esc_armed = false;
        if let Some(path) = detect_image_path(text)
            && let Ok((200, body)) = host_api::ext_http(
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
            return true;
        }
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        self.composer.editor.insert(&normalized);
        self.composer.refresh_slash_state(&self.commands);
        true
    }

    fn on_key(&mut self, key: &KeyEvent) -> bool {
        if key.code != "Esc" {
            self.esc_armed = false;
        }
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
                self.sub_agents.blur();
                self.composer.focused = !self.composer.focused;
                return true;
            }
            "PageUp" => {
                self.history
                    .scroll_up(8, self.last_history_height.max(1) as usize);
                return true;
            }
            "PageDown" => {
                self.history
                    .scroll_down(8, self.last_history_height.max(1) as usize);
                return true;
            }
            "t" if key.has_ctrl() => return self.history.toggle_latest_visible().is_some(),
            "n" if key.has_ctrl() => {
                self.start_fresh_view();
                return true;
            }
            _ => {}
        }

        if self.sub_agents.is_focused() {
            return match self.sub_agents.handle_key(key) {
                SubAgentAction::Ignored => false,
                SubAgentAction::Redraw => true,
                SubAgentAction::Blur => {
                    self.composer.focused = true;
                    true
                }
                SubAgentAction::OpenAgent(id) => {
                    self.composer.focused = true;
                    self.switch_selected_agent(Some(id.clone()));
                    let _ = host_api::topic_set_json(TOPIC_ACTIVE_AGENT, &id);
                    true
                }
                SubAgentAction::InterruptAgent(id) => {
                    self.interrupt_agent(&id);
                    true
                }
                SubAgentAction::ScrollUp => {
                    self.history
                        .scroll_up(8, self.last_history_height.max(1) as usize);
                    true
                }
                SubAgentAction::ScrollDown => {
                    self.history
                        .scroll_down(8, self.last_history_height.max(1) as usize);
                    true
                }
            };
        }

        if !self.composer.focused {
            return self.handle_history_key(key);
        }

        let has_inbox = !self.live_state.inbox.is_empty();
        let has_panel = self.sub_agents.height() > 0;
        match self
            .composer
            .handle_key(key, &self.commands, self.is_busy(), has_inbox, has_panel)
        {
            ComposerAction::Ignored => false,
            ComposerAction::Redraw => true,
            ComposerAction::Submit => {
                self.submit_composer();
                true
            }
            ComposerAction::WithdrawInbox => {
                self.withdraw_inbox();
                true
            }
            ComposerAction::OpenWorkspace => {
                let _ = host_api::navigate(ROUTE_WORKSPACE, None);
                true
            }
            ComposerAction::FocusSubAgents => {
                self.sub_agents.focus();
                self.composer.focused = false;
                true
            }
            ComposerAction::Interrupt => {
                if let Some(id) = self.active_agent_id.clone() {
                    self.interrupt_agent(&id);
                }
                true
            }
            ComposerAction::ArmEsc => {
                if self.esc_armed {
                    self.composer.clear();
                    self.esc_armed = false;
                } else {
                    self.esc_armed = true;
                }
                true
            }
            ComposerAction::AttachClipboardImage => {
                match host_api::clipboard_read_image() {
                    Ok(Some(bytes)) => {
                        self.composer.attach_bytes(&bytes);
                    }
                    Ok(None) => host_api::toast(LogLevel::Info, "剪贴板中无可用图片"),
                    Err(err) => host_api::toast(LogLevel::Error, &err),
                }
                true
            }
        }
    }

    fn handle_history_key(&mut self, key: &KeyEvent) -> bool {
        let vh = self.last_history_height.max(1) as usize;
        match key.code.as_str() {
            "Up" | "k" => {
                self.history.scroll_up(2, vh);
                true
            }
            "Down" | "j" => {
                self.history.scroll_down(2, vh);
                true
            }
            "Enter" | " " => self.history.toggle_latest_visible().is_some(),
            "i" | "Esc" => {
                self.composer.focused = true;
                true
            }
            _ => false,
        }
    }

    fn on_mouse(&mut self, mouse: &MouseEvent) -> bool {
        let vh = self.last_history_height.max(1) as usize;
        match mouse.kind.as_str() {
            "scroll-up" => {
                self.history.scroll_up(3, vh);
                true
            }
            "scroll-down" => {
                self.history.scroll_down(3, vh);
                true
            }
            "down" if mouse.button == "left" => self.history.toggle_at_y(mouse.y).is_some(),
            _ => false,
        }
    }

    fn interrupt_agent(&mut self, id: &str) {
        if let Err(err) = host_api::rpc_call_json::<_, Value>(
            CLIENT_BUNDLE,
            CLIENT_MODULE,
            "kernel::module_rpc",
            &json!({ "op": "interrupt", "agent_id": id }),
        ) {
            self.last_error = Some(err.clone());
            host_api::toast(LogLevel::Error, &err);
        } else {
            host_api::toast(LogLevel::Info, "已中断运行");
        }
    }

    fn start_fresh_view(&mut self) {
        self.switch_selected_agent(None);
        let _ = host_api::topic_set_json(TOPIC_ACTIVE_AGENT, &Value::Null);
    }

    fn hold_editor(&mut self) {
        self.held_editor = Some((
            self.last_composer_height,
            self.tick_ms.saturating_add(EDITOR_HOLD_MS),
        ));
    }

    fn submit_composer(&mut self) {
        let slash_sel = self.composer.slash_selected as u32;
        let Some((text, staged)) = self.composer.take_submission() else {
            return;
        };
        self.last_error = None;
        self.hold_editor();
        self.history.jump_to_bottom();

        if text.trim_start().starts_with('/') && staged.is_empty() {
            self.dispatch_slash(&text, slash_sel);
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
                host_api::toast(LogLevel::Error, &err);
                return;
            }
        };

        self.optimistic_busy_until = Some(self.tick_ms.saturating_add(OPTIMISTIC_BUSY_MS));
        if let Some(id) = self.active_agent_id.clone() {
            if let Err(err) = host_api::rpc_call_json::<_, Value>(
                CLIENT_BUNDLE,
                CLIENT_MODULE,
                "kernel::module_rpc",
                &json!({ "op": "send_chat", "agent_id": id, "text": text, "media": media }),
            ) {
                self.optimistic_busy_until = None;
                self.last_error = Some(err.clone());
                host_api::toast(LogLevel::Error, &err);
                return;
            }
            self.refresh_live_state();
            self.history
                .apply_step(self.live_state.row_count, &StepMove::Live);
            return;
        }

        match host_api::rpc_call_json::<_, AgentInfo>(
            CLIENT_BUNDLE,
            CLIENT_MODULE,
            "kernel::module_rpc",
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
                let busy_until = self.optimistic_busy_until;
                self.switch_selected_agent(Some(id.clone()));
                self.optimistic_busy_until = busy_until;
                let _ = host_api::topic_set_json(TOPIC_ACTIVE_AGENT, &id);
            }
            Err(err) => {
                self.optimistic_busy_until = None;
                self.last_error = Some(err.clone());
                host_api::toast(LogLevel::Error, &err);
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
                let reply = host_api::rpc_call_json::<_, Value>(
                    CLIENT_BUNDLE,
                    CLIENT_MODULE,
                    "kernel::module_rpc",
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

    fn dispatch_slash(&mut self, raw_line: &str, selected: u32) {
        let ans = host_api::rpc_call_json::<_, Option<SlashAnswer>>(
            CLIENT_BUNDLE,
            CLIENT_MODULE,
            "kernel::module_rpc",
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
                let _ = host_api::request_host_action(HostAction::OpenManager);
            }
            SlashRouteDecision::Exit => {
                let _ = host_api::request_host_action(HostAction::Quit);
            }
            SlashRouteDecision::Reload => {
                match host_api::rpc_call_json::<_, Value>(
                    CLIENT_BUNDLE,
                    CLIENT_MODULE,
                    "kernel::module_rpc",
                    &json!({ "op": "reload_config" }),
                ) {
                    Ok(v) => {
                        let summary = v["summary"].as_str().unwrap_or("配置已重载");
                        host_api::toast(LogLevel::Info, summary);
                    }
                    Err(err) => self.last_error = Some(err),
                }
            }
            SlashRouteDecision::NewAgent { name } if name.is_empty() => {
                self.start_fresh_view();
            }
            SlashRouteDecision::NewAgent { name } => {
                match host_api::rpc_call_json::<_, AgentInfo>(
                    CLIENT_BUNDLE,
                    CLIENT_MODULE,
                    "kernel::module_rpc",
                    &json!({
                        "op": "create_agent",
                        "name": name,
                        "model": self.pending_model,
                        "effort": null,
                    }),
                ) {
                    Ok(agent) => {
                        let id = agent.id;
                        self.switch_selected_agent(Some(id.clone()));
                        let _ = host_api::topic_set_json(TOPIC_ACTIVE_AGENT, &id);
                    }
                    Err(err) => self.last_error = Some(err),
                }
            }
            SlashRouteDecision::OpenModelsModal => {
                let _ = host_api::open_modal(ROUTE_MODELS, None);
            }
            SlashRouteDecision::SetModel { model } => {
                if let Some(id) = self.active_agent_id.clone() {
                    if let Err(err) = host_api::rpc_call_json::<_, Value>(
                        CLIENT_BUNDLE,
                        CLIENT_MODULE,
                        "kernel::module_rpc",
                        &json!({ "op": "set_model", "agent_id": id, "model": model }),
                    ) {
                        self.last_error = Some(err);
                    }
                } else {
                    self.pending_model = Some(model.clone());
                    let _ = host_api::topic_set_json(TOPIC_PENDING_MODEL, &model);
                }
            }
            SlashRouteDecision::NeedsAgent(name) => {
                self.last_error = Some(format!("/{name} 需要先选择或创建会话"));
            }
            SlashRouteDecision::RunOnAgent(line) => {
                if let Err(err) = host_api::rpc_call_json::<_, Value>(
                    CLIENT_BUNDLE,
                    CLIENT_MODULE,
                    "kernel::module_rpc",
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
            self.composer.clear();
            if !reply.text.is_empty() {
                self.composer.set_text(reply.text);
            }
            for url in reply.media {
                self.composer.attach_existing_url(url);
            }
            self.refresh_live_state();
        }
    }

    fn active_help_card(&self) -> Option<HelpCard> {
        if !self.show_help {
            return None;
        }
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
        Some(HelpCard {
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
        })
    }

    fn active_agent(&self) -> Option<&AgentInfo> {
        self.active_agent_id
            .as_deref()
            .and_then(|id| self.agents.iter().find(|a| a.id == id))
    }

    fn composer_top_meta(&self) -> Option<(String, Style)> {
        if self.esc_armed {
            return Some((
                "再次按 Esc 清空草稿".into(),
                Style::new().fg(self.theme.warning),
            ));
        }
        if self.is_busy() {
            let label = match self.live_state.state_label.as_deref() {
                Some("compacting") => "正在压缩上下文…",
                _ => "正在回复…",
            };
            return Some((
                format!("{} {label}", spinner_frame(self.tick_ms)),
                Style::new().fg(self.theme.accent),
            ));
        }
        if !self.composer.focused && !self.sub_agents.is_focused() {
            return Some((
                "历史浏览 · 按 i 或 Esc 返回输入".into(),
                Style::new().fg(self.theme.muted),
            ));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::CommandScope;
    use ratatui::buffer::Buffer;
    use ride_tui_sdk::types::ThemePalette;

    #[test]
    fn route_slash_answer_maps_every_command_action() {
        let mk = |action, args: &str, scope| SlashAnswer {
            name: "cmd".into(),
            args: args.into(),
            line: format!("/cmd {args}"),
            scope,
            action,
        };
        assert_eq!(route_slash_answer(None, true), SlashRouteDecision::Unknown);
        assert_eq!(
            route_slash_answer(
                Some(&mk(CommandAction::Help, "", Some(CommandScope::Local))),
                false
            ),
            SlashRouteDecision::Help
        );
        assert_eq!(
            route_slash_answer(
                Some(&mk(CommandAction::Bundles, "", Some(CommandScope::Local))),
                false
            ),
            SlashRouteDecision::Bundles
        );
        assert_eq!(
            route_slash_answer(
                Some(&mk(CommandAction::Exit, "", Some(CommandScope::Local))),
                false
            ),
            SlashRouteDecision::Exit
        );
        assert_eq!(
            route_slash_answer(
                Some(&mk(CommandAction::Models, "", Some(CommandScope::Agent))),
                false
            ),
            SlashRouteDecision::OpenModelsModal
        );
        assert_eq!(
            route_slash_answer(
                Some(&mk(
                    CommandAction::Models,
                    "gpt-5",
                    Some(CommandScope::Agent)
                )),
                false
            ),
            SlashRouteDecision::SetModel {
                model: "gpt-5".into()
            }
        );
        assert_eq!(
            route_slash_answer(
                Some(&mk(CommandAction::Agent, "", Some(CommandScope::Agent))),
                false
            ),
            SlashRouteDecision::NeedsAgent("cmd".into())
        );
        assert_eq!(
            route_slash_answer(
                Some(&mk(CommandAction::Agent, "", Some(CommandScope::Agent))),
                true
            ),
            SlashRouteDecision::RunOnAgent("/cmd ".into())
        );
    }

    #[test]
    fn chat_view_renders_minimal_layout_in_light_and_dark_themes() {
        let mut view = ChatView {
            workspace_meta: WorkspaceMeta {
                workspace_dir: Some("/tmp/repo".into()),
                git_branch: Some("main".into()),
            },
            pending_model: Some("gpt-5".into()),
            ..Default::default()
        };
        let light = ThemePalette {
            is_light: true,
            bg: 0x00F6F6F6,
            fg: 0x001E2028,
            ..Default::default()
        };
        view.theme = WidgetTheme::from_palette(&light);
        let area = Rect::new(0, 0, 80, 20);
        let mut buf = Buffer::empty(area);
        status_bar::fill_rect(&mut buf, area, view.theme.bg);
        status_bar::render(
            &mut buf,
            Rect::new(0, 18, 80, 2),
            &view.theme,
            &StatusBarInput {
                workspace: &view.workspace_meta,
                active_agent: view.active_agent(),
                pending_model: view.pending_model.as_deref(),
                last_error: view.last_error.as_deref(),
                busy_sub_agents: view.sub_agents.busy_count(),
                following_tail: view.history.is_following_tail(),
            },
        );
        let mut row1 = String::new();
        let mut x = 0;
        while x < 80 {
            let sym = buf[(x, 18)].symbol();
            row1.push_str(sym);
            x += unicode_width::UnicodeWidthStr::width(sym).max(1) as u16;
        }
        assert!(row1.contains("/tmp/repo (main)"), "{row1}");
        assert!(row1.contains("(新会话) gpt-5"), "{row1}");
        assert_eq!(buf[(0, 18)].style().bg, Some(view.theme.bg));
    }

    #[test]
    fn chat_view_stream_sync_and_render_shows_user_prompt_and_assistant_reply() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut view = ChatView {
            active_agent_id: Some("agent-14bbfbb3".into()),
            ..Default::default()
        };
        view.history.reset(0);

        // Simulate `Agents` stream updating bottom status bar + `ConversationStep` with `Whole`.
        assert!(
            view.apply_stream_payload(
                &json!({
                    "type": "agents",
                    "data": [{
                        "id": "agent-14bbfbb3",
                        "name": "agent-14bbfbb3",
                        "model": "glm-5.3-flash-anthropic",
                    "state_label": "idle",
                    "status_label": "↑13.8k ↓212 · 13.8k/1M"
                }]
                })
                .to_string(),
            )
        );
        assert!(
            view.apply_stream_payload(
                &json!({
                    "type": "conversation_step",
                    "selected": "agent-14bbfbb3",
                    "step": { "kind": "whole" },
                    "live": {
                        "inbox": [],
                        "busy": false,
                        "state_label": "idle",
                        "started": true,
                        "row_count": 2
                    }
                })
                .to_string(),
            )
        );

        let prompts: Vec<PromptView> = vec![
            serde_json::from_value(json!({
                "id": "p0",
                "role": "User",
                "status": "Complete",
                "sender": null,
                "images": [],
                "parts": [{ "Content": { "text": "用户发送的问题文本", "image_sizes": [] } }]
            }))
            .unwrap(),
            serde_json::from_value(json!({
                "id": "p1",
                "role": "Assistant",
                "status": "Complete",
                "sender": null,
                "images": [],
                "parts": [{ "Content": { "text": "助手返回的完整回答", "image_sizes": [] } }]
            }))
            .unwrap(),
        ];

        let mut terminal = Terminal::new(TestBackend::new(80, 16)).unwrap();
        let mut ctx = RenderContext {
            width: 80,
            height: 16,
            force_full: true,
            capturing_text_input: false,
        };
        terminal
            .draw(|frame| {
                view.render_frame_with(frame, &mut ctx, &|i| prompts.get(i).cloned())
                    .unwrap();
            })
            .unwrap();
        let text = ride_tui_widgets::text::buffer_plain_text(
            terminal.backend().buffer(),
            Rect::new(0, 0, 80, 16),
        );
        assert!(text.contains("用户发送的问题文本"), "{text}");
        assert!(text.contains("助手返回的完整回答"), "{text}");
        assert!(
            text.contains("(agent-14bbfbb3) glm-5.3-flash-anthropic"),
            "{text}"
        );
        assert!(text.contains("↑13.8k ↓212 · 13.8k/1M"), "{text}");
        assert!(!text.contains("会话已就绪"), "{text}");
    }

    #[test]
    fn chat_view_exits_live_thinking_and_renders_reply_on_ticks_without_user_input() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let mut view = ChatView {
            active_agent_id: Some("agent-1".into()),
            ..Default::default()
        };
        view.history.reset(0);

        let user_prompt: PromptView = serde_json::from_value(json!({
            "id": "p0",
            "role": "User",
            "status": "Complete",
            "sender": null,
            "images": [],
            "parts": [{ "Content": { "text": "帮我检查这个问题", "image_sizes": [] } }]
        }))
        .unwrap();
        let streaming_thinking: PromptView = serde_json::from_value(json!({
            "id": "p1",
            "role": "Assistant",
            "status": "Streaming",
            "sender": null,
            "images": [],
            "parts": [{
                "Thinking": {
                    "text": "深度推理中",
                    "started_at": "2026-12-09T06:00:00Z",
                    "ended_at": null,
                    "ended": false
                }
            }]
        }))
        .unwrap();
        let finished_reply: PromptView = serde_json::from_value(json!({
            "id": "p1",
            "role": "Assistant",
            "status": "Complete",
            "sender": null,
            "images": [],
            "parts": [
                {
                    "Thinking": {
                        "text": "深度推理中",
                        "started_at": "2026-12-09T06:00:00Z",
                        "ended_at": "2026-12-09T06:00:02Z",
                        "ended": true
                    }
                },
                { "Content": { "text": "问题已定位并解决。", "image_sizes": [] } }
            ]
        }))
        .unwrap();

        let mut terminal = Terminal::new(TestBackend::new(80, 16)).unwrap();
        let mut ctx = RenderContext {
            width: 80,
            height: 16,
            force_full: true,
            capturing_text_input: false,
        };

        assert!(
            view.apply_stream_payload(
                &json!({
                    "type": "agents",
                    "data": [{
                        "id": "agent-1",
                        "name": "agent-1",
                        "model": "glm-5",
                        "busy": true,
                        "state_label": "answering"
                    }]
                })
                .to_string(),
            )
        );
        assert!(
            view.apply_stream_payload(
                &json!({
                    "type": "conversation_step",
                    "selected": "agent-1",
                    "step": { "kind": "moved", "data": { "listing": 2, "changed": [0, 1] } },
                    "live": {
                        "inbox": [],
                        "busy": true,
                        "state_label": "answering",
                        "started": true,
                        "row_count": 2
                    }
                })
                .to_string(),
            )
        );

        let step1 = [user_prompt.clone(), streaming_thinking];
        terminal
            .draw(|frame| {
                view.render_frame_with(frame, &mut ctx, &|i| step1.get(i).cloned())
                    .unwrap();
            })
            .unwrap();
        assert!(view.history.has_live_clock());

        assert!(view.on_tick(100));
        assert!(view.on_tick(200));

        assert!(
            view.apply_stream_payload(
                &json!({
                    "type": "conversation_step",
                    "selected": "agent-1",
                    "step": { "kind": "moved", "data": { "listing": null, "changed": [1] } },
                    "live": {
                        "inbox": [],
                        "busy": false,
                        "state_label": null,
                        "started": true,
                        "row_count": 2
                    }
                })
                .to_string(),
            )
        );
        assert!(
            view.apply_stream_payload(
                &json!({
                    "type": "agents",
                    "data": [{
                        "id": "agent-1",
                        "name": "agent-1",
                        "model": "glm-5",
                        "busy": false,
                        "state_label": "idle"
                    }]
                })
                .to_string(),
            )
        );
        let _ = view.on_tick(300);

        let step2 = [user_prompt, finished_reply];
        terminal
            .draw(|frame| {
                view.render_frame_with(frame, &mut ctx, &|i| step2.get(i).cloned())
                    .unwrap();
            })
            .unwrap();
        let text = ride_tui_widgets::text::buffer_plain_text(
            terminal.backend().buffer(),
            Rect::new(0, 0, 80, 16),
        );
        assert!(text.contains("帮我检查这个问题"), "{text}");
        assert!(text.contains("问题已定位并解决。"), "{text}");
        assert!(text.contains("空闲"), "{text}");
        assert!(!text.contains("正在回复"), "{text}");
        assert!(!view.history.has_live_clock());
    }

    fn find_cell_style(buf: &ratatui::buffer::Buffer, needle: &str) -> ratatui::style::Style {
        let area = buf.area;
        for y in area.y..area.bottom() {
            let row: String = (area.x..area.right())
                .map(|x| buf[(x, y)].symbol())
                .collect();
            if let Some(byte_idx) = row.find(needle) {
                let col = area.x + row[..byte_idx].chars().count() as u16;
                let c = &buf[(col, y)];
                return ratatui::style::Style::new()
                    .fg(c.fg)
                    .bg(c.bg)
                    .add_modifier(c.modifier);
            }
        }
        panic!("needle {needle:?} not found in buffer");
    }

    #[test]
    fn chat_view_preserves_markdown_highlight_colors_and_modifiers_in_final_cells() {
        use ratatui::Terminal;
        use ratatui::style::Modifier;
        use ride_tui_sdk::backend::VirtualBackend;
        use ride_tui_sdk::types::decode_color;

        let md_body = "\
# HeadingTitle\n\
\n\
Inline `code_sym`, **BoldTxt**, *EmTxt*, [LinkTxt](https://x.test).\n\
\n\
- BulletItem\n\
\n\
> QuoteTxt\n\
\n\
| TblHead | Val |\n\
|---|---|\n\
| a | b |\n\
\n\
```rust\n\
fn demo() { let s = \"ok\"; }\n\
```";

        let reply: PromptView = serde_json::from_value(json!({
            "id": "p-md",
            "role": "Assistant",
            "status": "Complete",
            "sender": null,
            "images": [],
            "parts": [
                { "Content": { "text": md_body, "image_sizes": [] } }
            ]
        }))
        .unwrap();

        for (label, theme) in [
            ("dark", WidgetTheme::DARK_DEFAULT),
            ("light", WidgetTheme::LIGHT_DEFAULT),
        ] {
            let mut view = ChatView {
                active_agent_id: Some("agent-1".into()),
                theme,
                show_help: false,
                ..Default::default()
            };
            assert!(
                view.apply_stream_payload(
                    &json!({
                        "type": "conversation_step",
                        "selected": "agent-1",
                        "step": { "kind": "moved", "data": { "listing": 1, "changed": [0] } },
                        "live": {
                            "inbox": [],
                            "busy": false,
                            "state_label": null,
                            "started": true,
                            "row_count": 1
                        }
                    })
                    .to_string()
                )
            );

            let mut terminal = Terminal::new(VirtualBackend::new(80, 28)).unwrap();
            let mut ctx = RenderContext {
                width: 80,
                height: 28,
                force_full: true,
                capturing_text_input: false,
            };
            terminal
                .draw(|frame| {
                    view.render_frame_with(frame, &mut ctx, &|i| (i == 0).then(|| reply.clone()))
                        .unwrap();
                })
                .unwrap();

            // Simulate the exact wire patch transport from WASM guest -> host buffer.
            let patch = terminal.backend_mut().take_patch(false, false);
            let mut host_buf =
                ratatui::buffer::Buffer::empty(Rect::new(0, 0, patch.width, patch.height));
            for u in &patch.cells {
                let cell = &mut host_buf[(u.x, u.y)];
                cell.set_symbol(&u.symbol);
                cell.set_fg(decode_color(u.fg));
                cell.set_bg(decode_color(u.bg));
                cell.modifier = ratatui::style::Modifier::from_bits_truncate(u.modifiers);
            }

            let md = theme.markdown_normal();
            let heading = find_cell_style(&host_buf, "HeadingTitle");
            assert_eq!(heading.fg, Some(md.heading_fg), "{label} heading cell");
            assert!(
                heading.add_modifier.contains(Modifier::BOLD),
                "{label} heading bold"
            );

            let inline = find_cell_style(&host_buf, "code_sym");
            assert_eq!(
                inline.fg,
                Some(md.inline_code_fg),
                "{label} inline code cell"
            );
            assert_eq!(
                inline.bg,
                Some(md.inline_code_bg),
                "{label} inline code bg cell"
            );

            let bold = find_cell_style(&host_buf, "BoldTxt");
            assert!(
                bold.add_modifier.contains(Modifier::BOLD),
                "{label} bold cell"
            );

            let em = find_cell_style(&host_buf, "EmTxt");
            assert!(
                em.add_modifier.contains(Modifier::ITALIC),
                "{label} italic cell"
            );

            let link = find_cell_style(&host_buf, "LinkTxt");
            assert_eq!(link.fg, Some(md.link_fg), "{label} link cell");
            assert!(
                link.add_modifier.contains(Modifier::UNDERLINED),
                "{label} link underline"
            );

            let bullet = find_cell_style(&host_buf, "• BulletItem");
            assert_eq!(bullet.fg, Some(md.marker_fg), "{label} bullet cell");

            let quote = find_cell_style(&host_buf, "QuoteTxt");
            assert_eq!(quote.fg, Some(md.quote_fg), "{label} quote cell");
            assert!(
                quote.add_modifier.contains(Modifier::ITALIC),
                "{label} quote italic"
            );

            let tbl_head = find_cell_style(&host_buf, "TblHead");
            assert_eq!(
                tbl_head.fg,
                Some(md.heading_fg),
                "{label} table header cell"
            );

            let fn_kw = find_cell_style(&host_buf, "fn demo");
            assert_eq!(
                fn_kw.fg,
                Some(md.syntax.keyword),
                "{label} rust fn keyword cell"
            );
            assert_eq!(
                fn_kw.bg,
                Some(md.code_block_bg),
                "{label} rust code bg cell"
            );

            let str_cell = find_cell_style(&host_buf, "\"ok\"");
            assert_eq!(
                str_cell.fg,
                Some(md.syntax.string),
                "{label} rust string cell"
            );
        }
    }
}
