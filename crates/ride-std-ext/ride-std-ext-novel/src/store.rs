//! Central disk persistence for dynamic novel blueprints and save index.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use crate::model::{
    NovelBlueprint, NovelBlueprintInput, NovelChapterPlan, NovelCharacter, NovelSaveSummary,
    NovelScript, NovelStyle, NovelSummary, is_safe_id, now_unix_ms_string, slug_or_new,
};

const DEFAULT_ROOT: &str = "/module";
const NOVELS_DIR: &str = "novels";
const SAVES_INDEX: &str = "saves_index.json";
const SEED_MARKER: &str = ".seeded";
const STARTER_ID: &str = "mist-harbor-clocktower";

#[derive(Default)]
struct StoreState {
    root: Option<PathBuf>,
    novels: HashMap<String, NovelBlueprint>,
    saves: Vec<NovelSaveSummary>,
}

static STORE: LazyLock<Mutex<StoreState>> = LazyLock::new(|| Mutex::new(StoreState::default()));
static STORE_REV: LazyLock<tokio::sync::watch::Sender<u64>> =
    LazyLock::new(|| tokio::sync::watch::channel(0).0);

fn bump_revision() {
    STORE_REV.send_modify(|v| *v = v.wrapping_add(1));
}

pub(crate) fn subscribe_revision() -> tokio::sync::watch::Receiver<u64> {
    STORE_REV.subscribe()
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    let tmp = path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4().simple()));
    std::fs::write(&tmp, bytes).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
}

fn starter_blueprint() -> NovelBlueprint {
    NovelBlueprint {
        id: STARTER_ID.into(),
        title: "雾港旧钟楼".into(),
        genre: "雨夜悬疑".into(),
        tagline: "暴雨夜停摆了十三年的钟楼，忽然敲响了第十三声。".into(),
        synopsis: "你是刚抵达雾港的修表匠。受匿名信委托，你带着一盏黄铜提灯踏入被封锁的旧钟楼，要在黎明涨潮前查明失踪的守钟人究竟去向何处。".into(),
        style: NovelStyle {
            pov: "第二人称（“你”）".into(),
            tone: "平实紧凑、细节具体、像好看的悬疑故事一样接地气".into(),
            pacing: "重故事完整性与沉浸感：叙事与调查段落须写透起承转合（单次推进 700-1400 字，可通过多轮思考连续续写，绝不走两步就打断给选项）；仅在与人物当面对峙盘问的高自由度对话树（Dialogue Tree）中切换为紧凑的往复交锋节奏。".into(),
            prose_guidelines: "用自然流畅的现代白话叙事，人物对话贴近真实口语；只写看得见听得着的具体动作、神态与环境声响，不堆砌晦涩修辞或生造设定词，不替读者做决定。".into(),
        },
        script: NovelScript {
            opening_scene: "夜雨顺着雾港的石阶往下淌。你提着工具箱走到旧钟楼侧门前，发现本该锁死的铁链刚被人用重型剪钳剪断，断口还泛着亮色。木门虚掩着一条缝，里面透出昏黄的煤油灯光，紧接着传来有人踩在木楼梯上的脚步声。".into(),
            world_rules: "旧钟楼十三年前因老守钟人沈舟失踪而封闭，平时只有码头巡夜署持有外围钥匙；钟楼分底层门厅、中层齿轮机房和顶层钟室三层；今夜零点整停摆多年的大钟突然敲响了十三下，引来了不止一方人。".into(),
            chapters: vec![
                NovelChapterPlan {
                    id: "ch1".into(),
                    title: "第一幕 · 湿冷门廊".into(),
                    goal: "进入钟楼底层，判断先到的神秘来客是谁，并找到守钟人的日志。".into(),
                    notes: "可在门厅、螺旋梯、值班室三条动线中推进。".into(),
                },
                NovelChapterPlan {
                    id: "ch2".into(),
                    title: "第二幕 · 逆转齿轮".into(),
                    goal: "登上中层机房，解开第十三声钟响的真相。".into(),
                    notes: "当玩家需要输入守钟日志上的四位暗号时，可按需开启受限 free_input。".into(),
                },
            ],
        },
        characters: vec![
            NovelCharacter {
                id: "lin-yan".into(),
                name: "林砚".into(),
                role: "码头巡夜人".into(),
                personality: "嘴硬心软，警惕陌生人，习惯先摸腰间哨子再开口。".into(),
                appearance: "披着滴水的深蓝油布大衣，左眉骨有一道淡白色旧疤。".into(),
                background: "三年前调到雾港，是最后一个见过老守钟人下楼的人。".into(),
                relationship: "对玩家抱有试探性的警惕，若出示匿名信会松动。".into(),
                secret: "匿名信其实是林砚托酒馆老板娘转交的，他不敢用巡夜署的名义上报。".into(),
            },
            NovelCharacter {
                id: "shen-zhou".into(),
                name: "沈舟".into(),
                role: "失踪的守钟人".into(),
                personality: "执拗、精确到近乎偏执，只信任机械与刻度。".into(),
                appearance: "银框单边眼镜，指尖常年沾着蓝色润滑脂。".into(),
                background: "守了雾港旧钟楼二十二年，十三年前封楼后便下落不明。".into(),
                relationship: "玩家受他留下的图纸线索牵引而来。".into(),
                secret: "他当年发现了港务官利用钟楼灯光向走私船发信号的账本，一直藏在顶层钟室夹层里暗中保护证据。".into(),
            },
        ],
        updated_at: now_unix_ms_string(),
    }
}

