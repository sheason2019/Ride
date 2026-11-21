//! `instructions`: the workspace files an agent reads before a task. It is
//! read from a directory — the anchor's — and from the directories above it,
//! so the rules of a repository reach an agent working in one of its crates.
//! The nearest file wins a conflict; the machine's own file, outside any
//! repository, comes first and is overruled by everything under it.

use futures::stream::BoxStream;
use ride_std_core::docs::skills_at;
use ride_std_core::tools::{ToolEvent, TypedTool};
use ride_std_core::types::ContentBlock;
use schemars::JsonSchema;
use serde::Deserialize;
use std::path::{Path, PathBuf};

pub const INSTRUCTIONS_TOOL: &str = "instructions";

/// The rules file the AGENTS.md open standard names, in each directory.
const AGENTS_FILE: &str = "AGENTS.md";

#[derive(Debug, Deserialize, JsonSchema)]
pub struct InstructionsInput {}

pub(super) struct Instructions {
    /// The directory the call runs in: the anchor's, settled by the dispatch
    /// before the call arrives.
    pub(super) cwd: Option<PathBuf>,
}

impl TypedTool for Instructions {
    const NAME: &'static str = INSTRUCTIONS_TOOL;
    const DESCRIPTION: &'static str = "读取执行目录及其上级目录里的 `AGENTS.md`，再加上 \
        `.agents/skills` 技能索引。上级目录里的是这套规则的来路：越近的文件越说了算，机器级 \
        `~/.agents/AGENTS.md` 在最前，随时被下面的覆盖。技能沿目录向上收到仓库根，同名时最近的赢；\
        技能正文用 `read` 打开返回的 `path`。";
    type Input = InstructionsInput;

    fn execute(&self, _: InstructionsInput) -> BoxStream<'_, ToolEvent> {
        let cwd = self.cwd.clone();
        super::once(async move {
            let cwd = cwd.unwrap_or_else(|| PathBuf::from(ride_std_core::identity::host_cwd()));
            let fs_cwd = ride_std_core::fsmap::host_fs_path(&cwd);
            if !std::fs::metadata(&fs_cwd).is_ok_and(|meta| meta.is_dir()) {
                let shown = ride_std_core::fsmap::unmap_host_path(&fs_cwd);
                return Err(format!("directory {} does not exist", shown.display()).into());
            }
            let (files, mut skills) = (agent_files(&fs_cwd), skills_at(&fs_cwd));
            for skill in &mut skills {
                skill.path = ride_std_core::fsmap::unmap_host_path(&skill.path);
            }
            let shown = ride_std_core::fsmap::unmap_host_path(&fs_cwd);
            Ok(vec![ContentBlock::Text {
                text: render(
                    &shown,
                    &files,
                    &ride_std_core::docs::skills_catalog(&skills),
                ),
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
        if dir == Path::new(ride_std_core::fsmap::HOST_ROOT) {
            break;
        }
        dirs.push(dir.to_path_buf());
    }
    // The machine's own rules come first, so everything under them wins.
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(|home| {
            ride_std_core::fsmap::host_fs_path(&PathBuf::from(home))
                .join(".agents")
                .join("AGENTS.md")
        });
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

/// The rules file of `dir`, if it has one.
fn read_agents(dir: &Path) -> Option<Read> {
    read_named(&dir.join(AGENTS_FILE))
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
fn render(cwd: &Path, files: &[Read], skills: &str) -> String {
    let mut text = format!("cwd: {}\n", cwd.display());
    if files.is_empty() {
        text.push_str(
            "\n没有可读的 AGENTS.md：这个目录和它的上级都没有，`~/.agents/AGENTS.md` 也没有。\n",
        );
    }
    for read in files {
        text.push_str(&format!(
            "\n{}:\n{}\n",
            ride_std_core::fsmap::unmap_host_path(&read.path).display(),
            read.body
        ));
    }
    if !skills.is_empty() {
        text.push_str("\nskills:\n");
        text.push_str(skills);
        text.push('\n');
    }
    text
}
