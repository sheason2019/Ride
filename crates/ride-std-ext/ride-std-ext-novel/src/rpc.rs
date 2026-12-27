//! Central `novel/rpc` request handler for blueprint editing, save management,
//! and converged player actions.

use serde_json::{Value, json};

use crate::agent_bridge::{
    self, create_save_agent, delete_agent, get_agent, interrupt_agent, list_models, page_records,
    post_user_action, project_scenes, read_save_state, resolve_controls, status_tuple,
    write_save_state,
};
use crate::model::{
    NovelRpcRequest, NovelSaveState, NovelSaveSummary, PublicCharacterView, PublicNovelDetailView,
    SaveSessionView, now_unix_ms_string,
};
use crate::store;

fn ok_json(data: Value) -> Result<Vec<u8>, String> {
    serde_json::to_vec(&json!({ "ok": true, "data": data })).map_err(|e| e.to_string())
}

pub(crate) async fn build_save_session(save_id: &str) -> Result<SaveSessionView, String> {
    let mut summary =
        store::get_save(save_id).ok_or_else(|| format!("save `{save_id}` not found"))?;
    let bp = store::get_novel(&summary.novel_id)
        .ok_or_else(|| format!("novel `{}` not found", summary.novel_id))?;
    let agent = get_agent(save_id, true).await?;
    summary.model = agent.meta.model.clone();
    summary.effort = agent.meta.effort.clone();
    let records = page_records(save_id).await?;
    let scenes = project_scenes(&records);
    let mut state = read_save_state(save_id)
        .await?
        .unwrap_or_else(|| NovelSaveState {
            novel_id: bp.id.clone(),
            save_id: save_id.to_string(),
            title: summary.title.clone(),
            chapter_title: bp
                .script
                .chapters
                .first()
                .map(|c| c.title.clone())
                .unwrap_or_default(),
            turn_count: summary.turn_count,
            last_presented_turn_id: None,
            choices: Vec::new(),
            free_input: None,
        });
    state.save_id = save_id.to_string();
    state.novel_id = bp.id.clone();
    let (busy, status, error) = status_tuple(&agent.status);
    let (choices, free_input) = resolve_controls(&state, &scenes, &records, &agent.status);
    let characters = bp
        .characters
        .iter()
        .map(PublicCharacterView::from)
        .collect();
    Ok(SaveSessionView {
        save: summary,
        novel_title: bp.title,
        state,
        characters,
        scenes,
        busy,
        status,
        error,
        choices,
        free_input,
    })
}

pub(crate) fn next_save_title(existing: &[NovelSaveSummary]) -> String {
    let max_num = existing
        .iter()
        .filter_map(|s| s.title.trim().strip_prefix("存档"))
        .filter_map(|rest| rest.trim().parse::<usize>().ok())
        .max()
        .unwrap_or(existing.len());
    format!("存档 {}", max_num + 1)
}

fn build_opening_prompt(bp: &crate::model::NovelBlueprint) -> String {
    if bp.script.opening_scene.trim().is_empty() {
        format!(
            "[开篇指令] 现在开始执笔《{}》的开篇完整第一幕（目标 700-1400 字，氛围饱满、起承转合完整）。重要提醒：读者刚刚打开这部全新作品，此前没有看到过任何前文！严禁用“续写”口吻，请从零完整交代“你”的身份来意、所处环境与开场处境，并顺理成章推进到第一次真正有分量的遭遇、交锋或两难处境。不需要一轮写完：先扎实写好第一拍，若局势尚未展开到位，请主动调用 `novel_continue_story` 分 2-3 轮继续思考与续写，严禁写一两百字停在门口就打断给选项；整场开篇戏写完整后，再调用 `novel_present_turn`（2-4 个有实质差异的选项，或悬念处仅 1 个“继续阅读”翻页按钮）。",
            bp.title
        )
    } else {
        format!(
            "[开篇指令] 现在开始执笔《{}》的开篇完整第一幕（目标 700-1400 字，氛围饱满、起承转合完整）。重要提醒：读者刚刚打开这部全新作品，此前没有看到过任何前文（包括故事梗概和下面的开场大纲）！严禁用“顺着前文续写”的口吻，严禁在开头出现无铺垫的“那/又/刚才”等指代。请从零完整落笔，把“你”的身份与来意、眼前环境及下面大纲里的开场情境完整写进正文，并一气呵成推进到第一次真正有分量的遭遇、对话交锋或两难处境。不需要一轮写完：请主动调用 `novel_continue_story` 分 2-3 轮思考与续写，严禁写一两百字就停下来给选项；整场开篇戏写完整后，再调用 `novel_present_turn`（2-4 个有实质差异的选项，或悬念处仅 1 个“继续阅读”翻页按钮）。\n\n【开场情境大纲（仅供执笔参考，读者未见，请从头完整写进正文）】：\n{}",
            bp.title,
            bp.script.opening_scene.trim()
        )
    }
}

