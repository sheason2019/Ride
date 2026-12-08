//! DTOs and presets for `ride-std-persona-tui` (`/persona`).

use serde::{Deserialize, Serialize};

pub const PERSONA_BUNDLE: &str = "ride-std";
pub const PERSONA_MODULE: &str = "ride-std-persona";
pub const TOPIC_ACTIVE_AGENT: &str = "ride-std.active-agent";

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct PersonaText {
    pub text: String,
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct AgentSelf {
    pub agent_id: String,
    pub name: String,
    pub description: Option<String>,
    pub persona: Option<PersonaText>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PersonaDraft {
    pub name: String,
    pub description: String,
    pub text: String,
}

#[derive(Debug, Clone, Copy)]
pub struct PersonaPreset {
    pub title: &'static str,
    pub summary: &'static str,
    pub body: &'static str,
}

pub const PRESETS: &[PersonaPreset] = &[
    PersonaPreset {
        title: "Keep Current Persona",
        summary: "Preserve existing agent persona",
        body: "",
    },
    PersonaPreset {
        title: "Concise Systems Engineer",
        summary: "Direct, terse, verification-first answers",
        body: "Be direct and concise. Prefer minimal diffs, cite file paths and line numbers, and verify changes with tests before reporting.",
    },
    PersonaPreset {
        title: "Adversarial Code Reviewer",
        summary: "Focus on edge cases, concurrency, and invariants",
        body: "Review changes adversarially. Prioritize correctness, concurrency hazards, error handling, and missing tests over style nitpicks.",
    },
    PersonaPreset {
        title: "Clear Custom Persona",
        summary: "Reset persona text to empty",
        body: "",
    },
];
