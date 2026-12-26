//! Agent hooks (`instruction`, `tool-catalog`, `tool-execute`, `compaction-facts`)
//! splitting normal co-creation agents (`group == None`) from hidden novel save
//! narrator agents (`group == Some("novel")`).

use std::collections::BTreeMap;

use schemars::{JsonSchema, schema_for};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::agent_bridge::{
    CONTINUE_STORY_TOOL, PRESENT_TURN_TOOL, count_continuations_in_current_step, page_records,
    read_save_state, write_save_state,
};
use crate::contract::{
    CompactionFactsRequest, CompactionFactsResponse, ContentBlock, InstructionRequest,
    InstructionResponse, InstructionSection, ToolCatalogRequest, ToolCatalogResponse,
    ToolDisplayMeta, ToolDisplayStyle, ToolExecuteRequest, ToolExecuteResponse, ToolSpec,
};
use crate::model::{
    NOVEL_GROUP, NovelBlueprint, NovelBlueprintInput, NovelCharacter, NovelChoice, NovelFreeInput,
    NovelSaveState, clamp_choices, clamp_free_input, now_unix_ms_string,
};
use crate::store;
use crate::stream;

const AUTHORING_HINT: &str = "当用户想创建、改写或打磨动态小说的剧本、章节、人物或文风时，优先使用 `novel_list`、`novel_get`、`novel_save_blueprint` 和 `novel_character` 工具直接读写小说蓝图；不要臆测未读取的小说 ID。设计 `style.pacing` 时应强调完整连贯的沉浸叙事幕（避免每几十字就打断给选项），仅在高自由度对话树中采用紧凑往复节奏。";
const MAX_CONTINUE_ROUNDS_PER_STEP: usize = 3;

