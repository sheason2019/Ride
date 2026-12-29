//! Pure view state and derived selectors for `ride-std-chat` (`/chat`),
//! sitting below `dom.rs` so `state -> dom -> view` stays acyclic.

use crate::composer::ComposerState;
use crate::help_card::HelpCard;
use crate::history::HistoryState;
use crate::model::{
    AgentView, ChromeSlotItem, LiveState, ModelView, SlashCommand, chrome_slot_text,
    empty_live_state,
};
use crate::panel_slot::BottomPanelSlot;
use crate::ride::ratatui::types::Tone;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ModelStatus {
    Loading,
    Valid,
    Missing,
    Invalid,
    NoModels,
}

fn resolve_draft_model<'a>(
    models: &'a [ModelView],
    models_loaded: bool,
    pending_model: Option<&'a str>,
    agents: &'a [AgentView],
) -> Option<&'a str> {
    let pending = pending_model.map(str::trim).filter(|m| !m.is_empty());
    if !models_loaded {
        return pending;
    }
    if models.is_empty() {
        return None;
    }
    if let Some(name) = pending
        && let Some(found) = models.iter().find(|m| m.name == name)
    {
        return Some(found.name.as_str());
    }
    for agent in agents {
        if let Some(name) = agent
            .model
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty())
            && let Some(found) = models.iter().find(|m| m.name == name)
        {
            return Some(found.name.as_str());
        }
    }
    models.first().map(|m| m.name.as_str())
}

pub struct ChatView {
    pub(crate) agents: Vec<AgentView>,
    pub(crate) models: Vec<ModelView>,
    pub(crate) models_loaded: bool,
    pub(crate) commands: Vec<SlashCommand>,
    pub(crate) active_agent_id: Option<String>,
    pub(crate) pending_model: Option<String>,
    pub(crate) chrome_slots: Vec<ChromeSlotItem>,
    pub(crate) live_state: LiveState,
    pub(crate) history: HistoryState,
    pub(crate) composer: ComposerState,
    pub(crate) bottom_panel: BottomPanelSlot,
    pub(crate) esc_armed: bool,
    pub(crate) in_flight: bool,
    pub(crate) show_help: bool,
    pub(crate) last_error: Option<String>,
}

impl Default for ChatView {
    fn default() -> Self {
        Self {
            agents: Vec::new(),
            models: Vec::new(),
            models_loaded: false,
            commands: Vec::new(),
            active_agent_id: None,
            pending_model: None,
            chrome_slots: Vec::new(),
            live_state: empty_live_state(),
            history: HistoryState::default(),
            composer: ComposerState::default(),
            bottom_panel: BottomPanelSlot::default(),
            esc_armed: false,
            in_flight: false,
            show_help: false,
            last_error: None,
        }
    }
}

impl ChatView {
    pub(crate) fn is_busy(&self) -> bool {
        self.in_flight || self.live_state.busy
    }

    pub(crate) fn effective_model(&self) -> Option<&str> {
        if self.active_agent_id.is_some() {
            self.active_agent()
                .and_then(|a| a.model.as_deref())
                .map(str::trim)
                .filter(|m| !m.is_empty())
        } else {
            resolve_draft_model(
                &self.models,
                self.models_loaded,
                self.pending_model.as_deref(),
                &self.agents,
            )
        }
    }

    pub(crate) fn model_status(&self) -> ModelStatus {
        if !self.models_loaded {
            return ModelStatus::Loading;
        }
        match self.effective_model() {
            Some(name) => {
                if self.models.iter().any(|m| m.name == name) {
                    ModelStatus::Valid
                } else {
                    ModelStatus::Invalid
                }
            }
            None if self.models.is_empty() => ModelStatus::NoModels,
            None => ModelStatus::Missing,
        }
    }

    pub(crate) fn available_models_summary(&self) -> String {
        if self.models.is_empty() {
            "当前未配置任何可用模型".into()
        } else {
            format!(
                "可用模型：{}",
                self.models
                    .iter()
                    .map(|m| m.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }
    }

    pub(crate) fn help_card_data(&self) -> HelpCard {
        let active = self.active_agent();
        let status = self.model_status();
        let model_label = match self.effective_model() {
            Some(name) if status == ModelStatus::Invalid => format!("{name} (不可用)"),
            Some(name) => name.to_string(),
            None if status == ModelStatus::NoModels => "无可用模型".into(),
            None => "未选择模型".into(),
        };
        let agent_name = match active {
            Some(a) => a.name.clone(),
            None => "新会话".into(),
        };
        HelpCard {
            welcome_meta: chrome_slot_text(&self.chrome_slots, "welcome_meta"),
            agent_name,
            agent_model: model_label,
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
                Some("compacting") => "⠋ 正在压缩上下文…",
                _ => "⠋ 正在回复…",
            };
            return Some((label, Tone::Secondary));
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
        assert_eq!(view.help_card_data().agent_model, "未选择模型");
        assert_eq!(view.model_status(), ModelStatus::Loading);

        view.pending_model = Some("GLM-5.3-flash".into());
        assert_eq!(view.model_status(), ModelStatus::Loading);

        view.models_loaded = true;
        assert_eq!(view.model_status(), ModelStatus::NoModels);
        assert_eq!(view.help_card_data().agent_model, "无可用模型");

        let model_a = ModelView {
            name: "glm-5.3-flash".into(),
            provider: "zhipu".into(),
            id: None,
            context_length: None,
            max_output_tokens: 8192,
            input: vec![],
            effort: vec![],
            context_label: None,
        };
        let model_b = ModelView {
            name: "glm-5.4".into(),
            provider: "zhipu".into(),
            id: None,
            context_length: None,
            max_output_tokens: 8192,
            input: vec![],
            effort: vec![],
            context_label: None,
        };
        view.models = vec![model_a, model_b];

        // Stale pending model falls back to the first available model on new-agent drafts.
        assert_eq!(view.effective_model(), Some("glm-5.3-flash"));
        assert_eq!(view.model_status(), ModelStatus::Valid);

        // Most recent agent's valid model wins when pending_model is unset.
        view.pending_model = None;
        let mut recent = crate::model::sample_agent("a1", "recent", "idle");
        recent.model = Some("glm-5.4".into());
        view.agents = vec![recent];
        assert_eq!(view.effective_model(), Some("glm-5.4"));

        // Explicit valid pending_model overrides recent agents.
        view.pending_model = Some("glm-5.3-flash".into());
        assert_eq!(view.effective_model(), Some("glm-5.3-flash"));

        // Active agent with stale model still reports Invalid without fallback.
        view.active_agent_id = Some("a1".into());
        view.agents[0].model = Some("GLM-5.3-flash".into());
        assert_eq!(view.model_status(), ModelStatus::Invalid);
        assert_eq!(view.help_card_data().agent_model, "GLM-5.3-flash (不可用)");

        view.esc_armed = true;
        assert_eq!(
            view.composer_top_meta(),
            Some(("再次按 Esc 清空草稿", Tone::Warning))
        );

        view.esc_armed = false;
        view.in_flight = true;
        assert!(view.is_busy());
        assert_eq!(
            view.composer_top_meta(),
            Some(("⠋ 正在回复…", Tone::Secondary))
        );
    }
}
