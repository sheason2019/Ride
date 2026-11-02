//! Slash commands: a line that opens with `/` names a command instead of being
//! a message. The built-in ones are things ride does to an agent. The rest are
//! templates: markdown files under
//! `.agents/commands`, in the workspace or the user's home, named by their
//! file name, read when the workspace opens and again on each reload. A
//! template's body, with the arguments in it, is sent to the agent as a
//! message.
//!
//! What a client does on its own, such as quitting, or picking the record a
//! rewind goes back to, is the client's; it runs the built-in with what it
//! picked.

use crate::agent_runtime::{InboxItem, SenderInfo};
use crate::docs;
use crate::error::RideError;
use crate::ride::Ride;
use ride_ai::ContentBlock;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::{Arc, RwLock};
use uuid::Uuid;

/// Where a template takes its arguments. A template without it takes them
/// after its body.
const ARGUMENTS: &str = "$ARGUMENTS";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Command {
    pub name: String,
    pub description: String,
    pub usage: String,
    pub kind: Kind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Builtin(Builtin),
    /// The template's body.
    Template(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Builtin {
    New,
    Compact,
    Rewind,
    Fork,
    Models,
    Effort,
}

impl Builtin {
    /// The line that runs it with no arguments.
    pub fn line(self) -> String {
        let name = BUILTINS
            .iter()
            .find(|(held, ..)| *held == self)
            .map(|(_, name, ..)| *name)
            .expect("every built-in is listed");
        format!("/{name}")
    }
}

/// Each built-in: its name, how it is called, and what it does.
const BUILTINS: [(Builtin, &str, &str, &str); 6] = [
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
        Builtin::Rewind,
        "rewind",
        "/rewind <record>",
        "Go back to before a message of the current agent",
    ),
    (
        Builtin::Fork,
        "fork",
        "/fork <record> [name]",
        "Copy the current agent up to before a message into a new agent",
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

/// What running a command did.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum Slashed {
    /// Something joined the agent's inbox: a template's message, or a
    /// compaction.
    Sent,
    /// An agent was created.
    Created(String),
    Done,
}

/// The built-in commands, then the templates on disk now by name. A template
/// named like a built-in is not offered.
fn commands(root: &Path) -> Vec<Command> {
    let builtins = BUILTINS.map(|(builtin, name, usage, description)| Command {
        name: name.to_string(),
        description: description.to_string(),
        usage: usage.to_string(),
        kind: Kind::Builtin(builtin),
    });
    let templates = docs::commands(root)
        .into_iter()
        .filter(|doc| !BUILTINS.iter().any(|(_, name, ..)| *name == doc.name))
        .map(|doc| Command {
            usage: if doc.body.contains(ARGUMENTS) {
                format!("/{} <arguments>", doc.name)
            } else {
                format!("/{}", doc.name)
            },
            name: doc.name,
            description: doc.description,
            kind: Kind::Template(doc.body),
        });
    builtins.into_iter().chain(templates).collect()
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

/// A template's body with its arguments in.
fn expand(body: &str, args: &str) -> String {
    if body.contains(ARGUMENTS) {
        body.replace(ARGUMENTS, args)
    } else if args.is_empty() {
        body.to_string()
    } else {
        format!("{body}\n\n{args}")
    }
}

/// The commands of a workspace, as they were read when it opened or last
/// reloaded.
pub struct Slash {
    commands: RwLock<Arc<Vec<Command>>>,
}

impl Slash {
    pub(crate) fn load(root: &Path) -> Self {
        Self {
            commands: RwLock::new(Arc::new(commands(root))),
        }
    }

    pub(crate) fn reload(&self, root: &Path) {
        *self.commands.write().expect("commands lock poisoned") = Arc::new(commands(root));
    }

    pub fn list(&self) -> Arc<Vec<Command>> {
        self.commands
            .read()
            .expect("commands lock poisoned")
            .clone()
    }

    /// Runs the command `line` names on agent `id` of `ride`. A template's
    /// message is sent as from `sender`.
    pub async fn run(
        &self,
        ride: &Ride,
        id: &str,
        line: &str,
        sender: Option<SenderInfo>,
    ) -> Result<Slashed, RideError> {
        let (name, args) = parse(line).ok_or_else(|| RideError::UnknownCommand {
            name: line.trim().to_string(),
        })?;
        let command = self
            .list()
            .iter()
            .find(|command| command.name == name)
            .cloned()
            .ok_or(RideError::UnknownCommand { name })?;
        let (agent, is_narrator) = match ride.agent(id).await {
            Ok(agent) => (agent, false),
            Err(RideError::UnknownAgent { .. }) => (ride.runtime(id).await?, true),
            Err(err) => return Err(err),
        };
        let story_id = id;
        let builtin = match command.kind {
            Kind::Template(body) => {
                let text = expand(&body, args);
                let prompt = InboxItem::Prompt(vec![ContentBlock::Text { text }]);
                agent.send(prompt, sender).await?;
                return Ok(Slashed::Sent);
            }
            Kind::Builtin(builtin) => builtin,
        };
        let usage = || RideError::Usage {
            usage: command.usage.clone(),
        };
        let record = |word: &str| {
            Uuid::parse_str(word).map_err(|_| RideError::UnknownRecord {
                agent_id: id.to_string(),
                id: Uuid::nil(),
            })
        };
        let mut words = args.split_whitespace();
        match builtin {
            Builtin::New => {
                if is_narrator {
                    let rec = agent.record().await?;
                    let story = rec.story_id.as_deref().ok_or_else(|| {
                        RideError::Corrupt(format!("Narrator {} has no Story", rec.id))
                    })?;
                    let created = ride.start_narrator(story, rec.model.as_deref()).await?;
                    if let Some(name) = words.next() {
                        ride.narrator(&created.id).await?.rename(name).await?;
                    }
                    for card in ride.narrator_characters(story_id).await? {
                        ride.create_character(
                            &created.id,
                            &card.name,
                            card.persona.as_deref(),
                            card.attachments.0.clone(),
                        )
                        .await?;
                    }
                    Ok(Slashed::Created(created.id))
                } else {
                    let record = agent.record().await?;
                    let model = record.model;
                    let effort = record.effort;
                    let name = words
                        .next()
                        .map_or_else(|| generated("agent"), str::to_string);
                    let created = ride
                        .create_agent(&name, model.as_deref(), effort.as_deref(), None)
                        .await?;
                    Ok(Slashed::Created(created.id))
                }
            }
            Builtin::Compact => {
                agent.send(InboxItem::Compaction, sender).await?;
                Ok(Slashed::Sent)
            }
            Builtin::Rewind => {
                let record = record(words.next().ok_or_else(usage)?)?;
                rewind_to_message(ride, id, record).await?;
                Ok(Slashed::Done)
            }
            Builtin::Fork => {
                let record = record(words.next().ok_or_else(usage)?)?;
                let name = words.next().map(str::to_string);
                let id = fork_at(ride, id, record, name.as_deref()).await?;
                Ok(Slashed::Created(id))
            }
            Builtin::Models => {
                let model = words.next().ok_or_else(usage)?;
                agent.set_model(model).await?;
                Ok(Slashed::Done)
            }
            Builtin::Effort => {
                let effort = match words.next().ok_or_else(usage)? {
                    "default" => None,
                    effort => Some(effort),
                };
                agent.set_effort(effort).await?;
                Ok(Slashed::Done)
            }
        }
    }
}

/// Rolls `id`'s conversation back to before the message `record`: the move
/// a rewind makes, for an agent or a Story's Narrator.
pub async fn rewind_to_message(
    ride: &Ride,
    id: &str,
    record: Uuid,
) -> Result<Vec<crate::store::model::prompts::Model>, RideError> {
    let agent = match ride.agent(id).await {
        Ok(agent) => agent,
        Err(RideError::UnknownAgent { .. }) => ride.runtime(id).await?,
        Err(err) => return Err(err),
    };
    let head = agent.history().parent_of(record).await?;
    let undone = agent.rewind(head).await?;
    // The messages the rewind took out belong to the editor, not the queue:
    // the revert gave each its inbox entry back, and a take-in would re-send
    // it before its writer has changed a word. The entry leaves here — the
    // text the client already holds is what comes back for editing.
    for row in &undone {
        if is_user_prompt(row) {
            let _ = agent.history().inbox_remove(&row.id.to_string()).await;
        }
    }
    Ok(undone)
}

/// Whether `row` is a message a person sent: the one a rewind hands back.
fn is_user_prompt(row: &crate::store::model::prompts::Model) -> bool {
    matches!(
        &row.prompt,
        crate::Prompt::Provider(prompt)
            if prompt.role == ride_ai::Role::User
    )
}

/// Forks `id` at the message `record` and answers the new agent's id. A
/// Story's Narrator forks as a save of the same Story.
pub async fn fork_at(
    ride: &Ride,
    id: &str,
    record: Uuid,
    name: Option<&str>,
) -> Result<String, RideError> {
    let (agent, is_narrator) = match ride.agent(id).await {
        Ok(agent) => (agent, false),
        Err(RideError::UnknownAgent { .. }) => (ride.runtime(id).await?, true),
        Err(err) => return Err(err),
    };
    let head = agent.history().parent_of(record).await?;
    let name = name.map_or_else(|| generated("fork"), str::to_string);
    if is_narrator {
        Ok(ride.fork_narrator(id, head, &name).await?.id)
    } else {
        Ok(ride.fork_agent(id, head, &name).await?.id)
    }
}

/// A name for an agent the command did not name.
fn generated(prefix: &str) -> String {
    let id = Uuid::new_v4().simple().to_string();
    format!("{prefix}-{}", &id[..8])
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
    fn arguments_go_where_the_template_puts_them_or_after_it() {
        assert_eq!(expand("Review $ARGUMENTS now", "a.rs"), "Review a.rs now");
        assert_eq!(expand("Review", "a.rs"), "Review\n\na.rs");
        assert_eq!(expand("Review", ""), "Review");
    }

    #[test]
    fn templates_follow_the_builtins_and_cannot_replace_them() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join(".agents/commands");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("Review.md"),
            "---\ndescription: Review a file\n---\nReview $ARGUMENTS\n",
        )
        .unwrap();
        std::fs::write(dir.join("compact.md"), "not the builtin").unwrap();
        std::fs::write(dir.join("notes.txt"), "not a command").unwrap();

        let listed = commands(root.path());
        let names: Vec<_> = listed.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names[..5], ["new", "compact", "rewind", "fork", "models"]);
        let review = listed.iter().find(|c| c.name == "review").unwrap();
        assert_eq!(review.description, "Review a file");
        assert_eq!(review.usage, "/review <arguments>");
        assert_eq!(review.kind, Kind::Template("Review $ARGUMENTS".into()));
        assert_eq!(
            listed
                .iter()
                .filter(|c| c.name == "compact" || c.name == "notes")
                .count(),
            1
        );
    }
}
