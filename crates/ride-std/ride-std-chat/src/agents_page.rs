//! Pure WIT `ride:ratatui@0.1.2` full-screen standalone view controller for `ride-std-chat` (`/agents`).

use serde_json::json;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::model::{
    AgentView, ChromeSlotItem, PeerSnapshot, PeerStreamEvent, chrome_slot_text, format_badges,
    now_utc_ms, translate_agent_status,
};
use crate::ride::ratatui::dom::{Node, Surface};
use crate::ride::ratatui::types::{
    Align, Dimension, Justify, KeyEvent, LogLevel, Overflow, Spacing, Style, SurfaceTone,
    TextAlign, TextSpan, TextWrap, Tone, UiEvent,
};
use crate::ui::{
    SurfaceMux, SurfaceWake, col, pad, parse_state_changed_active_agent, row, rpc_json, span,
    state_get_active_agent, state_set_active_agent, text,
};

const EMPTY_TEXT: &str = "暂无会话，返回对话输入 /new 开启新对话。";

#[derive(Debug, Clone, PartialEq, Eq)]
struct DeleteConfirm {
    id: String,
    name: String,
    confirm_yes: bool,
}

pub struct AgentsPageState {
    agents: Vec<AgentView>,
    chrome_slots: Vec<ChromeSlotItem>,
    active_agent_id: Option<String>,
    selected: usize,
    scroll_top: usize,
    viewport_size: (u16, u16),
    delete_confirm: Option<DeleteConfirm>,
}

impl Default for AgentsPageState {
    fn default() -> Self {
        Self {
            agents: Vec::new(),
            chrome_slots: Vec::new(),
            active_agent_id: None,
            selected: 0,
            scroll_top: 0,
            viewport_size: (80, 24),
            delete_confirm: None,
        }
    }
}

enum KeyEffect {
    Unhandled,
    Redraw,
    BackToChat,
    ActivateSelected,
    Delete { id: String, name: String },
}

struct MountedDom {
    title_right: Node,
    list: Node,
    row_nodes: Vec<Node>,
    empty_node: Option<Node>,
    subpanel: Node,
    rendered_confirm: Option<DeleteConfirm>,
    machines_text: Node,
    keybar: Node,
    div_top: Node,
}

fn confirm_chip(surface: &Surface, label: &str, fg: Tone, bg: SurfaceTone) -> Node {
    let mut s = col();
    s.fg = fg;
    s.bg = bg;
    s.bold = true;
    surface.create_text(label, TextWrap::NoWrap, TextAlign::Left, &s)
}

fn row_style(idx: usize, picked: bool) -> Style {
    let mut s = col();
    s.width = Dimension::Percent(100.0);
    s.height = Dimension::Cells(1);
    s.bg = if picked {
        SurfaceTone::RowFocus
    } else {
        SurfaceTone::Transparent
    };
    s.id = Some(format!("session:{idx}"));
    s
}

fn truncate_width(s: &str, max_w: usize) -> String {
    if max_w == 0 {
        return String::new();
    }
    let mut used = 0usize;
    let mut out = String::new();
    for ch in s.chars() {
        let cw = ch.width().unwrap_or(0);
        if used + cw > max_w {
            break;
        }
        out.push(ch);
        used += cw;
    }
    out
}

fn clip_left_spans(spans: Vec<TextSpan>, max_w: usize) -> (Vec<TextSpan>, usize) {
    let mut used = 0usize;
    let mut out = Vec::with_capacity(spans.len());
    for sp in spans {
        if used >= max_w {
            break;
        }
        let rem = max_w - used;
        let sw = sp.text.width();
        if sw <= rem {
            used += sw;
            out.push(sp);
        } else {
            let cut = truncate_width(&sp.text, rem);
            let cw = cut.width();
            if cw > 0 {
                used += cw;
                out.push(TextSpan { text: cut, ..sp });
            }
            break;
        }
    }
    (out, used)
}

