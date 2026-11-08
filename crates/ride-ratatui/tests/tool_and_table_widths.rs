use ride_ratatui::chat::tool_card::ToolView;

fn probe<'a>() -> ToolView<'a> {
    ToolView {
        name: "bash",
        category: None,
        verb: Some("run"),
        tag: None,
        target: Some("true"),
        location: None,
        detail: None,
        arguments: Some("true"),
        output: None,
        stderr: None,
        exit_code: Some(0),
        cut: false,
        reference_images: 0,
        anchor: None,
        budget_ms: None,
        elapsed_ms: None,
        running: false,
        unfinished: false,
        failed: false,
    }
}

#[test]
fn tool_call_without_body_keeps_one_gap_under_its_header() {
    let collapsed = probe().lines(80, false);
    assert_eq!(
        collapsed.len(),
        1,
        "a folded card with no answer is its header alone"
    );

    let lines = probe().lines(80, true);
    let rows: Vec<String> = lines
        .iter()
        .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
        .collect();
    assert!(rows.len() >= 2, "an opened card has a body: {rows:?}");
    assert!(
        rows[1].trim().is_empty(),
        "one blank line holds the gap under the header: {rows:?}"
    );
    assert!(
        rows.iter().skip(2).all(|r| !r.trim().is_empty()),
        "nothing blank trails the gap: {rows:?}"
    );
}

#[test]
fn markdown_table_fits_the_available_width() {
    use unicode_width::UnicodeWidthStr as W;
    for width in [20usize, 24, 30, 40, 60] {
        let md = "| aaaaaaaaaa | bbbbbbbbbb | cccccccccc |\n\
                  |------------|------------|------------|\n\
                  | vvvvvvvvvv | wwwwwwwwww | xxxxxxxxxx |\n";
        for line in ride_ratatui::markdown::render_lines(md, width) {
            let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
            let w = W::width(text.trim_end());
            assert!(
                w <= width,
                "table line is {w} wide but the block is {width}: {text:?}"
            );
        }
    }
}
