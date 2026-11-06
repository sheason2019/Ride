//! Slash commands: a line that opens with `/` names a command instead of being
//! a message. The commands are ride's own — the ones it does to an agent —
//! and nothing else: templates on disk are not read, since what an agent
//! follows is what `instructions` reads, not a file the user has to place.
//!
//! What a client does on its own, such as quitting, or picking the record a
//! rewind goes back to, is the client's; it runs the built-in with what it
//! picked.

use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Command {
    pub name: String,
    pub description: String,
    pub usage: String,
    pub kind: Builtin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Builtin {
    New,
    Compact,
    Models,
    Effort,
}

/// Each built-in: its name, how it is called, and what it does.
const BUILTINS: [(Builtin, &str, &str, &str); 4] = [
    (
        Builtin::New,
        "new",
        "/new [name]",
        "Create a new agent on the current agent's model",
    ),
    (
        Builtin::Compact,
        "compact",
        "/compact",
        "Compact the current agent's context",
    ),
    (
        Builtin::Models,
        "models",
        "/models <model>",
        "Switch the current agent's model",
    ),
    (
        Builtin::Effort,
        "effort",
        "/effort <low|medium|high|xhigh|max|default>",
        "Set how hard the current agent's model thinks",
    ),
];

/// The built-in commands, in the order they are offered.
fn commands() -> Vec<Command> {
    BUILTINS
        .map(|(builtin, name, usage, description)| Command {
            name: name.to_string(),
            description: description.to_string(),
            usage: usage.to_string(),
            kind: builtin,
        })
        .into_iter()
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

/// The commands there are: ride's own, made once, since nothing on disk
/// changes them.
pub struct Slash {
    commands: Arc<Vec<Command>>,
}

impl Default for Slash {
    fn default() -> Self {
        Self {
            commands: Arc::new(commands()),
        }
    }
}

impl Slash {
    pub fn list(&self) -> Arc<Vec<Command>> {
        self.commands.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_names_a_command_and_its_arguments() {
        assert_eq!(parse("/New alice"), Some(("new".into(), "alice")));
        assert_eq!(parse("  /compact"), Some(("compact".into(), "")));
        assert_eq!(
            parse("/review the diff\nplease"),
            Some(("review".into(), "the diff\nplease"))
        );
        assert_eq!(parse("/"), None);
        assert_eq!(parse("hello /new"), None);
    }

    #[test]
    fn only_the_builtins_are_offered() {
        let listed = commands();
        let names: Vec<_> = listed.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["new", "compact", "models", "effort"]);
        assert!(listed.iter().all(|c| c.usage.starts_with('/')));
    }
}
