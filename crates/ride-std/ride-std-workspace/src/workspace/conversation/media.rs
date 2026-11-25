//! The workspace-side media adapter. Turning a conversation into the prompts
//! a model reads is a session concern: the `#[info(...)]` sender line is
//! rendered here, and every image is either resolved to the bytes it names or
//! — for a model that cannot see — replaced by a note pointing at the file.
//! The agent runner consumes the resulting pure `Vec<Prompt>` and never
//! reaches back into a document or a filesystem.

use crate::workspace::engine::{PlaceImage, ResolveImage};
use ride_std_conversation::engine::{Entry, render};
use ride_std_conversation::types_ext::Extra;
use ride_std_conversation::wit::ride::std_protocol::types::{
    ContentBlock, ImageSource, Prompt, Role, ToolResultBlock,
};
use serde_json::json;

/// The time a prompt crossed the wire, in the one format every side reads.
pub(crate) fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// The daemon's fallback for a prompt that arrived without a source or a
/// time. Existing values are never overwritten — an extension that knows who
/// sent the message has already said so.
pub(crate) fn normalize_ingest_extra(extra: &mut Extra, time: String) {
    extra
        .entry("source".into())
        .or_insert_with(|| json!("unknown"));
    extra
        .entry("time".into())
        .or_insert_with(|| serde_json::Value::String(time));
}

/// Render each prompt's `extra` as the first block the model reads, then clear
/// it so no second pass can render it twice. System prompts carry no
/// conversational metadata. Returns whether anything was rendered.
fn render_info_lines(prompts: &mut [Prompt]) -> bool {
    let mut rendered = false;
    for prompt in prompts.iter_mut() {
        if prompt.role == Role::System || prompt.extra().is_empty() {
            continue;
        }
        let Ok(json_text) = serde_json::to_string(&prompt.extra()) else {
            continue;
        };
        prompt
            .content
            .insert(0, ContentBlock::Text(format!("#[info({json_text})]")));
        prompt.set_extra(&ride_std_conversation::types_ext::Extra::new());
        rendered = true;
    }
    rendered
}

/// Render a conversation into the prompts a turn runs on: the system prompt
/// leads, each history row is rendered the workspace's way, then images are
/// resolved or replaced for the model's vision.
pub(crate) async fn prepare_prompts(
    entries: &[Entry],
    system_prompt: Option<&str>,
    resolve: Option<&ResolveImage>,
    place: Option<&PlaceImage>,
) -> Vec<Prompt> {
    let mut out = Vec::with_capacity(entries.len() + 1);
    if let Some(system) = system_prompt {
        out.push(Prompt::new(
            Role::System,
            vec![ContentBlock::Text(system.to_string())],
        ));
    }
    for entry in entries {
        if let Some(prompt) = render(entry) {
            out.push(prompt);
        }
    }
    // One pass, here, for the sender line every extension may have contributed
    // to `extra`. Rendering at the provider's channel used to let a second
    // listener render the same table twice; preparing the turn owns it now.
    render_info_lines(&mut out);
    for prompt in &mut out {
        normalize_content(&mut prompt.content, resolve, place).await;
    }
    out
}

/// Resolve or replace every image in a block list in place, including images
/// nested in tool results. Applied both to the turn's prompts and to a tool
/// result's content before it is written into the history.
pub(crate) async fn normalize_content(
    content: &mut [ContentBlock],
    resolve: Option<&ResolveImage>,
    place: Option<&PlaceImage>,
) {
    for block in content.iter_mut() {
        match block {
            ContentBlock::Image(source) => {
                *block = adapt_image(source.clone(), resolve, place).await;
            }
            ContentBlock::ToolResult(result) => {
                for block in result.content.iter_mut() {
                    let ToolResultBlock::Image(source) = block else {
                        continue;
                    };
                    let mut wrapper = ContentBlock::Image(source.clone());
                    Box::pin(normalize_content(
                        std::slice::from_mut(&mut wrapper),
                        resolve,
                        place,
                    ))
                    .await;
                    if let ContentBlock::Image(replacement) = wrapper {
                        *source = replacement;
                    }
                }
            }
            _ => {}
        }
    }
}

