//! Host rule (`AGENTS.md`/`CLAUDE.md`/`GEMINI.md`) and skill discovery +
//! formatting, plus the on-demand `instructions` tool.

use crate::instructions_rules::{self, Read};
use crate::instructions_skills::{self, Skill};
use crate::ride::std_agent::ext::{InstructionSection, ToolExecuteResponse};
use crate::ride::std_provider::types::{ContentBlock, ToolDisplayMeta, ToolDisplayStyle, ToolSpec};
use serde::Deserialize;
use std::path::{Path, PathBuf};

const RULES_MAX_CHARS: usize = 32 * 1024;
const PROMPT_MAX_CHARS: usize = 48 * 1024;
const SKILLS_MAX_CHARS: usize = 8_000;
const DESCRIPTION_CHARS: usize = 200;

pub(crate) const INSTRUCTIONS_TOOL_NAME: &str = "instructions";

const INSTRUCTIONS_DESC: &str = "读取某个目录适用的规则文件和技能清单：该目录及其上级（到 git 根为止）的 `AGENTS.md`、`CLAUDE.md`、`GEMINI.md`，加上机器级的同类文件；技能沿目录向上收到仓库根，再加主目录。默认读当前目录；开始改子目录里的文件前，用它读那一层自己的规则。越近的文件越靠后、越说了算；同名技能最近的赢。技能正文用 `read` 打开返回的路径。";
const INSTRUCTIONS_SCHEMA: &str = r#"{"$schema":"http://json-schema.org/draft-07/schema#","title":"InstructionsInput","type":"object","properties":{"cwd":{"description":"The directory whose rules are read; defaults to this machine's cwd.","type":["string","null"]}},"additionalProperties":false}"#;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct InstructionsInput {
    #[serde(default)]
    cwd: Option<String>,
}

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

/// Scans rule files and skills for `cwd` (or the daemon's cwd when `None`).
pub(crate) fn scan_host(cwd: Option<PathBuf>) -> Result<Host, String> {
    let asked = cwd.unwrap_or_else(|| PathBuf::from(crate::ride::kernel::sys::env().cwd));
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

/// Returns `host-rules` and optional `skills` sections contributed to `ext/instruction`.
pub(crate) fn host_sections(context_window: Option<u32>) -> Vec<InstructionSection> {
    let host = match scan_host(None) {
        Ok(host) => host,
        Err(err) => {
            eprintln!("warning: host instructions not read: {err}");
            return Vec::new();
        }
    };
    let (rules, skills) = host_paragraphs(&host, 0, context_window);
    let mut out = vec![InstructionSection {
        id: "host-rules".into(),
        priority: 20,
        content: rules,
    }];
    if let Some(content) = skills {
        out.push(InstructionSection {
            id: "skills".into(),
            priority: 30,
            content,
        });
    }
    out
}

pub(crate) fn instructions_spec() -> ToolSpec {
    ToolSpec {
        name: INSTRUCTIONS_TOOL_NAME.into(),
        description: INSTRUCTIONS_DESC.into(),
        input_schema_json: INSTRUCTIONS_SCHEMA.into(),
        display: Some(ToolDisplayMeta {
            verb: Some("instructions".into()),
            style: ToolDisplayStyle::Prose,
            tail_preview: false,
            summary_key: None,
            location_key: None,
        }),
    }
}

pub(crate) fn execute_instructions(arguments_json: &str) -> ToolExecuteResponse {
    let result = match serde_json::from_str::<InstructionsInput>(arguments_json) {
        Ok(input) => render_for_cwd(input.cwd.map(PathBuf::from)),
        Err(err) => Err(format!("invalid instructions arguments: {err}")),
    };
    crate::answered(result.map(|text| vec![ContentBlock::Text(text)]))
}

fn render_for_cwd(cwd: Option<PathBuf>) -> Result<String, String> {
    let host = scan_host(cwd)?;
    let (mut text, skills) = host_paragraphs(&host, 0, None);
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

pub(crate) fn host_paragraphs(
    host: &Host,
    taken: usize,
    context_window: Option<u32>,
) -> (String, Option<String>) {
    let rules = rules_text(host);
    let overhead = rules.chars().count() + 4;
    let left = PROMPT_MAX_CHARS.saturating_sub(taken.saturating_add(overhead));
    (rules, skills_text(host, left, context_window))
}

fn rules_text(host: &Host) -> String {
    let mut text = format!("## 本机规则\ncwd: {}\n", host.cwd.display());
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

fn skills_text(host: &Host, room: usize, context_window: Option<u32>) -> Option<String> {
    if host.skills.is_empty() {
        return None;
    }
    let window = match context_window {
        Some(known) if known != 0 => (u64::from(known) * 2 / 100) as usize,
        _ => SKILLS_MAX_CHARS,
    };
    let room = room.min(window);
    if room == 0 {
        return None;
    }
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
        let (text, skills) = host_paragraphs(&host, 0, None);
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
        let (_, Some(long_list)) = host_paragraphs(&host, 0, None) else {
            panic!("expected skills list");
        };
        assert!(long_list.chars().count() <= SKILLS_MAX_CHARS);
        assert!(long_list.contains("未列出"));

        let small = Host {
            cwd: PathBuf::from("/work"),
            rules: Vec::new(),
            skills: skills_of(12, 300),
        };
        let (_, Some(windowed)) = host_paragraphs(&small, 0, Some(100_000)) else {
            panic!("expected windowed skills");
        };
        assert!(windowed.chars().count() <= 2_000);
        assert!(windowed.contains("未列出"));
    }
}
