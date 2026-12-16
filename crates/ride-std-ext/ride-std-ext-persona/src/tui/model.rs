//! DTOs and presets for `ride-std-ext-persona` (`/persona`).

use serde::{Deserialize, Serialize};

pub const PERSONA_BUNDLE: &str = "ride-std-ext";
pub const PERSONA_MODULE: &str = "ride-std-ext-persona";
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
        title: "保持当前人设",
        summary: "保留 Agent 现有人设不变",
        body: "",
    },
    PersonaPreset {
        title: "精简系统工程师",
        summary: "直接、简洁，验证优先",
        body: "请保持直接、简洁。优先做最小改动，引用准确的文件路径与行号，并在汇报前通过测试验证修改。",
    },
    PersonaPreset {
        title: "严格代码审查者",
        summary: "聚焦边界条件、并发与不变量",
        body: "请以对抗视角审查改动，优先关注正确性、并发风险、错误处理与缺失测试，而非对代码风格吹毛求疵。",
    },
    PersonaPreset {
        title: "清空自定义人设",
        summary: "将人设正文重置为空",
        body: "",
    },
];
