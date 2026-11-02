//! Rolling a Narrator save back to a decision: which turns asked, what was chosen,
//! and what a rollback takes back with it.

use super::{AgentRuntime, PendingQuestion, Prompt, Waiting, prompt};
use crate::ask::{AskUserInput, UserQuestion};
use crate::error::RideError;
use crate::store::model::prompts;
use chrono::{DateTime, Utc};
use ride_ai::{ContentBlock, Role, ToolCall, ToolResult};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use uuid::Uuid;

/// A decision the Narrator save can be rolled back to: the turn that asked, and
/// the answers the player gave.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NarratorDecision {
    /// The turn to roll back to: its narration stays, its question waits
    /// again.
    pub record: Uuid,
    pub at: DateTime<Utc>,
    pub questions: Vec<NarratorDecisionQuestion>,
}

/// One question of a decision, and the answer it got.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NarratorDecisionQuestion {
    pub header: String,
    pub question: String,
    pub answers: Vec<String>,
}

#[derive(Deserialize)]
struct AnswerRow {
    header: String,
    question: String,
    answers: Vec<String>,
}

#[derive(Deserialize)]
struct AnswerRows {
    answers: Vec<AnswerRow>,
}

impl AgentRuntime {
    /// The Narrator save.s decisions, newest first: every `ask_user` call on the
    /// current chain that got an answer.
    pub async fn decisions(&self) -> Result<Vec<NarratorDecision>, RideError> {
        Ok(decisions_of(&self.history.context().await?))
    }

    /// Rolls the Narrator save back to the decision `record` holds: a run in flight
    /// is stopped, the conversation ends at that turn, every log and cast change
    /// from a branch the turn cannot reach is deleted, and the question waits
    /// again for a new answer.
    pub async fn rewind_to(
        &self,
        record: Uuid,
    ) -> Result<Vec<crate::store::model::prompts::Model>, RideError> {
        self.interrupt().await;
        let chain = self.history.context().await?;
        let at = (chain.iter().position(|row| row.id == record)).ok_or_else(|| {
            RideError::UnknownRecord {
                agent_id: self.id.clone(),
                id: record,
            }
        })?;
        let Prompt::Provider(turn) = &chain[at].prompt else {
            return Err(RideError::Usage {
                usage: "the record is not a turn".into(),
            });
        };
        let Some(call) = ask_call(turn) else {
            return Err(RideError::Usage {
                usage: "the record asks nothing".into(),
            });
        };
        let input: AskUserInput = serde_json::from_value(call.input.clone())
            .map_err(|err| RideError::Corrupt(format!("ask_user input: {err}")))?;
        let call_id = call.id.clone();
        let retained = retained(&call_id, chain.get(at + 1));
        let undone = self.history.undone(Some(record)).await?;

        // The question is registered before the conversation ends, so the
        // snapshot that follows the move carries it.
        let question = UserQuestion {
            id: Uuid::new_v4().to_string(),
            agent_id: self.id.clone(),
            questions: input.questions,
        };
        self.pending
            .lock()
            .expect("questions lock poisoned")
            .push(PendingQuestion {
                question: question.clone(),
                waiting: Waiting::Recovered {
                    tool_use_id: call_id.clone(),
                    retained,
                },
            });
        let context = self.history.context_at(Some(record)).await?;
        if let Err(err) = self
            .agent
            .reset_waiting(prompt::entries(&context), &call_id)
            .await
        {
            self.pending
                .lock()
                .expect("questions lock poisoned")
                .retain(|pending| pending.question.id != question.id);
            return Err(err.into());
        }

        // The conversation ends at the turn, and the document carries the
        // log, the cast and the self back with it.
        let _ = self
            .events
            .send(super::AgentRuntimeEvent::Question(question));
        let _ = self.changes.send(self.id.clone());
        Ok(undone)
    }

    /// Clears the play session back to before its first turn: the Narrator's
    /// conversation ends at nothing, and every log or cast change is dropped;
    /// the script stays fixed.
    pub async fn rewind_to_start(
        &self,
    ) -> Result<Vec<crate::store::model::prompts::Model>, RideError> {
        let undone = self.rewind(None).await?;
        let _ = self.changes.send(self.id.clone());
        Ok(undone)
    }
}

/// The decisions `chain` holds, newest first: every answered `ask_user` call
/// on the way to its end.
pub fn decisions_of(chain: &[prompts::Model]) -> Vec<NarratorDecision> {
    let mut results: HashMap<&str, &ToolResult> = HashMap::new();
    for record in chain {
        let Prompt::Provider(prompt) = &record.prompt else {
            continue;
        };
        if prompt.role != Role::ToolResult {
            continue;
        }
        for block in &prompt.content {
            if let ContentBlock::ToolResult(result) = block {
                results.insert(result.tool_use_id.as_str(), result);
            }
        }
    }
    let mut decisions = Vec::new();
    for record in chain {
        let Prompt::Provider(prompt) = &record.prompt else {
            continue;
        };
        if prompt.role != Role::Assistant {
            continue;
        }
        let Some(call) = ask_call(prompt) else {
            continue;
        };
        let Some(result) = results.get(call.id.as_str()) else {
            continue;
        };
        if result.is_error {
            continue;
        }
        let questions = answered(result);
        if questions.is_empty() {
            continue;
        }
        decisions.push(NarratorDecision {
            record: record.id,
            at: record.created_at,
            questions,
        });
    }
    decisions.reverse();
    decisions
}

/// The last `ask_user` call of an assistant prompt: the question the turn
/// ended on.
fn ask_call(prompt: &ride_ai::Prompt) -> Option<&ToolCall> {
    (prompt.content.iter().rev()).find_map(|block| match block {
        ContentBlock::ToolCall(call) if call.name == "ask_user" => Some(call),
        _ => None,
    })
}

/// The results the turn's other calls got, kept so a re-answer only replaces
/// the question's.
fn retained(call: &str, next: Option<&prompts::Model>) -> Vec<ToolResult> {
    let Some(prompts::Model {
        prompt: Prompt::Provider(prompt),
        ..
    }) = next
    else {
        return Vec::new();
    };
    if prompt.role != Role::ToolResult {
        return Vec::new();
    }
    (prompt.content.iter())
        .filter_map(|block| match block {
            ContentBlock::ToolResult(result) if result.tool_use_id != call => Some(result.clone()),
            _ => None,
        })
        .collect()
}

/// The rows an `ask_user` result records, as the client shows them; nothing
/// for a skipped or unreadable answer.
fn answered(result: &ToolResult) -> Vec<NarratorDecisionQuestion> {
    let text = (result.content.iter()).find_map(|block| match block {
        ContentBlock::Text { text } => Some(text.as_str()),
        _ => None,
    });
    let Some(rows) = text.and_then(|text| serde_json::from_str::<AnswerRows>(text).ok()) else {
        return Vec::new();
    };
    rows.answers
        .into_iter()
        .map(|row| NarratorDecisionQuestion {
            header: row.header,
            question: row.question,
            answers: row.answers,
        })
        .collect()
}
