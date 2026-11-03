//! `instructions`: the workspace files an agent reads before a task. It is
//! read from a directory — the anchor's — and from the directories above it,
//! so the rules of a repository reach an agent working in one of its crates.
//! The nearest file wins a conflict; the machine's own file, outside any
//! repository, comes first and is overruled by everything under it.

use futures::stream::BoxStream;
use ride_ai::ContentBlock;
use ride_runtime::docs::skills_at;
use ride_runtime::tools::{ToolEvent, TypedTool};
use schemars::JsonSchema;
use serde::Deserialize;
use std::path::{Path, PathBuf};

pub const INSTRUCTIONS_TOOL: &str = "instructions";

/// The file names read in each directory, in the order they are read there.
/// `AGENTS.md` is the open standard; the other two are what an existing
/// repository may already carry, and are read when `AGENTS.md` is absent.
const AGENT_FILES: [&str; 3] = ["AGENTS.md", "CLAUDE.md", "GEMINI.md"];

#[derive(Debug, Deserialize, JsonSchema)]
pub struct InstructionsInput {}

pub(super) struct Instructions {
    /// The directory the call runs in: the anchor's, settled by the dispatch
    /// before the call arrives.
    pub(super) cwd: Option<PathBuf>,
}

impl TypedTool for Instructions {
    const NAME: &'static str = INSTRUCTIONS_TOOL;
    const DESCRIPTION: &'static str = "读取锚点目录及其上级目录里的 `AGENTS.md`（还认 `CLAUDE.md`、\
        `GEMINI.md`），再加上 `.agents/skills` 技能索引。上级目录里的是这套规则的来路：越近的文件越\
        说了算，机器级 `~/.agents/AGENTS.md` 在最前，随时被下面的覆盖。技能正文用 `read` 打开返回的 \
        `path`。";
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
            let scan = cwd.clone();
            let (files, skills) =
                tokio::task::spawn_blocking(move || (agent_files(&scan), skills_at(&scan)))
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
                    (skill.name, skill.description, path)
                })
                .collect();
            Ok(vec![ContentBlock::Text {
                text: render(&cwd, &files, &skills),
            }])
        })
    }
}

/// One `AGENTS.md` as it was read: where it is, and what it says.
struct Read {
    path: PathBuf,
    body: String,
}

/// The files that govern `cwd`, outermost first: the machine's own, then
/// each directory from the filesystem root down to `cwd`. In each directory
/// the first name of [`AGENT_FILES`] that exists is read, and only that one.
fn agent_files(cwd: &Path) -> Vec<Read> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    for dir in cwd.ancestors() {
        dirs.push(dir.to_path_buf());
    }
    // The machine's own rules come first, so everything under them wins.
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(|home| PathBuf::from(home).join(".agents").join("AGENTS.md"));
    let mut files: Vec<Read> = Vec::new();
    if let Some(home) = home
        && let Some(read) = read_named(&home)
    {
        files.push(read);
    }
    dirs.reverse();
    for dir in dirs {
        if let Some(read) = read_agents(&dir) {
            files.push(read);
        }
    }
    files
}

/// The rules file of `dir`, if it has one: the first of [`AGENT_FILES`] that
/// exists there.
fn read_agents(dir: &Path) -> Option<Read> {
    let path = AGENT_FILES
        .iter()
        .map(|name| dir.join(name))
        .find(|path| path.is_file())?;
    read_named(&path)
}

/// The file `path` names, if it reads and says something.
fn read_named(path: &Path) -> Option<Read> {
    let body = std::fs::read_to_string(path).ok()?;
    let body = body.trim();
    (!body.is_empty()).then(|| Read {
        path: path.to_path_buf(),
        body: body.to_string(),
    })
}

/// What the tool answers with: the rules that govern the directory, in the
/// order they were read, then the skills it holds. Written to be read, not
/// parsed.
fn render(cwd: &Path, files: &[Read], skills: &[(String, String, String)]) -> String {
    let mut text = format!("cwd: {}\n", cwd.display());
    if files.is_empty() {
        text.push_str(
            "\n没有可读的 AGENTS.md：这个目录和它的上级都没有，`~/.agents/AGENTS.md` 也没有。\n",
        );
    }
    for read in files {
        text.push_str(&format!("\n{}:\n{}\n", read.path.display(), read.body));
    }
    text.push_str("\nskills:\n");
    if skills.is_empty() {
        text.push_str("  没有。\n");
    }
    for (name, description, path) in skills {
        let description = description.trim();
        if description.is_empty() {
            text.push_str(&format!("  {name} — {path}\n"));
        } else {
            text.push_str(&format!("  {name} — {description} — {path}\n"));
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt;

    fn write(path: &Path, body: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    }

    async fn answer(tool: &Instructions) -> String {
        let mut events = tool.execute(InstructionsInput {});
        match events.next().await.unwrap() {
            ToolEvent::Done(Ok(blocks)) => match &blocks[0] {
                ContentBlock::Text { text } => text.clone(),
                _ => panic!("instructions answers in text"),
            },
            ToolEvent::Done(Err(err)) => panic!("{err}"),
            ToolEvent::OutputDelta(_) => panic!("instructions has no output deltas"),
        }
    }

    #[tokio::test]
    async fn instructions_carry_the_rules_above_and_the_skill_index() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        let crate_dir = repo.join("crates/one");
        write(&repo.join("AGENTS.md"), "Commit as you fix.\n");
        write(&crate_dir.join("AGENTS.md"), "This crate only.\n");
        write(
            &crate_dir.join(".agents/skills/test/SKILL.md"),
            "---\ndescription: A test skill\n---\n# Body\n",
        );
        let text = answer(&Instructions {
            cwd: Some(crate_dir.clone()),
        })
        .await;
        assert!(text.contains("Commit as you fix."), "{text}");
        assert!(text.contains("This crate only."), "{text}");
        // The nearest file comes after the ones above it, so it wins.
        assert!(
            text.find("Commit as you fix.").unwrap() < text.find("This crate only.").unwrap(),
            "{text}"
        );
        assert!(
            text.contains("test — A test skill — .agents/skills/test/SKILL.md"),
            "{text}"
        );
    }

    #[tokio::test]
    async fn a_directory_with_no_rules_still_answers_with_its_cwd() {
        let temp = tempfile::tempdir().unwrap();
        let text = answer(&Instructions {
            cwd: Some(temp.path().to_path_buf()),
        })
        .await;
        assert!(
            text.starts_with(&format!("cwd: {}", temp.path().display())),
            "{text}"
        );
        assert!(text.contains("skills:\n"), "{text}");
    }
}
