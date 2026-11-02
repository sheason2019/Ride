//! `move`: what the dispatch tools default to. An agent works on one machine,
//! in one directory, until it says otherwise.

use super::dispatch_tool::STAT_TOOL;
use crate::connection::{Call, Connections, Frame};
use futures::StreamExt;
use futures::stream::BoxStream;
use ride_agent::Answer;
use ride_ai::ContentBlock;
use ride_runtime::tools::{Caller, ToolEvent, TypedTool};
use ride_runtime::{AgentContexts, ToolContext};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long a remote path probe may take.
const PROBE_BUDGET: Duration = Duration::from_secs(5);

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MoveInput {
    /// 目标机器：`connections` 列出的 `machine`（跨重连稳定）或 `connect_id`，或 `server`。省略则保持当前机器。
    #[serde(default)]
    connect_id: Option<String>,
    /// 目标机器上的目录。可以是绝对路径；也可以相对当前目录，或相对目标机器的 `~/.ride`。
    #[serde(default)]
    path: Option<String>,
}

pub(in crate::tools) struct Move {
    pub contexts: Option<AgentContexts>,
    pub connections: Connections,
    pub caller: Caller,
    pub server_root: PathBuf,
}

impl TypedTool for Move {
    const NAME: &'static str = "move";
    const DESCRIPTION: &'static str = "查看或调整当前执行 context。不传参数返回当前的机器与目录。\
        `connect_id` 选 `connections` 列出的 `machine`（跨重连稳定，推荐）或 `connect_id`，或 `server`；\
        `path` 是目标机器上的目录。换机器未给 `path` 时重置到目标机器的 `~/.ride`。目录不存在会直接报错。";
    type Input = MoveInput;

    fn execute(&self, input: MoveInput) -> BoxStream<'_, ToolEvent> {
        let contexts = self.contexts.clone();
        let connections = self.connections.clone();
        let caller = self.caller.clone();
        let server_root = self.server_root.clone();
        futures::stream::once(async move {
            ToolEvent::Done(run(contexts, connections, caller, server_root, input).await)
        })
        .boxed()
    }
}

#[derive(Serialize)]
struct Moved {
    /// `server`, or the machine key: the stable name to reach that machine
    /// by, whatever connection of it is live.
    machine: String,
    cwd: String,
}

#[derive(Debug, Deserialize)]
struct Probe {
    path: String,
    exists: bool,
    is_dir: bool,
}

