//! The prompt made whole. Pure: it orders the paragraphs it is handed, bounds
//! the ones the host supplies and joins them, without reading a file or
//! calling the bus. Lengths are characters, not bytes.

use crate::ride::std_workspace::ext::InstructionSection;
use crate::rules::Read;
use crate::skills::{self, Skill};
use std::path::PathBuf;

/// The identity, the first paragraph of every system prompt.
const IDENTITY: &str = "你是 Ride 中的一个智能体。Ride 是一个多智能体工作区运行时。\n思考和推理过程使用中文；工具名、参数名、协议标记和输出格式保持原样。";

/// The most the rule files take together, in characters.
const RULES_MAX_CHARS: usize = 32 * 1024;
/// The most the whole prompt takes, in characters.
const PROMPT_MAX_CHARS: usize = 48 * 1024;
/// The most the skills take when the model's window is unknown.
const SKILLS_MAX_CHARS: usize = 8_000;
/// What a description is cut to before any skill is left out.
const DESCRIPTION_CHARS: usize = 200;

/// What the host says to an agent working in `cwd`, every path the one to
/// show the model.
pub(crate) struct Host {
    pub(crate) cwd: PathBuf,
    pub(crate) rules: Vec<Read>,
    pub(crate) skills: Vec<Skill>,
}

