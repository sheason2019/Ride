//! Dynamic novel MiniApp extension (`ride-std-ext-novel`).
//!
//! - Central role: owns `/module/novels/*.json` + `/module/saves_index.json`,
//!   registers the MiniApp entry via `chat/ext/miniapps`, provides co-creation
//!   tools (`novel_list`, `novel_get`, `novel_save_blueprint`, `novel_character`)
//!   for normal agents, drives hidden save agents (`group = "novel"`) with a
//!   Director prompt and `novel_present_turn`, and serves `novel/rpc` + `novel/stream`.
//! - Peer role: serves static UI assets from `/assets` and bridges
//!   `/api/novel/rpc` + `/api/novel/stream` to Central.

mod agent_bridge;
mod http;
mod model;
mod rpc;
mod store;
mod stream;
mod tools;

use serde_json::json;
use wit_bindgen::rt::async_support::spawn_local;

wit_bindgen::generate!({
    path: "wit",
    world: "ride:std-ext-novel/novel-guest@0.1.0",
    generate_all,
});

pub(crate) mod contract {
    ride_contract::generate!("module.json");
}

use exports::ride::kernel::module_guest::Guest as ModuleGuest;
use exports::wasi::http::handler::Guest as HttpHandler;
use ride::kernel::bus::ModuleContext;
use ride::kernel::sys::NodeRole;
use wasi::http::types::{ErrorCode, Request, Response};

pub struct NovelComponent;

fn miniapps_descriptor_bytes() -> Vec<u8> {
    json!({
        "miniapps": [
            {
                "id": "novel",
                "title": "Dynamic Novel",
                "title_i18n": { "zh": "动态小说" },
                "description": "Co-create scripts & characters with agents and play converged interactive novels",
                "description_i18n": { "zh": "与 Agent 共创剧本人物，并通过收敛选项游玩动态小说" },
                "icon": "book-open",
                "path": "/",
                "order": 20
            }
        ]
    })
    .to_string()
    .into_bytes()
}

impl ModuleGuest for NovelComponent {
    async fn start(ctx: ModuleContext) -> Result<(), String> {
        if ctx.node_info().role != NodeRole::Central {
            ctx.ready();
            ctx.wait_teardown().await;
            return Ok(());
        }
        store::init_default();

        let miniapps_payload = miniapps_descriptor_bytes();
        let channels = [
            contract::channels::CHAT_EXT_MINIAPPS,
            contract::channels::AGENT_EXT_INSTRUCTION,
            contract::channels::AGENT_EXT_TOOL_CATALOG,
            contract::channels::AGENT_EXT_TOOL_EXECUTE_SELF,
            contract::channels::AGENT_EXT_COMPACTION_FACTS,
            contract::channels::NOVEL_RPC,
            contract::channels::NOVEL_STREAM,
            contract::channels::KERNEL_EXT_LICENSES,
        ];
        let mut tasks = Vec::with_capacity(channels.len());
        for ch in channels {
            let mut sub = ctx.subscribe(ch.to_string()).await?;
            let mini_bytes = miniapps_payload.clone();
            tasks.push(spawn_local(async move {
                while let Some(d) = sub.next().await {
                    if ch == contract::channels::NOVEL_STREAM {
                        spawn_local(stream::serve_stream(d));
                        continue;
                    }
                    let mini = mini_bytes.clone();
                    spawn_local(async move {
                        let out = match ch {
                            contract::channels::CHAT_EXT_MINIAPPS => Ok(mini),
                            contract::channels::AGENT_EXT_INSTRUCTION => {
                                tools::handle_instruction(&d.payload()).await
                            }
                            contract::channels::AGENT_EXT_TOOL_CATALOG => {
                                tools::handle_tool_catalog(&d.payload())
                            }
                            contract::channels::AGENT_EXT_TOOL_EXECUTE_SELF => {
                                tools::handle_tool_execute(&d.payload()).await
                            }
                            contract::channels::AGENT_EXT_COMPACTION_FACTS => {
                                tools::handle_compaction_facts(&d.payload()).await
                            }
                            contract::channels::NOVEL_RPC => rpc::handle_rpc(&d.payload()).await,
                            contract::channels::KERNEL_EXT_LICENSES => {
                                Ok(include_bytes!(concat!(env!("OUT_DIR"), "/licenses.json"))
                                    .to_vec())
                            }
                            other => Err(format!("unknown novel channel `{other}`")),
                        };
                        match out {
                            Ok(bytes) => d.reply(&bytes),
                            Err(err) => d.fail(&err),
                        }
                    });
                }
            }));
        }

        ctx.ready();
        ctx.wait_teardown().await;
        drop(tasks);
        Ok(())
    }
}