async fn run(
    contexts: Option<AgentContexts>,
    connections: Connections,
    caller: Caller,
    server_root: PathBuf,
    input: MoveInput,
) -> Answer {
    let Some(contexts) = contexts else {
        return Err("the tool context is unavailable".into());
    };
    let seed = caller
        .cwd
        .as_ref()
        .map(|cwd| cwd.display().to_string())
        .unwrap_or_else(|| server_root.display().to_string());
    let current = contexts.get(&caller.agent_id, &seed).await;
    if input.connect_id.is_none() && input.path.is_none() {
        return moved(&current);
    }

    // The machine to work on: the one named — which must be online, for
    // move probes a path there — or, none named, the one the context holds.
    // A context an older store named by connection resolves to that
    // connection's machine, so it compares as the machine it already is.
    let named = match input.connect_id.as_deref() {
        Some("server") => None,
        other => other.or(current.machine.as_deref()),
    };
    let resolved = match named {
        None => None,
        Some(name) => match connections.resolve(name) {
            Some(resolved) => Some(resolved),
            None => return Err(format!("machine `{name}` is not online").into()),
        },
    };
    let current_key = match current.machine.as_deref() {
        None => None,
        Some(name) => Some(
            connections
                .resolve(name)
                .map_or_else(|| name.to_string(), |resolved| resolved.machine),
        ),
    };
    let target = resolved.as_ref().map(|resolved| resolved.machine.clone());
    let changed = target != current_key;
    let default_cwd = if !changed {
        Some(current.cwd.clone())
    } else {
        match resolved.as_ref() {
            None => Some(server_root.display().to_string()),
            Some(resolved) => {
                (!resolved.default_cwd.is_empty()).then(|| resolved.default_cwd.clone())
            }
        }
    };

    let (path, base) = match input.path {
        Some(path) => (path, default_cwd),
        None => {
            if !changed {
                return moved(&current);
            }
            let Some(base) = default_cwd else {
                let id = target.as_deref().unwrap_or("server");
                return Err(
                    format!("machine `{id}` declared no default directory; pass a path").into(),
                );
            };
            (base, None)
        }
    };
    let probe: Probe = match resolved.as_ref() {
        None => local_probe(&path, base.as_deref())?,
        Some(resolved) => {
            let input = serde_json::json!({ "path": path, "base": base });
            let call = Call {
                caller: caller.clone(),
                tool: STAT_TOOL.into(),
                input,
            };
            // The probe rides the connection the machine resolved to, so it
            // answers for the very link whose home was taken as the base.
            let mut frames = connections.dispatch(&resolved.connect_id, call, PROBE_BUDGET);
            loop {
                match frames.next().await {
                    Some(Frame::Done(blocks)) => {
                        let ContentBlock::Text { text } = &blocks[0] else {
                            return Err("the machine did not answer with a path".into());
                        };
                        break serde_json::from_str(text)?;
                    }
                    Some(Frame::Error(err)) => return Err(err.into()),
                    Some(Frame::OutputDelta(_)) => {}
                    None => return Err("the machine ended without answering".into()),
                }
            }
        }
    };
    if !probe.exists {
        return Err(format!("path `{}` does not exist", probe.path).into());
    }
    if !probe.is_dir {
        return Err(format!("`{}` is not a directory", probe.path).into());
    }
    let context = ToolContext {
        machine: target,
        cwd: probe.path,
    };
    contexts.set(&caller.agent_id, context.clone()).await?;
    moved(&context)
}

