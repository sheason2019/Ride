//! `ask_user`: a question to the user, answered through the client.

use crate::ask::AskUserInput;
use crate::tools::{Context, ToolEvent, TypedTool, once};
use futures::stream::BoxStream;
use std::sync::Arc;

const MAX_QUESTIONS: usize = 4;
const MAX_OPTIONS: usize = 4;
const MIN_OPTIONS: usize = 2;
const MAX_HEADER: usize = 12;

pub(in crate::tools) struct AskUser(pub Arc<Context>);

impl TypedTool for AskUser {
    const NAME: &'static str = "ask_user";
    const DESCRIPTION: &'static str = "请用户在具体选项之间做选择，并等待用户的回答。凡是属于用户的\
        决定、偏好或缺失信息，以及你的指令要求在一轮结束时提出的问题，都用它；指令要求提问时，即使\
        选择看起来再寻常、再小，也要问。选项应当是当前交流中用户接下来会说的话或会做的小动作，而不是\
        下一场戏或第二天的计划。一次问 1-4 个问题，每个问题 2-4 个选项；除非某个问题把 \
        `disable_custom_input` 设为隐藏，界面总会提供 \"Other\" 自由文本回答。当问题必须限定在选项内\
        时——例如规则极其严格、没有空间接受旁白无法兑现的自由回答的 Story——就设这个字段。绝不要替\
        用户回答。";
    type Input = AskUserInput;

    fn execute(&self, input: AskUserInput) -> BoxStream<'_, ToolEvent> {
        once(async move {
            check(&input)?;
            let runtime = self.0.runtime().await?;
            let questions = input.questions.clone();
            let answers = runtime.ask_user(questions.clone()).await?;
            Ok(crate::ask::answer_content(&questions, answers))
        })
    }
}

/// What the model may ask: one to four questions, each with a short header
/// and two to four distinct options.
fn check(input: &AskUserInput) -> Result<(), String> {
    if input.questions.is_empty() || input.questions.len() > MAX_QUESTIONS {
        return Err(format!(
            "ask_user needs between 1 and {MAX_QUESTIONS} questions"
        ));
    }
    for (at, question) in input.questions.iter().enumerate() {
        let n = at + 1;
        if question.question.trim().is_empty() {
            return Err(format!("question {n} is empty"));
        }
        let header = question.header.trim();
        if header.is_empty() || header.chars().count() > MAX_HEADER {
            return Err(format!(
                "question {n}: header must be 1-{MAX_HEADER} characters"
            ));
        }
        if question.options.len() < MIN_OPTIONS || question.options.len() > MAX_OPTIONS {
            return Err(format!(
                "question {n}: needs between {MIN_OPTIONS} and {MAX_OPTIONS} options"
            ));
        }
        let mut labels = std::collections::HashSet::new();
        for option in &question.options {
            let label = option.label.trim();
            if label.is_empty() {
                return Err(format!("question {n}: an option has no label"));
            }
            if !labels.insert(label) {
                return Err(format!("question {n}: duplicate option `{label}`"));
            }
        }
    }
    Ok(())
}
