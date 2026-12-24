//! Slash commands: a line that opens with `/` names a command instead of being
//! a message, and the catalog assigns each its scope and shell action.

use crate::protocol::{CommandAction, CommandScope, SlashCommand};

const AGENT_COMMANDS: [(&str, &str, &str, CommandAction); 4] = [
    (
        "new",
        "/new [name]",
        "Create a new agent on the current agent's model",
        CommandAction::NewAgent,
    ),
    (
        "compact",
        "/compact",
        "Compact the current agent's context",
        CommandAction::Agent,
    ),
    (
        "models",
        "/models <model>",
        "Switch the current agent's model",
        CommandAction::Models,
    ),
    (
        "effort",
        "/effort <low|medium|high|xhigh|max|default>",
        "Set how hard the current agent's model thinks",
        CommandAction::Agent,
    ),
];

impl SlashCommand {
    /// The help, reload and exit the client shell answers itself.
    fn local(name: &str, description: &str, action: CommandAction) -> Self {
        Self {
            name: name.to_string(),
            usage: format!("/{name}"),
            description: description.to_string(),
            scope: CommandScope::Local,
            action,
        }
    }
}

/// The catalog a client offers: help, the daemon's commands, then modules,
/// reload and exit.
pub fn catalog() -> Vec<SlashCommand> {
    let daemon = AGENT_COMMANDS
        .into_iter()
        .map(|(name, usage, description, action)| SlashCommand {
            name: name.to_string(),
            usage: usage.to_string(),
            description: description.to_string(),
            scope: CommandScope::Agent,
            action,
        });
    std::iter::once(SlashCommand::local(
        "help",
        "List the slash commands",
        CommandAction::Help,
    ))
    .chain(daemon)
    .chain([
        SlashCommand {
            name: "config".to_string(),
            usage: "/config [agent] [section]".to_string(),
            description: "Configure workspace or current agent modules".to_string(),
            scope: CommandScope::Local,
            action: CommandAction::Config,
        },
        SlashCommand::local(
            "modules",
            "Manage installed code modules",
            CommandAction::Modules,
        ),
        SlashCommand::local(
            "reload",
            "Have the daemon read config.json again",
            CommandAction::Reload,
        ),
        SlashCommand::local(
            "exit",
            "Quit the client (the agent keeps running on the server)",
            CommandAction::Exit,
        ),
    ])
    .collect()
}

/// The command a line names, and its arguments; `None` when the line is a
/// message.
pub fn parse(line: &str) -> Option<(String, &str)> {
    let rest = line.trim_start().strip_prefix('/')?;
    let (name, args) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    (!name.is_empty()).then(|| (name.to_lowercase(), args.trim()))
}

/// The first word of a command's arguments, when it names something.
pub fn first_arg(args: &str) -> Option<&str> {
    args.split_whitespace().next()
}