fn build_session_row_spans(
    agent: &AgentView,
    is_active: bool,
    picked: bool,
    focused: bool,
    width: usize,
    now_ms: i64,
) -> Vec<TextSpan> {
    let name = if agent.name.is_empty() {
        agent.id.as_str()
    } else {
        agent.name.as_str()
    };
    let state_zh = translate_agent_status(&agent.state_label);
    let badge_extra = format_badges(&agent.badges, now_ms).unwrap_or_default();
    let badge = if badge_extra.is_empty() {
        state_zh.to_string()
    } else {
        format!("{state_zh} · {badge_extra}")
    };
    let badge_tone = if agent.state_label == "failed" {
        Tone::Error
    } else if agent.state_label == "answering" || agent.state_label == "compacting" {
        Tone::Accent
    } else {
        Tone::Muted
    };

    let rail = if picked && focused {
        span("┃ ", Tone::Accent, true)
    } else if picked {
        span("▸ ", Tone::Accent, false)
    } else {
        span("  ", Tone::Muted, false)
    };
    let name_tone = if is_active {
        Tone::Accent
    } else {
        Tone::Default
    };
    let mut left_raw = vec![rail, span(name, name_tone, is_active || picked)];
    if let Some(model) = agent.model.as_deref().filter(|m| !m.is_empty()) {
        let model_tone = if is_active {
            Tone::Secondary
        } else {
            Tone::Muted
        };
        left_raw.push(span(&format!("  {model}"), model_tone, false));
    }
    if let Some(desc) = agent
        .description
        .as_deref()
        .map(str::trim)
        .filter(|d| !d.is_empty())
    {
        left_raw.push(span(&format!("  {desc}"), Tone::Muted, false));
    }

    let w = width.max(1);
    let badge_w = badge.width();
    let reserve_right = if w > badge_w + 4 { badge_w + 2 } else { 0 };
    let (mut out, left_w) = clip_left_spans(left_raw, w.saturating_sub(reserve_right));
    if reserve_right > 0 {
        let gap = w.saturating_sub(left_w + badge_w);
        if gap > 0 {
            out.push(span(&" ".repeat(gap), Tone::Muted, false));
        }
        out.push(span(&badge, badge_tone, false));
    }
    out
}

fn clamp_scroll(scroll_top: usize, selected: usize, total: usize, shown: usize) -> usize {
    if total == 0 || shown == 0 || total <= shown {
        return 0;
    }
    let margin = usize::from(shown >= 3);
    let mut top = scroll_top;
    if selected < top.saturating_add(margin) {
        top = selected.saturating_sub(margin);
    } else if selected + margin >= top + shown {
        top = (selected + margin + 1).saturating_sub(shown);
    }
    top.min(total.saturating_sub(shown))
}

