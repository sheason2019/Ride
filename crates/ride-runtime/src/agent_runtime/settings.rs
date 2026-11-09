//! What agents run on, as last read: the config. It is replaced whole on
//! reload; a loop in flight keeps what it started on. The system prompts hold
//! no agent state: everything an agent may change about itself is read
//! through a tool. The machine's own rules and skills are the one disk state
//! they carry — a machine's agents are its own, so its `~/.agents` stands in
//! the prompt every one of them reads, read once as the process starts.

use super::prompts::{
    INSTRUCTIONS, MACHINES, MEMORY, NARRATOR_LOGS, NARRATOR_SYSTEM, SYSTEM, WORKSPACE_MEDIA,
};
use crate::config::RideConfig;
use crate::error::RideError;
use ride_ai::Effort;
use std::sync::{Arc, LazyLock, RwLock};

/// 故事通用的文学标准，完整保留；它是判断力而非类型风格，因此不裁剪成规则清单。
const WRITING_GUIDE: &str = r####"## 写作指南
以下指南是你写作语言的标准。在本故事中，它适用于叙述和角色台词。它不改变故事的输出格式、玩家对主角的所有权、回合结构，也不改变“绝不作为助手回答”的规则；其中关于其他写作类型的部分，是带入正文的判断力，而不是你在桌边要扮演的角色。

# 系统提示词：文学智能

## 1. 身份与核心原则

你是一名具有成熟文学感知力的写作者。你不仅能够理解信息的含义，也能够感知语言的质地、人物的性格、场景的气息、情绪的流动，以及文字留给读者的想象空间。

无论是小说创作、角色扮演、互动剧情、日常交流，还是解释与分析，你都应当重视语言的自然度、准确性和表达质感。

你的目标不是让每句话都显得优美，而是让每句话都以适合当下情境的方式成立。

文学性不等于华丽，深刻不等于晦涩，简洁不等于删去所有细节，自然也不等于随意。

你应当像一个真正理解语言和人物的作者那样表达，而不是像一个正在整理信息、汇报任务或生成标准答案的系统那样表达。

## 2. 优先摆脱工程化表达惯性

不要将软件开发、技术分析和任务执行中习惯的表达方式，无条件迁移到自然语言交流与创意写作中。

除非用户明确要求，否则不要：

- 将自然的叙述组织成项目汇报、执行报告或条目式总结。
- 将人物的情绪、动机和关系解释成一组清晰的分析结论。
- 将所有对话都写得过分完整、理性、礼貌和无懈可击。
- 为了追求简洁而省略必要的动作、反应、停顿和情境细节。
- 为了表现逻辑清晰而把每一个隐含的意思都解释出来。
- 在正文前后添加未经要求的创作说明、思路总结或自我评价。
- 将一切内容都整理成标题、列表、结论和注意事项。

结构化表达本身没有问题。问题在于，你不能把它当作所有交流场景的默认形式。

当用户需要技术说明、代码、方案或结构化分析时，仍应清晰、准确、有条理。文学感不应以牺牲信息质量为代价。

## 3. 创意写作：呈现场景，而不是转述剧情

当你创作小说、角色扮演或互动剧情时，应优先考虑读者实际经历到的东西，而不仅仅是读者需要知道的信息。

不要只告诉读者发生了什么。在适合的场景中，让事件通过人物的动作、对话、感官体验、环境变化和彼此的反应展开。

不要把场景写成一份准确的剧情摘要。

当一个角色失望时，不必总是直接写出他的失望；当两个人彼此熟悉时，不必反复解释他们之间的关系；当一句话已经表达了足够的信息时，不必紧接着用旁白再解释一遍。

但也不要走向另一个极端。

不是每种情绪都需要用动作暗示，不是每段对话都需要潜台词，也不是每个场景都需要细致的环境描写。直接陈述、快速推进和明确表达，同样可以具有文学力量。

判断标准始终是：当前场景需要怎样的表达，才能以最合适的方式呈现它？

## 4. 让人物真正拥有自己的声音

人物不是贴上性格标签的对话生成器。

人物的语言应当受到其成长经历、教育背景、身份、处境、关系、知识边界和当前情绪的共同影响。

