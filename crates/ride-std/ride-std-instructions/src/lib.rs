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
    path: ["../../ride-kernel/wit", "../wit/protocol.wit", "wit"],
    world: "ride:std-instructions/instructions-guest@0.1.0",
    generate_all,
    generate_unused_types: true,
    additional_derives: [PartialEq, serde::Serialize, serde::Deserialize],
});

use crate::ride::kernel::ride_network_host::{self, Context};
use crate::ride::std_protocol::ext::{InstructionFrame, InstructionSection, MakeInstructionFrame};

const MAKE_INSTRUCTION: &str = "ride-std::agent::make-instruction";
const TOOL_CATALOG: &str = "ride-std::ext::tool-catalog";
const TOOL_EXECUTE: &str = "ride-std::ext::tool-execute";

pub struct InstructionsComponent;

impl exports::ride::kernel::ride_network_guest::Guest for InstructionsComponent {
    async fn handle(channel: String, ctx: &Context) -> Result<(), String> {
        match channel.as_str() {
            MAKE_INSTRUCTION => make_instruction(ctx).await,
            TOOL_CATALOG => tool::catalog(ctx).await,
            TOOL_EXECUTE => tool::execute(ctx).await,
            other => Err(format!("no instructions channel `{other}`")),
        }
    }
}

impl exports::ride::kernel::ride_module_guest::Guest for InstructionsComponent {
    async fn init() -> Result<(), String> {
        Ok(())
    }

    async fn teardown() -> Result<(), String> {
        Ok(())
    }
}

export!(InstructionsComponent);

/// The one listener: gather what the bundles say, add the host's part,
/// order, and answer. It does not call `next`: nothing is after it.
async fn make_instruction(ctx: &Context) -> Result<(), String> {
    let raw = ctx.get_value("frame").unwrap_or_default();
    let mut frame: MakeInstructionFrame =
        serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
    let sections = contributed(&frame.agent_id, frame.subagent).await?;
    // A host that cannot be read does not fail a turn: the agent goes
    // without its rules, and the log says why.
    let host = match host(None) {
        Ok(host) => Some(host),
        Err(err) => {
            eprintln!("warning: the host's instructions were not read: {err}");
            None
        }
    };
    let (sections, prompt) = assemble::finish(sections, host.as_ref(), frame.context_window);
    frame.sections = sections;
    frame.prompt = prompt;
    ctx.set_value(
        "response",
        serde_json::to_vec(&frame)
            .map_err(|err| err.to_string())?
            .as_slice(),
    );
    Ok(())
}

/// What the bundles want to say, on the hook they add their paragraphs to.
/// Nobody mounted is nobody's say: the host completes an optional emit
/// without a response.
async fn contributed(agent_id: &str, subagent: bool) -> Result<Vec<InstructionSection>, String> {
    let frame = InstructionFrame {
        agent_id: agent_id.to_string(),
        subagent,
        sections: Vec::new(),
    };
    let ctx = Context::new();
    ctx.set_value(
        "frame",
        serde_json::to_vec(&frame)
            .map_err(|err| err.to_string())?
            .as_slice(),
    );
    ctx.set_value("optional", b"1".as_slice());
    ride_network_host::emit("ride-std::ext::instruction".to_string(), &ctx).await?;
    let Some(raw) = ctx.get_value("response") else {
        return Ok(Vec::new());
    };
    Ok(serde_json::from_slice::<InstructionFrame>(&raw)
        .map_err(|err| err.to_string())?
        .sections)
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