fn local_probe(
    path: &str,
    base: Option<&str>,
) -> Result<Probe, Box<dyn std::error::Error + Send + Sync>> {
    let path = Path::new(path);
    let resolved = if path.is_absolute() {
        path.to_path_buf()
    } else {
        let Some(base) = base else {
            return Err("a relative path needs a base".into());
        };
        let base = Path::new(base);
        if !base.is_dir() {
            return Err(format!("directory {} does not exist", base.display()).into());
        }
        base.join(path)
    };
    Ok(match std::fs::metadata(&resolved) {
        Ok(meta) => Probe {
            path: resolved.display().to_string(),
            exists: true,
            is_dir: meta.is_dir(),
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Probe {
            path: resolved.display().to_string(),
            exists: false,
            is_dir: false,
        },
        Err(err) => return Err(err.into()),
    })
}

fn moved(context: &ToolContext) -> Answer {
    let text = serde_json::to_string(&Moved {
        machine: context
            .machine
            .clone()
            .unwrap_or_else(|| "server".to_string()),
        cwd: context.cwd.clone(),
    })?;
    Ok(vec![ContentBlock::Text { text }])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::{Attachment, Connections};
    use serde_json::Value;

    fn caller() -> Caller {
        Caller {
            agent_id: "a".into(),
            vision: false,
            subagent: false,
            narrator: false,
            cwd: None,
        }
    }

    fn host(
        connections: &Connections,
        connect_id: &str,
        machine: Option<&str>,
        default_cwd: &Path,
    ) -> Attachment {
        crate::connection::serve_feed(
            connections,
            connect_id,
            machine,
            "/work",
            &default_cwd.display().to_string(),
        )
    }

    async fn answer(tool: &Move, connect_id: Option<&str>, path: Option<&str>) -> Value {
        let mut events = tool.execute(MoveInput {
            connect_id: connect_id.map(str::to_string),
            path: path.map(str::to_string),
        });
        match events.next().await.expect("an answer") {
            ToolEvent::Done(Ok(blocks)) => {
                let ContentBlock::Text { text } = &blocks[0] else {
                    panic!("move answers in text");
                };
                serde_json::from_str(text).unwrap()
            }
            ToolEvent::Done(Err(err)) => panic!("{err}"),
            ToolEvent::OutputDelta(_) => panic!("move has no output deltas"),
        }
    }

    #[tokio::test]
    async fn move_reports_and_changes_the_directory_it_runs_in() {
        let temp = tempfile::tempdir().unwrap();
        let work = temp.path().join("work");
        std::fs::create_dir(&work).unwrap();
        let contexts = AgentContexts::load(temp.path()).await;
        let tool = Move {
            contexts: Some(contexts.clone()),
            connections: Connections::default(),
            caller: caller(),
            server_root: temp.path().to_path_buf(),
        };

        let current = answer(&tool, None, None).await;
        assert_eq!(current["machine"], "server");
        assert_eq!(current["cwd"], temp.path().display().to_string());

        let moved = answer(&tool, None, Some("work")).await;
        assert_eq!(moved["cwd"], work.display().to_string());
        assert_eq!(
            contexts.get("a", "ignored").await.cwd,
            work.display().to_string()
        );

        let err = tool
            .execute(MoveInput {
                connect_id: None,
                path: Some("gone".into()),
            })
            .next()
            .await
            .expect("an answer");
        assert!(matches!(err, ToolEvent::Done(Err(_))));
    }

    #[tokio::test]
    async fn move_to_a_client_resets_to_its_declared_home() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        std::fs::create_dir(&home).unwrap();
        let connections = Connections::default();
        let _host = host(&connections, "c1", None, &home);
        let contexts = AgentContexts::load(temp.path()).await;
        let tool = Move {
            contexts: Some(contexts.clone()),
            connections,
            caller: caller(),
            server_root: temp.path().to_path_buf(),
        };

        let moved = answer(&tool, Some("c1"), None).await;
        assert_eq!(moved["machine"], "c1");
        assert_eq!(moved["cwd"], home.display().to_string());

        std::fs::create_dir(home.join("src")).unwrap();
        let moved = answer(&tool, Some("c1"), Some("src")).await;
        assert_eq!(moved["cwd"], home.join("src").display().to_string());

        let err = tool
            .execute(MoveInput {
                connect_id: Some("c1".into()),
                path: Some("gone".into()),
            })
            .next()
            .await
            .expect("an answer");
        match err {
            ToolEvent::Done(Err(err)) => assert!(err.to_string().contains("does not exist")),
            _ => panic!("move accepted a missing path"),
        }
    }

    #[tokio::test]
    async fn a_restarted_client_takes_over_its_machines_context() {
        // A client process restarted draws a new connect id; the machine it
        // declared stays, and the context that names the machine follows the
        // new connection without anyone moving it by hand.
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        std::fs::create_dir(&home).unwrap();
        let connections = Connections::default();
        let first = host(&connections, "c1", Some("m1"), &home);
        let contexts = AgentContexts::load(temp.path()).await;
        let tool = Move {
            contexts: Some(contexts.clone()),
            connections: connections.clone(),
            caller: caller(),
            server_root: temp.path().to_path_buf(),
        };

        // An older store named the connection; move stores the machine.
        let moved = answer(&tool, Some("c1"), None).await;
        assert_eq!(moved["machine"], "m1");
        assert_eq!(
            contexts.get("a", "ignored").await.machine.as_deref(),
            Some("m1")
        );

        // The client restarts: its old feed is gone, a new one serves the
        // same machine, and the context still moves around that machine.
        drop(first);
        let _second = host(&connections, "c2", Some("m1"), &home);
        std::fs::create_dir(home.join("src")).unwrap();
        let moved = answer(&tool, None, Some("src")).await;
        assert_eq!(moved["machine"], "m1");
        assert_eq!(moved["cwd"], home.join("src").display().to_string());

        // With no connection of the machine left, move says so instead of
        // hanging on a name nothing answers to.
        drop(_second);
        let err = tool
            .execute(MoveInput {
                connect_id: None,
                path: Some("src".into()),
            })
            .next()
            .await
            .expect("an answer");
        match err {
            ToolEvent::Done(Err(err)) => assert!(err.to_string().contains("not online")),
            _ => panic!("move reached a machine with no connection"),
        }
    }
}
