//! The head being written: what a run streams into the document while it
//! answers, one increment at a time, until the record settles whole.

use super::*;
use crate::error::RideError;
use crate::wit::ride::std_protocol::types::{ContentBlock, PromptDelta};
use chrono::{DateTime, Utc};

impl Conversation {
    pub fn draft_output(&self, tool_use_id: &str, more: &str) -> Result<bool, RideError> {
        if more.is_empty() {
            return Ok(false);
        }
        {
            let held = self.open.lock().unwrap_or_else(|err| err.into_inner());
            match held.as_ref().and_then(|open| open.call.as_deref()) {
                Some(call) if call == tool_use_id => {}
                _ => return Ok(false),
            }
        }
        self.stream("text", more, None)?;
        self.doc.commit();
        Ok(true)
    }

    pub fn mark_writing(&self) -> Result<(), RideError> {
        self.doc
            .get_map(WRITING)
            .insert("writing", true)
            .map_err(corrupt)
    }

    pub fn draft_apply(&self, delta: &PromptDelta) -> Result<bool, RideError> {
        if self.open_map().is_none() {
            return Ok(false);
        }
        match delta {
            PromptDelta::Text(more) => self.stream("text", more, None)?,
            PromptDelta::Thinking(more) => {
                self.stream("thinking", &more.text, more.signature.as_deref())?
            }
            PromptDelta::ToolCallStop(call) => {
                // The block the tokens went into ends here, and the call joins
                // the content whole.
                self.close_block()?;
                let Some(map) = self.open_map() else {
                    return Ok(false);
                };
                self.push_block(&map, &ContentBlock::ToolCall(call.clone()))?;
            }
            PromptDelta::ToolCallStart(_)
            | PromptDelta::ToolCallArgument(_)
            | PromptDelta::Usage(_)
            | PromptDelta::Finish(_) => return Ok(false),
        }
        self.doc.commit();
        Ok(true)
    }

    pub fn stream(&self, kind: &str, more: &str, signature: Option<&str>) -> Result<(), RideError> {
        let mut held = self.open.lock().unwrap_or_else(|err| err.into_inner());
        let Some(open) = held.as_mut() else {
            return Ok(());
        };
        append_text(open, kind, more, signature)
    }

    pub fn close_block(&self) -> Result<(), RideError> {
        let mut held = self.open.lock().unwrap_or_else(|err| err.into_inner());
        if let Some(open) = held.as_mut() {
            open.block = None;
            open.kind.clear();
        }
        Ok(())
    }

    pub fn draft_thinking(
        &self,
        started_at: Option<DateTime<Utc>>,
        ended_at: Option<DateTime<Utc>>,
    ) -> Result<bool, RideError> {
        let Some(map) = self.open_map() else {
            return Ok(false);
        };
        let mut written = false;
        for (key, at) in [
            ("thinking_started_at", started_at),
            ("thinking_ended_at", ended_at),
        ] {
            let Some(at) = at else {
                continue;
            };
            // The field belongs to the record itself: a moment is one value,
            // and a reader takes it without walking anything.
            let held = string_at(&map, key);
            let now = at.to_rfc3339();
            if held.as_deref() == Some(now.as_str()) {
                continue;
            }
            map.insert(key, now.as_str()).map_err(corrupt)?;
            written = true;
        }
        if !written {
            return Ok(false);
        }
        self.doc.commit();
        Ok(true)
    }

    pub fn draft_end(&self) -> Result<bool, RideError> {
        if self.open_map().is_none() {
            return Ok(false);
        }
        self.close_block()?;
        self.stop_draft()?;
        Ok(true)
    }

    pub fn stop_draft(&self) -> Result<(), RideError> {
        self.doc.get_map(WRITING).clear().map_err(corrupt)?;
        self.doc.commit();
        Ok(())
    }
}