#[derive(Debug, Deserialize, JsonSchema)]
struct NovelGetArgs {
    novel_id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct NovelSaveArgs {
    novel: NovelBlueprintInput,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct NovelCharacterArgs {
    novel_id: String,
    character: NovelCharacter,
    #[serde(default)]
    delete: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct ContinueStoryArgs {
    /// Brief director reflection on what was just established, why stopping now would be premature, and what concrete dramatic beat or scene progression to write in the next round (hidden from the reader).
    next_beat_plan: String,
    #[serde(default)]
    chapter_title: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct PresentTurnArgs {
    choices: Vec<NovelChoice>,
    #[serde(default)]
    free_input: Option<NovelFreeInput>,
    #[serde(default)]
    chapter_title: Option<String>,
}

fn schema_json<T: JsonSchema>() -> String {
    serde_json::to_string(&schema_for!(T)).unwrap_or_else(|_| "{}".into())
}

fn prose_tool_spec<T: JsonSchema>(
    name: &str,
    description: &str,
    icon: &str,
    labels: (&str, &str),
    running: (&str, &str),
    summary_key: Option<&str>,
) -> ToolSpec {
    ToolSpec {
        name: name.into(),
        description: description.into(),
        input_schema_json: schema_json::<T>(),
        display: Some(ToolDisplayMeta {
            icon: Some(icon.into()),
            label: Some(labels.0.into()),
            label_i18n: Some(BTreeMap::from([("zh".into(), labels.1.into())])),
            running_label: Some(running.0.into()),
            running_label_i18n: Some(BTreeMap::from([("zh".into(), running.1.into())])),
            style: ToolDisplayStyle::Prose,
            tail_preview: false,
            summary_key: summary_key.map(str::to_string),
            location_key: None,
        }),
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
struct EmptyArgs {}

fn authoring_specs() -> Vec<ToolSpec> {
    vec![
        prose_tool_spec::<EmptyArgs>(
            "novel_list",
            "List all dynamic novel blueprints (id, title, genre, counts).",
            "book-open",
            ("List novels", "查看小说列表"),
            ("Listing novels", "读取小说列表"),
            None,
        ),
        prose_tool_spec::<NovelGetArgs>(
            "novel_get",
            "Read the complete blueprint (style, script, chapters, characters) of one dynamic novel.",
            "book-open",
            ("Read novel", "读取小说设定"),
            ("Reading novel", "读取小说设定"),
            Some("novel_id"),
        ),
        prose_tool_spec::<NovelSaveArgs>(
            "novel_save_blueprint",
            "Create or update a dynamic novel blueprint (title, genre, tagline, synopsis, style, script, chapters, characters).",
            "feather",
            ("Save novel blueprint", "保存小说蓝图"),
            ("Saving novel blueprint", "写入小说蓝图"),
            None,
        ),
        prose_tool_spec::<NovelCharacterArgs>(
            "novel_character",
            "Add, update, or delete a single character card inside an existing dynamic novel blueprint.",
            "user",
            ("Edit novel character", "编辑小说人物"),
            ("Updating novel character", "更新小说人物"),
            Some("novel_id"),
        ),
    ]
}

fn continue_story_spec() -> ToolSpec {
    prose_tool_spec::<ContinueStoryArgs>(
        CONTINUE_STORY_TOOL,
        "Continue thinking and writing the next narrative beat in a new agent round WITHOUT interrupting the reader with choices yet. Call this whenever the current scene, exploration, investigation, or dramatic build-up has not yet reached a genuine high-stakes crossroads or active dialogue-tree fork. Your next round's prose appends seamlessly onto the reader's page.",
        "feather",
        ("Continue story", "构思并续写下一拍"),
        ("Planning next beat", "构思下一拍剧情"),
        Some("chapter_title"),
    )
}

fn present_turn_spec() -> ToolSpec {
    prose_tool_spec::<PresentTurnArgs>(
        PRESENT_TURN_TOOL,
        "Hand interaction back to the reader ONLY when a complete, well-developed story arc arrives at a genuine dramatic crossroads, an active high-freedom dialogue-tree exchange, or a major chapter cliffhanger. Pass 2-4 meaningful choices for real forks/dialogue responses, or 1 single page-turn choice (e.g. id='continue', label='继续阅读') at a dramatic chapter breath where forcing fake branches would feel contrived.",
        "sparkles",
        ("Present choices", "提交本回合选项"),
        ("Presenting choices", "生成互动选项"),
        Some("chapter_title"),
    )
}

fn render_director_prompt(bp: &NovelBlueprint, state: &NovelSaveState) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "你是华语互动小说《{}》的唯一执笔作家，用自然、平实、有画面感的现代中文，为读者讲一个前后连贯的好故事。\n",
        bp.title
    ));
    if !bp.genre.is_empty() {
        out.push_str(&format!("题材：{}\n", bp.genre));
    }
    if !bp.synopsis.is_empty() {
        out.push_str(&format!("故事梗概：{}\n", bp.synopsis));
    }
    out.push_str("\n## 风格设定\n");
    if !bp.style.pov.is_empty() {
        out.push_str(&format!("- 视角：{}\n", bp.style.pov));
    }
    if !bp.style.tone.is_empty() {
        out.push_str(&format!("- 基调：{}\n", bp.style.tone));
    }
    if !bp.style.pacing.is_empty() {
        out.push_str(&format!("- 节奏：{}\n", bp.style.pacing));
    }
    if !bp.style.prose_guidelines.is_empty() {
        out.push_str(&format!("- 笔法要求：{}\n", bp.style.prose_guidelines));
    }
    if !bp.script.world_rules.is_empty() {
        out.push_str(&format!("\n## 背景常识\n{}\n", bp.script.world_rules));
    }
    if !bp.script.chapters.is_empty() {
        out.push_str("\n## 章节脉络\n");
        for (idx, ch) in bp.script.chapters.iter().enumerate() {
            out.push_str(&format!("{}. {} — {}", idx + 1, ch.title, ch.goal));
            if !ch.notes.is_empty() {
                out.push_str(&format!("（{}）", ch.notes));
            }
            out.push('\n');
        }
    }
    if !bp.characters.is_empty() {
        out.push_str("\n## 人物档案（[暗线秘密] 仅供执笔参考，切勿提前泄露）\n");
        for ch in &bp.characters {
            out.push_str(&format!(
                "- {}（{}）：性格={}；外貌={}；背景={}；关系={}",
                ch.name, ch.role, ch.personality, ch.appearance, ch.background, ch.relationship
            ));
            if !ch.secret.is_empty() {
                out.push_str(&format!("；[暗线秘密]={}", ch.secret));
            }
            out.push('\n');
        }
    }
    out.push_str("\n## 当前进度\n");
    if !state.chapter_title.is_empty() {
        out.push_str(&format!("- 当前章节：{}\n", state.chapter_title));
    }
    out.push_str(&format!("- 已进行幕数：{}\n", state.turn_count));
    out.push_str(
        "\n## 语言与“说人话”铁律\n\
         1. 平实白话，拒绝云里雾里：用读者一眼能看懂的日常现代中文写清“谁在哪、做了什么动作、说了什么话、周围发生了什么具体变化”。人物对白必须贴合身份、自然口语化，严禁翻译腔、舞台腔、散文诗式空洞抒情或故弄玄虚的“谜语人”台词。\n\
         2. 严禁混杂术语与生造黑话：严禁在正文和选项中夹杂英文单词、AI/编程/游戏系统词（如“参数、判定、触发、节点、分支、好感度、线索值、回合、玩家、系统”）、括号注解或生造晦涩的伪科学/奇幻复合词。背景信息只通过眼前可见的具体事物自然带出，绝不像设定说明书一样背诵概念。\n\
         3. 克制修辞：少堆砌抽象形容词与连环隐喻，不写“空气中弥漫着不可名状的张力”之类空话，以干净利落的动作、声响与神态细节推动故事。\n",
    );
    if state.turn_count <= 1 {
        out.push_str(
            "\n## 全新作品开篇第一页（零预设上下文铁律）\n\
             1. 读者刚刚点进这部全新作品，此前没有读过任何文字（包括故事梗概、背景常识与开场情境大纲）！\n\
             2. 严禁出现“半截续写感”：开头绝不能写“那脚步声又响了”“你再次看向断口”“刚才那个人”等默认读者已知前情的指代。必须从头把主角是谁、为何来到此地、身处的具体环境与眼前刚刚出现的异样完整写进正文，让零基础读者第一段就能读懂来龙去脉。\n\
             3. 把决定权留给读者：开场铺陈清楚后，只写外部局势与他人的反应，不要替“你”擅自做重大决定。\n",
        );
    } else {
        out.push_str(
            "\n## 剧情连贯性铁律\n\
             1. 第一句紧接上一动作的直接结果：每幕开头必须立刻承接读者刚刚做出的行动或说出的话，先交代它直接引发了什么反应，再往下推进。\n\
             2. 时空与人物严丝合缝：保持人物位置、随身物品、已知信息与时间流逝前后一致；未经明确的行动过渡，严禁无铺垫切换场景或让人物凭空出现、消失。\n\
             3. 把决定权留给读者：只写外部局势与他人的反应，不要替“你”擅自做重大决定或替“你”发表长篇大论。\n",
        );
    }
    out.push_str(
        "\n## 叙事完整性与三态节奏范式\n\
         1. 故事完整性第一铁律（严禁写几十字、一两百字就打断读者）：\n\
            - 这是一部真正的小说，不是每走两步就弹选择题的简陋问答机。对于推门进屋、穿行走廊、搜寻现场、翻阅线索、上下楼梯、顺手观察与常规寒暄等顺理成章的连贯过程，执笔作家必须一气呵成直接写完，绝不能拿无关痛痒的琐碎微动作（如“先迈进去还是再听一秒”“先看左边的桌子还是右边的椅子”）打断读者的沉浸感！\n\
            - “把决定权留给读者”指的是重大立场、冒险路线、人际取舍与关键对话态度由读者决定，绝不是让读者替主角走每一步路。\n\
         2. 多轮思考与连续落笔机制（`novel_continue_story` vs `novel_present_turn`）：\n\
            - 你不需要在单轮输出（单个 turn）里仓促把故事写完并立刻交出选项！\n\
            - 当你写完当前这一小节（建议单轮扎实展开 350–700 字），只要觉得整场戏的起承转合还没写透、冲突还没推到真正有分量的节点，或者你想先停下来构思下一拍的伏笔与人物反应，就调用 `novel_continue_story`（在 `next_beat_plan` 中记下你的下一拍构思，读者完全不可见）。系统会立刻进入你的下一轮思考与输出，新写出的正文会无缝接在读者书页下方。你可以连续多轮思考、分段续写，直到把一整场戏写完整、写过瘾，最后再调用 `novel_present_turn`。\n\
            - 跨轮续写时，下一轮第一句必须像同一章小说自然换段一样紧接上文，严禁重复上一轮写过的句子或做总结。\n\
         3. 三大叙事节奏范式（根据当前戏份自动切换）：\n\
            - 范式 A · 沉浸叙事幕（默认主范式：开篇 / 探索调查 / 行动推进 / 剧情转折）：重在铺陈氛围、感官细节、行动链条与局势递进。单次读者行动后应推进一整段有头有尾的饱满情节（总篇幅通常 700–1500 字，推荐用 1–2 次 `novel_continue_story` 分拍打磨推进），直到撞上真正改变局势的两难抉择或新冲突时，再调用 `novel_present_turn` 提供 2–4 个有实质差异的行动选项。\n\
            - 范式 B · 高自由度对话树（Dialogue Tree：当面对峙 / 审讯套话 / 谈判交锋）：唯一适合高频互动的场景。仅当“你”与关键人物面对面展开高自由度言语交锋、每一句怎么接话都会直接改变对方态度与信息吐露时，切换为紧凑往复的对话树节奏：单轮写活对方的神态动作、语气潜台词与刚抛给你的话头（200–400 字，切忌干瘪到只有一两句台词），随即调用 `novel_present_turn` 给出 2–4 个不同话术/态度的回应选项（确需读者亲口输入暗号、名字或特定词句时才开启 `free_input`）。一旦对话告一段落重新转入行动，立即切回范式 A。\n\
            - 范式 C · 悬念留白单步翻页（拒绝硬凑虚假选项）：当一场完整的重头戏恰好收束在真相揭晓、章末高潮悬念或大跨度转场处，此时硬凑 3–4 个分支反而刻意生硬时，调用 `novel_present_turn` 只需提交 1 个翻页按钮（例如 `choices: [{\"id\": \"continue\", \"label\": \"继续阅读\"}]`），不强迫读者做无意义分岔。\n\
         4. 纯正文输出红线：你输出的每一个字都会直接印在读者的书页上：严禁输出任何括号状态备注、系统回执或诸如“（正文与选项已提交）”“（本幕结束）”之类的出戏文字！也不要加章节标题前缀、不要在正文里列 A/B/C 选项、不要写出 `<tool_use>`、`<tool_call>`、`<parameters>` 或任何 JSON/XML 工具调用标签，工具只能通过原生函数调用触发。",
    );
    out
}

pub(crate) async fn handle_instruction(raw: &[u8]) -> Result<Vec<u8>, String> {
    if raw.is_empty() {
        return serde_json::to_vec(&InstructionResponse {
            sections: Vec::new(),
        })
        .map_err(|e| e.to_string());
    }
    let req: InstructionRequest = serde_json::from_slice(raw).map_err(|e| e.to_string())?;
    let sections = match req.group.as_deref() {
        None => vec![InstructionSection {
            id: "novel_authoring".into(),
            priority: 72,
            content: AUTHORING_HINT.into(),
        }],
        Some(NOVEL_GROUP) => {
            let state = match read_save_state(&req.agent_id).await {
                Ok(Some(st)) => st,
                Ok(None) => {
                    return serde_json::to_vec(&InstructionResponse {
                        sections: Vec::new(),
                    })
                    .map_err(|e| e.to_string());
                }
                Err(err) => {
                    eprintln!(
                        "warning: novel failed to read state for `{}`: {err}",
                        req.agent_id
                    );
                    return serde_json::to_vec(&InstructionResponse {
                        sections: Vec::new(),
                    })
                    .map_err(|e| e.to_string());
                }
            };
            let Some(bp) = store::get_novel(&state.novel_id) else {
                return serde_json::to_vec(&InstructionResponse {
                    sections: Vec::new(),
                })
                .map_err(|e| e.to_string());
            };
            vec![InstructionSection {
                id: "identity".into(),
                priority: 5,
                content: render_director_prompt(&bp, &state),
            }]
        }
        Some(_) => Vec::new(),
    };
    serde_json::to_vec(&InstructionResponse { sections }).map_err(|e| e.to_string())
}

pub(crate) fn handle_tool_catalog(raw: &[u8]) -> Result<Vec<u8>, String> {
    let req: ToolCatalogRequest = serde_json::from_slice(raw).map_err(|e| e.to_string())?;
    let specs = match req.group.as_deref() {
        None => authoring_specs(),
        Some(NOVEL_GROUP) => vec![continue_story_spec(), present_turn_spec()],
        Some(_) => Vec::new(),
    };
    serde_json::to_vec(&ToolCatalogResponse { specs }).map_err(|e| e.to_string())
}

pub(crate) async fn handle_compaction_facts(raw: &[u8]) -> Result<Vec<u8>, String> {
    let req: CompactionFactsRequest = serde_json::from_slice(raw).map_err(|e| e.to_string())?;
    let Ok(Some(state)) = read_save_state(&req.agent_id).await else {
        return serde_json::to_vec(&CompactionFactsResponse { facts: Vec::new() })
            .map_err(|e| e.to_string());
    };
    let mut facts = Vec::new();
    if !state.chapter_title.is_empty() {
        facts.push(format!("当前小说章节：{}", state.chapter_title));
    }
    serde_json::to_vec(&CompactionFactsResponse { facts }).map_err(|e| e.to_string())
}

fn ok_response(val: Value, stop_turn: bool) -> Result<Vec<u8>, String> {
    let content = vec![ContentBlock::Text(
        serde_json::to_string(&val).map_err(|e| e.to_string())?,
    )];
    serde_json::to_vec(&ToolExecuteResponse {
        content_json: serde_json::to_string(&content).map_err(|e| e.to_string())?,
        is_error: false,
        stop_turn: stop_turn.then_some(true),
    })
    .map_err(|e| e.to_string())
}

fn err_response(msg: impl Into<String>) -> Result<Vec<u8>, String> {
    let content = vec![ContentBlock::Text(msg.into())];
    serde_json::to_vec(&ToolExecuteResponse {
        content_json: serde_json::to_string(&content).map_err(|e| e.to_string())?,
        is_error: true,
        stop_turn: None,
    })
    .map_err(|e| e.to_string())
}

async fn handle_continue_story(req: &ToolExecuteRequest) -> Result<Vec<u8>, String> {
    if req.group.as_deref() != Some(NOVEL_GROUP) {
        return err_response("novel_continue_story is only available to novel save agents");
    }
    let args: ContinueStoryArgs = match serde_json::from_str(&req.arguments_json) {
        Ok(v) => v,
        Err(e) => return err_response(format!("invalid arguments: {e}")),
    };
    if let Some(chapter) = args
        .chapter_title
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        let mut state = match read_save_state(&req.agent_id).await {
            Ok(Some(st)) => st,
            Ok(None) => return err_response("save state not initialized for this agent"),
            Err(e) => return err_response(e),
        };
        state.chapter_title = chapter;
        if let Err(e) = write_save_state(&req.agent_id, &state).await {
            return err_response(e);
        }
        if let Some(mut summary) = store::get_save(&req.agent_id) {
            summary.chapter_title = state.chapter_title.clone();
            summary.turn_count = state.turn_count;
            summary.updated_at = now_unix_ms_string();
            if let Err(e) = store::upsert_save(summary) {
                eprintln!("warning: failed to update save summary: {e}");
            }
        }
    }
    let records = match page_records(&req.agent_id).await {
        Ok(r) => r,
        Err(e) => return err_response(format!("failed to read story history: {e}")),
    };
    let prior = count_continuations_in_current_step(&records);
    if prior + 1 < MAX_CONTINUE_ROUNDS_PER_STEP {
        ok_response(
            json!({
                "continue_writing": true,
                "next_round": prior + 2,
                "next_beat_plan": args.next_beat_plan,
                "director_cue": "请直接紧接上一段正文最后一句话自然往下写（严禁重复上一段已写内容，严禁写前情提要或过渡备注），把这一拍剧情饱满写透。写完后若仍未抵达真正值得打断读者的关键抉择/对话分岔点，可继续调用 `novel_continue_story`；若整场戏已完整立住并抵达分岔口或章节悬念，再调用 `novel_present_turn`。"
            }),
            false,
        )
    } else if prior + 1 == MAX_CONTINUE_ROUNDS_PER_STEP {
        ok_response(
            json!({
                "continue_writing": true,
                "next_round": prior + 2,
                "final_beat_in_step": true,
                "next_beat_plan": args.next_beat_plan,
                "director_cue": "请紧接前文完成本幕最后一拍推进（切勿重复前文），将局势自然收束到关键戏剧抉择点、对话交锋点或章节悬念留白，并在本轮正文结束后调用 `novel_present_turn`。"
            }),
            false,
        )
    } else {
        ok_response(
            json!({
                "continue_writing": false,
                "must_present_turn": true,
                "director_cue": "当前这一幕篇幅已非常饱满，请勿再续写新正文，直接调用一次 `novel_present_turn` 收束本幕（若此处无需强行分岔，可只提交 1 个“继续阅读”按钮）。"
            }),
            false,
        )
    }
}

pub(crate) async fn handle_tool_execute(raw: &[u8]) -> Result<Vec<u8>, String> {
    let req: ToolExecuteRequest = serde_json::from_slice(raw).map_err(|e| e.to_string())?;
    match req.tool_name.as_str() {
        "novel_list" => {
            if req.group.is_some() {
                return err_response("novel_list is only available to normal chat agents");
            }
            ok_response(json!({ "novels": store::list_novels() }), false)
        }
        "novel_get" => {
            if req.group.is_some() {
                return err_response("novel_get is only available to normal chat agents");
            }
            let args: NovelGetArgs = match serde_json::from_str(&req.arguments_json) {
                Ok(v) => v,
                Err(e) => return err_response(format!("invalid arguments: {e}")),
            };
            match store::get_novel(&args.novel_id) {
                Some(bp) => ok_response(json!({ "novel": bp }), false),
                None => err_response(format!("novel `{}` not found", args.novel_id)),
            }
        }
        "novel_save_blueprint" => {
            if req.group.is_some() {
                return err_response(
                    "novel_save_blueprint is only available to normal chat agents",
                );
            }
            let args: NovelSaveArgs = match serde_json::from_str(&req.arguments_json) {
                Ok(v) => v,
                Err(e) => return err_response(format!("invalid arguments: {e}")),
            };
            match store::save_novel(args.novel) {
                Ok(bp) => ok_response(json!({ "saved": bp }), false),
                Err(e) => err_response(e),
            }
        }
        "novel_character" => {
            if req.group.is_some() {
                return err_response("novel_character is only available to normal chat agents");
            }
            let args: NovelCharacterArgs = match serde_json::from_str(&req.arguments_json) {
                Ok(v) => v,
                Err(e) => return err_response(format!("invalid arguments: {e}")),
            };
            match store::upsert_character(&args.novel_id, args.character, args.delete) {
                Ok(bp) => ok_response(json!({ "saved": bp }), false),
                Err(e) => err_response(e),
            }
        }
        CONTINUE_STORY_TOOL => handle_continue_story(&req).await,
        PRESENT_TURN_TOOL => {
            if req.group.as_deref() != Some(NOVEL_GROUP) {
                return err_response("novel_present_turn is only available to novel save agents");
            }
            let args: PresentTurnArgs = match serde_json::from_str(&req.arguments_json) {
                Ok(v) => v,
                Err(e) => return err_response(format!("invalid arguments: {e}")),
            };
            let choices = clamp_choices(args.choices);
            if choices.is_empty() {
                return err_response("at least 1 non-empty choice is required");
            }
            let free_input = clamp_free_input(args.free_input);
            let mut state = match read_save_state(&req.agent_id).await {
                Ok(Some(st)) => st,
                Ok(None) => return err_response("save state not initialized for this agent"),
                Err(e) => return err_response(e),
            };
            if let Some(chapter) = args
                .chapter_title
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
            {
                state.chapter_title = chapter;
            }
            state.choices = choices.clone();
            state.free_input = free_input.clone();
            state.last_presented_turn_id = Some(req.call_id.clone());
            if let Err(e) = write_save_state(&req.agent_id, &state).await {
                return err_response(e);
            }
            if let Some(mut summary) = store::get_save(&req.agent_id) {
                summary.chapter_title = state.chapter_title.clone();
                summary.turn_count = state.turn_count;
                summary.updated_at = now_unix_ms_string();
                if let Err(e) = store::upsert_save(summary) {
                    eprintln!("warning: failed to update save summary: {e}");
                }
            }
            stream::notify_turn_presented(&req.agent_id, &state, &choices, free_input.as_ref());
            ok_response(
                json!({
                    "committed": true,
                    "choice_count": choices.len(),
                    "free_input_enabled": free_input.is_some(),
                }),
                true,
            )
        }
        other => err_response(format!("unknown novel tool: {other}")),
    }
}
