//! Questions a run asks its user, and the answers it gets back.

use ride_ai::ContentBlock;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// One answer as the model reads it, paired with its question.
#[derive(Serialize)]
struct AnswerRow {
    index: usize,
    header: String,
    question: String,
    answers: Vec<String>,
}

/// What the model reads of `answers` to `questions`: the rows answered, or
/// that the user skipped them.
pub(crate) fn answer_content(
    questions: &[AskQuestion],
    answers: Vec<AskAnswer>,
) -> Vec<ContentBlock> {
    let outcome = if answers.is_empty() {
        serde_json::json!({"skipped": true})
    } else {
        let rows: Vec<AnswerRow> = answers
            .into_iter()
            .filter_map(|answer| {
                let question = questions.get(answer.question)?;
                (!answer.values.is_empty()).then(|| AnswerRow {
                    index: answer.question,
                    header: question.header.clone(),
                    question: question.question.clone(),
                    answers: answer.values,
                })
            })
            .collect();
        serde_json::json!({"answers": rows})
    };
    vec![ContentBlock::Text {
        text: outcome.to_string(),
    }]
}

/// 一次调用所问的内容：1 到 4 个问题，每个问题 2 到 4 个选项。
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
pub struct AskUserInput {
    pub questions: Vec<AskQuestion>,
}

/// 一个问题、它的标签，以及用户可选的选项。
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
pub struct AskQuestion {
    /// 完整的问题，以问号结尾。
    pub question: String,
    /// 问题标签，最多 12 个字符。
    pub header: String,
    /// 2 到 4 个具体选项。
    pub options: Vec<AskOption>,
    /// 用户是否可以选择多个选项。
    #[serde(default)]
    pub multi_select: bool,
    /// 界面是否隐藏这个问题的自由文本回答，只留下选项。当问题必须限定在给出的选项内时设置它，
    /// 例如规则极其严格、没有空间接受 Narrator 无法兑现的回答的 Story。
    #[serde(default)]
    pub disable_custom_input: bool,
}

/// 一个选项：它显示的文案，以及它的含义。
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
pub struct AskOption {
    /// 选项的显示文本。
    pub label: String,
    /// 选项的含义，或选中后会发生什么。
    pub description: String,
}

/// A question waiting for the user's answer, as a client shows it.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct UserQuestion {
    pub id: String,
    /// The agent or story whose run waits on it.
    pub agent_id: String,
    pub questions: Vec<AskQuestion>,
}

/// What the user chose for the question at `question`, by its position in
/// [`UserQuestion::questions`]: the chosen labels and any text the user wrote
/// instead.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct AskAnswer {
    pub question: usize,
    pub values: Vec<String>,
}