async fn handle_create_save(
    novel_id: String,
    model: Option<String>,
    title: Option<String>,
    effort: Option<String>,
) -> Result<Vec<u8>, String> {
    let validated_model = agent_bridge::validate_optional_model(model.as_deref()).await?;
    let bp = store::get_novel(&novel_id).ok_or_else(|| format!("novel `{novel_id}` not found"))?;
    let agent = create_save_agent(&bp.id, validated_model.as_deref(), effort.as_deref()).await?;
    let save_id = agent.meta.id.clone();
    let first_chapter = bp
        .script
        .chapters
        .first()
        .map(|c| c.title.clone())
        .unwrap_or_else(|| "序章".into());
    let save_title = title
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| next_save_title(&store::list_saves(Some(&bp.id))));
    let summary = NovelSaveSummary {
        save_id: save_id.clone(),
        novel_id: bp.id.clone(),
        title: save_title.clone(),
        chapter_title: first_chapter.clone(),
        turn_count: 0,
        model: agent.meta.model.clone(),
        effort: agent.meta.effort.clone(),
        updated_at: now_unix_ms_string(),
    };
    let state = NovelSaveState {
        novel_id: bp.id.clone(),
        save_id: save_id.clone(),
        title: save_title,
        chapter_title: first_chapter,
        turn_count: 0,
        last_presented_turn_id: None,
        choices: Vec::new(),
        free_input: None,
    };
    write_save_state(&save_id, &state).await?;
    store::upsert_save(summary.clone())?;
    ok_json(json!({ "save": summary }))
}

async fn handle_start_save(save_id: String) -> Result<Vec<u8>, String> {
    let mut summary =
        store::get_save(&save_id).ok_or_else(|| format!("save `{save_id}` not found"))?;
    let bp = store::get_novel(&summary.novel_id)
        .ok_or_else(|| format!("novel `{}` not found", summary.novel_id))?;
    let mut state = read_save_state(&save_id)
        .await?
        .ok_or_else(|| "save state not initialized".to_string())?;
    let agent = get_agent(&save_id, true).await?;
    agent_bridge::ensure_valid_save_model(agent.meta.model.as_deref().or(summary.model.as_deref()))
        .await?;
    let records = page_records(&save_id).await?;
    if !records.is_empty() {
        return Err("save has already started".into());
    }
    summary.model = agent.meta.model.clone();
    summary.effort = agent.meta.effort.clone();
    state.turn_count = 1;
    state.choices.clear();
    state.free_input = None;
    state.last_presented_turn_id = None;
    write_save_state(&save_id, &state).await?;
    summary.turn_count = 1;
    summary.updated_at = now_unix_ms_string();
    store::upsert_save(summary.clone())?;
    post_user_action(&save_id, build_opening_prompt(&bp), None).await?;
    ok_json(json!({ "accepted": true, "save": summary }))
}

async fn handle_choose_action(
    save_id: String,
    choice_id: Option<String>,
    input_text: Option<String>,
) -> Result<Vec<u8>, String> {
    let mut summary =
        store::get_save(&save_id).ok_or_else(|| format!("save `{save_id}` not found"))?;
    let mut state = read_save_state(&save_id)
        .await?
        .ok_or_else(|| "save state not initialized".to_string())?;
    let agent = get_agent(&save_id, true).await?;
    agent_bridge::ensure_valid_save_model(agent.meta.model.as_deref().or(summary.model.as_deref()))
        .await?;
    let records = page_records(&save_id).await?;
    let scenes = project_scenes(&records);
    let (available_choices, available_input) =
        agent_bridge::resolve_controls(&state, &scenes, &records, &agent.status);

    let (prompt, label) = if let Some(text) = input_text
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        let Some(cfg) = available_input.filter(|c| c.enabled) else {
            return Err("free text input is not enabled for this turn".into());
        };
        let clipped: String = text.chars().take(cfg.max_length as usize).collect();
        (
            format!(
                "读者回应（{}）：{}\n\n请第一句话直接承接这一回应带来的即时反应。若当前仍处于人物当面言语交锋的高自由度对话树（Dialogue Tree），请用 200-400 字写活对方神态与下一句交锋后调用 `novel_present_turn`；若对话已转入行动或叙事推进，请切换回沉浸叙事幕（600-1400 字，可多次调用 `novel_continue_story` 分轮思考与续写），把一整段情节完整写透后再调用 `novel_present_turn`（关键抉择传 2-4 个选项，悬念留白可仅传 1 个“继续阅读”）。",
                cfg.prompt, clipped
            ),
            clipped,
        )
    } else if let Some(cid) = choice_id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        let choice = available_choices
            .into_iter()
            .find(|c| c.id == cid)
            .ok_or_else(|| format!("choice `{cid}` is not available for this turn"))?;
        let hint_part = choice
            .hint
            .as_deref()
            .map(|h| format!("（{h}）"))
            .unwrap_or_default();
        let prompt_body = if choice.id == "continue" {
            "读者选择继续阅读。\n\n请紧接上一幕结尾的悬念或局势自然往下展开一整段饱满情节（沉浸叙事幕 600-1400 字，可主动调用 `novel_continue_story` 分轮思考与续写，严禁写百十来字就打断！）；若进入当面对峙的高自由度对话树，再切换为 200-400 字的往复交锋。完整写到位后再调用 `novel_present_turn`（关键分岔传 2-4 个选项，无需硬凑分支时仅传 1 个“继续阅读”）。".to_string()
        } else {
            format!(
                "读者行动：{}{}\n\n请第一句话直接承接这一动作带来的即时结果。若当前处于人物当面对峙的高自由度对话树（Dialogue Tree），用 200-400 字写活神态语气与交锋话头后再调用 `novel_present_turn`；否则请按沉浸叙事幕一气呵成写透顺理成章的过渡、探索与局势递进（600-1400 字，推荐调用 1-2 次 `novel_continue_story` 分轮思考与续写，严禁写百十来字就停下来打断！），直到抵达真正的关键抉择点或章节悬念留白后再调用 `novel_present_turn`（关键分岔传 2-4 个选项，悬念留白可仅传 1 个“继续阅读”）。",
                choice.label, hint_part
            )
        };
        (prompt_body, choice.label)
    } else {
        return Err("either choice_id or input_text is required".into());
    };

    state.turn_count = state.turn_count.saturating_add(1);
    state.choices.clear();
    state.free_input = None;
    state.last_presented_turn_id = None;
    write_save_state(&save_id, &state).await?;
    summary.turn_count = state.turn_count;
    summary.updated_at = now_unix_ms_string();
    store::upsert_save(summary)?;
    post_user_action(&save_id, prompt, Some(&label)).await?;
    ok_json(json!({ "accepted": true, "turn_count": state.turn_count, "label": label }))
}

