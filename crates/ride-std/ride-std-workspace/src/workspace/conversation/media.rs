//! The workspace-side media adapter. Turning a conversation into the prompts
//! a model reads is a session concern: the `#[info(...)]` sender line is
//! rendered here, and every image is either resolved to the bytes it names or
//! — for a model that cannot see — replaced by a note pointing at the file.
//! The agent runner consumes the resulting pure `Vec<Prompt>` and never
//! reaches back into a document or a filesystem.

use ride_std_core::engine::{Entry, PlaceImage, ResolveImage, SenderInfo, render_with_sender};
use ride_std_core::types::{ContentBlock, ImageSource, Prompt, Role};

/// Render a conversation into the prompts a turn runs on: the system prompt
/// leads, each history row is rendered the workspace's way, then images are
/// resolved or replaced for the model's vision.
pub(crate) async fn prepare_prompts(
    entries: &[Entry<SenderInfo>],
    system_prompt: Option<&str>,
    resolve: Option<&ResolveImage>,
    place: Option<&PlaceImage>,
) -> Vec<Prompt> {
    let mut out = Vec::with_capacity(entries.len() + 1);
    if let Some(system) = system_prompt {
        out.push(Prompt::new(
            Role::System,
            vec![ContentBlock::Text {
                text: system.to_string(),
            }],
        ));
    }
    for entry in entries {
        if let Some(prompt) = render_with_sender(entry) {
            out.push(prompt);
        }
    }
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
            ContentBlock::Image { source } => {
                *block = adapt_image(source.clone(), resolve, place).await;
            }
            ContentBlock::ToolResult(result) => {
                Box::pin(normalize_content(&mut result.content, resolve, place)).await;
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
        return ContentBlock::Image { source };
    }
    // No resolver for this image: keep the reference so the model still sees
    // that one was there.
    ContentBlock::Image { source }
}

fn image_url(source: &ImageSource) -> &str {
    match source {
        ImageSource::Url { url } => url,
        ImageSource::Base64 { .. } => "",
    }
}

/// The note an image becomes for a model that cannot see: where the file is
/// kept, and how a tool that reads images can be pointed at it.
async fn note_of(place: &PlaceImage, source: ImageSource) -> ContentBlock {
    let text = match &source {
        ImageSource::Url { url } => match place(url.clone()).await {
            Some(path) => format!(
                "（一张图片，保存在服务器：{path}）\n\
                 此模型不接收图片输入。如需了解图片内容，请用图片分析工具 \
                 （如 `mcpx exec zai-mcp-server analyze_image`），把上面的路径作为 image_source 参数。"
            ),
            None => {
                format!("（一张图片，句柄 {url}）\n此模型不接收图片输入，且该句柄未能定位到文件。")
            }
        },
        ImageSource::Base64 { media_type, .. } => format!(
            "（一张内嵌的 {media_type} 图片）\n\
             此模型不接收图片输入，且该图片未外置为文件，无法引用。"
        ),
    };
    ContentBlock::Text { text }
}
