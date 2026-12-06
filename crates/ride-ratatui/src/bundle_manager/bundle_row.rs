//! One installed bundle as two rows of the framed list: what it is and whether
//! it runs, then the one thing a reader needs to know about it — why it is not
//! running, or what it brings.
//!
//! The state word and its colour are decided here and nowhere else: the
//! manager, the CLI, and the GUI all read the same `BundleView`, so a bundle
//! that says "approval needed" in one screen says it in all of them.

use ratatui::style::Style;
use ratatui::text::Span;

use ride_kernel::bundle::{BundleSource, BundleView, permission_name};

use crate::framed_list::{Item, Row};
use crate::theme::{BG, CODE_FG, ERROR_FG, MUTED_FG, TEXT_FG, TOOL_WARN_FG};

/// The trailing row that opens the install form. The NUL prefix keeps it from
/// colliding with a bundle name, which is restricted to lowercase letters,
/// digits, `.`, `_`, and `-`.
pub fn install_row() -> Item {
    vec![Row::new(vec![Span::styled(
        "+ install bundle".to_string(),
        Style::new().fg(MUTED_FG).bg(BG),
    )])]
}

/// One bundle's two rows.
pub fn item(view: &BundleView) -> Item {
    let failed = view.last_error.is_some();
    let pending = !view.pending.is_empty();
    let (mark, colour) = if failed {
        ("!", ERROR_FG)
    } else if pending {
        ("!", TOOL_WARN_FG)
    } else if view.enabled {
        ("●", CODE_FG)
    } else {
        ("○", MUTED_FG)
    };
    let (status, status_colour) = if failed {
        ("error", ERROR_FG)
    } else if pending {
        ("approval needed", TOOL_WARN_FG)
    } else if view.enabled {
        ("running", CODE_FG)
    } else {
        ("disabled", MUTED_FG)
    };
    let head = Row::new(vec![
        Span::styled(format!("{mark} "), Style::new().fg(colour)),
        Span::styled(view.name.clone(), Style::new().fg(TEXT_FG)),
        Span::styled(format!(" v{}", view.version), Style::new().fg(MUTED_FG)),
    ])
    .right(vec![Span::styled(
        status.to_string(),
        Style::new().fg(status_colour),
    )]);
    vec![head, Row::new(vec![detail(view)])]
}

/// The second row: the failure, else the pending permissions, else the modules.
fn detail(view: &BundleView) -> Span<'static> {
    if let Some(error) = &view.last_error {
        return Span::styled(format!("  ERROR: {error}"), Style::new().fg(ERROR_FG));
    }
    if !view.pending.is_empty() {
        let names: Vec<&str> = view
            .pending
            .iter()
            .map(|permission| permission_name(*permission))
            .collect();
        return Span::styled(
            format!("  pending: {}", names.join(", ")),
            Style::new().fg(TOOL_WARN_FG),
        );
    }
    let source = match &view.source {
        BundleSource::Remote {
            spec,
            tag: Some(tag),
            ..
        } => format!(" · {spec} ({tag})"),
        BundleSource::Remote {
            spec, tag: None, ..
        } => format!(" · {spec}"),
        BundleSource::Binary => String::new(),
    };
    Span::styled(
        format!("  modules: {}{source}", view.modules.join(", ")),
        Style::new().fg(MUTED_FG),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ride_kernel::DangerousPermission;

    fn view() -> BundleView {
        BundleView {
            name: "hello-bundle".into(),
            version: "0.1.0".into(),
            enabled: true,
            declared: Vec::new(),
            approved: Vec::new(),
            pending: Vec::new(),
            modules: vec!["hello-bundle".into()],
            essential: false,
            order: 1,
            source: BundleSource::Binary,
            installed_at: "now".into(),
            last_error: None,
        }
    }

    fn text(item: &Item) -> String {
        item.iter()
            .flat_map(|row| row.left.iter())
            .map(|span| span.content.as_ref())
            .collect()
    }

    #[test]
    fn a_running_bundle_says_so_and_names_its_modules() {
        let text = text(&item(&view()));
        assert!(text.contains("● hello-bundle v0.1.0"), "{text}");
        assert!(text.contains("modules: hello-bundle"), "{text}");
    }

    #[test]
    fn a_pending_permission_outranks_the_state_word() {
        let mut view = view();
        view.enabled = false;
        view.pending = vec![DangerousPermission::HostFs];
        let text = text(&item(&view));
        assert!(text.contains("! hello-bundle"), "{text}");
        assert!(text.contains("pending: host_fs"), "{text}");
    }

    #[test]
    fn an_error_is_the_second_row_and_says_error() {
        let mut view = view();
        view.last_error = Some("init failed".into());
        let text = text(&item(&view));
        assert!(text.contains("ERROR: init failed"), "{text}");
    }

    #[test]
    fn a_remote_bundle_shows_its_source_in_the_second_row() {
        let mut view = view();
        view.source = BundleSource::Remote {
            spec: "owner/repo".into(),
            url: "https://example.com/demo.zip".into(),
            tag: Some("v0.2.0".into()),
            sha256: "abc".into(),
        };
        let text = text(&item(&view));
        assert!(
            text.contains("modules: hello-bundle · owner/repo (v0.2.0)"),
            "{text}"
        );
    }
}