impl MountedDom {
    fn mount(surface: &Surface) -> Self {
        let mut root_s = col();
        root_s.bg = SurfaceTone::Canvas;
        root_s.flex_grow = 1.0;
        root_s.width = Dimension::Percent(100.0);
        root_s.height = Dimension::Percent(100.0);
        let root = surface.create_box(&root_s);

        let mut hdr_s = row();
        hdr_s.bg = SurfaceTone::Canvas;
        hdr_s.justify_content = Justify::SpaceBetween;
        hdr_s.align_items = Align::Center;
        hdr_s.padding = Spacing {
            top: 1,
            right: 2,
            bottom: 1,
            left: 2,
        };
        let header = surface.create_box(&hdr_s);

        let mut left_s = row();
        left_s.gap = 2;
        left_s.align_items = Align::Center;
        let left_group = surface.create_box(&left_s);
        let mut title_s = col();
        title_s.fg = Tone::Default;
        title_s.bold = true;
        let title_left =
            surface.create_text("会话列表", TextWrap::NoWrap, TextAlign::Left, &title_s);
        let title_right = text(surface, "", Tone::Muted);
        left_group.append_child(&title_left);
        left_group.append_child(&title_right);

        let mut back_s = col();
        back_s.fg = Tone::Secondary;
        back_s.bg = SurfaceTone::Transparent;
        back_s.id = Some("agents-back".into());
        let back_btn =
            surface.create_text("返回对话 →", TextWrap::NoWrap, TextAlign::Left, &back_s);

        header.append_child(&left_group);
        header.append_child(&back_btn);

        let mut div_s = col();
        div_s.fg = Tone::Muted;
        let div_hdr = surface.create_divider(None, false, &div_s);
        let div_top = surface.create_divider(None, false, &div_s);
        let div_bot = surface.create_divider(None, false, &div_s);

        let mut list_s = col();
        list_s.bg = SurfaceTone::Canvas;
        list_s.flex_grow = 1.0;
        list_s.width = Dimension::Percent(100.0);
        list_s.padding = pad(1, 1);
        list_s.overflow = Overflow::Hidden;
        list_s.id = Some("sessions-list".into());
        let list = surface.create_box(&list_s);

        let subpanel = surface.create_box(&col());

        let mut ftr_s = row();
        ftr_s.justify_content = Justify::SpaceBetween;
        ftr_s.height = Dimension::Cells(1);
        ftr_s.padding = pad(2, 0);
        ftr_s.bg = SurfaceTone::Canvas;
        let footer = surface.create_box(&ftr_s);

        let machines_text = surface.create_text("", TextWrap::Truncate, TextAlign::Left, &{
            let mut s = col();
            s.fg = Tone::Muted;
            s
        });
        let keybar = text(surface, "", Tone::Muted);
        footer.append_child(&machines_text);
        footer.append_child(&keybar);

        root.append_child(&header);
        root.append_child(&div_hdr);
        root.append_child(&list);
        root.append_child(&subpanel);
        root.append_child(&div_bot);
        root.append_child(&footer);
        surface.set_root(&root);

        Self {
            title_right,
            list,
            row_nodes: Vec::new(),
            empty_node: None,
            subpanel,
            rendered_confirm: None,
            machines_text,
            keybar,
            div_top,
        }
    }

    fn sync(&mut self, surface: &Surface, state: &mut AgentsPageState) {
        self.title_right
            .set_text(&state.title_right(), TextWrap::NoWrap, TextAlign::Left);
        self.sync_subpanel(surface, state);
        self.sync_rows(surface, state);

        let footer_text = chrome_slot_text(&state.chrome_slots, "agents_footer");
        self.machines_text.set_text(
            footer_text.as_deref().unwrap_or_default(),
            TextWrap::Truncate,
            TextAlign::Left,
        );
        let keybar = if state.delete_confirm.is_some() {
            "←/→ 选择   y 确认   n/Esc 取消"
        } else if state.agents.is_empty() {
            "Esc/→ 返回"
        } else {
            "↑↓ 选择   ↵ 打开   d 删除   Esc/→ 返回"
        };
        self.keybar
            .set_text(keybar, TextWrap::NoWrap, TextAlign::Left);
    }

    fn sync_rows(&mut self, surface: &Surface, state: &mut AgentsPageState) {
        let client = self.list.client_size();
        let inner_w = if client.width > 0 {
            client.width as usize
        } else {
            state.viewport_size.0.saturating_sub(2).max(1) as usize
        };
        let inner_h = if client.height > 0 {
            client.height as usize
        } else {
            state.viewport_size.1.saturating_sub(8).max(1) as usize
        };

        if state.agents.is_empty() {
            if !self.row_nodes.is_empty() || self.empty_node.is_none() {
                self.list.clear_children();
                self.row_nodes.clear();
                let mut es = col();
                es.fg = Tone::Muted;
                let node =
                    surface.create_text(EMPTY_TEXT, TextWrap::Truncate, TextAlign::Left, &es);
                self.list.append_child(&node);
                self.empty_node = Some(node);
            }
            state.scroll_top = 0;
            self.list.set_scroll_offset(0, 0);
            return;
        }

        if self.empty_node.take().is_some() {
            self.list.clear_children();
        }
        while self.row_nodes.len() > state.agents.len() {
            if let Some(node) = self.row_nodes.pop() {
                self.list.remove_child(&node);
            }
        }
        let now_ms = now_utc_ms();
        let focused = state.delete_confirm.is_none();
        while self.row_nodes.len() < state.agents.len() {
            let idx = self.row_nodes.len();
            let node = surface.create_rich_text(
                &[],
                TextWrap::NoWrap,
                TextAlign::Left,
                &row_style(idx, false),
            );
            self.list.append_child(&node);
            self.row_nodes.push(node);
        }
        for (idx, agent) in state.agents.iter().enumerate() {
            let is_active = state.active_agent_id.as_deref() == Some(agent.id.as_str());
            let picked = idx == state.selected;
            let spans = build_session_row_spans(agent, is_active, picked, focused, inner_w, now_ms);
            let node = &self.row_nodes[idx];
            node.set_style(&row_style(idx, picked));
            node.set_rich_text(&spans, TextWrap::NoWrap, TextAlign::Left);
        }

        state.scroll_top = clamp_scroll(
            state.scroll_top,
            state.selected,
            state.agents.len(),
            inner_h,
        );
        self.list.set_scroll_offset(0, state.scroll_top as i32);
    }

