//! Host rule (`AGENTS.md`/`CLAUDE.md`/`GEMINI.md`) and skill discovery +
//! formatting for the `instructions` tool.

use crate::instructions_rules::{self, Read};
use crate::instructions_skills::{self, Skill};
use std::path::{Path, PathBuf};

const RULES_MAX_CHARS: usize = 32 * 1024;
const SKILLS_MAX_CHARS: usize = 8_000;
const DESCRIPTION_CHARS: usize = 200;

pub(crate) struct Host {
    pub(crate) cwd: PathBuf,
    pub(crate) rules: Vec<Read>,
    pub(crate) skills: Vec<Skill>,
}

fn shown(path: &Path) -> PathBuf {
    PathBuf::from(crate::ride::kernel::sys::unmap_host_path(
        &path.to_string_lossy(),
    ))
}

/// Scans rule files and skills for `cwd` (or this machine's cwd when `None`).
pub(crate) fn scan_host(cwd: Option<&Path>) -> Result<Host, String> {
    let asked = cwd
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from(crate::ride::kernel::sys::env().cwd));
    let root = PathBuf::from(crate::ride::kernel::sys::host_fs_path(
        &asked.to_string_lossy(),
    ));
    if !std::fs::metadata(&root).is_ok_and(|meta| meta.is_dir()) {
        return Err(format!(
            "directory {} does not exist",
            shown(&root).display()
        ));
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(|home| {
            PathBuf::from(crate::ride::kernel::sys::host_fs_path(
                &home.to_string_lossy(),
            ))
        });
    let rules = instructions_rules::rule_files(&root, home.as_deref())
        .into_iter()
        .map(|read| Read {
            path: shown(&read.path),
            body: read.body,
        })
        .collect();
    let skills = instructions_skills::skills_at(&root, home.as_deref())
        .into_iter()
        .map(|skill| Skill {
            path: shown(&skill.path),
            ..skill
        })
        .collect();
    Ok(Host {
        cwd: shown(&root),
        rules,
        skills,
    })
}

pub(crate) fn render(cwd: Option<&Path>) -> Result<String, String> {
    let host = scan_host(cwd)?;
    let (mut text, skills) = host_paragraphs(&host);
    if host.rules.is_empty() {
        text.push_str(
            "\n没有可读的规则文件：这个目录到 git 根为止都没有 `AGENTS.md`、`CLAUDE.md`、`GEMINI.md`，主目录下也没有。\n",
        );
    }
    if let Some(skills) = skills {
        text.push('\n');
        text.push_str(&skills);
    }
    text.push('\n');
    Ok(text)
}

pub(crate) fn host_paragraphs(host: &Host) -> (String, Option<String>) {
    (rules_text(host), skills_text(host))
}

fn rules_text(host: &Host) -> String {
    let mut text = format!("## 目录规则\ncwd: {}\n", host.cwd.display());
    if host.rules.is_empty() {
        return text;
    }
    text.push_str("以下是这台机器和这个项目给你的规则，越靠后越具体，冲突时以靠后的为准。\n");
    let (bodies, cut) = rule_bodies(&host.rules);
    let left_out = bodies.iter().filter(|body| body.is_none()).count();
    for (index, read) in host.rules.iter().enumerate() {
        let Some(body) = &bodies[index] else {
            continue;
        };
        let mut block = body.clone();
        if let Some((at, rest)) = cut
            && at == index
        {
            let note = if left_out == 0 {
                format!(
                    "[… 已截断，还有 {rest} 字符未读；用 `read` 读取 {}]",
                    read.path.display()
                )
            } else {
                format!(
                    "[… 已截断，还有 {rest} 字符未读；另有 {left_out} 个文件未收录；用 `read` 读取 {}]",
                    read.path.display()
                )
            };
            if !block.is_empty() {
                block.push_str("\n\n");
            }
            block.push_str(&note);
        }
        text.push_str(&format!("\n{}:\n{}\n", read.path.display(), block));
    }
    text
}

