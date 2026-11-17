use ratatui::style::Style;
use ratatui::text::{Line, Span};

use crate::text::tildify;
use crate::theme::{BG, RIDE_ORANGE, RIDE_ORANGE_DIM, SLASH_MUTED, TEXT_FG};

#[derive(Debug, Clone, PartialEq, Hash)]
pub struct HelpCard {
    pub workspace: String,
    pub agent_name: String,
    pub agent_model: String,
    /// Each command a line can name: how it is called, and what it does.
    pub commands: Vec<(String, String)>,
}

fn card_inner_width(rows: &[String]) -> usize {
    rows.iter()
        .map(|r| r.chars().count().max(1))
        .chain([48usize])
        .max()
        .unwrap_or(48)
        .clamp(40, 72)
}

/// What the composer's keys are, said once. A key that stops being handled
/// stops being named here with it: the card is read by someone trying to make
/// the client do something, and a key that does nothing is worse than no key.
pub const SHORTCUTS: [&str; 2] = [
    "9. Click a THINKING, tool, or progress header to open just that block,",
    "   and click it again to fold it: each one turns over on its own.",
];

pub fn lines(data: &HelpCard) -> Vec<Line<'static>> {
    let border = Style::new().fg(RIDE_ORANGE).bg(BG);
    let dim = Style::new().fg(RIDE_ORANGE_DIM).bg(BG);
    let muted = Style::new().fg(SLASH_MUTED).bg(BG);
    let body = Style::new().fg(TEXT_FG).bg(BG);

    let agent_line = format!("agent  {} · {}", data.agent_name, data.agent_model);
    let cwd_line = format!("cwd  {}", tildify(&data.workspace));
    let inner = card_inner_width(&[
        "* Welcome to Ride!".to_string(),
        "/help for help, /new to start a fresh agent".to_string(),
        cwd_line.clone(),
        agent_line.clone(),
    ]);

    let card_row = |text: &str, style: Style| {
        let pad_right = (inner + 1).saturating_sub(text.chars().count()).max(1);
        Line::from(vec![
            Span::styled("│ ", border),
            Span::styled(text.to_string(), style),
            Span::styled(" ".repeat(pad_right), border),
            Span::styled("│", border),
        ])
    };
    let top = Line::from(Span::styled(format!("╭{}╮", "─".repeat(inner + 2)), border));
    let bottom = Line::from(Span::styled(format!("╰{}╯", "─".repeat(inner + 2)), border));
    let card = vec![
        top,
        card_row("* Welcome to Ride!", body),
        card_row("", body),
        card_row("/help for help, /new to start a fresh agent", muted),
        card_row("", body),
        card_row(&cwd_line, dim),
        card_row(&agent_line, dim),
        bottom,
    ];

    let usage_w = data
        .commands
        .iter()
        .map(|(usage, _)| usage.chars().count())
        .max()
        .unwrap_or(0);
    let tip = |text: &str| Line::from(Span::styled(format!("  {text}"), muted));
    let mut out = card;
    out.push(Line::from(Span::styled(
        "※ Commands (type / to pick one):",
        muted,
    )));
    for (usage, description) in &data.commands {
        out.push(tip(&format!("{usage:<usage_w$}  {description}")));
    }
    out.push(Line::from(""));
    out.push(Line::from(Span::styled("※ Input shortcuts:", muted)));
    out.push(tip("1. Enter — send the message."));
    out.push(tip(
        "2. Shift+Enter / Ctrl+Enter / Ctrl+J — insert a new line.",
    ));
    out.push(tip(
        "3. Ctrl+W — delete a word; Ctrl+U — delete to line start.",
    ));
    out.push(tip("4. Ctrl+A / Ctrl+E — jump to line start / end."));
    out.push(tip("5. Alt+B / Alt+F — jump back / forward by word."));
    out.push(tip(
        "6. ↑ / ↓ — recall input history; ↑ on empty input takes back",
    ));
    out.push(tip("   the newest queued message to edit."));
    out.push(tip(
        "7. Ctrl+V / Alt+V — attach an image from the clipboard (screenshot);",
    ));
    out.push(tip(
        "   pasting an image file path attaches it too. Backspace on empty",
    ));
    out.push(tip("   input removes the last attachment."));
    out.push(tip(
        "8. ← (empty input) — open the agent picker; Esc — leave.",
    ));
    for line in SHORTCUTS {
        out.push(tip(line));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A key the card names is a key the composer answers: `Ctrl+T` and
    /// `Ctrl+O` folded every thought and every card until they were taken
    /// out, and the card went on naming them, so a reader pressed them and
    /// nothing happened.
    #[test]
    fn the_card_names_no_key_that_is_no_longer_handled() {
        let named = SHORTCUTS.join(" ");
        for gone in ["Ctrl+T", "Ctrl+O"] {
            assert!(
                !named.contains(gone),
                "the card still names {gone}, which the composer no longer handles"
            );
        }
    }

    /// What the card does say is the way in that is left: a header, clicked.
    #[test]
    fn the_card_says_a_header_is_what_opens_a_block() {
        let named = SHORTCUTS.join(" ");
        assert!(
            named.contains("Click a THINKING, tool, or progress header"),
            "{named}"
        );
    }
}
