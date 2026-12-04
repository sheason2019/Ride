//! What a compaction asks for and what it carries back: the instructions a
//! summary is written under, and the workspace facts it would otherwise have
//! to infer — the machines this conversation used, which sub-agents it
//! delegated to, and how many tasks it handed out. File facts are the coding
//! bundle's through the extension hook. Pure functions over the entries, so the
//! boundaries are easy to test.

use crate::engine::{Body, Entry};
use crate::ride::std_provider::types::ContentBlock;
use serde_json::Value;

/// The compaction request, in Chinese. The identity and the rest of a system
/// prompt belong to the instructions module. Tool names, parameters, markers
/// and output formats stay exactly as the runtime reads them.
pub(crate) const COMPACTION: &str = r#"停在这里，为下一轮 LLM 写一份高信息密度、结构化的上下文交接文档。只输出交接文档正文；绝不调用任何工具。

目标是让下一轮模型仅凭这份交接文档（加上保留的最近对话）就能准确延续当前工作，不丢要求、不重复踩坑、不靠猜测编造细节。

必须遵守的原则：
1. 跨次压缩不丢锚点：将更早检查点中仍然有效的原始目标、硬性约束、已修改文件与关键技术决定完整合并到对应小节，不要因二次压缩而逐层丢弃早期需求。
2. 保留精确细节而非空泛概括：保留准确的文件路径、函数/类型/符号名、配置项、命令、接口契约、数值参数与关键报错原文。
3. 保留负向知识（Negative Knowledge）：明确记录尝试过但失败的方案、被排除的假设及原因，避免下一轮重走弯路。
4. 严格区分事实来源：区分用户明确要求、模型推断、工具实际返回的结果；提议但未执行的改动不得写成已完成。未解决的矛盾与待确认项必须明确保留。
5. 不要自行生成或复述「## 自动提取的工作区事实（系统确定性记录）」小节，该小节由系统在摘要之后自动附加。

严格使用以下结构输出（无内容的小节可写“无”）：

## 原始目标与不可违背的约束
- **总目标**：[用户最终要达成什么]
- **硬性约束与偏好**：[用户提出的所有规则、风格偏好、禁止项、验收标准]

## 关键技术事实与代码上下文
- [精确文件路径、核心类型/函数/接口、架构约定、环境/机器信息、命令]

## 已完成工作与变更清单
- [x] [已完成事项，注明涉及文件、具体改动点与验证结果]

## 排查记录与已排除路径
- [试过但不可行/已放弃的方案及具体原因；若无则写“无”]

## 当前状态、未决问题与报错
- [当前进行到哪一步、未解决的阻塞、关键报错原文及堆栈要点]

## 下一步具体行动
1. [按顺序列出紧接着应执行的明确步骤]"#;

const MACHINE_URLS_MAX: usize = 5;
const SUB_AGENTS_MAX: usize = 10;

/// The workspace facts a summary would otherwise have to infer: the machines
/// this conversation used, the sub-agents it involved, and the tasks it
/// delegated.
pub(crate) fn extract_facts_appendix(entries: &[Entry]) -> Option<String> {
    let mut machines = Vec::new();
    let mut agents = Vec::new();
    let mut delegations = 0;
    for entry in entries {
        match &entry.body {
            Body::Provider(prompt) => {
                if let Some(machine) = prompt.extra().get("machine").and_then(Value::as_str) {
                    push_recent(&mut machines, machine, MACHINE_URLS_MAX);
                }
                if let Some(source) = prompt.extra().get("source").and_then(Value::as_str)
                    && let Some(name) = source.strip_prefix("agent:")
                {
                    push_recent(&mut agents, name, SUB_AGENTS_MAX);
                }
                for block in &prompt.content {
                    if let ContentBlock::ToolCall(call) = block {
                        collect_call(call, &mut machines, &mut agents, &mut delegations);
                    }
                }
            }
            Body::Compaction(_) | Body::Notice(_) => {}
        }
    }
    if machines.is_empty() && agents.is_empty() {
        return None;
    }
    let mut lines = vec!["## 自动提取的工作区事实（系统确定性记录）".to_string()];
    if !machines.is_empty() {
        lines.push(format!(
            "- **最近使用的 machine URL**：{}",
            quoted(&machines)
        ));
    }
    if !agents.is_empty() {
        lines.push(format!("- **关联子 agent**：{}", quoted(&agents)));
    }
    if delegations > 0 {
        lines.push(format!("本次对话委派了 {delegations} 次子 agent 任务。"));
    }
    Some(lines.join("\n"))
}

