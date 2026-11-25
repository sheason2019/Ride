//! What agents read from disk: markdown files under `.agents/`. Moved whole
//! from the old shared core into this bundle, so no shared crate carries
//! filesystem vocabulary. Skills are `skills/<name>/SKILL.md` under the directory an
//! agent works in, in each directory above it up to the repository's root,
//! and then the machine's own. A file opens with YAML frontmatter between two
//! `---` lines, whose `name` must match its directory and whose `description`
//! says what the file is for.

use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const AGENTS_DIR: &str = ".agents";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Doc {
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) path: PathBuf,
    /// The file after its frontmatter, trimmed.
    pub(crate) body: String,
}

#[derive(Debug, thiserror::Error)]
enum DocError {
    #[error(transparent)]
    Io(#[from] std::io::Error),

    #[error("the frontmatter is not closed")]
    Unclosed,

    #[error("invalid frontmatter: {0}")]
    Yaml(#[from] serde_yaml::Error),
}

#[derive(Default, Deserialize)]
struct Frontmatter {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: String,
}

/// The skills a prompt offers, in the agentskills.io form: one instruction
/// line, then one `<skill>` per skill, named, described and located — the body
/// stays unread until the skill is used.
pub(crate) fn skills_catalog(skills: &[Doc]) -> String {
    if skills.is_empty() {
        return String::new();
    }
    let mut text = String::from(
        "以下技能提供特定任务的专业指引。任务与某条描述匹配时，先用 `read` 打开它的文件再继续；\n文件在其所在的机器上，用 `machines` 列出的 URL 读取，技能里的相对路径相对该文件所在目录。\n<available_skills>",
    );
    for skill in skills {
        text.push_str(&format!(
            "\n  <skill>\n    <name>{}</name>\n    <description>{}</description>\n    <location>{}</location>\n  </skill>",
            skill.name,
            skill.description,
            skill.path.display()
        ));
    }
    text.push_str("\n</available_skills>");
    text
}

/// Skills under `root/.agents/skills`, then each ancestor up to the repo root,
/// then the machine's own. The nearest directory wins a name.
pub(crate) fn skills_at(root: &Path) -> Vec<Doc> {
    let mut dirs = vec![root.join(AGENTS_DIR).join("skills")];
    if let Some(repo) = repo_root(root) {
        let above: Vec<PathBuf> = root
            .ancestors()
            .skip(1)
            .take_while(|dir| repo != *dir)
            .map(|dir| dir.join(AGENTS_DIR).join("skills"))
            .collect();
        dirs.extend(above.into_iter().rev());
        dirs.push(repo.join(AGENTS_DIR).join("skills"));
    }
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        // The guest sees the host's tree under /host; a raw HOME would be
        // ENOENT inside the WASI sandbox.
        let home = PathBuf::from(crate::ride::kernel::sys::host_fs_path(
            &home.to_string_lossy(),
        ))
        .join(AGENTS_DIR)
        .join("skills");
        if !dirs.contains(&home) {
            dirs.push(home);
        }
    }
    skills_under(&dirs)
}

fn repo_root(dir: &Path) -> Option<&Path> {
    dir.ancestors().find(|dir| dir.join(".git").exists())
}

pub(crate) fn skills_under(dirs: &[PathBuf]) -> Vec<Doc> {
    docs(dirs, |entry| {
        let file = entry.join("SKILL.md");
        let name = entry.file_name()?.to_string_lossy().into_owned();
        file.is_file().then_some((name, file))
    })
}

fn docs(dirs: &[PathBuf], locate: fn(&Path) -> Option<(String, PathBuf)>) -> Vec<Doc> {
    let mut docs: BTreeMap<String, Doc> = BTreeMap::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for (name, path) in entries.flatten().filter_map(|entry| locate(&entry.path())) {
            if docs.contains_key(&name) {
                if let Some(held) = docs.get(&name) {
                    eprintln!(
                        "warning: skill `{name}` at {} is shadowed by {}",
                        held.path.display(),
                        path.display()
                    );
                }
                continue;
            }
            match read(&path) {
                Ok((frontmatter, body)) => {
                    if let Some(written) = frontmatter.name.as_deref()
                        && written != name
                    {
                        eprintln!(
                            "warning: {}: name `{written}` does not match its directory, loading it as `{name}`",
                            path.display()
                        );
                    }
                    if frontmatter.description.trim().is_empty() {
                        eprintln!("warning: {}: no description, skipped", path.display());
                        continue;
                    }
                    let doc = Doc {
                        name: name.clone(),
                        description: frontmatter.description,
                        path,
                        body,
                    };
                    docs.insert(name, doc);
                }
                Err(err) => eprintln!("warning: {}: {err}", path.display()),
            }
        }
    }
    docs.into_values().collect()
}

fn read(path: &Path) -> Result<(Frontmatter, String), DocError> {
    let raw = std::fs::read_to_string(path)?;
    let (frontmatter, body) = split(&raw)?;
    Ok((frontmatter, body.trim().to_string()))
}

fn split(raw: &str) -> Result<(Frontmatter, &str), DocError> {
    let raw = raw.trim_start_matches('\u{feff}');
    let Some(rest) = raw
        .strip_prefix("---\n")
        .or_else(|| raw.strip_prefix("---\r\n"))
    else {
        return Ok((Frontmatter::default(), raw));
    };
    let (yaml, body) = ["\n---\n", "\n---\r\n"]
        .iter()
        .find_map(|close| {
            rest.find(close)
                .map(|at| (&rest[..at], &rest[at + close.len()..]))
        })
        .or_else(|| rest.strip_suffix("\n---").map(|yaml| (yaml, "")))
        .ok_or(DocError::Unclosed)?;
    Ok((serde_yaml::from_str(yaml)?, body))
}
