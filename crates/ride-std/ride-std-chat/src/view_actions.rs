//! Composer submission, attachment upload, slash dispatch, and inbox withdraw
//! actions for `ChatView`.

use serde_json::{Value, json};

use crate::composer::StagedAttachment;
use crate::dom::ChatDom;
use crate::model::{
    AgentView, CLIENT_TARGET, ROUTE_CONFIG, ROUTE_MODELS, SlashAnswer, SlashRouteDecision,
    WithdrawReply, route_slash_answer,
};
use crate::pending_model;
use crate::ride::ratatui::dom::Surface;
use crate::ride::ratatui::types::{HostAction, LogLevel};
use crate::state::ChatView;
use crate::ui;

impl ChatView {
    pub(super) async fn start_fresh_view(&mut self, surface: &Surface, dom: &mut ChatDom) {
        self.switch_selected_agent(surface, dom, None).await;
        ui::state_set_active_agent(None).await;
    }

    pub(super) async fn submit_composer(&mut self, surface: &Surface, dom: &mut ChatDom) {
        let slash_sel = self.composer.slash_selected as u32;
        let Some((text, staged)) = self.composer.take_submission() else {
            return;
        };
        dom.composer.set_value("");
        self.last_error = None;
        self.history
            .scroll_to_bottom(
                surface,
                dom.history_box.as_ref(),
                self.active_agent_id.as_deref(),
            )
            .await;

        if text.trim_start().starts_with('/') && staged.is_empty() {
            self.dispatch_slash(surface, dom, &text, slash_sel).await;
            return;
        }

        let scope = self
            .active_agent_id
            .as_deref()
            .unwrap_or("draft")
            .to_string();
        let media = match self.upload_staged(&scope, &staged).await {
            Ok(handles) => handles,
            Err(err) => {
                self.last_error = Some(err.clone());
                surface.toast(LogLevel::Error, &err);
                return;
            }
        };

        if let Some(id) = self.active_agent_id.clone() {
            if let Err(err) = ui::rpc_json::<_, Value>(
                CLIENT_TARGET,
                &json!({ "op": "send_chat", "agent_id": id, "text": text, "media": media }),
            )
            .await
            {
                self.last_error = Some(err.clone());
                surface.toast(LogLevel::Error, &err);
                return;
            }
            return;
        }

        match ui::rpc_json::<_, AgentView>(
            CLIENT_TARGET,
            &json!({
                "op": "start_agent",
                "name": "",
                "model": self.pending_model,
                "effort": null,
                "text": text,
                "media": media,
            }),
        )
        .await
        {
            Ok(agent) => {
                let id = agent.id;
                if self.pending_model.take().is_some() {
                    pending_model::set(None);
                }
                self.switch_selected_agent(surface, dom, Some(id.clone()))
                    .await;
                ui::state_set_active_agent(Some(&id)).await;
            }
            Err(err) => {
                self.last_error = Some(err.clone());
                surface.toast(LogLevel::Error, &err);
            }
        }
    }

    async fn upload_staged(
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
                )
                .await?;
                if let Some(handle) = reply["handle"].as_str() {
                    out.push(handle.to_string());
                }
            }
        }
        Ok(out)
    }

    pub(super) async fn dispatch_slash(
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
        .await
        .ok()
        .flatten();

        match route_slash_answer(ans.as_ref(), self.active_agent_id.is_some()) {
            SlashRouteDecision::Unknown => {
                self.last_error = Some("未知指令，输入 /help 查看所有可用指令".into());
            }
            SlashRouteDecision::Help => {
                self.show_help = true;
            }
            SlashRouteDecision::Modules => {
                let _ = surface.request_host_action(HostAction::OpenManager);
            }
            SlashRouteDecision::Exit => {
                let _ = surface.request_host_action(HostAction::Quit);
            }
            SlashRouteDecision::Reload => {
                match ui::rpc_json::<_, Value>(CLIENT_TARGET, &json!({ "op": "reload_config" }))
                    .await
                {
                    Ok(v) => {
                        let summary = v["summary"].as_str().unwrap_or("配置已重载");
                        surface.toast(LogLevel::Info, summary);
                    }
                    Err(err) => self.last_error = Some(err),
                }
            }
            SlashRouteDecision::NewAgent { name } if name.is_empty() => {
                self.start_fresh_view(surface, dom).await;
            }
            SlashRouteDecision::NewAgent { name } => match ui::rpc_json::<_, AgentView>(
                CLIENT_TARGET,
                &json!({
                    "op": "create_agent",
                    "name": name,
                    "model": self.pending_model,
                    "effort": null,
                }),
            )
            .await
            {
                Ok(agent) => {
                    let id = agent.id;
                    if self.pending_model.take().is_some() {
                        pending_model::set(None);
                    }
                    self.switch_selected_agent(surface, dom, Some(id.clone()))
                        .await;
                    ui::state_set_active_agent(Some(&id)).await;
                }
                Err(err) => self.last_error = Some(err),
            },
            SlashRouteDecision::OpenModelsModal => {
                let _ = surface.open_modal(ROUTE_MODELS, None);
            }
            SlashRouteDecision::OpenConfigModal { section } => {
                let params = section.map(|sec| json!({ "section": sec }).to_string());
                let _ = surface.open_modal(ROUTE_CONFIG, params.as_deref());
            }
            SlashRouteDecision::OpenAgentConfigModal { section } => {
                if let Some(id) = self.active_agent_id.clone() {
                    let name = self
                        .active_agent()
                        .map(|a| a.name.clone())
                        .filter(|n| !n.is_empty())
                        .unwrap_or_else(|| id.clone());
                    let params = json!({
                        "agent_id": id,
                        "agent_name": name,
                        "section": section,
                    })
                    .to_string();
                    let _ = surface.open_modal(ROUTE_CONFIG, Some(&params));
                }
            }
            SlashRouteDecision::SetModel { model } => {
                if let Some(id) = self.active_agent_id.clone() {
                    if let Err(err) = ui::rpc_json::<_, Value>(
                        CLIENT_TARGET,
                        &json!({ "op": "set_model", "agent_id": id, "model": model }),
                    )
                    .await
                    {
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
                )
                .await
                {
                    self.last_error = Some(err);
                }
            }
        }
    }

    pub(super) async fn withdraw_inbox(&mut self, dom: &ChatDom) {
        let Some(id) = self.active_agent_id.as_deref() else {
            return;
        };
        if let Ok(Some(reply)) = ui::rpc_json::<_, Option<WithdrawReply>>(
            CLIENT_TARGET,
            &json!({ "op": "withdraw", "agent_id": id }),
        )
        .await
        {
            self.composer.clear();
            if !reply.text.is_empty() {
                self.composer.set_text(reply.text, &self.commands);
            }
            for url in reply.media {
                self.composer.attach_existing_url(url);
            }
            dom.composer.set_value(&self.composer.input);
        }
    }
}
