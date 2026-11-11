//! The built-in tools: the agent's own self, handing work to sub-agents,
//! authoring a Story from a general agent, and the tools a Story's Narrator
//! uses during play.

mod archive;
pub(super) mod characters;
mod instructions;
mod logs;
mod report;
mod self_state;
mod story;
mod sub_agent;
mod sub_agents;

use super::Context;
use crate::runtime::tools::Tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
pub struct NoInput {}

/// The built-in tools, made for the caller `context` names. Every agent gets
/// the common ones; a Narrator adds its Story tools, and a person's own
/// agent the Story it writes.
pub(super) fn tools(context: Context) -> Vec<Box<dyn Tool>> {
    let narrator = context.narrator;
    let personal = !narrator && !context.subagent;
    let context = Arc::new(context);
    let mut tools: Vec<Box<dyn Tool>> = vec![
        Box::new(sub_agent::SubAgent(context.clone())),
        Box::new(sub_agents::SubAgents(context.clone())),
        Box::new(self_state::Memory(context.clone())),
    ];
    if personal {
        tools.push(Box::new(self_state::Persona(context.clone())));
    }
    if context.subagent {
        tools.push(Box::new(report::Report(context.clone())));
    }
    if narrator {
        let story_tools: Vec<Box<dyn Tool>> = vec![
            Box::new(characters::Casts(context.clone())),
            Box::new(characters::Cast(context.clone())),
            Box::new(instructions::Instructions(context.clone())),
            Box::new(archive::ArchiveStory(context.clone())),
            Box::new(logs::Logs(context.clone())),
            Box::new(logs::Log(context.clone())),
        ];
        tools.extend(story_tools);
    } else if personal {
        tools.push(Box::new(story::Story(context.clone())));
    }
    tools
}