/// One image source becomes bytes a seeing model can read, or — for a model
/// that cannot see — the note that names where the file is kept.
async fn adapt_image(
    source: ImageSource,
    resolve: Option<&ResolveImage>,
    place: Option<&PlaceImage>,
) -> ContentBlock {
    if let Some(place) = place {
        return note_of(place, source).await;
    }
    if let Some(resolve) = resolve
        && let Some(source) = resolve(image_url(&source).to_string()).await
    {
        return ContentBlock::Image(source);
    }
    // No resolver for this image: keep the reference so the model still sees
    // that one was there.
    ContentBlock::Image(source)
}

fn image_url(source: &ImageSource) -> &str {
    match source {
        ImageSource::Url(url) => url,
        ImageSource::Base64 { .. } => "",
    }
}

/// The note an image becomes for a model that cannot see: where the file is
/// kept, and how a tool that reads images can be pointed at it.
async fn note_of(place: &PlaceImage, source: ImageSource) -> ContentBlock {
    let text = match &source {
        ImageSource::Url(url) => match place(url.clone()).await {
            Some(path) => format!(
                "（一张图片，保存在服务器：{path}）\n\
                 此模型不接收图片输入。如需了解图片内容，请用图片分析工具 \
                 （如 `mcpx exec zai-mcp-server analyze_image`），把上面的路径作为 image_source 参数。"
            ),
            None => {
                format!("（一张图片，句柄 {url}）\n此模型不接收图片输入，且该句柄未能定位到文件。")
            }
        },
        ImageSource::Base64(image) => format!(
            "（一张内嵌的 {} 图片）\n\
             此模型不接收图片输入，且该图片未外置为文件，无法引用。",
            image.media_type
        ),
    };
    ContentBlock::Text(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prompt(role: Role, extra: Extra) -> Prompt {
        Prompt {
            role,
            content: vec![ContentBlock::Text("hello".into())],
            extra_json: Some(serde_json::to_string(&extra).unwrap()),
        }
    }

    #[test]
    fn render_info_lines_prepends_deterministic_json_and_clears_extra() {
        let extra: Extra = [
            ("source".to_string(), json!("user")),
            ("time".to_string(), json!("2026-01-01T00:00:00Z")),
        ]
        .into_iter()
        .collect();
        let mut prompts = vec![prompt(Role::User, extra)];
        assert!(render_info_lines(&mut prompts));
        let first = match &prompts[0].content.first() {
            Some(ContentBlock::Text(text)) => text.clone(),
            other => panic!("expected an info text block, got {other:?}"),
        };
        assert_eq!(
            first,
            r#"#[info({"source":"user","time":"2026-01-01T00:00:00Z"})]"#
        );
        assert!(prompts[0].extra().is_empty());
        assert!(
            !render_info_lines(&mut prompts),
            "a second pass renders nothing"
        );
    }

    #[test]
    fn render_info_lines_skips_system_and_empty_extra() {
        let mut prompts = vec![
            prompt(
                Role::System,
                [("source".into(), json!("user"))].into_iter().collect(),
            ),
            prompt(Role::User, Extra::new()),
        ];
        assert!(!render_info_lines(&mut prompts));
        assert_eq!(prompts[0].content.len(), 1);
        assert_eq!(prompts[1].content.len(), 1);
    }

    #[test]
    fn normalize_ingest_extra_fills_only_missing_keys() {
        let mut extra = Extra::new();
        normalize_ingest_extra(&mut extra, "now".into());
        assert_eq!(extra["source"], json!("unknown"));
        assert_eq!(extra["time"], json!("now"));

        let mut kept: Extra = [("source".to_string(), json!("lark:Alice"))]
            .into_iter()
            .collect();
        normalize_ingest_extra(&mut kept, "now".into());
        assert_eq!(kept["source"], json!("lark:Alice"));
    }
}
