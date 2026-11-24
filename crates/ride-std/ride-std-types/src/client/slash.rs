//! The slash catalog: what a typed line names, which side answers it, and how
//! the menu that offers one is narrowed.
//!
//! The catalog itself comes from `ride_std.wasm` (`settings.meta`); this module
//! is the pure matching over it, so a shell can offer the menu without a call
//! per keystroke.

use serde_json::{Value, json};

use super::KernelClient;
use crate::view::{ModelView, SlashCommand};

#[derive(Debug, Clone)]
pub struct ClientMeta {
    pub efforts: Vec<String>,
    pub api_types: Vec<String>,
    pub default_api_type: String,
    pub commands: Vec<SlashCommand>,
}

#[derive(Debug, Clone)]
pub struct ReloadOutcome {
    pub models: Vec<ModelView>,
    pub summary: String,
}

#[derive(Debug, Clone)]
pub struct SlashAnswer {
    pub name: String,
    pub args: String,
    pub line: String,
    pub scope: Option<crate::view::CommandScope>,
    /// The catalog's own action, so shells dispatch on it instead of matching
    /// display names.
    pub action: crate::view::CommandAction,
}

fn answer_json(answer: &SlashAnswer) -> Value {
    use crate::view::CommandAction;
    let kind = match answer.action {
        CommandAction::Help => "help",
        CommandAction::Reload => "reload",
        CommandAction::Exit => "exit",
        CommandAction::Bundles => "bundle",
        CommandAction::NewAgent => "new",
        CommandAction::Models => "models",
        CommandAction::Agent => "daemon",
    };
    json!({
        "name": answer.name,
        "args": answer.args,
        "line": answer.line,
        "kind": kind,
    })
}

/// The command a line names, and its arguments; `None` when the line is a
/// message.
pub fn parse_slash(line: &str) -> Option<(String, &str)> {
    let rest = line.trim_start().strip_prefix('/')?;
    let (name, args) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    (!name.is_empty()).then(|| (name.to_lowercase(), args.trim()))
}

pub fn line_of(name: &str, args: &str) -> String {
    if args.is_empty() {
        format!("/{name}")
    } else {
        format!("/{name} {args}")
    }
}

/// The name-filtering rule, separate from where the catalog comes from so a
/// shell can render a menu before it has connected.
pub(crate) fn menu_matching_in(
    input: &str,
    commands: &[SlashCommand],
) -> (String, Vec<SlashCommand>) {
    let line = input.trim_start();
    if !line.starts_with('/')
        || line.contains('\n')
        || line.trim_start_matches('/').contains(char::is_whitespace)
    {
        return ("[]".into(), Vec::new());
    }
    let prefix = input
        .trim()
        .trim_start_matches('/')
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_lowercase();
    let items: Vec<SlashCommand> = commands
        .iter()
        .filter(|command| command.name.starts_with(&prefix))
        .cloned()
        .collect();
    let raw = serde_json::to_string(&items).unwrap_or_else(|_| "[]".into());
    (raw, items)
}

impl KernelClient {
    /// The slash catalog, filtered by the name typed so far in `input`.
    /// Only a single line still naming its command offers a menu: an empty
    /// box, a message, or a command already taking arguments offers none.
    pub fn menu_matching(&self, input: &str) -> (String, Vec<SlashCommand>) {
        menu_matching_in(input, &self.meta().commands)
    }

    /// The command a submitted line names, its arguments and which side
    /// answers it. `None` when the line is not a command line.
    pub fn resolve_slash(&self, line: &str, selected: usize) -> Option<(String, SlashAnswer)> {
        let (name, args) = parse_slash(line)?;
        let commands = &self.meta().commands;
        let matched = commands
            .iter()
            .find(|command| command.name == name)
            .or_else(|| {
                commands
                    .iter()
                    .filter(|command| command.name.starts_with(&name))
                    .nth(selected)
            });
        let (name, scope, action) = match matched {
            Some(command) => (command.name.clone(), Some(command.scope), command.action),
            None => (name, None, crate::view::CommandAction::Agent),
        };
        let answer = SlashAnswer {
            line: line_of(&name, args),
            name,
            args: args.to_string(),
            scope,
            action,
        };
        Some((
            serde_json::to_string(&answer_json(&answer)).unwrap_or_default(),
            answer,
        ))
    }
}