pub(crate) fn init_default() {
    init_at(DEFAULT_ROOT);
}

pub(crate) fn init_at(root: impl Into<PathBuf>) {
    let root = root.into();
    let mut st = STORE.lock().unwrap_or_else(|e| e.into_inner());
    st.root = Some(root.clone());
    st.novels.clear();
    st.saves.clear();

    let novels_dir = root.join(NOVELS_DIR);
    if let Ok(entries) = std::fs::read_dir(&novels_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            match std::fs::read_to_string(&path)
                .map_err(|e| e.to_string())
                .and_then(|raw| {
                    serde_json::from_str::<NovelBlueprint>(&raw).map_err(|e| e.to_string())
                }) {
                Ok(bp) if is_safe_id(&bp.id) => {
                    st.novels.insert(bp.id.clone(), bp);
                }
                Ok(_) => eprintln!(
                    "warning: skipping novel with unsafe id at {}",
                    path.display()
                ),
                Err(err) => eprintln!("warning: failed to load novel {}: {err}", path.display()),
            }
        }
    }

    let saves_path = root.join(SAVES_INDEX);
    match std::fs::read_to_string(&saves_path) {
        Ok(raw) => match serde_json::from_str::<Vec<NovelSaveSummary>>(&raw) {
            Ok(list) => st.saves = list,
            Err(err) => eprintln!(
                "warning: failed to parse saves index {}: {err}",
                saves_path.display()
            ),
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => eprintln!(
            "warning: failed to read saves index {}: {err}",
            saves_path.display()
        ),
    }

    let marker = root.join(SEED_MARKER);
    if !marker.exists() && st.novels.is_empty() {
        let starter = starter_blueprint();
        let file = novels_dir.join(format!("{}.json", starter.id));
        match serde_json::to_vec_pretty(&starter)
            .map_err(|e| e.to_string())
            .and_then(|bytes| write_atomic(&file, &bytes))
        {
            Ok(()) => {
                st.novels.insert(starter.id.clone(), starter);
                if let Err(err) = write_atomic(&marker, b"seeded\n") {
                    eprintln!("warning: failed to write novel seed marker: {err}");
                }
            }
            Err(err) => eprintln!("warning: failed to seed starter novel: {err}"),
        }
    }
    drop(st);
    bump_revision();
}

pub(crate) fn list_novels() -> Vec<NovelSummary> {
    let st = STORE.lock().unwrap_or_else(|e| e.into_inner());
    let mut out: Vec<NovelSummary> = st
        .novels
        .values()
        .map(|bp| NovelSummary {
            id: bp.id.clone(),
            title: bp.title.clone(),
            genre: bp.genre.clone(),
            tagline: bp.tagline.clone(),
            chapter_count: bp.script.chapters.len(),
            character_count: bp.characters.len(),
            save_count: st.saves.iter().filter(|s| s.novel_id == bp.id).count(),
            updated_at: bp.updated_at.clone(),
        })
        .collect();
    out.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| a.title.cmp(&b.title))
    });
    out
}

pub(crate) fn get_novel(novel_id: &str) -> Option<NovelBlueprint> {
    let st = STORE.lock().unwrap_or_else(|e| e.into_inner());
    st.novels.get(novel_id.trim()).cloned()
}

pub(crate) fn save_novel(input: NovelBlueprintInput) -> Result<NovelBlueprint, String> {
    let title = input.title.trim().to_string();
    if title.is_empty() {
        return Err("novel title cannot be empty".into());
    }
    let id = slug_or_new(input.id.as_deref(), "novel");
    let chapters = input
        .script
        .chapters
        .into_iter()
        .enumerate()
        .filter_map(|(idx, mut ch)| {
            ch.title = ch.title.trim().to_string();
            if ch.title.is_empty() {
                return None;
            }
            ch.id = slug_or_new(Some(&ch.id), &format!("ch{}", idx + 1));
            Some(ch)
        })
        .collect();
    let characters = input
        .characters
        .into_iter()
        .enumerate()
        .filter_map(|(idx, mut ch)| {
            ch.name = ch.name.trim().to_string();
            if ch.name.is_empty() {
                return None;
            }
            ch.id = slug_or_new(Some(&ch.id), &format!("char{}", idx + 1));
            Some(ch)
        })
        .collect();
    let bp = NovelBlueprint {
        id: id.clone(),
        title,
        genre: input.genre.trim().to_string(),
        tagline: input.tagline.trim().to_string(),
        synopsis: input.synopsis.trim().to_string(),
        style: input.style,
        script: NovelScript {
            opening_scene: input.script.opening_scene,
            world_rules: input.script.world_rules,
            chapters,
        },
        characters,
        updated_at: now_unix_ms_string(),
    };

    let mut st = STORE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(root) = &st.root {
        let path = root.join(NOVELS_DIR).join(format!("{id}.json"));
        let bytes = serde_json::to_vec_pretty(&bp).map_err(|e| e.to_string())?;
        write_atomic(&path, &bytes)?;
    }
    st.novels.insert(id, bp.clone());
    drop(st);
    bump_revision();
    Ok(bp)
}

