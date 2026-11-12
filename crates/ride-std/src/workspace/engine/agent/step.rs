//! The steps a run is made of. Each is a stream of what it makes, which the
//! agent takes as it comes; dropping it stops the step where it is.

use crate::ai::{
    ContentBlock, ImageSource, Prompt, PromptDelta, Role, ToolCall, ToolResult, ToolSpec, Usage,
};
use crate::workspace::engine::entry::{Body, Compaction, Entry};
use crate::workspace::engine::{AgentConfig, AgentError, PlaceImage, ResolveImage};
use chrono::{DateTime, Utc};
use futures::future::BoxFuture;
use futures::stream::{self, BoxStream};
use futures::{StreamExt, TryStreamExt};
use std::sync::Arc;

pub(super) enum Made<M> {
    Configured(Arc<AgentConfig<M>>),
    Delta(PromptDelta),
    ToolStarted {
        at: DateTime<Utc>,
        call: ToolCall,
    },
    ToolDone(ToolResult),
    /// The history folded into one summary, whole: the summary, and what
    /// every request that wrote it was counted.
    Compacted {
        summary: Compaction,
        usage: Usage,
    },
}

pub(super) type Step<M> = BoxStream<'static, Result<Made<M>, AgentError>>;

/// What a run is configured from, as `configured` gives it.
pub(super) fn configure<M: 'static>(
    configured: BoxFuture<'static, Result<Arc<AgentConfig<M>>, String>>,
) -> Step<M> {
    let config = async move {
        Ok(Made::Configured(
            configured.await.map_err(AgentError::Unconfigured)?,
        ))
    };
    stream::once(config).boxed()
}

/// The answer to `request`, as its increments. What the request's images name
/// is read first, so the model sees bytes and the history keeps references.
pub(super) fn answer<M: 'static>(
    config: Arc<AgentConfig<M>>,
    specs: Arc<[ToolSpec]>,
    request: Vec<Prompt>,
) -> Step<M> {
    let setup = async move {
        let request = resolve_images(&config, request).await;
        config
            .provider
            .stream(&config.model, &config.session, request, specs.to_vec())
    };
    stream::once(setup)
        .flatten()
        .map_ok(Made::Delta)
        .map_err(AgentError::Provider)
        .boxed()
}

/// The history folded into one summary a piece at a time, so no request ever
/// carries the whole of it: one that outgrew the window would be refused
/// whole, and the history would never be folded at all. The summary is not
/// streamed — a screen shows the one record it ends as.
pub(super) fn compact<M: Send + Sync + 'static>(
    config: Arc<AgentConfig<M>>,
    specs: Arc<[ToolSpec]>,
    history: Arc<[Entry<M>]>,
) -> Step<M> {
    let fold = async move {
        let pieces = pieces(&config, &history);
        let mut summary: Option<Vec<ContentBlock>> = None;
        // What every pass was counted, added up: each was a request really
        // made, and what the summary cost is all of them.
        let mut usage = Usage::default();
        for piece in pieces {
            let request = fold_request(&config, summary.as_deref(), piece);
            let mut counted = Usage::default();
            let text = summarise(&config, specs.clone(), request, &mut counted).await?;
            add_up(&mut usage, counted);
            let said = Compaction::of(text);
            if said.content.is_empty() {
                return Err(AgentError::EmptySummary);
            }
            summary = Some(said.content);
        }
        let Some(content) = summary else {
            return Err(AgentError::EmptySummary);
        };
        Ok(Made::Compacted {
            summary: Compaction { content },
            usage,
        })
    };
    stream::once(fold).boxed()
}

/// Adds what one pass was counted to the whole: a count no pass reported
/// stays none, and one reported adds to what is there.
fn add_up(total: &mut Usage, pass: Usage) {
    let add = |kept: &mut Option<u32>, more: Option<u32>| {
        if let Some(more) = more {
            *kept = Some(kept.unwrap_or(0).saturating_add(more));
        }
    };
    add(&mut total.input_tokens, pass.input_tokens);
    add(&mut total.output_tokens, pass.output_tokens);
    add(&mut total.cache_read_tokens, pass.cache_read_tokens);
    add(&mut total.cache_write_tokens, pass.cache_write_tokens);
}

