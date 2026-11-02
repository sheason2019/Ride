//! What agents read from disk: markdown files under `.agents/<kind>`. Skills
//! are `skills/<name>/SKILL.md` under the directory an agent works in; command
//! templates are `commands/<name>.md` in the workspace and then the user's
//! home. A file may open with YAML frontmatter between two `---` lines, whose
//! `description` says what the file is for.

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
    #[serde(default)]
    description: String,
}

/// Skills under `root/.agents/skills`, by name: each folder holding a
/// `SKILL.md`. Instructions are read from the directory an agent works in, so
/// this one does not fall back to the user's home.
pub fn skills_at(root: &Path) -> Vec<Doc> {
    docs(&[root.join(AGENTS_DIR).join("skills")], |entry| {
        let file = entry.join("SKILL.md");
        let name = entry.file_name()?.to_string_lossy().into_owned();
        file.is_file().then_some((name, file))
    })
}

/// The command templates, by name: each `.md` file of `commands`, named by
/// its file name in lower case.
pub(crate) fn commands(root: &Path) -> Vec<Doc> {
    docs(&dirs(root, "commands"), |entry| {
        let name = entry.file_stem()?.to_string_lossy().to_lowercase();
        (entry.extension()? == "md").then(|| (name, entry.to_path_buf()))
    })
}

/// Where docs of `kind` are kept, in the order they are searched.
fn dirs(root: &Path, kind: &str) -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    std::iter::once(root.to_path_buf())
        .chain(home)
        .map(|dir| dir.join(AGENTS_DIR).join(kind))
        .collect()
}

/// The docs under `dirs`, by name. `locate` names the doc an entry holds, and
/// gives its file. The first directory to name a doc wins; a doc that does not
/// read is skipped, with a warning.
fn docs(dirs: &[PathBuf], locate: fn(&Path) -> Option<(String, PathBuf)>) -> Vec<Doc> {
    let mut docs = BTreeMap::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for (name, path) in entries.flatten().filter_map(|entry| locate(&entry.path())) {
            if docs.contains_key(&name) {
                continue;
            }
            match read(&path) {
                Ok((description, body)) => {
                    let doc = Doc {
                        name: name.clone(),
                        description,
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

/// A doc's description and body.
fn read(path: &Path) -> Result<(String, String), DocError> {
    let raw = std::fs::read_to_string(path)?;
    let (frontmatter, body) = split(&raw)?;
    Ok((frontmatter.description, body.trim().to_string()))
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write(path: &Path, contents: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    #[test]
    fn the_frontmatter_is_split_from_the_body() {
        let (fields, body) = split("---\ndescription: a\n---\n\nbody\n").unwrap();
        assert_eq!(fields.description, "a");
        assert_eq!(body, "\nbody\n");
        let (fields, body) = split("just text").unwrap();
        assert_eq!(fields.description, "");
        assert_eq!(body, "just text");
        assert!(matches!(
            split("---\ndescription: a\nbody"),
            Err(DocError::Unclosed)
        ));
    }

    #[test]
    fn the_first_directory_to_name_a_doc_wins() {
        let temp = tempfile::tempdir().unwrap();
        let (ws, user) = (temp.path().join("ws"), temp.path().join("user"));
        write(
            &ws.join("review.md"),
            "---\ndescription: workspace\n---\nmine",
        );
        write(
            &user.join("review.md"),
            "---\ndescription: user\n---\ntheirs",
        );
        write(&user.join("notes.md"), "plain");
        write(&user.join("broken.md"), "---\ndescription: [\n---\n");
        write(&user.join("skip.txt"), "not a doc");
        let found = docs(&[ws, user], |entry| {
            let name = entry.file_stem()?.to_string_lossy().into_owned();
            (entry.extension()? == "md").then(|| (name, entry.to_path_buf()))
        });
        let names: Vec<_> = found.iter().map(|doc| doc.name.as_str()).collect();
        assert_eq!(names, ["notes", "review"]);
        assert_eq!(found[1].description, "workspace");
        assert_eq!(found[1].body, "mine");
    }

    #[test]
    fn a_skill_is_a_folder_with_a_skill_file() {
        let temp = tempfile::tempdir().unwrap();
        write(
            &temp.path().join(".agents/skills/git-helper/SKILL.md"),
            "---\ndescription: Help with git\n---\n# Body",
        );
        write(
            &temp.path().join(".agents/skills/empty/README.md"),
            "no skill",
        );
        let found = skills_at(temp.path());
        let helper = found.iter().find(|doc| doc.name == "git-helper").unwrap();
        assert_eq!(helper.description, "Help with git");
        assert!(helper.path.ends_with("git-helper/SKILL.md"));
        assert!(!found.iter().any(|doc| doc.name == "empty"));
    }
}
