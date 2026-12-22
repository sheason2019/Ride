//! Shared L0 tool vocabulary, presentation metadata, response builder, and
//! local streaming output emitter for `ride-std-ext-dispatch`.

use crate::ride::kernel::bus::{self, CongestionControl, Priority, PublishOptions, PublishTarget};
use crate::ride::std_agent::ext::{ToolExecuteResponse, ToolOutputEvent};
use crate::ride::std_provider::types::{
    ContentBlock, I18nLabel, ToolDisplayMeta, ToolDisplayStyle,
};

/// The tools that take a machine URL, by name.
pub const CLAIMED: [&str; 7] = [
    "bash",
    "read",
    "write",
    "edit",
    "grep",
    "glob",
    "instructions",
];

/// The tools' presentation metadata, spelled once.
pub fn display_for(name: &str) -> ToolDisplayMeta {
    use ToolDisplayStyle::{Code, Path, Prose};
    struct Meta<'a> {
        icon: Option<&'a str>,
        label: &'a str,
        label_zh: Option<&'a str>,
        running: Option<&'a str>,
        running_zh: Option<&'a str>,
        style: ToolDisplayStyle,
        tail: bool,
        summary: Option<&'a str>,
        location: Option<&'a str>,
    }
    let zh = |text: &str| {
        Some(vec![I18nLabel {
            lang: "zh".into(),
            text: text.into(),
        }])
    };
    let meta = match name {
        "bash" => Meta {
            icon: Some("terminal"),
            label: "Ran command",
            label_zh: Some("执行了命令"),
            running: Some("Running command"),
            running_zh: Some("正在执行命令"),
            style: Code,
            tail: true,
            summary: Some("command"),
            location: None,
        },
        "read" => Meta {
            icon: Some("file-text"),
            label: "Read",
            label_zh: Some("读取了"),
            running: Some("Reading"),
            running_zh: Some("正在读取"),
            style: Path,
            tail: false,
            summary: Some("path"),
            location: Some("path"),
        },
        "write" => Meta {
            icon: Some("save"),
            label: "Wrote",
            label_zh: Some("写入了"),
            running: Some("Writing"),
            running_zh: Some("正在写入"),
            style: Path,
            tail: false,
            summary: Some("path"),
            location: Some("path"),
        },
        "edit" => Meta {
            icon: Some("file-edit"),
            label: "Edited",
            label_zh: Some("编辑了"),
            running: Some("Editing"),
            running_zh: Some("正在编辑"),
            style: Path,
            tail: false,
            summary: Some("path"),
            location: Some("path"),
        },
        "grep" | "glob" => Meta {
            icon: Some("search"),
            label: "Searched",
            label_zh: Some("搜索了"),
            running: Some("Searching"),
            running_zh: Some("正在搜索"),
            style: Code,
            tail: false,
            summary: Some("pattern"),
            location: Some("path"),
        },
        "instructions" => Meta {
            icon: Some("file-text"),
            label: "Instructions",
            label_zh: Some("指令规则"),
            running: Some("Reading instructions"),
            running_zh: Some("正在读取指令规则"),
            style: Prose,
            tail: false,
            summary: None,
            location: Some("machine"),
        },
        _ => Meta {
            icon: None,
            label: name,
            label_zh: None,
            running: None,
            running_zh: None,
            style: Code,
            tail: false,
            summary: None,
            location: None,
        },
    };
    ToolDisplayMeta {
        icon: meta.icon.map(str::to_string),
        label: Some(meta.label.into()),
        label_i18n: meta.label_zh.and_then(zh),
        running_label: meta.running.map(str::to_string),
        running_label_i18n: meta.running_zh.and_then(zh),
        style: meta.style,
        tail_preview: meta.tail,
        summary_key: meta.summary.map(str::to_string),
        location_key: meta.location.map(str::to_string),
    }
}

/// A call as it ended: `answer` as the content.
pub fn answered(answer: Result<Vec<ContentBlock>, String>) -> ToolExecuteResponse {
    let (content, is_error) = match answer {
        Ok(blocks) => (blocks, false),
        Err(reason) => (vec![ContentBlock::Text(reason)], true),
    };
    ToolExecuteResponse {
        content_json: serde_json::to_string(&content).unwrap_or_else(|_| "[]".into()),
        is_error,
    }
}

/// Emits one streamed `ToolOutputEvent` onto a local `tool-output` sink.
pub async fn emit_tool_output(sink: &str, event: &ToolOutputEvent) {
    let Ok(bytes) = serde_json::to_vec(event) else {
        return;
    };
    let _ = bus::publish(
        sink.to_string(),
        bytes,
        PublishOptions {
            target: PublishTarget::Local,
            ordering_key: Some(event.agent_id.clone()),
            congestion: CongestionControl::Block,
            priority: Priority::InteractiveHigh,
            express: true,
        },
    )
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_response_that_failed_before_a_tool_ran_is_an_error_answer() {
        let failed = answered(Err("no such machine".to_string()));
        assert!(failed.is_error);
        let content: Vec<ContentBlock> = serde_json::from_str(&failed.content_json).unwrap();
        assert_eq!(content, vec![ContentBlock::Text("no such machine".into())]);
    }

    #[test]
    fn a_tool_is_shown_by_its_own_label_and_its_own_path() {
        let bash = display_for("bash");
        assert_eq!(bash.icon.as_deref(), Some("terminal"));
        assert_eq!(bash.label.as_deref(), Some("Ran command"));
        assert_eq!(bash.summary_key.as_deref(), Some("command"));
        assert!(bash.tail_preview, "a long output is read from its end");
        let read = display_for("read");
        assert_eq!(read.icon.as_deref(), Some("file-text"));
        assert_eq!(read.label.as_deref(), Some("Read"));
        assert_eq!(read.location_key.as_deref(), Some("path"));
        assert!(!read.tail_preview);
        let grep = display_for("grep");
        assert_eq!(grep.icon.as_deref(), Some("search"));
        assert_eq!(grep.label.as_deref(), Some("Searched"));
        assert_eq!(grep.summary_key.as_deref(), Some("pattern"));
        assert_eq!(grep.location_key.as_deref(), Some("path"));
        let instructions = display_for("instructions");
        assert_eq!(instructions.icon.as_deref(), Some("file-text"));
        assert_eq!(instructions.label.as_deref(), Some("Instructions"));
        assert_eq!(instructions.style, ToolDisplayStyle::Prose);
        assert_eq!(instructions.location_key.as_deref(), Some("machine"));
    }

    #[test]
    fn a_tool_that_is_not_ours_is_shown_by_its_name() {
        let other = display_for("machines");
        assert_eq!(other.label.as_deref(), Some("machines"));
        assert!(other.summary_key.is_none());
    }
}