/// How much of a request the history may take, in tokens: half of what the
/// window leaves after the answer, the rest being for the summary so far, the
/// tools, and the count being an estimate.
fn piece_budget<M>(config: &AgentConfig<M>) -> u64 {
    let window = config.compaction.context_window.unwrap_or(DEFAULT_WINDOW);
    u64::from(window).saturating_sub(u64::from(config.model.max_output_tokens)) / 2
}

/// The default window of a model that has none: folding is asked of it only
/// by a wish, and the wish still must not be refused for being too large.
const DEFAULT_WINDOW: u32 = 128_000;

/// What `prompt` is worth in tokens, everything it carries counted. Two bytes
/// a token: this workspace's histories run to five, its prose to nearer two,
/// and a piece folded too small only costs a pass, where one folded too large
/// is a request refused.
fn counted_tokens(prompt: &Prompt) -> u64 {
    bytes_of_blocks(&prompt.content).div_ceil(BYTES_PER_TOKEN)
}

/// The bytes `blocks` carry, what a tool answered counted where it lies
/// nested in its result: that is most of a history's bulk.
fn bytes_of_blocks(blocks: &[ContentBlock]) -> u64 {
    blocks.iter().map(bytes_of_block).sum()
}

fn bytes_of_block(block: &ContentBlock) -> u64 {
    match block {
        ContentBlock::Text { text } => text.len() as u64,
        ContentBlock::Thinking(thinking) => {
            thinking.text.len() as u64 + thinking.signature.as_deref().map_or(0, str::len) as u64
        }
        ContentBlock::ToolCall(call) => {
            (call.id.len() + call.name.len() + call.input.to_string().len()) as u64
        }
        ContentBlock::ToolResult(result) => {
            (result.tool_use_id.len() + result.name.len()) as u64 + bytes_of_blocks(&result.content)
        }
        // An image is counted at what one costs a model that sees it, not at
        // the bytes of its source: a reference names a file far heavier than
        // the name of it.
        ContentBlock::Image { .. } => IMAGE_TOKENS * BYTES_PER_TOKEN,
    }
}

/// A token is two bytes here: see `counted_tokens`.
const BYTES_PER_TOKEN: u64 = 2;
/// What one image costs, whatever it holds.
const IMAGE_TOKENS: u64 = 1_024;

/// The history cut into the pieces each pass folds, oldest first. A call
/// stays with the result that answers it: a request carrying one without the
/// other is refused.
fn pieces<M>(config: &AgentConfig<M>, history: &[Entry<M>]) -> Vec<Vec<Prompt>> {
    // What every request carries besides the piece: the instructions at its
    // end, the system prompt at its head.
    let reserve = config.compaction.instructions.len() as u64
        + config.system_prompt.as_deref().map_or(0, str::len) as u64;
    let budget = piece_budget(config).saturating_sub(reserve.div_ceil(BYTES_PER_TOKEN));
    let mut pieces: Vec<Vec<Prompt>> = Vec::new();
    let mut piece: Vec<Prompt> = Vec::new();
    let mut size = 0u64;
    for (group, mut worth) in groups(config, history) {
        let mut group = group;
        if !piece.is_empty() && size + worth > budget {
            pieces.push(std::mem::take(&mut piece));
            size = 0;
        }
        if worth > budget {
            // Too large for a piece even alone. What a piece holds is shared
            // out between its records: a round of six answers cut to half a
            // piece each would still be three pieces over. The group is not
            // cut apart, so a record here may lose part of what it holds —
            // said so, where it is cut.
            let each = (budget / group.len().max(1) as u64).max(1);
            worth = 0;
            for prompt in &mut group {
                worth += fit_within(prompt, each);
            }
        }
        size += worth;
        piece.extend(group);
    }
    if !piece.is_empty() {
        pieces.push(piece);
    }
    pieces
}

