//! The rule files an agent works under. Pure: every path is handed in by the
//! host-facing half of this module, so the walk and its order can be tested
//! without a guest, an environment variable or a real home. At each level the
//! three names — `AGENTS.md`, `CLAUDE.md`, `GEMINI.md` — are read in that
//! order, from the project's git root down to the working directory, after
//! the machine's own files under the home directory. A body read once is not
//! repeated.

use std::path::{Path, PathBuf};

/// One rule file, as the model reads it.
pub(crate) struct Read {
    pub(crate) path: PathBuf,
    pub(crate) body: String,
}

/// The names a rule file may have, in the order one level is read.
const RULE_FILES: [&str; 3] = ["AGENTS.md", "CLAUDE.md", "GEMINI.md"];

/// Where the machine's own rule files live, under the home directory.
const MACHINE_FILES: [&str; 3] = [
    ".agents/AGENTS.md",
    ".claude/CLAUDE.md",
    ".gemini/GEMINI.md",
];

/// The rule files for an agent working in `cwd`, in reading order: the
/// machine's own files first, then every rule file from the project's root
/// down to `cwd` itself, so the nearest is read last. The project's root is
/// `cwd` or the nearest ancestor holding `.git` — a directory or a file, as
/// in a linked worktree; with none, `cwd` is the whole project. A file that
/// is missing, empty or not UTF-8 is skipped, and a body already read is
/// not repeated.
pub(crate) fn rule_files(cwd: &Path, home: Option<&Path>) -> Vec<Read> {
    let mut files: Vec<Read> = Vec::new();
    if let Some(home) = home {
        for name in MACHINE_FILES {
            push_unique(&mut files, home.join(name));
        }
    }
    let root = project_root(cwd);
    let mut levels: Vec<&Path> = Vec::new();
    for dir in cwd.ancestors() {
        levels.push(dir);
        if dir == root {
            break;
        }
    }
    for dir in levels.into_iter().rev() {
        for name in RULE_FILES {
            push_unique(&mut files, dir.join(name));
        }
    }
    files
}

/// The nearest ancestor marked as a repository, or `cwd` when none is.
fn project_root(cwd: &Path) -> &Path {
    cwd.ancestors()
        .find(|dir| dir.join(".git").exists())
        .unwrap_or(cwd)
}

/// Add `path` when it holds a body the caller has not read yet.
fn push_unique(files: &mut Vec<Read>, path: PathBuf) {
    if let Some(read) = read_named(&path)
        && !files.iter().any(|held| held.body == read.body)
    {
        files.push(read);
    }
}

fn read_named(path: &Path) -> Option<Read> {
    let body = std::fs::read_to_string(path).ok()?;
    let body = body.trim();
    (!body.is_empty()).then(|| Read {
        path: path.to_path_buf(),
        body: body.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::rule_files;
    use std::path::{Path, PathBuf};

    /// A project two levels down, with a rule file at each of the three
    /// levels; the caller decides how the project marks its git root.
    fn nested_project(root: &Path) -> (PathBuf, PathBuf) {
        let above = root.join("above");
        let project = above.join("project");
        let cwd = project.join("sub");
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::write(above.join("AGENTS.md"), "above").unwrap();
        std::fs::write(project.join("AGENTS.md"), "root").unwrap();
        std::fs::write(cwd.join("AGENTS.md"), "sub").unwrap();
        (project, cwd)
    }

    #[test]
    fn the_project_runs_from_the_git_root_to_the_directory() {
        let root = tempfile::tempdir().unwrap();
        let (project, cwd) = nested_project(root.path());
        std::fs::create_dir(project.join(".git")).unwrap();
        let files = rule_files(&cwd, None);
        let bodies: Vec<_> = files.iter().map(|read| read.body.as_str()).collect();
        assert_eq!(bodies, ["root", "sub"]);
    }

    #[test]
    fn a_git_file_marks_the_root_as_well_as_a_directory() {
        let root = tempfile::tempdir().unwrap();
        let (project, cwd) = nested_project(root.path());
        std::fs::write(project.join(".git"), "gitdir: somewhere").unwrap();
        let files = rule_files(&cwd, None);
        let bodies: Vec<_> = files.iter().map(|read| read.body.as_str()).collect();
        assert_eq!(bodies, ["root", "sub"]);
    }

    #[test]
    fn without_a_git_root_the_directory_is_the_whole_project() {
        let root = tempfile::tempdir().unwrap();
        let above = root.path().join("above");
        let plain = above.join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        std::fs::write(above.join("AGENTS.md"), "above").unwrap();
        std::fs::write(plain.join("AGENTS.md"), "plain").unwrap();
        let files = rule_files(&plain, None);
        let bodies: Vec<_> = files.iter().map(|read| read.body.as_str()).collect();
        assert_eq!(bodies, ["plain"]);
    }

    #[test]
    fn every_name_at_a_level_is_read_in_the_names_order() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("GEMINI.md"), "g").unwrap();
        std::fs::write(root.path().join("CLAUDE.md"), "c").unwrap();
        std::fs::write(root.path().join("AGENTS.md"), "a").unwrap();
        let files = rule_files(root.path(), None);
        let bodies: Vec<_> = files.iter().map(|read| read.body.as_str()).collect();
        assert_eq!(bodies, ["a", "c", "g"]);
    }

    #[test]
    fn the_machines_own_files_come_first() {
        let root = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        for dir in [".gemini", ".claude", ".agents"] {
            std::fs::create_dir(home.path().join(dir)).unwrap();
        }
        std::fs::write(home.path().join(".gemini/GEMINI.md"), "gemini").unwrap();
        std::fs::write(home.path().join(".claude/CLAUDE.md"), "claude").unwrap();
        std::fs::write(home.path().join(".agents/AGENTS.md"), "agents").unwrap();
        std::fs::write(root.path().join("AGENTS.md"), "mine").unwrap();
        let files = rule_files(root.path(), Some(home.path()));
        let bodies: Vec<_> = files.iter().map(|read| read.body.as_str()).collect();
        assert_eq!(bodies, ["agents", "claude", "gemini", "mine"]);
    }

    #[test]
    fn a_body_read_once_is_not_repeated() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("AGENTS.md"), "the same text").unwrap();
        std::fs::write(root.path().join("CLAUDE.md"), "the same text").unwrap();
        std::fs::write(root.path().join("GEMINI.md"), "another text").unwrap();
        let files = rule_files(root.path(), None);
        let names: Vec<_> = files
            .iter()
            .map(|read| read.path.file_name().unwrap().to_str().unwrap())
            .collect();
        assert_eq!(names, ["AGENTS.md", "GEMINI.md"]);
    }

    #[test]
    fn an_empty_file_is_skipped() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("AGENTS.md"), "  \n ").unwrap();
        assert!(rule_files(root.path(), None).is_empty());
    }

    #[test]
    fn a_file_that_is_not_utf8_is_skipped() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("AGENTS.md"), [0xff, 0xfe, 0x00]).unwrap();
        assert!(rule_files(root.path(), None).is_empty());
    }
}