async fn handle_update_save_config(
    save_id: String,
    title: Option<String>,
    model: Option<String>,
    effort: Option<String>,
) -> Result<Vec<u8>, String> {
    let mut summary =
        store::get_save(&save_id).ok_or_else(|| format!("save `{save_id}` not found"))?;
    if let Some(next_title) = title
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        summary.title = next_title.clone();
        if let Some(mut st) = read_save_state(&save_id).await? {
            st.title = next_title;
            write_save_state(&save_id, &st).await?;
        }
    }
    let clean_model = model.as_deref().map(str::trim).filter(|s| !s.is_empty());
    if clean_model.is_some() || effort.is_some() {
        let view = agent_bridge::update_save_agent_config(&save_id, clean_model, effort.as_deref())
            .await?;
        summary.model = view.meta.model;
        summary.effort = view.meta.effort;
    }
    summary.updated_at = now_unix_ms_string();
    store::upsert_save(summary.clone())?;
    ok_json(json!({ "save": summary }))
}

pub(crate) async fn handle_rpc(raw: &[u8]) -> Result<Vec<u8>, String> {
    let req: NovelRpcRequest =
        serde_json::from_slice(raw).map_err(|e| format!("invalid rpc: {e}"))?;
    match req {
        NovelRpcRequest::ListNovels => ok_json(json!({
            "novels": store::list_novels(),
            "recent_saves": store::list_saves(None),
        })),
        NovelRpcRequest::GetNovel { novel_id } => {
            let bp = store::get_novel(&novel_id)
                .ok_or_else(|| format!("novel `{novel_id}` not found"))?;
            let saves = store::list_saves(Some(&novel_id));
            ok_json(json!({
                "novel": PublicNovelDetailView::from(&bp),
                "saves": saves,
            }))
        }
        NovelRpcRequest::DeleteNovel { novel_id } => {
            let save_ids = store::delete_novel(&novel_id)?;
            for sid in save_ids {
                if let Err(err) = delete_agent(&sid).await {
                    eprintln!("warning: failed to delete save agent `{sid}`: {err}");
                }
            }
            ok_json(json!({ "deleted": novel_id }))
        }
        NovelRpcRequest::ListModels => {
            let models = list_models().await?;
            ok_json(json!({ "models": models }))
        }
        NovelRpcRequest::CreateSave {
            novel_id,
            model,
            title,
            effort,
        } => handle_create_save(novel_id, model, title, effort).await,
        NovelRpcRequest::StartSave { save_id } => handle_start_save(save_id).await,
        NovelRpcRequest::UpdateSaveConfig {
            save_id,
            title,
            model,
            effort,
        } => handle_update_save_config(save_id, title, model, effort).await,
        NovelRpcRequest::DeleteSave { save_id } => {
            store::remove_save(&save_id)?;
            if let Err(err) = delete_agent(&save_id).await {
                eprintln!("warning: failed to delete save agent `{save_id}`: {err}");
            }
            ok_json(json!({ "deleted": save_id }))
        }
        NovelRpcRequest::GetSaveSession { save_id } => {
            let session = build_save_session(&save_id).await?;
            ok_json(json!({ "session": session }))
        }
        NovelRpcRequest::ChooseAction {
            save_id,
            choice_id,
            input_text,
        } => handle_choose_action(save_id, choice_id, input_text).await,
        NovelRpcRequest::InterruptSave { save_id } => {
            interrupt_agent(&save_id).await?;
            ok_json(json!({ "interrupted": true }))
        }
    }
}