/// The history as the groups a piece may not cut apart, each record marked
/// with where it begins and ends.
fn groups<M>(config: &AgentConfig<M>, history: &[Entry<M>]) -> Vec<(Vec<Prompt>, u64)> {
    let mut groups: Vec<(Vec<Prompt>, u64)> = Vec::new();
    for entry in history {
        let Some(mut prompt) = (config.render)(entry) else {
            continue;
        };
        mark_prompt(&mut prompt, entry);
        let worth = counted_tokens(&prompt);
        // A tool's answer always belongs to the record before it: one round
        // may call several tools, and each answer is a record of its own, so
        // matching them up by call id would cut a round apart.
        match groups.last_mut() {
            Some((group, total)) if prompt.role == Role::ToolResult => {
                group.push(prompt);
                *total += worth;
            }
            _ => groups.push((vec![prompt], worth)),
        }
    }
    groups
}

/// Cuts `prompt` down to what `budget` tokens hold, and answers what is left.
fn fit_within(prompt: &mut Prompt, budget: u64) -> u64 {
    // Three bytes in four of what the budget holds: the marker the cut writes
    // takes the rest.
    let kept = (budget.saturating_mul(3).saturating_mul(BYTES_PER_TOKEN) / 4) as usize;
    cut_blocks(&mut prompt.content, kept);
    counted_tokens(prompt)
}

/// Cuts what `blocks` carry, nested text included, to `kept` bytes shared out
/// between them. A call is nothing without its arguments, so it is not cut.
fn cut_blocks(blocks: &mut [ContentBlock], kept: usize) {
    let each = (kept / blocks.len().max(1)).max(1);
    for block in blocks {
        match block {
            ContentBlock::Text { text } => cut(text, each),
            ContentBlock::Thinking(thinking) => cut(&mut thinking.text, each),
            ContentBlock::ToolResult(result) => cut_blocks(&mut result.content, each),
            ContentBlock::ToolCall(_) | ContentBlock::Image { .. } => {}
        }
    }
}

/// Keeps the head and the tail of `text` within `kept` bytes and says in
/// between that the middle went. Bytes, at a character boundary: a cut that
/// counted characters would keep three times as much of a Chinese text.
fn cut(text: &mut String, kept: usize) {
    if text.len() > kept {
        let head = text.floor_char_boundary(kept / 2);
        let tail = text.ceil_char_boundary(text.len() - kept / 4);
        *text = format!(
            "{}\n[... cut for compaction ...]\n{}",
            &text[..head],
            &text[tail..]
        );
    }
}

/// One pass's request: the system prompt, the summary so far as the
/// checkpoint it is, the piece, and what the pass is asked for.
fn fold_request<M>(
    config: &AgentConfig<M>,
    summary: Option<&[ContentBlock]>,
    piece: Vec<Prompt>,
) -> Vec<Prompt> {
    let mut request: Vec<Prompt> = Vec::with_capacity(piece.len() + 2);
    if let Some(system) = &config.system_prompt {
        request.push(Prompt::new(
            Role::System,
            vec![ContentBlock::Text {
                text: system.clone(),
            }],
        ));
    }
    if let Some(summary) = summary {
        // The summary so far stands in as the checkpoint the next pass folds
        // into, marked as one so a pass can tell what is already folded.
        let checkpoint: Entry<M> = Entry::new(
            Body::Compaction(Compaction {
                content: Vec::new(),
            }),
            None,
        );
        let mut prompt = Prompt::new(Role::User, summary.to_vec());
        mark_prompt(&mut prompt, &checkpoint);
        request.push(prompt);
    }
    request.extend(piece);
    request.push(Prompt::new(
        Role::User,
        vec![ContentBlock::Text {
            text: config.compaction.instructions.clone(),
        }],
    ));
    request
}

/// The text one pass's answer makes, read whole: a summary is not streamed.
async fn summarise<M>(
    config: &AgentConfig<M>,
    specs: Arc<[ToolSpec]>,
    request: Vec<Prompt>,
    counted: &mut Usage,
) -> Result<Vec<ContentBlock>, AgentError> {
    let request = resolve_images(config, request).await;
    let mut reply = config
        .provider
        .stream(&config.model, &config.session, request, specs.to_vec());
    let mut text = String::new();
    while let Some(delta) = reply.next().await {
        match delta.map_err(AgentError::Provider)? {
            PromptDelta::Text(more) => text.push_str(&more),
            PromptDelta::Usage(usage) => counted.merge(usage),
            // A summary calls no tool: whatever else the reply carries is not
            // the summary.
            PromptDelta::Thinking(_)
            | PromptDelta::ToolCallStart(_)
            | PromptDelta::ToolCallArgument(_)
            | PromptDelta::ToolCallStop(_)
            | PromptDelta::Finish(_) => {}
        }
    }
    Ok(vec![ContentBlock::Text { text }])
}