/// The facts a summary would otherwise have to infer, appended where they
/// read as part of the hand-off. Both a person's fold and one inside a run
/// write the same appendix.
pub(crate) async fn summary_with_facts(
    agent_id: &str,
    entries: &[Entry],
    mut summary: Vec<ContentBlock>,
) -> Vec<ContentBlock> {
    if let Some(facts) = extract_facts_appendix(entries) {
        append_text(&mut summary, &facts);
    }
    // Optional bundles that own tools contribute their own facts through the
    // extension hook; with none mounted, this is a no-op.
    let contributed =
        crate::onion::compaction_facts(&crate::ride::std_workspace::ext::CompactionFactsRequest {
            agent_id: agent_id.to_string(),
            entries: entries
                .iter()
                .filter_map(crate::doc::engine::render)
                .collect(),
        })
        .await;
    if !contributed.is_empty() {
        append_text(&mut summary, &contributed.join("\n"));
    }
    summary
}

fn append_text(summary: &mut Vec<ContentBlock>, text: &str) {
    match summary.last_mut() {
        Some(ContentBlock::Text(tail)) => {
            tail.push_str("\n\n");
            tail.push_str(text);
        }
        _ => summary.push(ContentBlock::Text(text.to_string())),
    }
}

fn collect_call(
    call: &crate::ride::std_provider::types::ToolCall,
    machines: &mut Vec<String>,
    agents: &mut Vec<String>,
    delegations: &mut usize,
) {
    if let Some(machine) = call.input().get("machine").and_then(Value::as_str) {
        push_recent(machines, machine, MACHINE_URLS_MAX);
    }
    if call.name == "sub_agent" {
        // The tools belong to the workspace now, so the sub-agent a call
        // addresses is one of this conversation's facts.
        if let Some(name) = call.input().get("name").and_then(Value::as_str) {
            push_recent(agents, name, SUB_AGENTS_MAX);
        }
    }
    if call.name == "sub_agent" || call.name == "report" {
        *delegations += 1;
    }
    // File facts come from `ride-std-dispatch` through EXT_COMPACTION_FACTS.
}

/// Deduplicate keeping the newest occurrence, then keep the newest `max`.
fn push_recent(list: &mut Vec<String>, value: &str, max: usize) {
    if value.is_empty() {
        return;
    }
    list.retain(|held| held != value);
    list.push(value.to_string());
    if list.len() > max {
        list.remove(0);
    }
}

fn quoted(values: &[String]) -> String {
    values
        .iter()
        .map(|value| format!("`{value}`"))
        .collect::<Vec<_>>()
        .join("、")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::Extra;
    use crate::ride::std_provider::types::{Prompt, Role, ToolCall};
    use serde_json::json;

    fn message(role: Role, text: &str) -> Entry {
        Entry::new(Body::Provider(Prompt::new(
            role,
            vec![ContentBlock::Text(text.into())],
        )))
    }

    fn with_extra(extra: Extra) -> Entry {
        Entry::new(Body::Provider(Prompt::with_extra(
            Role::User,
            vec![ContentBlock::Text("from someone".into())],
            extra,
        )))
    }

    fn call(name: &str, input: serde_json::Value) -> Entry {
        Entry::new(Body::Provider(Prompt::new(
            Role::Assistant,
            vec![ContentBlock::ToolCall(ToolCall {
                id: format!("call-{name}"),
                name: name.into(),
                input_json: serde_json::to_string(&input).unwrap(),
                display: None,
            })],
        )))
    }

    #[test]
    fn facts_are_extracted_and_deduplicated() {
        let machine = [
            ("machine".to_string(), json!("m1@x:/a")),
            ("source".to_string(), json!("agent:worker")),
        ]
        .into_iter()
        .collect();
        let entries = vec![
            with_extra(machine),
            call("write", json!({ "path": "/tmp/a.rs" })),
            call("read", json!({ "path": "/tmp/a.rs" })),
            call("read", json!({ "file_path": "/tmp/b.rs" })),
            call("edit", json!({ "file_path": "/tmp/c.rs" })),
            call("sub_agent", json!({ "name": "helper", "task": "x" })),
            call("bash", json!({ "machine": "m2@y:/b" })),
        ];
        let facts = extract_facts_appendix(&entries).expect("facts exist");
        for expected in ["m1@x:/a", "m2@y:/b", "helper", "worker"] {
            assert_eq!(
                facts.matches(expected).count(),
                1,
                "{expected} is named once in {facts}"
            );
        }
        assert!(
            facts.contains("本次对话委派了 1 次子 agent 任务。"),
            "the one delegation is counted: {facts}"
        );
        for path in ["/tmp/a.rs", "/tmp/b.rs", "/tmp/c.rs"] {
            assert!(
                !facts.contains(path),
                "{path} is the coding bundle's: {facts}"
            );
        }
    }

    #[test]
    fn no_facts_means_no_appendix() {
        let entries = vec![
            message(Role::User, "hi"),
            call("write", json!({ "path": "/tmp/a.rs" })),
        ];
        assert_eq!(extract_facts_appendix(&entries), None);
    }
}
