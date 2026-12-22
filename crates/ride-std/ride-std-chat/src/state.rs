//! Pure view state and derived selectors for `ride-std-chat` (`/chat`),
//! sitting below `dom.rs` so `state -> dom -> view` stays acyclic.

use crate::composer::ComposerState;
use crate::help_card::HelpCard;
use crate::history::HistoryState;
use crate::model::{
    AgentView, ChromeSlotItem, LiveState, SlashCommand, chrome_slot_text, empty_live_state,
};
use crate::panel_slot::BottomPanelSlot;
use crate::ride::ratatui::types::Tone;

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
            esc_armed: false,
            show_help: false,
            last_error: None,
        }
    }
}

impl ChatView {
    pub(crate) fn is_busy(&self) -> bool {
        self.live_state.busy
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
