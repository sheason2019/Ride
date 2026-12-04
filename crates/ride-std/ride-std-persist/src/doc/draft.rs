//! The streaming draft: the block a run appends a token at a time to, and the
//! moments a round's thought began and ended.

use super::*;
use crate::ride::std_provider::types::{ContentBlock, PromptDelta};
use chrono::{DateTime, Utc};

impl Conversation {
    pub fn draft_output(&self, tool_use_id: &str, more: &str) -> Result<bool, String> {
        if more.is_empty() {
            return Ok(false);
        }
        // The stream that wrote this call may be gone — a replacement instance
        // holds no handle, or another call's handle stood in its place — so the
        // block is found from the document before a token is appended to it.
        if self
            .open
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .as_ref()
            .and_then(|open| open.call.as_deref())
            != Some(tool_use_id)
        {
            self.bind_output(tool_use_id)?;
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

    /// Binds the tool result named `tool_use_id` is writing into: the document's
    /// own `writing` record when it is the one, otherwise the newest `Writing`
    /// tool result in the history that names the call. A `ToolResult` with
    /// concurrent calls in flight has more than one such record, and the call
    /// id is what tells them apart.
    fn bind_output(&self, tool_use_id: &str) -> Result<(), String> {
        self.set_open(None);
        self.rebind_open()?;
        if self
            .open
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .as_ref()
            .and_then(|open| open.call.as_deref())
            == Some(tool_use_id)
        {
            return Ok(());
        }
        let prompts = self.doc.get_list(PROMPTS);
        for at in (0..prompts.len()).rev() {
            let Some(loro::ValueOrContainer::Container(loro::Container::Map(entry))) =
                prompts.get(at)
            else {
                continue;
            };
            // A settled record is read, never appended to: a result the run
            // already ended must not grow output from a call that outlived it.
            if state_at(&entry) != State::Writing {
                continue;
            }
            if tool_use_id_of(&entry).as_deref() != Some(tool_use_id) {
                continue;
            }
            return self.bind_from(entry);
        }
        Ok(())
    }

    pub fn mark_writing(&self) -> Result<(), String> {
        self.doc
            .get_map(WRITING)
            .insert("writing", true)
            .map_err(corrupt)
    }

    pub fn draft_apply(&self, delta: &PromptDelta) -> Result<bool, String> {
        if self.open_map().is_none() {
            // A replacement instance may hold no handle while the document
            // still says a record is being written: take the handle back.
            self.rebind_open()?;
            if self.open_map().is_none() {
                return Ok(false);
            }
        }
        match delta {
            PromptDelta::Text(more) => self.stream("text", more, None)?,
            PromptDelta::Thinking(more) => {
                self.stream("thinking", &more.text, more.signature.as_deref())?
            }
            PromptDelta::ToolCallStop(call) => {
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

    fn stream(&self, kind: &str, more: &str, signature: Option<&str>) -> Result<(), String> {
        let mut held = self.open.lock().unwrap_or_else(|err| err.into_inner());
        let Some(open) = held.as_mut() else {
            return Ok(());
        };
        write::append_text(open, kind, more, signature)
    }

    pub fn close_block(&self) -> Result<(), String> {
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
    ) -> Result<bool, String> {
        let Some(map) = self.open_map().or_else(|| {
            self.rebind_open().ok()?;
            self.open_map()
        }) else {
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

    pub fn draft_end(&self) -> Result<bool, String> {
        if self.open_map().is_none() {
            return Ok(false);
        }
        self.close_block()?;
        self.stop_draft()?;
        Ok(true)
    }

    pub fn stop_draft(&self) -> Result<(), String> {
        self.doc.get_map(WRITING).clear().map_err(corrupt)?;
        self.doc.commit();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ride::std_provider::types::{
        Prompt as CorePrompt, Role, Thinking as CoreThinking, ToolCall, ToolResult, ToolResultBlock,
    };
    use crate::types::{Prompt as StoredPrompt, Record, State};
    use chrono::Utc;
    use loro::{Container, LoroDoc, LoroMap};

    /// The blocks one record holds, as `(type, text)` pairs.
    fn blocks_of_record(conversation: &Conversation, at: usize) -> Vec<(String, String)> {
        let entry = conversation.record_map_at(at).expect("a record");
        let list = list_at(&entry, BLOCKS).expect("blocks");
        (0..list.len())
            .filter_map(|place| match list.get(place)? {
                loro::ValueOrContainer::Container(Container::Map(block)) => Some((
                    string_at(&block, "type").unwrap_or_default(),
                    block_text(&block),
                )),
                _ => None,
            })
            .collect()
    }

    /// The text inside the tool result's first block, where its output streams.
    fn output_blocks(conversation: &Conversation, at: usize) -> Vec<(String, String)> {
        let entry = conversation.record_map_at(at).expect("a record");
        let outer = list_at(&entry, BLOCKS).expect("blocks");
        let Some(loro::ValueOrContainer::Container(Container::Map(inner))) = outer.get(0) else {
            return Vec::new();
        };
        let inner = list_at(&inner, BLOCKS).expect("inner blocks");
        (0..inner.len())
            .filter_map(|place| match inner.get(place)? {
                loro::ValueOrContainer::Container(Container::Map(block)) => Some((
                    string_at(&block, "type").unwrap_or_default(),
                    block_text(&block),
                )),
                _ => None,
            })
            .collect()
    }

    fn record(prompt: StoredPrompt, state: State) -> Record {
        Record {
            id: uuid::Uuid::now_v7(),
            parent_id: None,
            created_at: Utc::now(),
            prompt,
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            state,
            thinking_started_at: None,
            thinking_ended_at: None,
        }
    }

    fn writing_assistant(content: Vec<ContentBlock>) -> Record {
        record(
            StoredPrompt::Provider(CorePrompt::new(Role::Assistant, content)),
            State::Writing,
        )
    }

    /// What a replacement instance holds: the document as the disk carries it,
    /// with no stream handle for whatever was being written.
    fn reopened(conversation: &Conversation) -> Conversation {
        let bytes = conversation.snapshot().expect("a snapshot");
        Conversation::open_snapshot(&bytes).expect("a conversation")
    }

    #[test]
    fn a_rebound_stream_appends_to_the_last_text_block() {
        let conversation = Conversation::from_doc(LoroDoc::new());
        conversation
            .append(&writing_assistant(vec![ContentBlock::Text("one".into())]))
            .expect("append");
        conversation
            .draft_apply(&PromptDelta::Text(" two".into()))
            .expect("apply");
        assert_eq!(
            blocks_of_record(&conversation, 0),
            vec![
                ("text".to_string(), "one".to_string()),
                ("text".to_string(), " two".to_string()),
            ]
        );

        // A replacement instance: no handle, the document still mid-stream.
        let resumed = reopened(&conversation);
        resumed
            .draft_apply(&PromptDelta::Text(" three".into()))
            .expect("apply");

        assert_eq!(
            blocks_of_record(&resumed, 0),
            vec![
                ("text".to_string(), "one".to_string()),
                ("text".to_string(), " two three".to_string()),
            ],
            "the resumed stream appends instead of opening a block of its own"
        );
    }

    #[test]
    fn a_rebound_stream_appends_to_the_last_thought_block() {
        let conversation = Conversation::from_doc(LoroDoc::new());
        conversation
            .append(&writing_assistant(vec![ContentBlock::Thinking(
                CoreThinking {
                    text: "why".into(),
                    signature: None,
                },
            )]))
            .expect("append");
        conversation
            .draft_apply(&PromptDelta::Thinking(CoreThinking {
                text: " not".into(),
                signature: None,
            }))
            .expect("apply");

        let resumed = reopened(&conversation);
        resumed
            .draft_apply(&PromptDelta::Thinking(CoreThinking {
                text: " again".into(),
                signature: None,
            }))
            .expect("apply");

        assert_eq!(
            blocks_of_record(&resumed, 0),
            vec![
                ("thinking".to_string(), "why".to_string()),
                ("thinking".to_string(), " not again".to_string()),
            ],
            "a thought resumes in the block it was in"
        );
    }

    /// A tool result a run has just started writing, with what the call has
    /// answered so far.
    fn writing_tool_result(tool_use_id: &str, content: Vec<ToolResultBlock>) -> Record {
        record(
            StoredPrompt::Provider(CorePrompt::new(
                Role::ToolResult,
                vec![ContentBlock::ToolResult(ToolResult {
                    tool_use_id: tool_use_id.into(),
                    name: "shell".into(),
                    content,
                    is_error: false,
                    started_at: None,
                    ended_at: None,
                })],
            )),
            State::Writing,
        )
    }

    #[test]
    fn a_rebound_output_appends_to_the_last_block_of_the_result() {
        let conversation = Conversation::from_doc(LoroDoc::new());
        conversation
            .append(&writing_tool_result("call-1", vec![]))
            .expect("append");
        conversation.draft_output("call-1", " one").expect("output");

        // A replacement instance holds no handle for the call being written.
        let resumed = reopened(&conversation);
        assert!(
            resumed.draft_output("call-1", " two").expect("output"),
            "the call is still being written"
        );

        assert_eq!(
            output_blocks(&resumed, 0),
            vec![("text".to_string(), " one two".to_string())],
            "the output resumes in the block it was in, never a second one"
        );
    }

    #[test]
    fn an_output_finds_its_call_when_another_call_holds_the_handle() {
        let conversation = Conversation::from_doc(LoroDoc::new());
        conversation
            .append(&writing_tool_result("call-1", vec![]))
            .expect("append");
        conversation.draft_output("call-1", " one").expect("output");
        // A second call lands and takes the document's writing record with it.
        conversation
            .append(&writing_tool_result("call-2", vec![]))
            .expect("append");
        conversation
            .draft_output("call-2", " second")
            .expect("output");

        assert!(
            conversation
                .draft_output("call-1", " more")
                .expect("output")
        );

        assert_eq!(
            output_blocks(&conversation, 0),
            vec![("text".to_string(), " one more".to_string())],
            "the older call keeps its own block, found by its id"
        );
        assert_eq!(
            output_blocks(&conversation, 1),
            vec![("text".to_string(), " second".to_string())],
            "and the newer call is not written into"
        );
    }

    #[test]
    fn a_resumed_output_goes_on_in_text_the_result_already_holds() {
        let conversation = Conversation::from_doc(LoroDoc::new());
        conversation
            .append(&writing_tool_result(
                "call-1",
                vec![ToolResultBlock::Text("partial".into())],
            ))
            .expect("append");

        // A fresh append opens a stream block after existing result text, and
        // a replacement instance goes on writing into that opened block.
        let resumed = reopened(&conversation);
        assert!(resumed.draft_output("call-1", " output").expect("output"));
        assert_eq!(
            output_blocks(&resumed, 0),
            vec![
                ("text".to_string(), "partial".to_string()),
                ("text".to_string(), " output".to_string()),
            ],
            "resumed output appends into the opened stream block without mutating result text"
        );
    }

    /// Guards the helpers the tests above read through: a text container, not a
    /// plain value, is what a stream can append to.
    #[test]
    fn a_written_block_holds_a_text_container() {
        let conversation = Conversation::from_doc(LoroDoc::new());
        conversation
            .append(&writing_assistant(vec![ContentBlock::Text("held".into())]))
            .expect("append");
        let entry: LoroMap = conversation.record_map_at(0).expect("a record");
        let list = list_at(&entry, BLOCKS).expect("blocks");
        let loro::ValueOrContainer::Container(Container::Map(block)) =
            list.get(0).expect("a block")
        else {
            panic!("a block is a map");
        };
        assert!(matches!(
            block.get(TEXT),
            Some(loro::ValueOrContainer::Container(Container::Text(_)))
        ));
    }

    #[test]
    fn a_call_block_is_not_a_stream_to_resume() {
        let conversation = Conversation::from_doc(LoroDoc::new());
        conversation
            .append(&writing_assistant(vec![
                ContentBlock::Text("said".into()),
                ContentBlock::ToolCall(ToolCall::with_input(
                    "call-1".into(),
                    "shell".into(),
                    &serde_json::json!({}),
                    None,
                )),
            ]))
            .expect("append");
        let resumed = reopened(&conversation);
        resumed.rebind_open().expect("rebind");
        // The last block is a call, not text: the handle names the record with
        // no block, and the next text opens one of its own rather than writing
        // into the call.
        resumed
            .draft_apply(&PromptDelta::Text(" after".into()))
            .expect("apply");
        assert_eq!(
            blocks_of_record(&resumed, 0),
            vec![
                ("text".to_string(), "said".to_string()),
                ("tool_call".to_string(), String::new()),
                ("text".to_string(), " after".to_string()),
            ]
        );
    }
}
