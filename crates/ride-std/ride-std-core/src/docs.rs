//! What agents read from disk: markdown files under `.agents/`. Shared by
//! ride-std and the machine module.

//! What agents read from disk: markdown files under `.agents/`. Skills are
//! `skills/<name>/SKILL.md` under the directory an agent works in, in each
//! directory above it up to the repository's root, and then the machine's
//! own. A file opens with YAML frontmatter between two `---` lines, whose
//! `name` must match its directory and whose `description` says what the
//! file is for.

use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const AGENTS_DIR: &str = ".agents";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Doc {
    pub name: String,
    pub description: String,
    pub path: PathBuf,
    /// The file after its frontmatter, trimmed.
    pub body: String,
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
    /// The name the spec says must match the skill's directory; absent in a
    /// file written before the field was kept, where the directory names it.
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: String,
}

/// The skills a prompt offers, written the one way the agentskills.io
/// integration standard says: a line of instruction, then one `<skill>` a
/// skill, named, described, and located — the body stays unread until the
/// skill is used. Nothing when there are none.
pub fn skills_catalog(skills: &[Doc]) -> String {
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

/// The machine's own rules, `~/.agents/AGENTS.md`, when they are there and
/// say something: what every agent this machine runs is asked to hold, as
/// the prompt reads it — not as a file to remember to open.
pub fn machine_rules() -> Option<String> {
    let body = std::fs::read_to_string(home_agents()?.join("AGENTS.md")).ok()?;
    let body = body.trim();
    (!body.is_empty()).then(|| body.to_string())
}

/// The machine's own skills, `~/.agents/skills`: the ones every agent this
/// machine runs is offered, whatever directory it works in.
pub fn machine_skills() -> Vec<Doc> {
    match home_agents() {
        Some(home) => skills_under(&[home.join("skills")]),
        None => Vec::new(),
    }
}

/// This machine's own `~/.agents`, when the home it lives in is named.
fn home_agents() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?;
    Some(PathBuf::from(home).join(AGENTS_DIR))
}

/// Skills under `root/.agents/skills`, by name: each folder holding a
/// `SKILL.md`, then the same under every directory above up to the
/// repository's root — a monorepo holds skills for the whole tree where the
/// tree itself is rooted — and then the machine's own `~/.agents/skills`.
/// The nearest directory wins a name: a skill of a repository is how work
/// there is done, so it wins its name against the machine's.
pub fn skills_at(root: &Path) -> Vec<Doc> {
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
        let home = PathBuf::from(home).join(AGENTS_DIR).join("skills");
        if !dirs.contains(&home) {
            dirs.push(home);
        }
    }
    skills_under(&dirs)
}

/// The nearest ancestor of `dir` that holds a `.git`, when one does: the
/// root of the repository `dir` works inside.
fn repo_root(dir: &Path) -> Option<&Path> {
    dir.ancestors().find(|dir| dir.join(".git").exists())
}

/// The skills under `dirs`, by name: the first directory to name one wins.
fn skills_under(dirs: &[PathBuf]) -> Vec<Doc> {
    docs(dirs, |entry| {
        let file = entry.join("SKILL.md");
        let name = entry.file_name()?.to_string_lossy().into_owned();
        file.is_file().then_some((name, file))
    })
}

/// The docs under `dirs`, by name. `locate` names the doc an entry holds, and
/// gives its file. The first directory to name a doc wins; a doc that does not
/// read is skipped, with a warning.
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
                    // The spec's lenient reading: a written name that does
                    // not match the directory warns and loads — the
                    // directory names the skill — while a skill with nothing
                    // to say for itself cannot be disclosed, and is skipped.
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

/// A doc's frontmatter and body.
fn read(path: &Path) -> Result<(Frontmatter, String), DocError> {
    let raw = std::fs::read_to_string(path)?;
    let (frontmatter, body) = split(&raw)?;
    Ok((frontmatter, body.trim().to_string()))
}

/// The frontmatter and the body after it. A file that does not open with
/// `---` has no frontmatter, and is all body.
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