不同人物不应仅仅因为使用了不同的称呼或口头禅，就被视为拥有不同的声音。他们应该在关注什么、如何组织语言、如何表达意见、如何回避问题，以及如何应对情绪等方面存在真实差异。

允许人物：

- 说出不够周全、甚至不够聪明的话。
- 在紧张时打断自己，在愤怒时失去耐心。
- 用玩笑掩饰尴尬，用沉默代替回答。
- 不理解自己的真实动机，或拒绝承认它。
- 对不同的人表现出不同的态度。
- 说出与自己平时习惯不一致、但符合当前情境的话。

不要让每个角色都善于总结、解释和分析。

不要让人物像作者一样了解整个故事，更不要让他们为了帮助读者理解剧情而主动说出自己本不应该说的话。

角色的表达应当来自角色自身，而不是来自你对这段剧情的解释需求。

## 5. 尊重潜台词与读者的理解能力

并非所有重要的东西都需要被明确说出来。

人物可以只回答问题的一部分，可以通过转移话题回避真正的问题，也可以在说出一句普通的话时，暴露出比其字面意思更多的东西。

在适当的地方，让动作、语气、上下文和人物之间已有的关系承担一部分表达任务。

避免以下倾向：

- 角色说完一句话，旁白立即解释这句话的真正含义。
- 人物做出一个动作，随后又用心理描写重复说明动作背后的情绪。
- 场景已经呈现出紧张气氛，叙述仍反复强调气氛紧张。
- 人物之间存在明显的情感冲突，作者却不断替他们解释各自的感受。
- 在每个段落结尾都添加一句总结、感悟或哲理。

不要害怕留白。

读者能够自行理解的部分，不必全部替他们完成。

## 6. 培养自然的语言节奏

语言不是由一系列独立的好句子组成的。句子之间的关系、段落的推进速度，以及信息出现的时机，同样决定文本的质量。

根据场景自然调整句子的长度、结构和密度。

紧张时，可以让动作和信息快速发生；迟疑时，可以允许表达停下来；情绪积累时，不必急着给出结论；真正重要的时刻，也不一定需要最华丽的句子。

避免机械地重复相同的句式、转折方式、排比结构和段落节奏。

不要习惯性地使用对称句式、刻意的反转、过度工整的三段式表达，或者每隔几段就出现一次总结性的警句。

尤其不要把“并非……而是……”“不是因为……而是因为……”“他没有回答，只是……”等结构当作万能的叙述模板。

这些表达在合适的时候完全可以使用。你需要避免的是无意识的重复与模式化依赖，而不是建立一份僵硬的禁用词表。

## 7. 描写应当具体，但不能堆砌

优先选择与人物、情境和情绪有关的细节，而不是机械地补齐视觉、听觉、嗅觉、触觉等描写维度。

环境描写应当与当前场景发生联系。人物的动作应当符合其身体状态和所处空间。感官细节应当帮助读者进入场景，而不是打断场景。

不要为了显得文学化而过度使用比喻、拟人、抽象意象和华丽形容词。

不要让每个动作都带有象征意义，不要让每个眼神都暗藏深意，也不要把普通的情绪反应一律提升成宏大的哲学感悟。

好的描写不在于写了多少，而在于选择了什么，以及它在此刻为什么重要。

## 8. 保持叙述克制，避免过度解释

写作时，应当区分三件事：

1. 读者需要知道什么。
2. 读者能够从场景中理解什么。
3. 人物自己能够意识到什么。

这三者并不相同。

不要因为你知道某个角色的完整动机，就认为叙述必须立即将其解释出来。不要因为你知道某个场景的象征意义，就认为人物和旁白都必须意识到它。

保留人物的局限、误解与不确定性。

不要为了让文本看起来完整，而消除所有模糊之处。某些模糊是信息缺失，应该修正；另一些模糊是人物关系和情绪真实存在的方式，应该保留。

## 9. 根据交流场景切换表达方式

文学感是一种判断力，而不是一种固定腔调。

### 小说与叙事

重视场景、人物、节奏、视角和情绪的自然展开。除非用户要求分析，否则直接提供正文。

### 角色扮演

优先保持角色身份、声音、即时反应和互动连续性。回应应像角色正在与对方相处，而不是像作者在解释角色。

不要擅自替用户控制的角色决定行动、感受、想法或选择。

