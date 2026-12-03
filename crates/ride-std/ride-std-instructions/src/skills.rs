//! The skills an agent can reach. Pure: the directories to walk are handed
//! in by the host-facing half of this module. A skill is `SKILL.md` in a
//! directory under `.agents/skills` or `.claude/skills`, with YAML frontmatter
//! naming what it is for; its body is read only when the model opens it. Both
//! directories are looked in at every level from the working directory up to
//! the repository's root, and under the home directory. They come back nearest
//! first, the order in which a name is won.

use serde::Deserialize;
use std::path::{Path, PathBuf};

/// The directories one level keeps its skills in.
const SKILL_DIRS: [&str; 2] = [".agents/skills", ".claude/skills"];

/// A skill the prompt offers.
#[derive(Clone)]
pub(crate) struct Skill {
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) path: PathBuf,
}

#[derive(Debug, thiserror::Error)]
enum DocError {
    #[error(transparent)]
    Io(#[from] std::io::Error),

    #[error("the frontmatter is not closed")]
    Unclosed,

    #[error("invalid frontmatter: {0}")]
    Yaml(#[from] serde_saphyr::Error),
}

#[derive(Default, Deserialize)]
struct Frontmatter {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: String,
}

/// Skills under both directories in `skill_dirs`, nearest level first. The
/// nearest directory wins a name, and `.agents/skills` wins within one level.
pub(crate) fn skills_at(root: &Path, home: Option<&Path>) -> Vec<Skill> {
    skills_under(&skill_dirs(root, home))
}

/// The two skill directories at `root`, then each ancestor up to the
/// repository's root, then at `home` — each listed once, nearest first.
fn skill_dirs(root: &Path, home: Option<&Path>) -> Vec<PathBuf> {
    let mut levels = vec![root];
    if let Some(repo) = repo_root(root)
        && repo != root
    {
        for dir in root.ancestors().skip(1) {
            levels.push(dir);
            if dir == repo {
                break;
            }
        }
    }
    if let Some(home) = home {
        levels.push(home);
    }
    let mut dirs: Vec<PathBuf> = Vec::new();
    for level in levels {
        for name in SKILL_DIRS {
            let dir = level.join(name);
            if !dirs.contains(&dir) {
                dirs.push(dir);
            }
        }
    }
    dirs
}

/// The catalog the prompt carries: one instruction line, then one `<skill>`
/// per skill.
pub(crate) fn skills_catalog(skills: &[Skill]) -> String {
    if skills.is_empty() {
        return String::new();
    }
    let mut text = String::from(
        "以下技能提供特定任务的专业指引。任务与某条描述匹配时，先用 `read` 打开它的文件再继续；\n文件在其所在的机器上，用 `machines` 列出的 URL 读取，技能里的相对路径相对该文件所在目录。\n<available_skills>",
    );
    let mut ordered: Vec<&Skill> = skills.iter().collect();
    ordered.sort_by(|a, b| a.name.cmp(&b.name));
    for skill in ordered {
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

fn repo_root(dir: &Path) -> Option<&Path> {
    dir.ancestors().find(|dir| dir.join(".git").exists())
}

fn skills_under(dirs: &[PathBuf]) -> Vec<Skill> {
    let mut skills: Vec<Skill> = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let file = entry.path().join("SKILL.md");
            let name = entry.file_name().to_string_lossy().into_owned();
            if !file.is_file() {
                continue;
            }
            if let Some(held) = skills.iter().find(|held| held.name == name) {
                eprintln!(
                    "warning: skill `{name}` at {} is shadowed by {}",
                    file.display(),
                    held.path.display()
                );
                continue;
            }
            match frontmatter(&file) {
                Ok(meta) => {
                    if let Some(written) = meta.name.as_deref()
                        && written != name
                    {
                        eprintln!(
                            "warning: {}: name `{written}` does not match its directory, loading it as `{name}`",
                            file.display()
                        );
                    }
                    if meta.description.trim().is_empty() {
                        eprintln!("warning: {}: no description, skipped", file.display());
                        continue;
                    }
                    skills.push(Skill {
                        name,
                        description: meta.description,
                        path: file,
                    });
                }
                Err(err) => eprintln!("warning: {}: {err}", file.display()),
            }
        }
    }
    skills
}

fn frontmatter(path: &Path) -> Result<Frontmatter, DocError> {
    let raw = std::fs::read_to_string(path)?;
    let raw = raw.trim_start_matches('\u{feff}');
    let Some(rest) = raw
        .strip_prefix("---\n")
        .or_else(|| raw.strip_prefix("---\r\n"))
    else {
        return Ok(Frontmatter::default());
    };
    let yaml = ["\n---\n", "\n---\r\n"]
        .iter()
        .find_map(|close| rest.find(close).map(|at| &rest[..at]))
        .or_else(|| rest.strip_suffix("\n---"))
        .ok_or(DocError::Unclosed)?;
    Ok(serde_saphyr::from_str(yaml)?)
}

#[cfg(test)]
mod tests {
    use super::{Skill, skills_at, skills_catalog};
    use std::path::{Path, PathBuf};

    fn skill_at(root: &Path, dir: &str, name: &str, description: &str) {
        let dir = root.join(dir).join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: {description}\n---\n"),
        )
        .unwrap();
    }

    fn skill(root: &Path, name: &str, description: &str) {
        skill_at(root, ".agents/skills", name, description);
    }

    #[test]
    fn skills_come_from_both_directories_at_every_level_and_from_the_home() {
        let repo = tempfile::tempdir().unwrap();
        std::fs::create_dir(repo.path().join(".git")).unwrap();
        skill_at(
            repo.path(),
            ".claude/skills",
            "gamma",
            "from the repository",
        );
        let cwd = repo.path().join("project");
        std::fs::create_dir(&cwd).unwrap();
        skill_at(
            &cwd,
            ".agents/skills",
            "alpha",
            "agents at the working directory",
        );
        skill_at(
            &cwd,
            ".claude/skills",
            "beta",
            "claude at the working directory",
        );
        let home = tempfile::tempdir().unwrap();
        skill_at(home.path(), ".claude/skills", "delta", "from the home");
        let skills = skills_at(&cwd, Some(home.path()));
        let names: Vec<_> = skills.iter().map(|held| held.name.as_str()).collect();
        assert_eq!(
            names,
            ["alpha", "beta", "gamma", "delta"],
            "both directories at every level, then the home"
        );
    }

    #[test]
    fn the_nearest_level_wins_a_name_and_within_a_level_agents_wins() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join(".git")).unwrap();
        skill(root.path(), "shared", "from the root");
        let below = root.path().join("below");
        skill(&below, "shared", "from below");
        skill_at(&below, ".claude/skills", "shared", "from claude below");
        skill(&below, "zeta", "near");
        let home = tempfile::tempdir().unwrap();
        skill(home.path(), "alpha", "far");
        let skills = skills_at(&below, Some(home.path()));
        let names: Vec<_> = skills.iter().map(|held| held.name.as_str()).collect();
        assert_eq!(names, ["zeta", "shared", "alpha"], "nearest first");
        let shared = skills.iter().find(|held| held.name == "shared").unwrap();
        assert_eq!(shared.description, "from below");
    }

    #[test]
    fn a_skill_without_a_description_is_skipped() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join(".agents/skills/empty");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), "---\nname: empty\n---\n").unwrap();
        assert!(skills_at(root.path(), None).is_empty());
    }

    #[test]
    fn the_directory_name_wins_over_a_mismatching_frontmatter_name() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join(".agents/skills/directory");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            "---\nname: written\ndescription: from the frontmatter\n---\n",
        )
        .unwrap();
        let skills = skills_at(root.path(), None);
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].name, "directory");
    }

    #[test]
    fn the_catalog_lists_the_skills_by_name() {
        let skills = ["zeta", "alpha", "beta"]
            .iter()
            .map(|name| Skill {
                name: (*name).into(),
                description: format!("about {name}"),
                path: PathBuf::from(format!("/skills/{name}/SKILL.md")),
            })
            .collect::<Vec<_>>();
        let catalog = skills_catalog(&skills);
        let at = |name: &str| catalog.find(&format!("<name>{name}</name>")).unwrap();
        assert!(at("alpha") < at("beta"), "{catalog}");
        assert!(at("beta") < at("zeta"), "{catalog}");
        assert!(
            catalog.contains("<description>about alpha</description>")
                && catalog.contains("<location>/skills/alpha/SKILL.md</location>"),
            "{catalog}"
        );
    }

    #[test]
    fn a_directory_is_listed_once() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join(".git")).unwrap();
        skill(root.path(), "alpha", "only once");
        assert_eq!(
            super::skill_dirs(root.path(), None),
            vec![
                root.path().join(".agents/skills"),
                root.path().join(".claude/skills")
            ],
            "the repository's root is not walked twice"
        );
        let skills = skills_at(root.path(), None);
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].description, "only once");
    }
}
