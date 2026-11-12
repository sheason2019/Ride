//! What agents run on, as last read: the config. It is replaced whole on
//! reload; a loop in flight keeps what it started on. The system prompts hold
//! no agent state: everything an agent may change about itself is read
//! through a tool. The machine's own rules and skills are the one disk state
//! they carry — a machine's agents are its own, so its `~/.agents` stands in
//! the prompt every one of them reads, read once as the process starts.

use super::prompts::{INSTRUCTIONS, MACHINES, MEMORY, SYSTEM, WORKSPACE_MEDIA};
use crate::ai::Effort;
use crate::workspace::config::RideConfig;
use crate::workspace::error::RideError;
use std::sync::{Arc, LazyLock, RwLock};

pub struct Settings {
    config: RwLock<Arc<RideConfig>>,
}

impl Settings {
    pub(crate) fn load(config: RideConfig) -> Self {
        Self {
            config: RwLock::new(Arc::new(config)),
        }
    }

    pub(crate) fn reload(&self, config: RideConfig) {
        *self.config.write().expect("config lock poisoned") = Arc::new(config);
    }

    pub fn config(&self) -> Arc<RideConfig> {
        self.config.read().expect("config lock poisoned").clone()
    }

    /// A top-level Agent: it has a self.
    pub(super) fn system_prompt(&self) -> String {
        AGENT_SYSTEM.clone()
    }

    /// An Agent's sub-agent: no self of its own.
    pub(super) fn subagent_system_prompt(&self) -> String {
        SUBAGENT_SYSTEM.clone()
    }

    /// Refuses a model the config does not have.
    pub(crate) fn check_model(&self, model: Option<&str>) -> Result<(), RideError> {
        match model {
            Some(model) if self.config().model(model).is_none() => Err(RideError::UnknownModel {
                model: model.to_string(),
            }),
            _ => Ok(()),
        }
    }

    /// The effort `effort` names, if the model `model` declares it. None is
    /// the model's own default and always allowed.
    pub(crate) fn check_effort(
        &self,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> Result<Option<Effort>, RideError> {
        let Some(effort) = effort else {
            return Ok(None);
        };
        let effort = Effort::from_name(effort).ok_or_else(|| RideError::Usage {
            usage: format!("unknown effort `{effort}`; use low, medium, high, xhigh, or max"),
        })?;
        let config = self.config();
        let accepted = model
            .and_then(|name| config.model(name))
            .map(|(_, model)| model.effort.as_slice())
            .unwrap_or(&[]);
        if accepted.is_empty() {
            return Err(RideError::Usage {
                usage: format!(
                    "model `{}` has no thinking effort to set",
                    model.unwrap_or("none")
                ),
            });
        }
        if !accepted.contains(&effort) {
            let accepted = accepted
                .iter()
                .map(|effort| effort.name())
                .collect::<Vec<_>>()
                .join(", ");
            return Err(RideError::Usage {
                usage: format!(
                    "model `{}` accepts effort {accepted}, not `{}`",
                    model.unwrap_or("none"),
                    effort.name()
                ),
            });
        }
        Ok(Some(effort))
    }
}

#[cfg(test)]
mod machine_tests {
    use super::*;

    fn skill(name: &str, description: &str, path: &str) -> crate::workspace::docs::Doc {
        crate::workspace::docs::Doc {
            name: name.into(),
            description: description.into(),
            path: path.into(),
            body: String::new(),
        }
    }

    /// A machine with neither rules nor skills says nothing.
    #[test]
    fn a_machine_with_nothing_says_nothing() {
        assert_eq!(machine_section_of(None, Vec::new()), "");
    }

    /// The rules are carried whole, the skills only by what the first tier
    /// of progressive disclosure names: name, description, location.
    #[test]
    fn rules_are_whole_and_skills_are_an_index() {
        let section = machine_section_of(
            Some("先查记忆再动手。".into()),
            vec![skill(
                "git-helper",
                "Help with git",
                "/home/u/.agents/skills/git-helper/SKILL.md",
            )],
        );
        assert!(
            section.contains("## 本机规则\n先查记忆再动手。"),
            "{section}"
        );
        assert!(section.contains("<available_skills>"), "{section}");
        assert!(section.contains("<name>git-helper</name>"), "{section}");
        assert!(
            section.contains("<description>Help with git</description>"),
            "{section}"
        );
        assert!(
            section.contains("<location>/home/u/.agents/skills/git-helper/SKILL.md</location>"),
            "{section}"
        );
        // The body is not carried: it is read when the skill is used.
        assert!(!section.contains("<body>"), "{section}");
    }

    /// Skills alone make the section, and each one is listed.
    #[test]
    fn skills_alone_make_the_section() {
        let section = machine_section_of(
            None,
            vec![
                skill("a", "first", "/s/a/SKILL.md"),
                skill("b", "second", "/s/b/SKILL.md"),
            ],
        );
        assert!(section.contains("## 本机技能"), "{section}");
        assert!(
            section.contains("<name>a</name>") && section.contains("<name>b</name>"),
            "{section}"
        );
        assert!(!section.contains("本机规则"), "{section}");
    }
}

fn sections(parts: &[&str]) -> String {
    parts.join("\n\n")
}

/// The machine's own rules and skills, as the prompt carries them: the rules
/// whole, the skills by their name, description and file — the first tier of
/// the skills spec's progressive disclosure, everything else read on demand.
/// Empty when this machine keeps neither.
pub(crate) fn machine_section() -> String {
    machine_section_of(
        crate::workspace::docs::machine_rules(),
        crate::workspace::docs::machine_skills(),
    )
}

/// The same section over given rules and skills, so its shape is testable
/// apart from the machine it happens to run on.
fn machine_section_of(rules: Option<String>, skills: Vec<crate::workspace::docs::Doc>) -> String {
    if rules.is_none() && skills.is_empty() {
        return String::new();
    }
    let mut parts = Vec::new();
    if let Some(rules) = rules {
        parts.push(format!("## 本机规则\n{rules}"));
    }
    let catalog = crate::workspace::docs::skills_catalog(&skills);
    if !catalog.is_empty() {
        parts.push(format!("## 本机技能\n{catalog}"));
    }
    sections(&parts.iter().map(String::as_str).collect::<Vec<_>>())
}

/// A prompt with the machine's section appended, when it has one.
fn with_machine(parts: &[&str]) -> String {
    let base = sections(parts);
    let machine = machine_section();
    if machine.is_empty() {
        base
    } else {
        format!("{base}\n\n{machine}")
    }
}

static AGENT_SYSTEM: LazyLock<String> =
    LazyLock::new(|| with_machine(&[SYSTEM, MEMORY, MACHINES, WORKSPACE_MEDIA, INSTRUCTIONS]));

static SUBAGENT_SYSTEM: LazyLock<String> =
    LazyLock::new(|| with_machine(&[SYSTEM, MEMORY, MACHINES, WORKSPACE_MEDIA]));
