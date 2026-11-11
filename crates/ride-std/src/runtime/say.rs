//! Character narration and dialogue segments, including unfinished streamed tags.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextSegment {
    Narration(String),
    Say {
        name: String,
        body: String,
        closed: bool,
    },
}

/// Splits `<say name="...">...</say>` dialogue from narration without merging
/// separate speeches, even when they belong to the same character.
pub fn split_say_segments(text: &str) -> Vec<TextSegment> {
    let mut segments = Vec::new();
    let mut rest = text;

    while let Some(start) = rest.find("<say") {
        let after_say = &rest[start + 4..];
        let valid_tag = after_say
            .chars()
            .next()
            .is_some_and(|c| c == '>' || c.is_whitespace());
        if !valid_tag {
            let prefix = &rest[..start + 4];
            push_narration(&mut segments, prefix);
            rest = after_say;
            continue;
        }

        push_narration(&mut segments, &rest[..start]);
        let tag_slice = &rest[start..];
        let Some(gt_offset) = tag_slice.find('>') else {
            // The streamed header is incomplete; hide it until its body starts.
            return segments;
        };
        let name = extract_say_name(&tag_slice[4..gt_offset]);
        let after_open = &tag_slice[gt_offset + 1..];
        if let Some(end_offset) = after_open.find("</say>") {
            let body = after_open[..end_offset].trim().to_string();
            if !body.is_empty() || !name.is_empty() {
                segments.push(TextSegment::Say {
                    name,
                    body,
                    closed: true,
                });
            }
            rest = &after_open[end_offset + 6..];
        } else {
            let body = strip_partial_close_tag(after_open).trim().to_string();
            segments.push(TextSegment::Say {
                name,
                body,
                closed: false,
            });
            return segments;
        }
    }
    push_narration(&mut segments, rest);
    segments
}

fn push_narration(segments: &mut Vec<TextSegment>, raw: &str) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return;
    }
    if let Some(TextSegment::Narration(prev)) = segments.last_mut() {
        prev.push_str("\n\n");
        prev.push_str(trimmed);
    } else {
        segments.push(TextSegment::Narration(trimmed.to_string()));
    }
}

fn extract_say_name(header: &str) -> String {
    let header = header.trim();
    if let Some(idx) = header.find("name") {
        let after = header[idx + 4..].trim_start();
        if let Some(after_eq) = after.strip_prefix('=') {
            let after_eq = after_eq.trim_start();
            if let Some(quote) = after_eq.chars().next().filter(|&c| c == '"' || c == '\'') {
                let inner = &after_eq[1..];
                if let Some(end) = inner.find(quote) {
                    return inner[..end].trim().to_string();
                }
            } else {
                return after_eq
                    .chars()
                    .take_while(|c| !c.is_whitespace() && *c != '/')
                    .collect();
            }
        }
    }
    String::new()
}

fn strip_partial_close_tag(s: &str) -> &str {
    const CLOSE: &str = "</say>";
    for len in (1..CLOSE.len()).rev() {
        if s.ends_with(&CLOSE[..len]) {
            return &s[..s.len() - len];
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_interleaved_narration_and_say_blocks() {
        let input = "Sophy adjusts her hat.\n\n<say name=\"Sophy\">\nLeave this experiment to me!\n</say>\n\nShe waves her wand.";
        assert_eq!(
            split_say_segments(input),
            vec![
                TextSegment::Narration("Sophy adjusts her hat.".into()),
                TextSegment::Say {
                    name: "Sophy".into(),
                    body: "Leave this experiment to me!".into(),
                    closed: true,
                },
                TextSegment::Narration("She waves her wand.".into()),
            ]
        );
    }

    #[test]
    fn handles_streaming_unclosed_say_block() {
        assert_eq!(
            split_say_segments("The door opens.\n<say name='Sophy'>Hello partne</sa"),
            vec![
                TextSegment::Narration("The door opens.".into()),
                TextSegment::Say {
                    name: "Sophy".into(),
                    body: "Hello partne".into(),
                    closed: false,
                },
            ]
        );
    }

    #[test]
    fn separate_speeches_stay_separate_and_unfinished_headers_are_hidden() {
        let segments =
            split_say_segments("<say name='S'>one</say><say name='S'>two</say><say name=");
        assert_eq!(segments.len(), 2);
        assert!(
            matches!(&segments[0], TextSegment::Say { body, closed: true, .. } if body == "one")
        );
        assert!(
            matches!(&segments[1], TextSegment::Say { body, closed: true, .. } if body == "two")
        );
    }
}