    fn sync_subpanel(&mut self, surface: &Surface, state: &AgentsPageState) {
        if self.rendered_confirm == state.delete_confirm {
            return;
        }
        self.rendered_confirm = state.delete_confirm.clone();
        self.subpanel.clear_children();

        let Some(confirm) = &state.delete_confirm else {
            return;
        };
        let mut hdr_s = col();
        hdr_s.fg = Tone::Warning;
        self.div_top.set_style(&hdr_s);
        self.div_top.set_divider(Some("删除会话"), false);
        self.subpanel.append_child(&self.div_top);

        let mut row_s = row();
        row_s.gap = 2;
        row_s.padding = pad(2, 1);
        row_s.align_items = Align::Center;
        row_s.bg = SurfaceTone::Canvas;
        let line = surface.create_box(&row_s);

        let mut ask_s = col();
        ask_s.fg = Tone::Warning;
        ask_s.bold = true;
        line.append_child(&surface.create_text(
            &format!("确认删除会话「{}」？", confirm.name),
            TextWrap::NoWrap,
            TextAlign::Left,
            &ask_s,
        ));

        let (cancel_bg, cancel_fg) = if !confirm.confirm_yes {
            (SurfaceTone::Cta, Tone::Inverse)
        } else {
            (SurfaceTone::Chip, Tone::Muted)
        };
        line.append_child(&confirm_chip(surface, " 取消 ", cancel_fg, cancel_bg));

        let (yes_bg, yes_fg) = if confirm.confirm_yes {
            (SurfaceTone::Cta, Tone::Inverse)
        } else {
            (SurfaceTone::Chip, Tone::Error)
        };
        line.append_child(&confirm_chip(surface, " 确认删除 ", yes_fg, yes_bg));
        self.subpanel.append_child(&line);
    }
}

pub async fn run_surface(surface: Surface) {
    let mut state = AgentsPageState::default();
    let mut dom: Option<MountedDom> = None;
    let mux = SurfaceMux::open(&surface, true, true).await;
    loop {
        let wake = mux.next(None).await;
        let (handled, dirty, is_ev) = match wake {
            SurfaceWake::Closed => break,
            SurfaceWake::PendingModel => continue,
            SurfaceWake::PeerStream(json) => {
                let changed = state.apply_stream(&json);
                (changed, changed, false)
            }
            SurfaceWake::StateChanged(bytes) => {
                if let Some(next) = parse_state_changed_active_agent(&bytes) {
                    state.active_agent_id = next;
                    (true, true, false)
                } else {
                    (false, false, false)
                }
            }
            SurfaceWake::Event(ev) => {
                let (h, d) = state.on_event(&surface, ev).await;
                (h, d, true)
            }
        };
        if dirty {
            let mounted = dom.get_or_insert_with(|| MountedDom::mount(&surface));
            mounted.sync(&surface, &mut state);
            surface.commit();
        }
        if is_ev {
            surface.ack(handled);
        }
    }
}

