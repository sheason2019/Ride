//! The steps a run is made of. Each is a stream of what it makes, which the
//! agent takes as it comes; dropping it stops the step where it is.

use super::{AgentConfig, ResolveImage};
use crate::error::AgentError;
use chrono::{DateTime, Utc};
use futures::future::BoxFuture;
use futures::stream::{self, BoxStream};
use futures::{StreamExt, TryStreamExt};
use ride_ai::{ContentBlock, ImageSource, Prompt, PromptDelta, ToolCall, ToolResult};
use std::sync::Arc;

pub(super) enum Made<M> {
    Configured(Arc<AgentConfig<M>>),
    Delta(PromptDelta),
    ToolStarted {
        tool_use_id: String,
        at: DateTime<Utc>,
        call: ToolCall,
    },
    ToolDone(ToolResult),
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
    specs: Arc<[ride_ai::Tool]>,
    request: Vec<Prompt>,
) -> Step<M> {
    let setup = async move {
        let request = resolve_images(&config, request).await;
        config
            .protocol
            .stream(&config.model, request, specs.to_vec())
    };
    stream::once(setup)
        .flatten()
        .map_ok(Made::Delta)
        .err_into()
        .boxed()
}

/// Reads what each image `request` carries names, where the config resolves
/// one: an image the resolver leaves goes as it is.
async fn resolve_images<M>(config: &AgentConfig<M>, mut request: Vec<Prompt>) -> Vec<Prompt> {
    let Some(resolve) = config.resolve_image.as_ref() else {
        return request;
    };
    for prompt in &mut request {
        for block in &mut prompt.content {
            match block {
                ContentBlock::Image { source } => resolve_source(resolve, source).await,
                // A tool result carries the images a call returned.
                ContentBlock::ToolResult(result) => {
                    for inner in &mut result.content {
                        if let ContentBlock::Image { source } = inner {
                            resolve_source(resolve, source).await;
                        }
                    }
                }
                _ => {}
            }
        }
    }
    request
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
    specs: Arc<[ride_ai::Tool]>,
    calls: Vec<ToolCall>,
) -> Step<M> {
    stream::iter(calls)
        .flat_map(move |call| {
            let (config, specs) = (config.clone(), specs.clone());
            let at = Utc::now();
            let tool_use_id = call.id.clone();
            let started_call = call.clone();
            let started = stream::once(async move {
                Ok(Made::ToolStarted {
                    tool_use_id,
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
    specs: &[ride_ai::Tool],
    ToolCall { id, name, input }: ToolCall,
    started_at: DateTime<Utc>,
) -> ToolResult {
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