impl HttpHandler for NovelComponent {
    async fn handle(request: Request) -> Result<Response, ErrorCode> {
        http::handle_http(request).await
    }
}

export!(NovelComponent);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::{ContentBlock, Prompt, RecordEntry, Role, State, Status};
    use crate::model::{
        ChoiceTone, NovelBlueprintInput, NovelChoice, NovelFreeInput, NovelSaveState, NovelScript,
        NovelStyle, clamp_choices, clamp_free_input,
    };

    fn make_rec(id: &str, role: Role, content: Vec<ContentBlock>) -> RecordEntry {
        RecordEntry {
            id: id.into(),
            parent_id: None,
            created_at: "t".into(),
            prompt: Prompt {
                role,
                content,
                extra_json: None,
            },
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            state: State::Done,
            thinking_ended: None,
        }
    }

    #[test]
    fn miniapps_descriptor_advertises_novel_entry() {
        let val: serde_json::Value =
            serde_json::from_slice(&miniapps_descriptor_bytes()).expect("valid json");
        let entry = &val["miniapps"][0];
        assert_eq!(entry["id"], "novel");
        assert_eq!(entry["path"], "/");
        assert_eq!(entry["title_i18n"]["zh"], "动态小说");
    }

    #[test]
    fn clamp_choices_and_free_input_enforce_bounds() {
        let raw_choices = (0..7)
            .map(|i| NovelChoice {
                id: if i == 0 {
                    "bad/id".into()
                } else {
                    "same".into()
                },
                label: format!("  选项 {i}  "),
                hint: Some(" ".into()),
                tone: ChoiceTone::Default,
            })
            .collect();
        let clamped = clamp_choices(raw_choices);
        assert_eq!(clamped.len(), 5);
        assert_eq!(clamped[0].label, "选项 0");
        assert_eq!(clamped[0].id, "c1");
        assert!(clamped[0].hint.is_none());
        assert_ne!(clamped[1].id, clamped[2].id);

        assert!(
            clamp_free_input(Some(NovelFreeInput {
                enabled: false,
                prompt: "暗号".into(),
                placeholder: None,
                max_length: 20,
            }))
            .is_none()
        );

        let kept = clamp_free_input(Some(NovelFreeInput {
            enabled: true,
            prompt: "输入暗号".into(),
            placeholder: Some("四位数字".into()),
            max_length: 999,
        }))
        .expect("enabled input kept");
        assert_eq!(kept.max_length, 160);
    }

    #[test]
    fn resolve_controls_synthesizes_fallback_when_turn_ends_without_present_tool() {
        let records = [RecordEntry {
            id: "a1".into(),
            parent_id: None,
            created_at: "t".into(),
            prompt: Prompt {
                role: Role::Assistant,
                content: vec![ContentBlock::Text("雾气弥漫在钟楼门口。".into())],
                extra_json: None,
            },
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            state: State::Done,
            thinking_ended: None,
        }];
        let scenes = agent_bridge::project_scenes(&records);
        assert_eq!(scenes.len(), 1);
        let state = NovelSaveState::default();
        let (choices, free_input) =
            agent_bridge::resolve_controls(&state, &scenes, &records, &Status::Idle);
        assert_eq!(choices.len(), 2);
        assert!(free_input.is_none());
    }

    #[test]
    fn sanitizes_leaked_tool_use_markup_and_recovers_choices() {
        let leaked = "雨夜钟楼。\n\n<tool_use>\nnovel_present_turn\n<parameters>\n{\"choices\":[{\"id\":\"a\",\"label\":\"敲门\"},{\"id\":\"b\",\"label\":\"离开\"},{\"id\":\"c\",\"label\":\"偷看\"},{\"id\":\"d\",\"label\":\"呼喊\"}],\"free_input\":null}\n</parameters>\n</tool_use>";
        assert_eq!(model::sanitize_prose_text(leaked), "雨夜钟楼。");

        let (choices, free_input) =
            model::extract_inline_present_turn(leaked).expect("recover choices");
        assert_eq!(choices.len(), 4);
        assert_eq!(choices[0].label, "敲门");
        assert!(free_input.is_none());

        assert_eq!(model::sanitize_streaming_prose("正文<tool_"), "正文");
        assert_eq!(model::sanitize_streaming_prose("a < b"), "a < b");
        assert_eq!(
            model::sanitize_streaming_prose("正文\n<tool_use>\nfoo"),
            "正文\n"
        );
    }

    #[test]
    fn project_scenes_drops_post_commit_meta_chatter_until_next_user_turn() {
        use crate::contract::{ToolResult, ToolResultBlock};

        let records = [
            make_rec(
                "u1",
                Role::User,
                vec![ContentBlock::Text("[开篇指令] 开始".into())],
            ),
            make_rec(
                "a1",
                Role::Assistant,
                vec![ContentBlock::Text("第一幕正文".into())],
            ),
            make_rec(
                "tr1",
                Role::ToolResult,
                vec![ContentBlock::ToolResult(ToolResult {
                    tool_use_id: "c1".into(),
                    name: agent_bridge::PRESENT_TURN_TOOL.into(),
                    content: vec![ToolResultBlock::Text("{\"committed\":true}".into())],
                    is_error: false,
                })],
            ),
            make_rec(
                "a2",
                Role::Assistant,
                vec![ContentBlock::Text("（正文与选项已提交。）".into())],
            ),
            make_rec(
                "u2",
                Role::User,
                vec![ContentBlock::Text("读者行动：推门".into())],
            ),
            make_rec(
                "a3",
                Role::Assistant,
                vec![ContentBlock::Text("第二幕正文".into())],
            ),
        ];

        let scenes = agent_bridge::project_scenes(&records);
        assert_eq!(scenes.len(), 3);
        assert_eq!(scenes[0].text, "第一幕正文");
        assert_eq!(scenes[1].text, "读者行动：推门");
        assert_eq!(scenes[2].text, "第二幕正文");
    }

    #[test]
    fn store_crud_seeds_once_and_persists_blueprints() {
        let mut rev_rx = store::subscribe_revision();
        let dir = std::env::temp_dir().join(format!("ride-novel-store-{}", uuid::Uuid::new_v4()));
        store::init_at(&dir);
        assert!(rev_rx.has_changed().unwrap_or(false));
        let _ = *rev_rx.borrow_and_update();
        let seeded = store::list_novels();
        assert_eq!(seeded.len(), 1);
        let starter_id = seeded[0].id.clone();

        let saved = store::save_novel(NovelBlueprintInput {
            id: Some("clockwork-rain".into()),
            title: "发条雨".into(),
            genre: "科幻".into(),
            tagline: "雨水倒流之夜".into(),
            synopsis: "测试".into(),
            style: NovelStyle::default(),
            script: NovelScript::default(),
            characters: Vec::new(),
        })
        .expect("save novel");
        assert!(rev_rx.has_changed().unwrap_or(false));
        let _ = *rev_rx.borrow_and_update();
        assert_eq!(saved.id, "clockwork-rain");
        assert_eq!(store::list_novels().len(), 2);

        store::upsert_save(model::NovelSaveSummary {
            save_id: "rev-save-1".into(),
            novel_id: saved.id.clone(),
            title: "存档 1".into(),
            chapter_title: String::new(),
            turn_count: 0,
            model: None,
            effort: None,
            updated_at: model::now_unix_ms_string(),
        })
        .expect("upsert save");
        assert!(rev_rx.has_changed().unwrap_or(false));
        let _ = *rev_rx.borrow_and_update();

        assert!(
            store::remove_save("rev-save-1")
                .expect("remove save")
                .is_some()
        );
        assert!(rev_rx.has_changed().unwrap_or(false));
        let _ = *rev_rx.borrow_and_update();

        store::delete_novel(&starter_id).expect("delete starter");
        assert!(rev_rx.has_changed().unwrap_or(false));
        let _ = *rev_rx.borrow_and_update();
        store::delete_novel("clockwork-rain").expect("delete custom");
        assert!(rev_rx.has_changed().unwrap_or(false));
        let _ = *rev_rx.borrow_and_update();

        // Verify spoiler-free PublicNovelDetailView stripping after re-init on a fresh directory.
        let view_dir =
            std::env::temp_dir().join(format!("ride-novel-view-{}", uuid::Uuid::new_v4()));
        store::init_at(&view_dir);
        let bp = store::get_novel("mist-harbor-clocktower").expect("starter exists");
        let view = model::PublicNovelDetailView::from(&bp);
        let serialized = serde_json::to_string(&view).expect("serialize public view");
        assert_eq!(view.title, bp.title);
        assert_eq!(view.pov, bp.style.pov);
        assert_eq!(view.tone, bp.style.tone);
        assert_eq!(view.chapter_titles.len(), bp.script.chapters.len());
        assert_eq!(view.characters.len(), bp.characters.len());
        assert!(!serialized.contains(&bp.characters[0].secret));
        assert!(!serialized.contains(&bp.script.opening_scene));
        assert!(!serialized.contains(&bp.script.world_rules));
        assert!(!serialized.contains(&bp.script.chapters[0].goal));
        let _ = std::fs::remove_dir_all(&view_dir);

        // Re-opening after .seeded exists must not re-create the starter novel.
        store::init_at(&dir);
        assert!(store::list_novels().is_empty());
        let _ = std::fs::remove_dir_all(&dir);

        // When starter blueprint persistence fails, `.seeded` must not be written.
        let fail_dir =
            std::env::temp_dir().join(format!("ride-novel-seed-fail-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&fail_dir).expect("create fail dir");
        std::fs::write(fail_dir.join("novels"), b"not-a-dir").expect("block novels dir");
        store::init_at(&fail_dir);
        assert!(store::list_novels().is_empty());
        assert!(!fail_dir.join(".seeded").exists());
        let _ = std::fs::remove_dir_all(&fail_dir);
    }

    #[test]
    fn tool_catalog_exposes_continue_story_only_to_novel_group() {
        let novel_req = serde_json::to_vec(&crate::contract::ToolCatalogRequest {
            agent_id: "save-1".into(),
            group: Some(crate::model::NOVEL_GROUP.into()),
            vision: false,
        })
        .expect("serialize");
        let novel_resp: crate::contract::ToolCatalogResponse =
            serde_json::from_slice(&tools::handle_tool_catalog(&novel_req).expect("catalog"))
                .expect("deserialize");
        let novel_names: Vec<&str> = novel_resp.specs.iter().map(|s| s.name.as_str()).collect();
        assert!(novel_names.contains(&agent_bridge::CONTINUE_STORY_TOOL));
        assert!(novel_names.contains(&agent_bridge::PRESENT_TURN_TOOL));

        let chat_req = serde_json::to_vec(&crate::contract::ToolCatalogRequest {
            agent_id: "chat-1".into(),
            group: None,
            vision: false,
        })
        .expect("serialize");
        let chat_resp: crate::contract::ToolCatalogResponse =
            serde_json::from_slice(&tools::handle_tool_catalog(&chat_req).expect("catalog"))
                .expect("deserialize");
        let chat_names: Vec<&str> = chat_resp.specs.iter().map(|s| s.name.as_str()).collect();
        assert!(!chat_names.contains(&agent_bridge::CONTINUE_STORY_TOOL));
        assert!(!chat_names.contains(&agent_bridge::PRESENT_TURN_TOOL));
    }

    #[test]
    fn counts_continuations_in_current_step_and_projects_multi_round_scenes() {
        use crate::contract::{ToolResult, ToolResultBlock};

        let tool_res = |id: &str, name: &str, is_error: bool| {
            make_rec(
                id,
                Role::ToolResult,
                vec![ContentBlock::ToolResult(ToolResult {
                    tool_use_id: id.into(),
                    name: name.into(),
                    content: vec![ToolResultBlock::Text("{}".into())],
                    is_error,
                })],
            )
        };

        let records = [
            make_rec(
                "u1",
                Role::User,
                vec![ContentBlock::Text("[开篇指令] 开始".into())],
            ),
            make_rec(
                "a1",
                Role::Assistant,
                vec![ContentBlock::Text("第一拍正文".into())],
            ),
            tool_res("c1", agent_bridge::CONTINUE_STORY_TOOL, false),
            make_rec(
                "a2",
                Role::Assistant,
                vec![ContentBlock::Text("第二拍正文".into())],
            ),
            tool_res("c2", agent_bridge::CONTINUE_STORY_TOOL, true),
            tool_res("c3", agent_bridge::CONTINUE_STORY_TOOL, false),
            make_rec(
                "a3",
                Role::Assistant,
                vec![ContentBlock::Text("第三拍正文".into())],
            ),
            tool_res("p1", agent_bridge::PRESENT_TURN_TOOL, false),
            make_rec(
                "a4",
                Role::Assistant,
                vec![ContentBlock::Text("（已提交）".into())],
            ),
        ];

        assert_eq!(
            agent_bridge::count_continuations_in_current_step(&records),
            2
        );
        let scenes = agent_bridge::project_scenes(&records);
        assert_eq!(scenes.len(), 3);
        assert_eq!(scenes[0].text, "第一拍正文");
        assert_eq!(scenes[1].text, "第二拍正文");
        assert_eq!(scenes[2].text, "第三拍正文");

        let mut next_step = records.to_vec();
        next_step.push(make_rec(
            "u2",
            Role::User,
            vec![ContentBlock::Text("继续阅读".into())],
        ));
        assert_eq!(
            agent_bridge::count_continuations_in_current_step(&next_step),
            0
        );
    }

    #[test]
    fn next_save_title_uses_sequential_save_names_without_collisions() {
        let make_save = |title: &str| model::NovelSaveSummary {
            save_id: title.into(),
            novel_id: "mist-harbor-clocktower".into(),
            title: title.into(),
            chapter_title: String::new(),
            turn_count: 1,
            model: None,
            effort: None,
            updated_at: "0".into(),
        };
        assert_eq!(rpc::next_save_title(&[]), "存档 1");
        assert_eq!(rpc::next_save_title(&[make_save("存档 1")]), "存档 2");
        assert_eq!(
            rpc::next_save_title(&[make_save("存档 2"), make_save("存档 5")]),
            "存档 6"
        );
    }

    #[test]
    fn resolve_controls_returns_empty_for_unstarted_save() {
        let state = NovelSaveState::default();
        let (choices, free_input) = agent_bridge::resolve_controls(&state, &[], &[], &Status::Idle);
        assert!(choices.is_empty());
        assert!(free_input.is_none());
    }
}