impl AgentsPageState {
    async fn on_event(&mut self, surface: &Surface, ev: UiEvent) -> (bool, bool) {
        match ev {
            UiEvent::Mount(info) => {
                self.viewport_size = (info.size.width.max(1), info.size.height.max(1));
                self.delete_confirm = None;
                self.refresh(true).await;
                surface.blur();
                (true, true)
            }
            UiEvent::Activate(_) => {
                self.delete_confirm = None;
                self.refresh(true).await;
                surface.blur();
                (true, true)
            }
            UiEvent::Mouse(m) if m.kind == "down" && m.button == "left" => {
                match m.target.as_deref() {
                    Some("agents-back") => {
                        let _ = surface.go_back();
                        (true, false)
                    }
                    Some(target) => {
                        if let Some(idx) = target
                            .strip_prefix("session:")
                            .and_then(|s| s.parse::<usize>().ok())
                            && idx < self.agents.len()
                        {
                            self.selected = idx;
                            self.activate_selected(surface).await;
                            (true, true)
                        } else {
                            (false, false)
                        }
                    }
                    None => (false, false),
                }
            }
            UiEvent::Mouse(m)
                if matches!(m.kind.as_str(), "scroll-up" | "scroll-down")
                    && self.delete_confirm.is_none()
                    && !self.agents.is_empty() =>
            {
                let prev = self.selected;
                if m.kind == "scroll-up" {
                    self.selected = self.selected.saturating_sub(1);
                } else if self.selected + 1 < self.agents.len() {
                    self.selected += 1;
                }
                let changed = self.selected != prev;
                (changed, changed)
            }
            UiEvent::Key(key) => {
                let (h, eff) = self.on_key(&key);
                let dirty = !matches!(eff, KeyEffect::Unhandled | KeyEffect::BackToChat);
                match eff {
                    KeyEffect::Unhandled | KeyEffect::Redraw => {}
                    KeyEffect::BackToChat => {
                        let _ = surface.go_back();
                    }
                    KeyEffect::ActivateSelected => self.activate_selected(surface).await,
                    KeyEffect::Delete { id, name } => {
                        self.execute_delete(&id, &name, surface).await;
                    }
                }
                (h, dirty)
            }
            UiEvent::Resize(size) => {
                self.viewport_size = (size.width.max(1), size.height.max(1));
                (true, true)
            }
            _ => (false, false),
        }
    }

    fn title_right(&self) -> String {
        let base = format!("{} 个会话", self.agents.len());
        match chrome_slot_text(&self.chrome_slots, "agents_title") {
            Some(extra) => format!("{base} · {extra}"),
            None => base,
        }
    }

    async fn refresh(&mut self, select_active: bool) {
        if let Ok(snap) = rpc_json::<_, PeerSnapshot>(&json!({ "op": "snapshot" })).await {
            self.agents = snap.agents;
            self.chrome_slots = snap.chrome_slots;
            self.active_agent_id = snap.selected;
        }
        if let Some(id) = state_get_active_agent().await {
            self.active_agent_id = Some(id);
        }
        if select_active
            && let Some(active) = self.active_agent_id.as_deref()
            && let Some(pos) = self.agents.iter().position(|a| a.id == active)
        {
            self.selected = pos;
        } else {
            self.clamp_selection();
        }
    }

    fn apply_stream(&mut self, payload_json: &str) -> bool {
        match serde_json::from_str::<PeerStreamEvent>(payload_json) {
            Ok(PeerStreamEvent::Agents { data }) => {
                self.agents = data;
                self.clamp_selection();
                true
            }
            Ok(PeerStreamEvent::Chrome { data }) => {
                self.chrome_slots = data;
                true
            }
            _ => false,
        }
    }

    fn clamp_selection(&mut self) {
        if self.agents.is_empty() {
            self.selected = 0;
            self.scroll_top = 0;
        } else if self.selected >= self.agents.len() {
            self.selected = self.agents.len() - 1;
        }
    }

    fn on_key(&mut self, key: &KeyEvent) -> (bool, KeyEffect) {
        if let Some(confirm) = self.delete_confirm.clone() {
            return self.on_delete_confirm_key(key, &confirm);
        }
        self.on_browse_key(key)
    }

