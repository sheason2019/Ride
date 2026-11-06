//! Questions a run asks its user, and the answers it gets back.

use ride_ai::ContentBlock;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// One answer as the model reads it, paired with its question.
#[derive(Serialize)]
struct AnswerRow {
    pub index: usize,
    pub header: String,
    pub question: String,
    pub answers: Vec<String>,
}

/// What the model reads of `answers` to `questions`: the rows answered, or
/// that the user skipped them. The questions are the record's — what the
/// client sends is which it chose, never what was asked.
pub fn answer_content(questions: &[AskQuestion], answers: Vec<AskAnswer>) -> Vec<ContentBlock> {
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

/// The answers [`answer_content`] wrote, read back: the other half of the one
/// encoding, since a client that answers writes the record the model reads.
///
/// A client writes what it chose — `choices`, without the questions — and the
/// record that made the call holds what was asked. Both shapes are read here,
/// since a record written whole is one and an answer on its way is the other.
pub fn answers_of(result: &ride_ai::ToolResult) -> Vec<AskAnswer> {
    let mut answers = Vec::new();
    for block in &result.content {
        let ContentBlock::Text { text } = block else {
            continue;
        };
        let Ok(outcome) = serde_json::from_str::<serde_json::Value>(text) else {
            continue;
        };
        let rows = outcome
            .get("choices")
            .or_else(|| outcome.get("answers"))
            .and_then(|rows| rows.as_array());
        let Some(rows) = rows else {
            continue;
        };
        for row in rows {
            let (Some(index), Some(values)) = (
                row.get("index").and_then(serde_json::Value::as_u64),
                row.get("answers").and_then(|values| values.as_array()),
            ) else {
                continue;
            };
            answers.push(AskAnswer {
                question: usize::try_from(index).unwrap_or_default(),
                values: values
                    .iter()
                    .filter_map(|value| value.as_str().map(str::to_string))
                    .collect(),
            });
        }
    }
    answers
}

/// Which of the questions the user chose, written without the questions: a
/// client that answers holds what it picked, not what was asked — the record
/// that made the call holds that, and it is the one place it is written.
pub fn choices_content(answers: Vec<AskAnswer>) -> Vec<ContentBlock> {
    let choices: Vec<serde_json::Value> = answers
        .into_iter()
        .map(|answer| {
            serde_json::json!({
                "index": answer.question,
                "answers": answer.values,
            })
        })
        .collect();
    vec![ContentBlock::Text {
        text: serde_json::json!({"choices": choices}).to_string(),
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
