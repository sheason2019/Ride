//! `instructions`: the workspace files an ordinary agent reads before a task:
//! `AGENTS.md` and the skill index in the directory its context names.

use futures::stream::BoxStream;
use ride_ai::ContentBlock;
use ride_runtime::docs::skills_at;
use ride_runtime::tools::{ToolEvent, TypedTool};
use schemars::JsonSchema;
use serde::Deserialize;
use std::path::PathBuf;

pub const INSTRUCTIONS_TOOL: &str = "instructions";

#[derive(Debug, Deserialize, JsonSchema)]
pub struct InstructionsInput {}

pub(super) struct Instructions {
    pub(super) cwd: Option<PathBuf>,
}

impl TypedTool for Instructions {
    const NAME: &'static str = INSTRUCTIONS_TOOL;
    const DESCRIPTION: &'static str = "读取当前 context cwd 下的 `AGENTS.md` 和 `.agents/skills`\
        技能索引。技能正文用 `read` 打开返回的 `path`。";
    type Input = InstructionsInput;

    fn execute(&self, _: InstructionsInput) -> BoxStream<'_, ToolEvent> {
        let cwd = self.cwd.clone();
        super::once(async move {
            let cwd = cwd
                .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
            if !tokio::fs::metadata(&cwd)
                .await
                .is_ok_and(|meta| meta.is_dir())
            {
                return Err(format!("directory {} does not exist", cwd.display()).into());
            }
            let agents_md = match tokio::fs::read_to_string(cwd.join("AGENTS.md")).await {
                Ok(text) => Some(text),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
                Err(err) => return Err(format!("AGENTS.md: {err}").into()),
            };
            let scan = cwd.clone();
            let skills = tokio::task::spawn_blocking(move || skills_at(&scan))
                .await
                .map_err(|err| -> Box<dyn std::error::Error + Send + Sync> { err.into() })?;
            let skills: Vec<_> = skills
                .into_iter()
                .map(|skill| {
                    let path = skill
                        .path
                        .strip_prefix(&cwd)
                        .unwrap_or(&skill.path)
                        .display()
                        .to_string();
                    serde_json::json!({
                        "name": skill.name,
                        "description": skill.description,
                        "path": path,
                    })
                })
                .collect();
            let text = serde_json::to_string(&serde_json::json!({
                "cwd": cwd.display().to_string(),
                "agents_md": agents_md,
                "skills": skills,
            }))?;
            Ok(vec![ContentBlock::Text { text }])
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt;

    #[tokio::test]
    async fn instructions_carry_the_agents_file_and_skill_index() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("AGENTS.md"), "Do the thing.\n").unwrap();
        let skill = temp.path().join(".agents/skills/test/SKILL.md");
        std::fs::create_dir_all(skill.parent().unwrap()).unwrap();
        std::fs::write(&skill, "---\ndescription: A test skill\n---\n# Body\n").unwrap();
        let tool = Instructions {
            cwd: Some(temp.path().to_path_buf()),
        };
        let mut events = tool.execute(InstructionsInput {});
        let ToolEvent::Done(Ok(blocks)) = events.next().await.unwrap() else {
            panic!("instructions did not answer");
        };
        let ContentBlock::Text { text } = &blocks[0] else {
            panic!("instructions answers in text");
        };
        let answer: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(answer["agents_md"], "Do the thing.\n");
        assert_eq!(answer["skills"][0]["name"], "test");
        assert_eq!(answer["skills"][0]["description"], "A test skill");
        assert_eq!(answer["skills"][0]["path"], ".agents/skills/test/SKILL.md");
    }
}