    fn on_browse_key(&mut self, key: &KeyEvent) -> (bool, KeyEffect) {
        match key.code.as_str() {
            "Up" | "k" if !self.agents.is_empty() => {
                let prev = self.selected;
                self.selected = self.selected.saturating_sub(1);
                if self.selected == prev {
                    (true, KeyEffect::Unhandled)
                } else {
                    (true, KeyEffect::Redraw)
                }
            }
            "Down" | "j" if !self.agents.is_empty() => {
                if self.selected + 1 < self.agents.len() {
                    self.selected += 1;
                    (true, KeyEffect::Redraw)
                } else {
                    (true, KeyEffect::Unhandled)
                }
            }
            "Home" | "g" if !self.agents.is_empty() => {
                if self.selected == 0 {
                    (true, KeyEffect::Unhandled)
                } else {
                    self.selected = 0;
                    (true, KeyEffect::Redraw)
                }
            }
            "End" | "G" if !self.agents.is_empty() => {
                let last = self.agents.len() - 1;
                if self.selected == last {
                    (true, KeyEffect::Unhandled)
                } else {
                    self.selected = last;
                    (true, KeyEffect::Redraw)
                }
            }
            "Enter" if !self.agents.is_empty() => (true, KeyEffect::ActivateSelected),
            "Esc" | "Right" => (true, KeyEffect::BackToChat),
            "d" | "Delete" => {
                let Some(agent) = self.agents.get(self.selected) else {
                    return (false, KeyEffect::Unhandled);
                };
                let label = if agent.name.is_empty() {
                    agent.id.clone()
                } else {
                    agent.name.clone()
                };
                self.delete_confirm = Some(DeleteConfirm {
                    id: agent.id.clone(),
                    name: label,
                    confirm_yes: false,
                });
                (true, KeyEffect::Redraw)
            }
            _ => (false, KeyEffect::Unhandled),
        }
    }

    fn on_delete_confirm_key(
        &mut self,
        key: &KeyEvent,
        confirm: &DeleteConfirm,
    ) -> (bool, KeyEffect) {
        match key.code.as_str() {
            "Esc" | "n" | "N" => {
                self.delete_confirm = None;
                (true, KeyEffect::Redraw)
            }
            "y" | "Y" => {
                self.delete_confirm = None;
                (
                    true,
                    KeyEffect::Delete {
                        id: confirm.id.clone(),
                        name: confirm.name.clone(),
                    },
                )
            }
            "Left" | "Right" | "Up" | "Down" | "Tab" | "h" | "l" => {
                self.delete_confirm = Some(DeleteConfirm {
                    confirm_yes: !confirm.confirm_yes,
                    ..confirm.clone()
                });
                (true, KeyEffect::Redraw)
            }
            "Enter" => {
                self.delete_confirm = None;
                if confirm.confirm_yes {
                    (
                        true,
                        KeyEffect::Delete {
                            id: confirm.id.clone(),
                            name: confirm.name.clone(),
                        },
                    )
                } else {
                    (true, KeyEffect::Redraw)
                }
            }
            _ => (true, KeyEffect::Redraw),
        }
    }

    async fn activate_selected(&mut self, surface: &Surface) {
        let Some(agent) = self.agents.get(self.selected).cloned() else {
            return;
        };
        if self.active_agent_id.as_deref() != Some(agent.id.as_str()) {
            state_set_active_agent(Some(&agent.id)).await;
            self.active_agent_id = Some(agent.id);
        }
        let _ = surface.go_back();
    }