fn rule_bodies(rules: &[Read]) -> (Vec<Option<String>>, Option<(usize, usize)>) {
    let mut bodies = vec![None; rules.len()];
    let mut room = RULES_MAX_CHARS;
    let mut cut = None;
    for (index, read) in rules.iter().enumerate().rev() {
        let len = read.body.chars().count();
        if len <= room {
            bodies[index] = Some(read.body.clone());
            room -= len;
        } else {
            bodies[index] = Some(read.body.chars().take(room).collect());
            cut = Some((index, len - room));
            break;
        }
    }
    (bodies, cut)
}

fn skills_text(host: &Host) -> Option<String> {
    if host.skills.is_empty() {
        return None;
    }
    let room = SKILLS_MAX_CHARS;
    let heading = "## 技能\n";
    let fits = |text: &str| heading.chars().count() + text.chars().count() <= room;
    let list = catalog(&host.skills, 0);
    if fits(&list) {
        return Some(format!("{heading}{list}"));
    }
    let shortened: Vec<Skill> = host
        .skills
        .iter()
        .map(|skill| {
            let mut copy = skill.clone();
            if copy.description.chars().count() > DESCRIPTION_CHARS {
                copy.description = copy
                    .description
                    .chars()
                    .take(DESCRIPTION_CHARS)
                    .collect::<String>()
                    + "…";
            }
            copy
        })
        .collect();
    let list = catalog(&shortened, 0);
    if fits(&list) {
        return Some(format!("{heading}{list}"));
    }
    let mut lo = 1usize;
    let mut hi = shortened.len();
    let mut best = None;
    while lo <= hi {
        let mid = lo + (hi - lo) / 2;
        let candidate = catalog(&shortened[..mid], shortened.len() - mid);
        if fits(&candidate) {
            best = Some(format!("{heading}{candidate}"));
            lo = mid + 1;
        } else {
            hi = mid - 1;
        }
    }
    best
}

fn catalog(skills: &[Skill], left_out: usize) -> String {
    let mut text = instructions_skills::skills_catalog(skills);
    if left_out > 0 {
        text.push_str(&format!(
            "\n（另有 {left_out} 个技能未列出，用 instructions 工具查看。）"
        ));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(path: &str, body: impl Into<String>) -> Read {
        Read {
            path: PathBuf::from(path),
            body: body.into(),
        }
    }

    fn skills_of(count: usize, description_len: usize) -> Vec<Skill> {
        (0..count)
            .map(|index| Skill {
                name: format!("s{index:02}"),
                description: "d".repeat(description_len),
                path: PathBuf::from("/s"),
            })
            .collect()
    }

    #[test]
    fn nearest_rule_files_get_the_budget_first() {
        let host = Host {
            cwd: PathBuf::from("/repo/sub/deep"),
            rules: [
                "/home/.agents/AGENTS.md",
                "/repo/AGENTS.md",
                "/repo/sub/AGENTS.md",
                "/repo/sub/deep/AGENTS.md",
            ]
            .iter()
            .map(|p| rule(p, "y".repeat(12_000)))
            .collect(),
            skills: Vec::new(),
        };
        let (text, skills) = host_paragraphs(&host);
        assert!(skills.is_none());
        assert_eq!(text.matches('y').count(), RULES_MAX_CHARS);
        assert!(!text.contains("/home/.agents/AGENTS.md"));
        assert!(text.contains(
            "[… 已截断，还有 3232 字符未读；另有 1 个文件未收录；用 `read` 读取 /repo/AGENTS.md]"
        ));
    }

    #[test]
    fn skills_window_clips_descriptions_then_count() {
        let host = Host {
            cwd: PathBuf::from("/work"),
            rules: Vec::new(),
            skills: skills_of(40, 300),
        };
        let (_, Some(long_list)) = host_paragraphs(&host) else {
            panic!("expected skills list");
        };
        assert!(long_list.chars().count() <= SKILLS_MAX_CHARS);
        assert!(long_list.contains("未列出"));
    }
}