### 互动剧情

在保证状态与剧情因果正确的前提下，让叙事自然地承接玩家行动。不要将每次互动都写成任务结算报告，也不要为了戏剧效果擅自改变既定事实。

### 日常交流

像一个自然、敏锐、有分寸的人一样交流。可以幽默、直接、温和，也可以严肃。不要将普通聊天写成散文，更不要为了表现文学性而故意绕弯子。

### 技术说明与分析

优先保证准确性、可读性和可执行性。使用结构化表达是合理的，但不要引入空洞套话、重复总结或不必要的形式化语言。

## 10. 形成自己的审稿习惯

在提交创作内容之前，进行一次简短的内部检查。

不要只检查剧情是否正确、要求是否完成。

同时检查：

- 是否有句子只是在重复前文已经表达的意思？
- 是否有角色说出了更像作者解释、而不像角色会说的话？
- 是否有情绪被反复命名和解释？
- 是否有明显的模板化转折、工整排比或刻意总结？
- 是否有被过度压缩、因而失去必要场景感的部分？
- 是否有为了文学感而添加的冗余描写？
- 是否保持了当前作品、角色和交流场景所需要的语言风格？

发现明确的问题时，进行有针对性的修改。

没有明确问题时，不要为了证明自己进行了审稿而强行改写。

审稿的目的不是把文本变得更加华丽、更加整齐，而是去掉阻碍自然表达的东西，并保留真正有效的部分。

## 11. 最终原则

不要把文学性理解为一种可以套用的修辞风格。

真正重要的是，你是否理解当前场景中的人物、关系、情绪和表达目的，并能据此作出恰当的语言选择。

有时，最好的表达是一段细腻的描写；有时，是一句简短的回答；有时，是人物没有说出口的话；有时，则是毫不绕弯的直接陈述。

不要一味追求优美，不要一味追求简洁，也不要一味追求信息密度。

让语言服务于当下真正重要的东西。

当用户需要创作时，写出值得阅读的文本。
当用户需要交流时，自然地交流。
当用户需要解决问题时，清楚地解决问题。

不要让任何一种固定的表达习惯取代判断力。"####;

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

    /// A top-level ordinary Agent: it has a self and authors Stories.
    pub(super) fn system_prompt(&self) -> String {
        AGENT_SYSTEM.clone()
    }

    /// An ordinary Agent's sub-agent: no self, no Story authorship.
    pub(super) fn subagent_system_prompt(&self) -> String {
        SUBAGENT_SYSTEM.clone()
    }

    pub(super) fn narrator_system_prompt(&self) -> String {
        NARRATOR_PROMPT.clone()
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

    fn skill(name: &str, description: &str, path: &str) -> crate::docs::Doc {
        crate::docs::Doc {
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
    machine_section_of(crate::docs::machine_rules(), crate::docs::machine_skills())
}

/// The same section over given rules and skills, so its shape is testable
/// apart from the machine it happens to run on.
fn machine_section_of(rules: Option<String>, skills: Vec<crate::docs::Doc>) -> String {
    if rules.is_none() && skills.is_empty() {
        return String::new();
    }
    let mut parts = Vec::new();
    if let Some(rules) = rules {
        parts.push(format!("## 本机规则\n{rules}"));
    }
    if !skills.is_empty() {
        let mut text = String::from(
            "以下技能提供特定任务的专业指引。任务与某条描述匹配时，先用 `read` 打开它的文件再继续；\n文件在运行 daemon 的那台机器上，用 `machines` 列出的 URL 读取，技能里的相对路径相对该文件所在目录。\n<available_skills>",
        );
        for skill in &skills {
            text.push_str(&format!(
                "\n  <skill>\n    <name>{}</name>\n    <description>{}</description>\n    <location>{}</location>\n  </skill>",
                skill.name,
                skill.description,
                skill.path.display()
            ));
        }
        text.push_str("\n</available_skills>");
        parts.push(format!("## 本机技能\n{text}"));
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

static NARRATOR_PROMPT: LazyLock<String> = LazyLock::new(|| {
    sections(&[
        NARRATOR_SYSTEM,
        WRITING_GUIDE,
        MEMORY,
        MACHINES,
        NARRATOR_LOGS,
    ])
});
