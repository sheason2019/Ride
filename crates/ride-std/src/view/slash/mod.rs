//! The slash commands there are, as a catalog. Running one is a command like
//! any other: an agent-scope line is written into the agent's store and
//! answered there, a local one is the client shell's own.

pub mod parse;
pub use parse::*;

use crate::{CommandScope, SlashCommand};

impl SlashCommand {
    /// The help, reload and exit the client shell answers itself.
    fn local(name: &str, description: &str) -> Self {
        Self {
            name: name.to_string(),
            usage: format!("/{name}"),
            description: description.to_string(),
            scope: CommandScope::Local,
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
    });
    std::iter::once(SlashCommand::local("help", "List the slash commands"))
        .chain(daemon)
        .chain([
            SlashCommand::local("reload", "Have the daemon read config.json again"),
            SlashCommand::local(
                "exit",
                "Quit the client (the agent keeps running on the server)",
            ),
        ])
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_daemon_commands_sit_between_help_and_reload() {
        let names: Vec<String> = catalog().into_iter().map(|c| c.name).collect();
        assert_eq!(
            names,
            [
                "help", "new", "compact", "models", "effort", "reload", "exit"
            ]
        );
    }

    #[test]
    fn the_catalog_says_which_side_answers_each_command() {
        let scopes: Vec<CommandScope> = catalog().into_iter().map(|c| c.scope).collect();
        assert_eq!(
            scopes,
            [
                CommandScope::Local,
                CommandScope::Agent,
                CommandScope::Agent,
                CommandScope::Agent,
                CommandScope::Agent,
                CommandScope::Local,
                CommandScope::Local,
            ]
        );
    }
}
