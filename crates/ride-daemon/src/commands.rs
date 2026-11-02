//! The slash commands there are, as a catalog, and the menu a client offers
//! them in. Running one is a command like any other: it is written into the
//! agent's store and answered there.

use ride_runtime::slash::{Builtin, Command, Kind};
use serde::Serialize;

/// Which side answers a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MenuKind {
    Help,
    Reload,
    Exit,
    /// The client lists the workspace's MCP servers.
    Mcp,
    /// The client opens a new conversation.
    New,
    /// The client opens the model picker.
    Models,
    /// The client picks the record.
    Rewind,
    Fork,
    /// The daemon runs the line as it is.
    Daemon,
}

/// A command as a client's menu offers it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MenuItem {
    pub name: String,
    pub usage: String,
    pub description: String,
    pub kind: MenuKind,
}

/// The command a submitted line names, whether the menu knows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Answer {
    pub name: String,
    pub args: String,
    /// The line with the command named in full, its arguments kept.
    pub line: String,
    /// None when the line names no command the menu offers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<MenuKind>,
}

/// The slash menu: help, the daemon's commands, then reload and exit. Help,
/// reload and exit are the client's own; a line naming any other is sent as
/// it is, and the daemon parses it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Menu {
    pub items: Vec<MenuItem>,
}

impl Default for Menu {
    fn default() -> Self {
        Self::new(Vec::new())
    }
}

impl Menu {
    pub(crate) const HELP: &str = "help";
    pub(crate) const RELOAD: &str = "reload";
    pub(crate) const EXIT: &str = "exit";
    pub(crate) const MCP: &str = "mcp";

    pub fn new(daemon: Vec<Command>) -> Self {
        let local = |name: &str, description: &str, kind: MenuKind| MenuItem {
            name: name.to_string(),
            usage: format!("/{name}"),
            description: description.to_string(),
            kind,
        };
        let daemon = daemon.into_iter().map(|c| MenuItem {
            kind: match c.kind {
                Kind::Builtin(Builtin::New) => MenuKind::New,
                Kind::Builtin(Builtin::Models) => MenuKind::Models,
                Kind::Builtin(Builtin::Rewind) => MenuKind::Rewind,
                Kind::Builtin(Builtin::Fork) => MenuKind::Fork,
                _ => MenuKind::Daemon,
            },
            name: c.name,
            usage: c.usage,
            description: c.description,
        });
        let items = std::iter::once(local(Self::HELP, "List the slash commands", MenuKind::Help))
            .chain(daemon)
            .chain([
                local(
                    Self::RELOAD,
                    "Have the daemon read config.json again",
                    MenuKind::Reload,
                ),
                local(Self::MCP, "List the workspace's MCP servers", MenuKind::Mcp),
                local(
                    Self::EXIT,
                    "Quit the client (the agent keeps running on the server)",
                    MenuKind::Exit,
                ),
            ])
            .collect();
        Self { items }
    }

    /// The items whose name starts with `prefix`.
    pub(crate) fn filter(&self, prefix: &str) -> Vec<&MenuItem> {
        let prefix = prefix.trim().trim_start_matches('/').to_lowercase();
        self.items
            .iter()
            .filter(|c| c.name.starts_with(&prefix))
            .collect()
    }

    /// The items the name typed so far in `input` matches; none once the
    /// line is no longer a command being named.
    pub fn matching(&self, input: &str) -> Vec<&MenuItem> {
        if !naming_command(input) {
            return Vec::new();
        }
        self.filter(&typed_name(input).unwrap_or_default())
    }

    /// The command a submitted line names, its arguments and its kind: the
    /// item the line spells out, else the one `selected` among those it
    /// matches. A line naming no command still answers with the name typed.
    pub fn answer(&self, line: &str, selected: usize) -> Option<Answer> {
        let (name, args) = ride_runtime::slash::parse(line)?;
        let item = self
            .items
            .iter()
            .find(|item| item.name == name)
            .or_else(|| self.filter(&name).get(selected).copied());
        Some(match item {
            Some(item) => Answer {
                name: item.name.clone(),
                args: args.to_string(),
                line: line_of(&item.name, args),
                kind: Some(item.kind),
            },
            None => Answer {
                line: line_of(&name, args),
                name,
                args: args.to_string(),
                kind: None,
            },
        })
    }
}