pub(crate) fn upsert_character(
    novel_id: &str,
    character: NovelCharacter,
    delete: bool,
) -> Result<NovelBlueprint, String> {
    let mut bp = get_novel(novel_id).ok_or_else(|| format!("novel `{novel_id}` not found"))?;
    let target_id = character.id.trim().to_string();
    if delete {
        if target_id.is_empty() {
            return Err("character id is required for delete".into());
        }
        bp.characters
            .retain(|c| c.id != target_id && c.name != target_id);
    } else {
        let name = character.name.trim().to_string();
        if name.is_empty() {
            return Err("character name cannot be empty".into());
        }
        let next_id = slug_or_new(Some(&target_id), "char");
        let clean = NovelCharacter {
            id: next_id.clone(),
            name,
            role: character.role,
            personality: character.personality,
            appearance: character.appearance,
            background: character.background,
            relationship: character.relationship,
            secret: character.secret,
        };
        if let Some(slot) = bp.characters.iter_mut().find(|c| c.id == next_id) {
            *slot = clean;
        } else {
            bp.characters.push(clean);
        }
    }
    save_novel(NovelBlueprintInput {
        id: Some(bp.id),
        title: bp.title,
        genre: bp.genre,
        tagline: bp.tagline,
        synopsis: bp.synopsis,
        style: bp.style,
        script: bp.script,
        characters: bp.characters,
    })
}

pub(crate) fn delete_novel(novel_id: &str) -> Result<Vec<String>, String> {
    if !is_safe_id(novel_id) {
        return Err("invalid novel_id".into());
    }
    let mut st = STORE.lock().unwrap_or_else(|e| e.into_inner());
    let removed_saves: Vec<String> = st
        .saves
        .iter()
        .filter(|s| s.novel_id == novel_id)
        .map(|s| s.save_id.clone())
        .collect();
    st.saves.retain(|s| s.novel_id != novel_id);
    st.novels.remove(novel_id);
    if let Some(root) = &st.root {
        let path = root.join(NOVELS_DIR).join(format!("{novel_id}.json"));
        if path.exists() {
            std::fs::remove_file(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        }
        let saves_bytes = serde_json::to_vec_pretty(&st.saves).map_err(|e| e.to_string())?;
        write_atomic(&root.join(SAVES_INDEX), &saves_bytes)?;
    }
    drop(st);
    bump_revision();
    Ok(removed_saves)
}

pub(crate) fn list_saves(novel_id: Option<&str>) -> Vec<NovelSaveSummary> {
    let st = STORE.lock().unwrap_or_else(|e| e.into_inner());
    let mut out: Vec<NovelSaveSummary> = st
        .saves
        .iter()
        .filter(|s| novel_id.is_none_or(|id| s.novel_id == id))
        .cloned()
        .collect();
    out.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    out
}

pub(crate) fn get_save(save_id: &str) -> Option<NovelSaveSummary> {
    let st = STORE.lock().unwrap_or_else(|e| e.into_inner());
    st.saves.iter().find(|s| s.save_id == save_id).cloned()
}

pub(crate) fn upsert_save(summary: NovelSaveSummary) -> Result<(), String> {
    let mut st = STORE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(slot) = st.saves.iter_mut().find(|s| s.save_id == summary.save_id) {
        *slot = summary;
    } else {
        st.saves.push(summary);
    }
    if let Some(root) = &st.root {
        let bytes = serde_json::to_vec_pretty(&st.saves).map_err(|e| e.to_string())?;
        write_atomic(&root.join(SAVES_INDEX), &bytes)?;
    }
    drop(st);
    bump_revision();
    Ok(())
}

pub(crate) fn remove_save(save_id: &str) -> Result<Option<NovelSaveSummary>, String> {
    let mut st = STORE.lock().unwrap_or_else(|e| e.into_inner());
    let pos = st.saves.iter().position(|s| s.save_id == save_id);
    let removed = pos.map(|i| st.saves.remove(i));
    let changed = removed.is_some();
    if changed && let Some(root) = &st.root {
        let bytes = serde_json::to_vec_pretty(&st.saves).map_err(|e| e.to_string())?;
        write_atomic(&root.join(SAVES_INDEX), &bytes)?;
    }
    drop(st);
    if changed {
        bump_revision();
    }
    Ok(removed)
}
