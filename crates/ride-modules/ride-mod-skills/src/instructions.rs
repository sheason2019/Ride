//! `instructions`: the workspace files an agent reads before a task. Moved
//! whole from `ride-std-machine/src/tools/instructions.rs`: the rules are read
//! from the anchor's directory and every directory above it, so a repository's
//! rules reach an agent working in one of its crates. The nearest file wins;
//! the machine's own file, outside any repository, comes first and is
//! overruled by everything under it.

use crate::docs::{skills_at, skills_catalog};
use crate::ride::std_protocol::types::ContentBlock;
use schemars::JsonSchema;
use serde::Deserialize;
use std::path::{Path, PathBuf};

pub(crate) const INSTRUCTIONS_TOOL: &str = "instructions";

const AGENTS_FILE: &str = "AGENTS.md";

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct InstructionsInput {
    /// The directory whose rules are read; defaults to this machine's cwd.
    #[serde(default)]
    pub(crate) cwd: Option<String>,
}

pub(crate) const DESCRIPTION: &str = "读取执行目录及其上级目录里的 `AGENTS.md`，再加上 \
        `.agents/skills` 技能索引。上级目录里的是这套规则的来路：越近的文件越说了算，机器级 \
        `~/.agents/AGENTS.md` 在最前，随时被下面的覆盖。技能沿目录向上收到仓库根，同名时最近的赢；\
        技能正文用 `read` 打开返回的 `path`。";

/// The instructions at `cwd`, rendered exactly as the old tool rendered them.
pub(crate) fn instructions(cwd: Option<PathBuf>) -> Result<Vec<ContentBlock>, String> {
    let cwd = cwd.unwrap_or_else(|| PathBuf::from(crate::ride::kernel::sys::env().cwd));
    let fs_cwd = PathBuf::from(crate::ride::kernel::sys::host_fs_path(
        &cwd.to_string_lossy(),
    ));
    if !std::fs::metadata(&fs_cwd).is_ok_and(|meta| meta.is_dir()) {
        let shown = PathBuf::from(crate::ride::kernel::sys::unmap_host_path(
            &fs_cwd.to_string_lossy(),
        ));
        return Err(format!("directory {} does not exist", shown.display()));
    }
    let (files, mut skills) = (agent_files(&fs_cwd), skills_at(&fs_cwd));
    for skill in &mut skills {
        skill.path = PathBuf::from(crate::ride::kernel::sys::unmap_host_path(
            &skill.path.to_string_lossy(),
        ));
    }
    let shown = PathBuf::from(crate::ride::kernel::sys::unmap_host_path(
        &fs_cwd.to_string_lossy(),
    ));
    Ok(vec![ContentBlock::Text(render(
        &shown,
        &files,
        &skills_catalog(&skills),
    ))])
}

struct Read {
    path: PathBuf,
    body: String,
}

fn agent_files(cwd: &Path) -> Vec<Read> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    for dir in cwd.ancestors() {
        if dir == Path::new("/host") {
            break;
        }
        dirs.push(dir.to_path_buf());
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(|home| {
            PathBuf::from(crate::ride::kernel::sys::host_fs_path(
                &home.to_string_lossy(),
            ))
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

fn read_agents(dir: &Path) -> Option<Read> {
    read_named(&dir.join(AGENTS_FILE))
}

fn read_named(path: &Path) -> Option<Read> {
    let body = std::fs::read_to_string(path).ok()?;
    let body = body.trim();
    (!body.is_empty()).then(|| Read {
        path: path.to_path_buf(),
        body: body.to_string(),
    })
}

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
            PathBuf::from(crate::ride::kernel::sys::unmap_host_path(
                &read.path.to_string_lossy(),
            ))
            .display(),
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
