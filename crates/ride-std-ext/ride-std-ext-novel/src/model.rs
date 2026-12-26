//! Data models, validation/clamping, and wire contracts for `ride-std-ext-novel`.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub(crate) const NOVEL_GROUP: &str = "novel";
pub(crate) const NOVEL_STATE_NAMESPACE: &str = "novel.state";
pub(crate) const MAX_FREE_INPUT_LEN: u32 = 160;
pub(crate) const DEFAULT_FREE_INPUT_LEN: u32 = 64;
pub(crate) const MAX_CHOICES: usize = 5;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub(crate) struct NovelStyle {
    #[serde(default)]
    pub pov: String,
    #[serde(default)]
    pub tone: String,
    #[serde(default)]
    pub pacing: String,
    #[serde(default)]
    pub prose_guidelines: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub(crate) struct NovelChapterPlan {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub goal: String,
    #[serde(default)]
    pub notes: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub(crate) struct NovelScript {
    #[serde(default)]
    pub opening_scene: String,
    #[serde(default)]
    pub world_rules: String,
    #[serde(default)]
    pub chapters: Vec<NovelChapterPlan>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub(crate) struct NovelCharacter {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub personality: String,
    #[serde(default)]
    pub appearance: String,
    #[serde(default)]
    pub background: String,
    #[serde(default)]
    pub relationship: String,
    /// Hidden narrative truth visible only to the Director agent, stripped for the player UI.
    #[serde(default)]
    pub secret: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub(crate) struct NovelBlueprint {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub genre: String,
    #[serde(default)]
    pub tagline: String,
    #[serde(default)]
    pub synopsis: String,
    #[serde(default)]
    pub style: NovelStyle,
    #[serde(default)]
    pub script: NovelScript,
    #[serde(default)]
    pub characters: Vec<NovelCharacter>,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct NovelSummary {
    pub id: String,
    pub title: String,
    pub genre: String,
    pub tagline: String,
    pub chapter_count: usize,
    pub character_count: usize,
    pub save_count: usize,
    pub updated_at: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ChoiceTone {
    #[default]
    Default,
    Primary,
    Cautious,
    Insight,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub(crate) struct NovelChoice {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    #[serde(default)]
    pub tone: ChoiceTone,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub(crate) struct NovelFreeInput {
    pub enabled: bool,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    #[serde(default = "default_free_input_len")]
    pub max_length: u32,
}

fn default_free_input_len() -> u32 {
    DEFAULT_FREE_INPUT_LEN
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct NovelSaveSummary {
    pub save_id: String,
    pub novel_id: String,
    pub title: String,
    pub chapter_title: String,
    pub turn_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct NovelSaveState {
    pub novel_id: String,
    pub save_id: String,
    pub title: String,
    #[serde(default)]
    pub chapter_title: String,
    #[serde(default)]
    pub turn_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_presented_turn_id: Option<String>,
    #[serde(default)]
    pub choices: Vec<NovelChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub free_input: Option<NovelFreeInput>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SceneRole {
    Narrator,
    PlayerAction,
    Notice,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct StorySceneView {
    pub id: String,
    pub role: SceneRole,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choice_label: Option<String>,
    #[serde(default)]
    pub streaming: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PublicCharacterView {
    pub id: String,
    pub name: String,
    pub role: String,
    pub personality: String,
    pub appearance: String,
    pub background: String,
    pub relationship: String,
}

impl From<&NovelCharacter> for PublicCharacterView {
    fn from(c: &NovelCharacter) -> Self {
        Self {
            id: c.id.clone(),
            name: c.name.clone(),
            role: c.role.clone(),
            personality: c.personality.clone(),
            appearance: c.appearance.clone(),
            background: c.background.clone(),
            relationship: c.relationship.clone(),
        }
    }
}

/// Spoiler-free public cover view returned to the reader MiniApp (`get_novel`).
/// Strips `character.secret`, `script.opening_scene`, `script.world_rules`, and
/// `chapters[].goal/notes` so players never see director-only spoilers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PublicNovelDetailView {
    pub id: String,
    pub title: String,
    pub genre: String,
    pub tagline: String,
    pub synopsis: String,
    pub pov: String,
    pub tone: String,
    pub chapter_titles: Vec<String>,
    pub characters: Vec<PublicCharacterView>,
    pub updated_at: String,
}

impl From<&NovelBlueprint> for PublicNovelDetailView {
    fn from(bp: &NovelBlueprint) -> Self {
        Self {
            id: bp.id.clone(),
            title: bp.title.clone(),
            genre: bp.genre.clone(),
            tagline: bp.tagline.clone(),
            synopsis: bp.synopsis.clone(),
            pov: bp.style.pov.clone(),
            tone: bp.style.tone.clone(),
            chapter_titles: bp.script.chapters.iter().map(|c| c.title.clone()).collect(),
            characters: bp
                .characters
                .iter()
                .map(PublicCharacterView::from)
                .collect(),
            updated_at: bp.updated_at.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SaveSessionView {
    pub save: NovelSaveSummary,
    pub novel_title: String,
    pub state: NovelSaveState,
    pub characters: Vec<PublicCharacterView>,
    pub scenes: Vec<StorySceneView>,
    pub busy: bool,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub choices: Vec<NovelChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub free_input: Option<NovelFreeInput>,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub(crate) struct NovelBlueprintInput {
    #[serde(default)]
    pub id: Option<String>,
    pub title: String,
    #[serde(default)]
    pub genre: String,
    #[serde(default)]
    pub tagline: String,
    #[serde(default)]
    pub synopsis: String,
    #[serde(default)]
    pub style: NovelStyle,
    #[serde(default)]
    pub script: NovelScript,
    #[serde(default)]
    pub characters: Vec<NovelCharacter>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub(crate) enum NovelRpcRequest {
    ListNovels,
    GetNovel {
        novel_id: String,
    },
    DeleteNovel {
        novel_id: String,
    },
    ListModels,
    CreateSave {
        novel_id: String,
        #[serde(default)]
        model: Option<String>,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        effort: Option<String>,
    },
    StartSave {
        save_id: String,
    },
    UpdateSaveConfig {
        save_id: String,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        model: Option<String>,
        #[serde(default)]
        effort: Option<String>,
    },
    DeleteSave {
        save_id: String,
    },
    GetSaveSession {
        save_id: String,
    },
    ChooseAction {
        save_id: String,
        #[serde(default)]
        choice_id: Option<String>,
        #[serde(default)]
        input_text: Option<String>,
    },
    InterruptSave {
        save_id: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum NovelStreamEvent {
    Catalog {
        novels: Vec<NovelSummary>,
        recent_saves: Vec<NovelSaveSummary>,
    },
    NovelDetail {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        novel: Option<PublicNovelDetailView>,
        saves: Vec<NovelSaveSummary>,
    },
    Snapshot {
        session: SaveSessionView,
    },
    ProseDelta {
        turn_id: String,
        delta: String,
    },
    TurnPresented {
        state: NovelSaveState,
        choices: Vec<NovelChoice>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        free_input: Option<NovelFreeInput>,
    },
    Status {
        busy: bool,
        status: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
}

pub(crate) fn is_safe_id(raw: &str) -> bool {
    let s = raw.trim();
    !s.is_empty()
        && s.len() <= 80
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub(crate) fn slug_or_new(raw: Option<&str>, fallback_prefix: &str) -> String {
    if let Some(id) = raw.map(str::trim).filter(|s| is_safe_id(s)) {
        return id.to_string();
    }
    format!(
        "{fallback_prefix}-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    )
}

pub(crate) fn clamp_choices(raw: Vec<NovelChoice>) -> Vec<NovelChoice> {
    let mut out = Vec::new();
    for (idx, mut choice) in raw.into_iter().enumerate() {
        let label = choice.label.trim().to_string();
        if label.is_empty() {
            continue;
        }
        choice.label = label;
        choice.id = if is_safe_id(&choice.id) {
            choice.id.trim().to_string()
        } else {
            format!("c{}", idx + 1)
        };
        if out.iter().any(|c: &NovelChoice| c.id == choice.id) {
            choice.id = format!("c{}_{}", idx + 1, out.len() + 1);
        }
        choice.hint = choice
            .hint
            .map(|h| h.trim().to_string())
            .filter(|h| !h.is_empty());
        out.push(choice);
        if out.len() >= MAX_CHOICES {
            break;
        }
    }
    out
}

pub(crate) fn clamp_free_input(raw: Option<NovelFreeInput>) -> Option<NovelFreeInput> {
    let mut input = raw?;
    if !input.enabled {
        return None;
    }
    let prompt = input.prompt.trim().to_string();
    if prompt.is_empty() {
        return None;
    }
    input.prompt = prompt;
    input.placeholder = input
        .placeholder
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty());
    input.max_length = input.max_length.clamp(1, MAX_FREE_INPUT_LEN);
    Some(input)
}

pub(crate) fn fallback_choices() -> Vec<NovelChoice> {
    vec![
        NovelChoice {
            id: "continue".into(),
            label: "继续推进剧情".into(),
            hint: Some("顺着当前局势往下发展".into()),
            tone: ChoiceTone::Primary,
        },
        NovelChoice {
            id: "observe".into(),
            label: "观察周围细节".into(),
            hint: Some("留意人物神态与环境线索".into()),
            tone: ChoiceTone::Insight,
        },
    ]
}

pub(crate) fn retry_choices() -> Vec<NovelChoice> {
    vec![NovelChoice {
        id: "retry".into(),
        label: "重试本回合".into(),
        hint: Some("重新演绎上一段情节".into()),
        tone: ChoiceTone::Primary,
    }]
}

pub(crate) fn now_unix_ms_string() -> String {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis().to_string())
        .unwrap_or_else(|_| "0".into())
}

const TOOL_OPEN_TAGS: &[&str] = &[
    "<tool_use>",
    "<tool_use\n",
    "<tool_use ",
    "<tool_call>",
    "<tool_call\n",
    "<tool_call ",
    "<minimax:tool_call>",
    "<|tool_call|>",
    "<|tool_calls_begin|>",
    "<｜tool▁calls▁begin｜>",
];

const TOOL_CLOSE_TAGS: &[&str] = &[
    "</tool_use>",
    "</tool_call>",
    "</minimax:tool_call>",
    "<|tool_call_end|>",
    "<|tool_calls_end|>",
    "<｜tool▁calls▁end｜>",
];

/// Returns the safe monotonic prose prefix during streaming by stopping at the
/// earliest leaked tool-call tag or any trailing partial prefix of one.
pub(crate) fn sanitize_streaming_prose(raw: &str) -> &str {
    let mut cut = raw.len();
    for tag in TOOL_OPEN_TAGS {
        if let Some(pos) = raw.find(tag) {
            cut = cut.min(pos);
        }
    }
    let slice = &raw[..cut];
    // Hold back a trailing partial open tag (e.g. "<", "<tool_", "<|tool")
    // so tags never flash before completing.
    for tag in TOOL_OPEN_TAGS {
        let max_check = slice.len().min(tag.len().saturating_sub(1));
        for len in (1..=max_check).rev() {
            let start = slice.len() - len;
            if slice.is_char_boundary(start)
                && tag.is_char_boundary(len)
                && slice.ends_with(&tag[..len])
            {
                cut = cut.min(start);
                break;
            }
        }
    }
    &raw[..cut]
}

/// Removes leaked inline XML/special-token tool-call blocks (including optional
/// surrounding markdown code fences) from stored or displayed narrative prose.
pub(crate) fn sanitize_prose_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    loop {
        let next_open = TOOL_OPEN_TAGS
            .iter()
            .filter_map(|tag| rest.find(tag).map(|pos| (pos, *tag)))
            .min_by_key(|(pos, _)| *pos);
        let Some((open_pos, _)) = next_open else {
            out.push_str(rest);
            break;
        };
        let mut before = &rest[..open_pos];
        let after_open = &rest[open_pos..];
        let next_close = TOOL_CLOSE_TAGS
            .iter()
            .filter_map(|tag| after_open.find(tag).map(|pos| (pos, tag.len())))
            .min_by_key(|(pos, _)| *pos);
        let Some((close_rel, close_len)) = next_close else {
            // Unclosed tool tag at end of message: strip trailing fence opener if present.
            if let Some(fence) = before
                .trim_end()
                .strip_suffix("```xml")
                .or_else(|| before.trim_end().strip_suffix("```"))
            {
                before = fence;
            }
            out.push_str(before);
            break;
        };
        let mut after = &after_open[close_rel + close_len..];
        let trimmed_before = before.trim_end();
        let trimmed_after = after.trim_start();
        if let Some(stripped_before) = trimmed_before
            .strip_suffix("```xml")
            .or_else(|| trimmed_before.strip_suffix("```"))
            && let Some(stripped_after) = trimmed_after.strip_prefix("```")
        {
            before = stripped_before;
            after = stripped_after;
        }
        out.push_str(before);
        rest = after;
    }
    out.trim().to_string()
}

#[derive(Debug, Deserialize)]
struct InlinePresentPayload {
    #[serde(default)]
    choices: Vec<NovelChoice>,
    #[serde(default)]
    free_input: Option<NovelFreeInput>,
}

/// Best-effort recovery when a model leaks `novel_present_turn` as inline
/// `<tool_use>` / `<tool_call>` markup instead of a structured tool call.
pub(crate) fn extract_inline_present_turn(
    raw: &str,
) -> Option<(Vec<NovelChoice>, Option<NovelFreeInput>)> {
    let open_pos = TOOL_OPEN_TAGS
        .iter()
        .filter_map(|tag| raw.find(tag))
        .min()?;
    let block = &raw[open_pos..];
    if !block.contains("novel_present_turn") {
        return None;
    }
    let json_start = block.find('{')?;
    let json_end = block.rfind('}')?;
    if json_end < json_start {
        return None;
    }
    let parsed: InlinePresentPayload = serde_json::from_str(&block[json_start..=json_end]).ok()?;
    let choices = clamp_choices(parsed.choices);
    if choices.is_empty() {
        return None;
    }
    Some((choices, clamp_free_input(parsed.free_input)))
}