    async fn execute_delete(&mut self, id: &str, name: &str, surface: &Surface) {
        let removed = match rpc_json::<_, String>(&json!({ "op": "delete_agent", "id": id })).await
        {
            Ok(removed) => removed,
            Err(err) => {
                surface.toast(LogLevel::Error, &err);
                return;
            }
        };
        if self
            .active_agent_id
            .as_deref()
            .is_some_and(|active| active == id || active == removed)
        {
            self.active_agent_id = None;
            state_set_active_agent(None).await;
        }
        surface.toast(LogLevel::Info, &format!("已删除 {name}"));
        self.refresh(false).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{BadgeTone, SlotBadge};

    fn sample_state() -> AgentsPageState {
        AgentsPageState {
            agents: vec![
                {
                    let mut a = crate::model::sample_agent("root-1", "主会话", "idle");
                    a.description = Some("代码审计与重构".into());
                    a.model = Some("gpt-5".into());
                    a.badges = vec![SlotBadge {
                        text: Some("2m".into()),
                        live_since_ms: None,
                        tone: BadgeTone::Muted,
                    }];
                    a
                },
                crate::model::sample_agent("nested-1", "嵌套节点", "answering"),
            ],
            chrome_slots: vec![
                ChromeSlotItem {
                    slot: "agents_footer".into(),
                    text: "执行节点：2/2 在线".into(),
                },
                ChromeSlotItem {
                    slot: "agents_title".into(),
                    text: "1 个附加项".into(),
                },
            ],
            active_agent_id: Some("root-1".into()),
            ..Default::default()
        }
    }

    fn key(code: &str) -> KeyEvent {
        KeyEvent {
            code: code.into(),
            modifiers: 0,
        }
    }

    #[test]
    fn active_agent_uses_accent_color_instead_of_dot_and_aligns_cjk_width() {
        let s = sample_state();
        let active_spans = build_session_row_spans(&s.agents[0], true, true, true, 60, 0);
        let active_text: String = active_spans.iter().map(|sp| sp.text.as_str()).collect();
        assert!(!active_text.contains('●'), "{active_text:?}");
        assert_eq!(active_text.width(), 60, "{active_text:?}");
        assert_eq!(active_spans[1].text, "主会话");
        assert_eq!(active_spans[1].fg, Tone::Accent);
        assert!(active_spans[1].bold);
        assert_eq!(active_spans.last().unwrap().text, "空闲 · 2m");

        let inactive_spans = build_session_row_spans(&s.agents[1], false, false, true, 60, 0);
        let inactive_text: String = inactive_spans.iter().map(|sp| sp.text.as_str()).collect();
        assert_eq!(inactive_text.width(), 60, "{inactive_text:?}");
        assert_eq!(inactive_spans[1].text, "嵌套节点");
        assert_eq!(inactive_spans[1].fg, Tone::Default);
        assert!(!inactive_spans[1].bold);
        assert_eq!(inactive_spans.last().unwrap().fg, Tone::Accent);
        assert_eq!(s.title_right(), "2 个会话 · 1 个附加项");
    }

    #[test]
    fn keyboard_navigation_delete_confirm_and_back_work() {
        let mut s = sample_state();

        assert!(!s.on_key(&key("n")).0);
        assert!(!s.on_key(&key("c")).0);
        assert!(s.on_key(&key("End")).0);
        assert_eq!(s.selected, 1);
        assert!(s.on_key(&key("Home")).0);
        assert_eq!(s.selected, 0);

        assert!(s.on_key(&key("d")).0);
        assert_eq!(
            s.delete_confirm,
            Some(DeleteConfirm {
                id: "root-1".into(),
                name: "主会话".into(),
                confirm_yes: false,
            })
        );
        assert!(s.on_key(&key("Right")).0);
        assert!(s.delete_confirm.as_ref().is_some_and(|c| c.confirm_yes));
        assert!(s.on_key(&key("Left")).0);
        assert!(s.delete_confirm.as_ref().is_some_and(|c| !c.confirm_yes));
        assert!(s.on_key(&key("Esc")).0);
        assert_eq!(s.delete_confirm, None);

        let (handled_esc, eff_esc) = s.on_key(&key("Esc"));
        assert!(handled_esc);
        assert!(matches!(eff_esc, KeyEffect::BackToChat));

        let (handled_right, eff_right) = s.on_key(&key("Right"));
        assert!(handled_right);
        assert!(matches!(eff_right, KeyEffect::BackToChat));
    }
}