/// Whether `input` is a line naming a command rather than a message.
pub fn is_slash_line(input: &str) -> bool {
    let trimmed = input.trim_start();
    trimmed.starts_with('/') && !trimmed.contains('\n')
}

/// Whether the cursor is still on the command's name: no space typed yet.
pub fn naming_command(input: &str) -> bool {
    is_slash_line(input)
        && !input
            .trim_start()
            .trim_start_matches('/')
            .chars()
            .any(char::is_whitespace)
}

/// The command name typed so far.
fn typed_name(input: &str) -> Option<String> {
    if !is_slash_line(input) {
        return None;
    }
    let rest = input.trim_start().trim_start_matches('/');
    Some(rest.split_whitespace().next().unwrap_or("").to_string())
}

/// The line `name` makes with `args`.
fn line_of(name: &str, args: &str) -> String {
    if args.is_empty() {
        format!("/{name}")
    } else {
        format!("/{name} {args}")
    }
}

/// The line with its command named `name`, its arguments kept.
pub fn complete_line(input: &str, name: &str) -> String {
    let rest = input.trim_start().trim_start_matches('/');
    let args = rest
        .split_once(char::is_whitespace)
        .map(|(_, a)| a.trim_start())
        .unwrap_or("");
    line_of(name, args)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ride_runtime::slash::{Builtin, Kind};

    fn menu() -> Menu {
        Menu::new(vec![
            Command {
                name: "new".into(),
                description: "Create".into(),
                usage: "/new [name]".into(),
                kind: Kind::Builtin(Builtin::New),
            },
            Command {
                name: "compact".into(),
                description: "Compact".into(),
                usage: "/compact".into(),
                kind: Kind::Builtin(Builtin::Compact),
            },
        ])
    }

    #[test]
    fn the_daemon_commands_sit_between_help_and_reload() {
        let names: Vec<String> = menu().items.into_iter().map(|c| c.name).collect();
        assert_eq!(names, ["help", "new", "compact", "reload", "mcp", "exit"]);
    }

    #[test]
    fn the_menu_says_which_side_answers_each_command() {
        let kinds: Vec<MenuKind> = menu().items.into_iter().map(|c| c.kind).collect();
        assert_eq!(
            kinds,
            [
                MenuKind::Help,
                MenuKind::New,
                MenuKind::Daemon,
                MenuKind::Reload,
                MenuKind::Mcp,
                MenuKind::Exit,
            ]
        );
    }

    #[test]
    fn a_partial_name_answers_with_the_selected_match() {
        let menu = menu();
        let compact = menu.answer("/co", 0).unwrap();
        assert_eq!(compact.name, "compact");
        assert_eq!(compact.args, "");
        assert_eq!(compact.line, "/compact");
        assert_eq!(compact.kind, Some(MenuKind::Daemon));

        let new = menu.answer("/new  alice", 0).unwrap();
        assert_eq!(
            (new.name.as_str(), new.args.as_str(), new.line.as_str()),
            ("new", "alice", "/new alice")
        );

        let unknown = menu.answer("/zz", 0).unwrap();
        assert_eq!((unknown.name.as_str(), unknown.kind), ("zz", None));
        assert!(menu.answer("hello", 0).is_none());
    }

    #[test]
    fn completing_keeps_the_arguments() {
        assert_eq!(complete_line("/co now", "compact"), "/compact now");
        assert_eq!(complete_line("/co", "compact"), "/compact");
    }

    #[test]
    fn a_space_ends_the_name() {
        assert!(naming_command("/comp"));
        assert!(!naming_command("/compact now"));
        assert!(!naming_command("hello"));
        assert_eq!(typed_name("/comp"), Some("comp".into()));
    }
}