/// The prompt made whole: the identity, the bundles' paragraphs and the
/// host's, each in the order `priority` then `id` says, and the paragraphs
/// joined by a blank line. `sections` comes back in that final order. The
/// host's paragraphs are bounded by what the other paragraphs already take
/// and by the model's window.
pub(crate) fn finish(
    mut sections: Vec<InstructionSection>,
    host: Option<&Host>,
    context_window: Option<u32>,
) -> (Vec<InstructionSection>, String) {
    sections.push(InstructionSection {
        id: "ride".into(),
        priority: 0,
        content: IDENTITY.into(),
    });
    if let Some(host) = host {
        let taken = sections
            .iter()
            .map(|section| section.content.chars().count())
            .sum::<usize>()
            + 2 * sections.len().saturating_sub(1);
        let (rules, skills) = host_paragraphs(host, taken, context_window);
        sections.push(InstructionSection {
            id: "host-rules".into(),
            priority: 20,
            content: rules,
        });
        if let Some(content) = skills {
            sections.push(InstructionSection {
                id: "skills".into(),
                priority: 30,
                content,
            });
        }
    }
    sections.sort_by(|a, b| a.priority.cmp(&b.priority).then(a.id.cmp(&b.id)));
    let prompt = sections
        .iter()
        .map(|section| section.content.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");
    (sections, prompt)
}

/// The host's two paragraphs with the limits applied: the rule files, then
/// the skills. `taken` is how many characters the rest of the prompt holds
/// — the identity and the bundles' paragraphs — so the skills get no more
/// than the whole prompt may hold beyond them and the rule files.
pub(crate) fn host_paragraphs(
    host: &Host,
    taken: usize,
    context_window: Option<u32>,
) -> (String, Option<String>) {
    let rules = rules_text(host);
    // The blank lines before the rules and before the skills are part of the
    // joined prompt too.
    let overhead = rules.chars().count() + 4;
    let left = PROMPT_MAX_CHARS.saturating_sub(taken.saturating_add(overhead));
    (rules, skills_text(host, left, context_window))
}

/// The rule files under their heading: where the agent works, then one block
/// per file, in reading order. The room goes to the nearest files first; the
/// first that does not fit is cut with a note that says what is unread, and
/// the files beyond it are left out and counted in that note.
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

/// The bodies that fit, nearest file first, and the one file that was cut:
/// its index and the characters left unread. A body that does not fit gets
/// the room that is left, which may be nothing.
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

/// The skills under their heading; `None` when there are none or nothing is
/// left for them. Descriptions are cut first, then the farthest skills are
/// left out one by one, with a closing line that says how many.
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

/// The catalog, with the closing line when skills were left out.
fn catalog(skills: &[Skill], left_out: usize) -> String {
    let mut text = skills::skills_catalog(skills);
    if left_out > 0 {
        text.push_str(&format!(
            "\n（另有 {left_out} 个技能未列出，用 instructions 工具查看。）"
        ));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::{Host, IDENTITY};
    use crate::ride::std_workspace::ext::InstructionSection;
    use crate::rules::Read;
    use crate::skills::{self, Skill};
    use std::path::PathBuf;

    fn finish_with(
        sections: Vec<InstructionSection>,
        host: Option<&Host>,
        window: Option<u32>,
    ) -> (Vec<InstructionSection>, String) {
        super::finish(sections, host, window)
    }

    fn section(id: &str, priority: i32, content: &str) -> InstructionSection {
        InstructionSection {
            id: id.into(),
            priority,
            content: content.into(),
        }
    }

    fn rule(path: &str, body: impl Into<String>) -> Read {
        Read {
            path: PathBuf::from(path),
            body: body.into(),
        }
    }

    fn skill(name: &str) -> Skill {
        Skill {
            name: name.into(),
            description: format!("about {name}"),
            path: PathBuf::from(format!("/skills/{name}/SKILL.md")),
        }
    }

    /// Skills arrive in nearest-first order, the way `skills_at` returns them.
    fn skills_of(count: usize, description_len: usize) -> Vec<Skill> {
        (0..count)
            .map(|index| {
                let name = format!("s{index:02}");
                Skill {
                    name,
                    description: "d".repeat(description_len),
                    path: PathBuf::from("/s"),
                }
            })
            .collect()
    }

    fn content<'a>(sections: &'a [InstructionSection], id: &str) -> &'a str {
        sections
            .iter()
            .find(|held| held.id == id)
            .unwrap_or_else(|| panic!("no `{id}` section"))
            .content
            .as_str()
    }

    /// Three or four levels of equally long rule files, in reading order.
    fn rules_host(paths: &[&str], fill: char) -> Host {
        Host {
            cwd: PathBuf::from("/repo/sub/deep"),
            rules: paths
                .iter()
                .map(|path| rule(path, fill.to_string().repeat(12_000)))
                .collect(),
            skills: Vec::new(),
        }
    }

    fn descriptions(text: &str) -> Vec<&str> {
        text.split("<description>")
            .skip(1)
            .filter_map(|part| part.split("</description>").next())
            .collect()
    }

    #[test]
    fn the_identity_leads_and_priority_orders_the_rest() {
        let sections = vec![
            section("extra", 80, "extra's words"),
            section("persona", 10, "persona's words"),
            section("machines", 60, "machines' words"),
        ];
        let (ordered, prompt) = finish_with(sections, None, None);
        let ids: Vec<_> = ordered.iter().map(|item| item.id.as_str()).collect();
        assert_eq!(ids, ["ride", "persona", "machines", "extra"]);
        assert_eq!(
            prompt,
            format!(
                "{}\n\npersona's words\n\nmachines' words\n\nextra's words",
                IDENTITY
            )
        );
    }

    #[test]
    fn a_tie_goes_by_id() {
        let sections = vec![section("zeta", 40, "z"), section("alpha", 40, "a")];
        let (ordered, prompt) = finish_with(sections, None, None);
        let ids: Vec<_> = ordered.iter().map(|item| item.id.as_str()).collect();
        assert_eq!(ids, ["ride", "alpha", "zeta"]);
        assert!(prompt.ends_with("a\n\nz"));
    }

    #[test]
    fn a_host_adds_its_rules_then_its_skills() {
        let host = Host {
            cwd: PathBuf::from("/work/project"),
            rules: vec![
                rule("/work/AGENTS.md", "first"),
                rule("/work/project/AGENTS.md", "second"),
            ],
            skills: vec![skill("alpha")],
        };
        let (ordered, prompt) = finish_with(vec![], Some(&host), None);
        let ids: Vec<_> = ordered.iter().map(|item| item.id.as_str()).collect();
        assert_eq!(ids, ["ride", "host-rules", "skills"]);
        assert_eq!(
            prompt,
            format!(
                "{}\n\n## 本机规则\ncwd: /work/project\n以下是这台机器和这个项目给你的规则，越靠后越具体，冲突时以靠后的为准。\n\n/work/AGENTS.md:\nfirst\n\n/work/project/AGENTS.md:\nsecond\n\n\n## 技能\n{}",
                IDENTITY,
                skills::skills_catalog(&host.skills)
            )
        );
    }

    #[test]
    fn a_host_without_rule_files_has_only_the_heading_and_the_directory() {
        let host = Host {
            cwd: PathBuf::from("/work"),
            rules: Vec::new(),
            skills: Vec::new(),
        };
        let (ordered, _) = finish_with(vec![], Some(&host), None);
        assert_eq!(content(&ordered, "host-rules"), "## 本机规则\ncwd: /work\n");
        let ids: Vec<_> = ordered.iter().map(|item| item.id.as_str()).collect();
        assert_eq!(ids, ["ride", "host-rules"]);
    }

    #[test]
    fn a_host_without_skills_has_no_skills_section() {
        let host = Host {
            cwd: PathBuf::from("/work"),
            rules: vec![rule("/work/AGENTS.md", "body")],
            skills: Vec::new(),
        };
        let (ordered, _) = finish_with(vec![], Some(&host), None);
        let ids: Vec<_> = ordered.iter().map(|item| item.id.as_str()).collect();
        assert_eq!(ids, ["ride", "host-rules"]);
    }

    #[test]
    fn the_nearest_rule_files_get_the_room_first() {
        let host = rules_host(
            &[
                "/repo/AGENTS.md",
                "/repo/sub/AGENTS.md",
                "/repo/sub/deep/AGENTS.md",
            ],
            'x',
        );
        let (ordered, _) = finish_with(vec![], Some(&host), None);
        let text = content(&ordered, "host-rules");
        assert_eq!(
            text.matches('x').count(),
            32 * 1024,
            "the bodies fit exactly"
        );
        assert!(text.contains(&format!(
            "/repo/sub/deep/AGENTS.md:\n{}\n",
            "x".repeat(12_000)
        )));
        assert!(text.contains(&format!("/repo/sub/AGENTS.md:\n{}\n", "x".repeat(12_000))));
        assert!(
            text.contains(&format!(
                "/repo/AGENTS.md:\n{}\n\n[… 已截断，还有 3232 字符未读；用 `read` 读取 /repo/AGENTS.md]\n",
                "x".repeat(8_768)
            )),
            "{text}"
        );
        assert!(
            !text.contains("另有"),
            "nothing was left out beyond the cut file"
        );
    }

    #[test]
    fn a_file_beyond_the_room_is_left_out_and_counted() {
        let host = rules_host(
            &[
                "/home/.agents/AGENTS.md",
                "/repo/AGENTS.md",
                "/repo/sub/AGENTS.md",
                "/repo/sub/deep/AGENTS.md",
            ],
            'y',
        );
        let (ordered, _) = finish_with(vec![], Some(&host), None);
        let text = content(&ordered, "host-rules");
        assert_eq!(text.matches('y').count(), 32 * 1024);
        assert!(
            !text.contains("/home/.agents/AGENTS.md"),
            "the farthest is gone"
        );
        assert!(
            text.contains(
                "[… 已截断，还有 3232 字符未读；另有 1 个文件未收录；用 `read` 读取 /repo/AGENTS.md]"
            ),
            "{text}"
        );
    }

    #[test]
    fn rule_files_within_the_room_are_kept_whole() {
        let host = Host {
            cwd: PathBuf::from("/work"),
            rules: vec![
                rule("/AGENTS.md", "a".repeat(100)),
                rule("/work/AGENTS.md", "b".repeat(100)),
            ],
            skills: Vec::new(),
        };
        let (ordered, _) = finish_with(vec![], Some(&host), None);
        let text = content(&ordered, "host-rules");
        assert!(text.contains(&format!("/AGENTS.md:\n{}\n", "a".repeat(100))));
        assert!(text.contains(&format!("/work/AGENTS.md:\n{}\n", "b".repeat(100))));
        assert!(!text.contains("已截断"), "{text}");
    }

    #[test]
    fn a_list_within_its_room_is_kept_as_it_is() {
        let host = Host {
            cwd: PathBuf::from("/work"),
            rules: Vec::new(),
            skills: vec![skill("alpha"), skill("beta")],
        };
        let (ordered, _) = finish_with(vec![], Some(&host), None);
        let text = content(&ordered, "skills");
        assert_eq!(
            text,
            format!("## 技能\n{}", skills::skills_catalog(&host.skills))
        );
        assert!(!text.contains("未列出"), "{text}");
    }

    #[test]
    fn a_long_list_cuts_its_descriptions_first() {
        let host = Host {
            cwd: PathBuf::from("/work"),
            rules: Vec::new(),
            skills: skills_of(24, 300),
        };
        let (ordered, _) = finish_with(vec![], Some(&host), None);
        let text = content(&ordered, "skills");
        assert_eq!(text.matches("<skill>").count(), 24, "{text}");
        assert!(
            descriptions(text)
                .iter()
                .all(|body| body.chars().count() == 201 && body.ends_with('…'))
        );
        assert!(!text.contains("未列出"), "{text}");
    }

    #[test]
    fn a_list_still_too_long_leaves_out_the_farthest_first() {
        let host = Host {
            cwd: PathBuf::from("/work"),
            rules: Vec::new(),
            skills: skills_of(40, 300),
        };
        let (ordered, _) = finish_with(vec![], Some(&host), None);
        let text = content(&ordered, "skills");
        let kept = text.matches("<skill>").count();
        assert!(text.contains("<name>s00</name>"), "the nearest skill stays");
        assert!(
            text.contains(&format!(
                "（另有 {} 个技能未列出，用 instructions 工具查看。）",
                40 - kept
            )),
            "{text}"
        );
        assert!(text.chars().count() <= 8_000, "the list fits its room");
    }

    #[test]
    fn the_window_decides_the_room() {
        let host = Host {
            cwd: PathBuf::from("/work"),
            rules: Vec::new(),
            skills: skills_of(12, 300),
        };
        let narrow = finish_with(vec![], Some(&host), Some(100_000)).0;
        let text = content(&narrow, "skills");
        assert!(
            text.chars().count() <= 2_000,
            "two percent of the window: {text}"
        );
        assert!(text.contains("<name>s00</name>"), "{text}");
        assert!(text.contains("未列出"), "{text}");
        for window in [Some(0), None] {
            let (ordered, _) = finish_with(vec![], Some(&host), window);
            let text = content(&ordered, "skills");
            assert!(text.chars().count() <= 8_000, "the default room: {text}");
            assert!(text.chars().count() > 2_000, "the default is wider: {text}");
            assert!(!text.contains("未列出"), "{text}");
        }
    }

    #[test]
    fn the_whole_prompt_bounds_the_skills() {
        let host = Host {
            cwd: PathBuf::from("/work"),
            rules: Vec::new(),
            skills: skills_of(12, 300),
        };
        // One bundle paragraph stands for all the other paragraphs: with it,
        // the prompt has only a few hundred characters left for the skills.
        let others = 48 * 1024 - 600 - IDENTITY.chars().count() - 2;
        let (ordered, _) = finish_with(
            vec![section("machines", 60, &"m".repeat(others))],
            Some(&host),
            None,
        );
        let text = content(&ordered, "skills");
        assert!(text.chars().count() <= 600, "only what is left: {text}");
        assert!(text.contains("未列出"), "{text}");

        let others = 48 * 1024 - IDENTITY.chars().count() - 2;
        let (ordered, _) = finish_with(
            vec![section("machines", 60, &"m".repeat(others))],
            Some(&host),
            None,
        );
        assert!(
            !ordered.iter().any(|held| held.id == "skills"),
            "nothing is left when the rest fills the prompt"
        );
    }
}