/// Where each record begins and ends in the copy folded, and what kind it is.
/// Anchors sit inside tool results: a bare tool message is refused.
fn mark_prompt<M>(prompt: &mut Prompt, entry: &Entry<M>) {
    let kind = if matches!(entry.body, Body::Compaction(_)) {
        "checkpoint"
    } else {
        "original"
    };
    let begin = ContentBlock::Text {
        text: format!(
            "BEGIN PROMPT [record:{}] kind={kind} at={}",
            entry.id,
            entry.at.to_rfc3339()
        ),
    };
    let end = ContentBlock::Text {
        text: format!("END PROMPT [record:{}]", entry.id),
    };
    if prompt.role == Role::ToolResult {
        if let Some(ContentBlock::ToolResult(first)) = prompt.content.first_mut() {
            first.content.insert(0, begin);
        }
        if let Some(ContentBlock::ToolResult(last)) = prompt.content.last_mut() {
            last.content.push(end);
        }
    } else {
        // Signed thinking must remain first for providers enforcing it.
        let start = prompt
            .content
            .iter()
            .take_while(|block| matches!(block, ContentBlock::Thinking(_)))
            .count();
        prompt.content.insert(start, begin);
        prompt.content.push(end);
    }
}

/// Reads what each image `request` carries names, where the config resolves
/// one: an image the resolver leaves goes as it is. A model that cannot see
/// images has a placer instead — each image becomes the note that names the
/// file it is kept in, so the model can point a tool that looks at images
/// for it.
async fn resolve_images<M>(config: &AgentConfig<M>, mut request: Vec<Prompt>) -> Vec<Prompt> {
    let Some(resolve) = config.resolve_image.as_ref() else {
        return request;
    };
    let place = config.place_image.as_ref();
    for prompt in &mut request {
        for block in &mut prompt.content {
            match block {
                ContentBlock::Image { source } => match place {
                    Some(place) => *block = note_of(place, source.clone()).await,
                    None => resolve_source(resolve, source).await,
                },
                // A tool result carries the images a call returned.
                ContentBlock::ToolResult(result) => {
                    for inner in &mut result.content {
                        if let ContentBlock::Image { source } = inner {
                            match place {
                                Some(place) => *inner = note_of(place, source.clone()).await,
                                None => resolve_source(resolve, source).await,
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
    request
}

/// The note an image a model cannot see becomes: where the file is kept, and
/// what to do with the path — hand it to a tool that looks at images. A
/// handle the placer does not know, or bytes never kept anywhere, still say
/// there was an image, so the model reasons about what it cannot see rather
/// than nothing at all.
async fn note_of(place: &PlaceImage, source: ImageSource) -> ContentBlock {
    let text = match source {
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

/// What `source` names, read: a URL the resolver answers becomes the bytes it
/// names, and one it leaves stays as it is.
async fn resolve_source(resolve: &ResolveImage, source: &mut ImageSource) {
    if let ImageSource::Url { url } = source
        && let Some(read) = resolve(url.clone()).await
    {
        *source = read;
    }
}

/// `calls`, one after another, as each returns.
pub(super) fn tools<M: Send + Sync + 'static>(
    config: Arc<AgentConfig<M>>,
    specs: Arc<[ToolSpec]>,
    calls: Vec<ToolCall>,
) -> Step<M> {
    stream::iter(calls)
        .flat_map(move |call| {
            let (config, specs) = (config.clone(), specs.clone());
            let at = Utc::now();
            let started_call = call.clone();
            let started = stream::once(async move {
                Ok(Made::ToolStarted {
                    at,
                    call: started_call,
                })
            });
            let done = stream::once(async move {
                Ok(Made::ToolDone(call_tool(&config, &specs, call, at).await))
            });
            started.chain(done)
        })
        .boxed()
}

async fn call_tool<M>(
    config: &AgentConfig<M>,
    specs: &[ToolSpec],
    ToolCall { id, name, input }: ToolCall,
    started_at: DateTime<Utc>,
) -> ToolResult {
    let patched = match crate::events::before_tool(crate::events::ToolCallContext {
        agent_id: config.session.clone(),
        call_id: id.clone(),
        tool_name: name.clone(),
        arguments_json: input.to_string(),
    })
    .await
    {
        Ok(patched) => patched,
        Err(reason) => {
            return ToolResult {
                tool_use_id: id,
                name,
                content: vec![ContentBlock::Text { text: reason }],
                is_error: true,
                started_at: Some(started_at),
                ended_at: Some(Utc::now()),
            };
        }
    };
    let name = patched.tool_name;
    let input = match serde_json::from_str::<serde_json::Value>(&patched.arguments_json) {
        Ok(input) => input,
        Err(err) => {
            return ToolResult {
                tool_use_id: id,
                name,
                content: vec![ContentBlock::Text {
                    text: format!("invalid tool arguments: {err}"),
                }],
                is_error: true,
                started_at: Some(started_at),
                ended_at: Some(Utc::now()),
            };
        }
    };
    let tool = (config.tools.iter().zip(specs)).find(|(_, spec)| spec.name.as_ref() == name);
    let answer = match tool {
        Some((tool, _)) => tool.call(&id, input).await,
        None => Err(format!("unknown tool: {name}").into()),
    };
    let is_error = answer.is_err();
    let content = answer.unwrap_or_else(|err| {
        vec![ContentBlock::Text {
            text: err.to_string(),
        }]
    });
    ToolResult {
        tool_use_id: id,
        name,
        content,
        is_error,
        started_at: Some(started_at),
        ended_at: Some(Utc::now()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_image_a_model_cannot_see_names_where_it_is_kept() {
        let place: PlaceImage = Arc::new(|url: String| {
            Box::pin(async move {
                (url == "asset:images/a.png").then(|| "/srv/media/images/a.png".to_string())
            })
        });
        let block = note_of(
            &place,
            ImageSource::Url {
                url: "asset:images/a.png".into(),
            },
        )
        .await;
        let ContentBlock::Text { text } = block else {
            panic!("a note is text");
        };
        assert!(
            text.contains("/srv/media/images/a.png"),
            "the note names the file: {text}"
        );
        assert!(
            text.contains("image_source"),
            "the note says how to look at it: {text}"
        );

        // A handle the placer does not know still says there was an image.
        let block = note_of(
            &place,
            ImageSource::Url {
                url: "asset:elsewhere.png".into(),
            },
        )
        .await;
        let ContentBlock::Text { text } = block else {
            panic!("a note is text");
        };
        assert!(
            text.contains("未能定位"),
            "an unknown handle says so: {text}"
        );
    }
}

#[cfg(test)]
mod compaction_tests {
    use super::*;
    use crate::ai::{ModelConfig, ToolResult};
    use crate::workspace::engine::{CompactionConfig, ProviderModule};

    struct StubProvider;

    impl ProviderModule for StubProvider {
        fn stream(
            &self,
            _: &ModelConfig,
            _: &str,
            _: Vec<Prompt>,
            _: Vec<ToolSpec>,
        ) -> BoxStream<'static, Result<PromptDelta, Box<dyn std::error::Error + Send + Sync>>>
        {
            stream::empty().boxed()
        }
    }

    fn config(context_window: Option<u32>, max_output_tokens: u32) -> AgentConfig<()> {
        AgentConfig {
            provider: Arc::new(StubProvider),
            session: "s".into(),
            model: ModelConfig {
                id: "stub".into(),
                max_output_tokens,
                effort: None,
            },
            system_prompt: None,
            tools: vec![],
            compaction: CompactionConfig {
                instructions: "fold it".into(),
                context_window,
            },
            render: crate::workspace::engine::render,
            resolve_image: None,
            place_image: None,
            runtime_guard: None,
        }
    }

    fn entry(body: Body) -> Entry<()> {
        Entry::new(body, None)
    }

    fn said(text: &str) -> Body {
        Body::Provider(Prompt::new(
            Role::User,
            vec![ContentBlock::Text { text: text.into() }],
        ))
    }

    fn calls(ids: &[&str]) -> Body {
        Body::Provider(Prompt::new(
            Role::Assistant,
            ids.iter()
                .map(|id| {
                    ContentBlock::ToolCall(ToolCall {
                        id: (*id).into(),
                        name: "bash".into(),
                        input: serde_json::json!({}),
                    })
                })
                .collect(),
        ))
    }

    fn answers(id: &str, text: &str) -> Body {
        Body::Provider(Prompt::tool_results(vec![ToolResult {
            tool_use_id: id.into(),
            name: "bash".into(),
            content: vec![ContentBlock::Text { text: text.into() }],
            is_error: false,
            ..Default::default()
        }]))
    }

    /// Whether a cut was made anywhere in `blocks`, nested text included.
    fn cut_said_so(blocks: &[ContentBlock]) -> bool {
        blocks.iter().any(|block| match block {
            ContentBlock::Text { text } => text.contains("cut for compaction"),
            ContentBlock::ToolResult(result) => cut_said_so(&result.content),
            _ => false,
        })
    }

    fn worth(piece: &[Prompt]) -> u64 {
        piece.iter().map(counted_tokens).sum()
    }

    /// The calls a piece carries, and the results that answer them.
    fn called_and_answered(piece: &[Prompt]) -> (Vec<&str>, Vec<&str>) {
        let called = piece
            .iter()
            .flat_map(|prompt| prompt.tool_calls())
            .map(|call| call.id.as_str())
            .collect();
        let answered = piece
            .iter()
            .flat_map(|prompt| prompt.content.iter())
            .filter_map(|block| match block {
                ContentBlock::ToolResult(result) => Some(result.tool_use_id.as_str()),
                _ => None,
            })
            .collect();
        (called, answered)
    }

    /// Every call in every piece travels with the result that answers it, and
    /// no result travels without its call.
    fn assert_calls_travel_with_their_answers(pieces: &[Vec<Prompt>]) {
        for piece in pieces {
            let (called, answered) = called_and_answered(piece);
            for id in &called {
                assert!(answered.contains(id), "call {id} without its result");
            }
            for id in &answered {
                assert!(called.contains(id), "the result of {id} without its call");
            }
        }
    }

    #[test]
    fn boundaries_are_only_added_to_the_compaction_copy() {
        let only = entry(said("original"));
        let mut prompt = crate::workspace::engine::render(&only).unwrap();
        mark_prompt(&mut prompt, &only);
        assert!(
            matches!(&prompt.content[0], ContentBlock::Text { text } if text.contains(&format!("BEGIN PROMPT [record:{}]", only.id)))
        );
        assert!(
            matches!(&prompt.content[2], ContentBlock::Text { text } if text.contains("END PROMPT"))
        );
        assert_eq!(
            crate::workspace::engine::render(&only)
                .unwrap()
                .content
                .len(),
            1
        );

        let results = entry(answers("call", "result"));
        let mut prompt = crate::workspace::engine::render(&results).unwrap();
        mark_prompt(&mut prompt, &results);
        assert_eq!(prompt.content.len(), 1);
        assert!(
            matches!(&prompt.content[0], ContentBlock::ToolResult(result) if result.content.len() == 3)
        );
    }

    #[test]
    fn one_round_of_several_calls_is_never_cut_apart() {
        // One answer calling two tools, answered by two records of its own:
        // matching them up by call id would leave the first answer behind.
        let body = "x".repeat(9_000);
        let history = vec![
            entry(said(&body)),
            entry(calls(&["call_1", "call_2"])),
            entry(answers("call_1", &body)),
            entry(answers("call_2", &body)),
            entry(said(&body)),
        ];
        let pieces = pieces(&config(Some(2_000), 200), &history);
        assert!(pieces.len() >= 2, "the history is folded in pieces");
        assert_calls_travel_with_their_answers(&pieces);
    }

    #[test]
    fn a_record_is_worth_what_all_of_it_holds() {
        // A tool's answer lies nested in its result, and a call's arguments in
        // its call: counting only the text on top reads both as nothing.
        let small = crate::workspace::engine::render(&entry(answers("call", "y"))).unwrap();
        let big =
            crate::workspace::engine::render(&entry(answers("call", &"y".repeat(8_000)))).unwrap();
        assert!(counted_tokens(&big) > counted_tokens(&small) + 1_000);

        let call = |input| {
            crate::workspace::engine::render(&entry(Body::Provider(Prompt::new(
                Role::Assistant,
                vec![ContentBlock::ToolCall(ToolCall {
                    id: "call".into(),
                    name: "bash".into(),
                    input,
                })],
            ))))
            .unwrap()
        };
        let small = call(serde_json::json!({}));
        let big = call(serde_json::json!({ "command": "z".repeat(8_000) }));
        assert!(counted_tokens(&big) > counted_tokens(&small) + 1_000);
    }

    #[test]
    fn a_cut_counts_bytes_not_characters() {
        // Forty Chinese characters are a hundred and twenty bytes. A cut that
        // took characters for bytes would keep all forty and then repeat the
        // last ten, leaving the text bigger than it began.
        let mut text = "汉".repeat(40);
        let began = text.len();
        cut(&mut text, 100);
        assert!(
            text.len() <= 108,
            "a cut to a hundred bytes left {} of {began}",
            text.len()
        );
        assert!(text.contains("cut for compaction"));
    }

    #[test]
    fn a_piece_too_large_is_cut_until_it_fits() {
        // A record larger than a whole piece, and a round whose answers are
        // each larger than one: the group travels together, so the only way
        // either fits is by cutting inside it. Left alone it overflows, which
        // is the request the provider refuses.
        for (history, window, out) in [
            (vec![entry(said(&"y".repeat(400_000)))], 1_000, 200),
            (
                vec![
                    entry(calls(&["call_1", "call_2"])),
                    entry(answers("call_1", &"q".repeat(120_000))),
                    entry(answers("call_2", &"q".repeat(120_000))),
                ],
                100_000,
                20_000,
            ),
        ] {
            let config = config(Some(window), out);
            let budget = piece_budget(&config);
            let folded = pieces(&config, &history);
            for piece in &folded {
                assert!(
                    worth(piece) <= budget,
                    "a piece of {} tokens overflows the {budget} the window leaves",
                    worth(piece)
                );
            }
            let cut = folded
                .iter()
                .flatten()
                .any(|prompt| cut_said_so(&prompt.content));
            assert!(cut, "a piece cut to fit says where it was cut");
            assert_calls_travel_with_their_answers(&folded);
        }
    }

    #[test]
    fn a_piece_stays_within_the_budget_the_window_leaves() {
        let body = "z".repeat(3_000);
        let history: Vec<Entry<()>> = (0..40).map(|_| entry(said(&body))).collect();
        let config = config(Some(20_000), 4_000);
        let budget = piece_budget(&config);
        for piece in pieces(&config, &history) {
            assert!(
                worth(&piece) <= budget,
                "a piece of {} tokens is over the {budget} the window leaves",
                worth(&piece)
            );
            assert!(!piece.is_empty());
        }
    }

    #[test]
    fn the_request_folds_the_summary_so_far_before_the_piece() {
        let config = config(Some(1_000), 200);
        let summary = vec![ContentBlock::Text {
            text: "so far".into(),
        }];
        let request = fold_request(&config, Some(&summary), vec![]);
        let roles: Vec<Role> = request.iter().map(|prompt| prompt.role).collect();
        assert_eq!(roles, [Role::User, Role::User]);
        let said: Vec<&str> = request[0]
            .content
            .iter()
            .filter_map(|block| match block {
                ContentBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert!(said.iter().any(|text| text.contains("so far")));
        assert!(
            said.iter().any(|text| text.contains("kind=checkpoint")),
            "the summary so far is marked the checkpoint it is: {said:?}"
        );
        assert!(matches!(&request[1].content[0], ContentBlock::Text { text } if text == "fold it"));
    }

    #[test]
    fn a_history_that_holds_only_a_summary_is_still_a_piece() {
        let config = config(Some(1_000), 200);
        let history = vec![entry(Body::Compaction(Compaction {
            content: vec![ContentBlock::Text {
                text: "already folded".into(),
            }],
        }))];
        assert_eq!(pieces(&config, &history).len(), 1);
    }
}
