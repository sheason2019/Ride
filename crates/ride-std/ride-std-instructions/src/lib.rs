//! The instructions module: the owner of the system prompt a turn runs on.
//!
//! It has one channel, `ride-std::agent::make-instruction`, and is its only
//! listener: the loop asks with what it knows and reads `prompt` back. To
//! make it, the module emits the existing `ride-std::ext::instruction` hook
//! itself — so it sees every paragraph a bundle adds, unlike a listener that
//! came last on that hook — adds what the host says: `AGENTS.md`, `CLAUDE.md`
//! and `GEMINI.md` from the project's git root down to the working directory,
//! the machine's own copies under the home directory, and the skills it can
//! reach under `.agents/skills` and `.claude/skills`. It bounds the rule files,
//! the skills and the whole prompt, orders it and answers. It also offers the
//! `instructions` tool, which reads the host's paragraphs for any directory
//! on demand, under the same limits.
//!
//! `rules.rs`, `skills.rs` and `assemble.rs` are pure: paths and text in, no
//! host calls. Only this file touches `sys`, the bus and the host's tree.

mod assemble;
mod rules;
mod skills;
mod tool;

wit_bindgen::generate!({
    path: "wit",
    world: "ride:std-instructions/instructions-guest@0.1.0",
    generate_all,
    generate_unused_types: true,
    additional_derives: [PartialEq, serde::Serialize, serde::Deserialize],
});

use crate::ride::kernel::bus::{self, Context, GatherOptions, ModuleContext};
use crate::ride::kernel::sys::NodeRole;
use crate::ride::std_agent::ext::{
    InstructionRequest, InstructionResponse, InstructionSection, MakeInstructionRequest,
    MakeInstructionResponse,
};
use wit_bindgen::rt::async_support::spawn_local;

const MAKE_INSTRUCTION: &str = "ghcr.io/sheason2019/ride-api/agent#make-instruction";
const TOOL_CATALOG: &str = "ghcr.io/sheason2019/ride-api/agent#ext/tool-catalog";
const TOOL_EXECUTE: &str = "ghcr.io/sheason2019/ride-api/agent#ext/tool-execute/@self";

pub struct InstructionsComponent;

impl exports::ride::kernel::module_guest::Guest for InstructionsComponent {
    async fn start(ctx: ModuleContext) -> Result<(), String> {
        if ctx.node_info().role != NodeRole::Center {
            return Ok(());
        }
        let mut sub_make = ctx.subscribe(MAKE_INSTRUCTION.to_string()).await?;
        let mut sub_cat = ctx.subscribe(TOOL_CATALOG.to_string()).await?;
        let mut sub_exec = ctx.subscribe(TOOL_EXECUTE.to_string()).await?;
        spawn_local(async move {
            while let Some(c) = sub_make.next().await {
                spawn_local(async move {
                    if let Err(err) = make_instruction(&c).await {
                        c.fail(&err);
                    } else {
                        c.finish();
                    }
                });
            }
        });
        spawn_local(async move {
            while let Some(c) = sub_cat.next().await {
                spawn_local(async move {
                    if let Err(err) = tool::catalog(&c).await {
                        c.fail(&err);
                    } else {
                        c.finish();
                    }
                });
            }
        });
        spawn_local(async move {
            while let Some(c) = sub_exec.next().await {
                spawn_local(async move {
                    if let Err(err) = tool::execute(&c).await {
                        c.fail(&err);
                    } else {
                        c.finish();
                    }
                });
            }
        });
        ctx.ready();
        ctx.wait_teardown().await;
        Ok(())
    }
}

export!(InstructionsComponent);

/// The one listener: gather what the bundles say, add the host's part,
/// order, and answer. It does not call `next`: nothing is after it.
async fn make_instruction(ctx: &Context) -> Result<(), String> {
    let request: MakeInstructionRequest =
        serde_json::from_slice(&ctx.request()).map_err(|err| err.to_string())?;
    let sections = contributed(&request.agent_id, request.subagent).await?;
    // A host that cannot be read does not fail a turn: the agent goes
    // without its rules, and the log says why.
    let host = match host(None) {
        Ok(host) => Some(host),
        Err(err) => {
            eprintln!("warning: the host's instructions were not read: {err}");
            None
        }
    };
    let (_, prompt) = assemble::finish(sections, host.as_ref(), request.context_window);
    ctx.set_response(
        serde_json::to_vec(&MakeInstructionResponse { prompt })
            .map_err(|err| err.to_string())?
            .as_slice(),
    );
    Ok(())
}

/// What the bundles contribute to the system prompt on `ride-std::ext::instruction`.
async fn contributed(agent_id: &str, subagent: bool) -> Result<Vec<InstructionSection>, String> {
    let request = InstructionRequest {
        agent_id: agent_id.to_string(),
        subagent,
    };
    let ctx = Context::new();
    ctx.set_request(
        serde_json::to_vec(&request)
            .map_err(|err| err.to_string())?
            .as_slice(),
    );
    let contributions = bus::gather(
        "ghcr.io/sheason2019/ride-api/agent#ext/instruction".to_string(),
        &ctx,
        GatherOptions { timeout_ms: None },
    )
    .await?;
    let mut sections = Vec::new();
    for c in contributions {
        match c.outcome {
            Ok(raw) if raw.is_empty() => {}
            Ok(raw) => match serde_json::from_slice::<InstructionResponse>(&raw) {
                Ok(resp) => sections.extend(resp.sections),
                Err(err) => eprintln!(
                    "warning: failed to parse instruction contribution from `{}`: {err}",
                    c.source
                ),
            },
            Err(err) => eprintln!(
                "warning: instruction contributor `{}` failed: {err}",
                c.source
            ),
        }
    }
    Ok(sections)
}

/// The host as an agent working in `cwd` sees it — the daemon's own
/// directory when none is named. Every path comes back the way the model
/// should read it: the host's, not the guest's `/host/…`.
fn host(cwd: Option<std::path::PathBuf>) -> Result<assemble::Host, String> {
    use std::path::PathBuf;
    let asked = cwd.unwrap_or_else(|| PathBuf::from(crate::ride::kernel::sys::env().cwd));
    let root = PathBuf::from(crate::ride::kernel::sys::host_fs_path(
        &asked.to_string_lossy(),
    ));
    if !std::fs::metadata(&root).is_ok_and(|meta| meta.is_dir()) {
        return Err(format!(
            "directory {} does not exist",
            shown(&root).display()
        ));
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(|home| {
            PathBuf::from(crate::ride::kernel::sys::host_fs_path(
                &home.to_string_lossy(),
            ))
        });
    let rules = rules::rule_files(&root, home.as_deref())
        .into_iter()
        .map(|read| rules::Read {
            path: shown(&read.path),
            body: read.body,
        })
        .collect();
    let skills = skills::skills_at(&root, home.as_deref())
        .into_iter()
        .map(|skill| skills::Skill {
            path: shown(&skill.path),
            ..skill
        })
        .collect();
    Ok(assemble::Host {
        cwd: shown(&root),
        rules,
        skills,
    })
}

fn shown(path: &std::path::Path) -> std::path::PathBuf {
    std::path::PathBuf::from(crate::ride::kernel::sys::unmap_host_path(
        &path.to_string_lossy(),
    ))
}
