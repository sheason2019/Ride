//! The slash commands there are, as a catalog. Running one is a command like
//! any other: an agent-scope line is written into the agent's store and
//! answered there, a local one is the client shell's own.

pub mod parse;
pub use parse::*;

use crate::{CommandAction, CommandScope, SlashCommand};

impl SlashCommand {
    /// The help, reload and exit the client shell answers itself.
    fn local(name: &str, description: &str) -> Self {
        let action = match name {
            "help" => CommandAction::Help,
            "reload" => CommandAction::Reload,
            "exit" => CommandAction::Exit,
            "bundle" | "bundles" => CommandAction::Bundles,
            "new" => CommandAction::NewAgent,
            "models" => CommandAction::Models,
            _ => CommandAction::Agent,
        };
        Self {
            name: name.to_string(),
            usage: format!("/{name}"),
            description: description.to_string(),
            scope: CommandScope::Local,
            action,
        }
    }
}

/// The catalog a client offers: help, the daemon's commands, then reload and
/// exit.
pub fn catalog() -> Vec<SlashCommand> {
    let daemon = parse::commands().into_iter().map(|command| SlashCommand {
        name: command.name,
        usage: command.usage,
        description: command.description,
        scope: CommandScope::Agent,
        action: CommandAction::Agent,
    });
    std::iter::once(SlashCommand::local("help", "List the slash commands"))
        .chain(daemon)
        .chain([
            SlashCommand::local("bundles", "Manage installed code bundles"),
            SlashCommand::local("reload", "Have the daemon read config.json again"),
            SlashCommand::local(
                "exit",
                "Quit the client (the agent keeps running on the server)",
            ),
        ])
        .collect()
}
