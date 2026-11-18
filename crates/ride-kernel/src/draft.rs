//! A draft as a line on a screen reads it.
//!
//! What a draft holds is its words and the media it carries. What a screen
//! shows is those words, with a `[image]` stand-in for each picture — and
//! that rendering lives here, once, because both screens read the same draft:
//! the TUI's inbox panel and the GUI's state feed each drew it for themselves
//! before, and the two had already drifted apart from the value they were
//! drawing.
//!
//! It lives beside the value rather than in it. A draft's `text` is what its
//! sender wrote, which is what a take-back puts back in the composer and what
//! a send is matched against once it lands; a `[image]` written into it is a
//! screen's reading of `media`, stored where the words belong.

use crate::view::MessageDraft;

impl MessageDraft {
    /// What a screen reads for this draft, one thing a line: its words when
    /// it has any, then a `[image]` stand-in for each picture it carries.
    pub fn draft_text(&self) -> String {
        let mut parts: Vec<&str> = Vec::new();
        if !self.text.trim().is_empty() {
            parts.push(&self.text);
        }
        parts.extend(std::iter::repeat_n("[image]", self.media.len()));
        parts.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(text: &str, images: usize) -> MessageDraft {
        MessageDraft {
            text: text.to_string(),
            media: (0..images).map(|n| format!("asset:{n}.png")).collect(),
        }
    }

    /// A message of words alone reads as those words.
    #[test]
    fn words_alone_read_as_their_words() {
        assert_eq!(draft("hello", 0).draft_text(), "hello");
    }

    /// A picture alone is one stand-in, not two: the picture is `media`, and
    /// the stand-in is a screen's reading of it — one, either way.
    #[test]
    fn one_picture_alone_is_one_stand_in() {
        assert_eq!(draft("", 1).draft_text(), "[image]");
    }

    /// Pictures alone stand one a line, as many as there are.
    #[test]
    fn three_pictures_alone_stand_one_a_line() {
        assert_eq!(draft("", 3).draft_text(), "[image]\n[image]\n[image]");
    }

    /// Words and a picture read as both, the words first.
    #[test]
    fn words_and_a_picture_read_as_both() {
        assert_eq!(draft("看这个", 1).draft_text(), "看这个\n[image]");
    }

    /// Nothing at all reads as nothing: a draft a screen shows empty.
    #[test]
    fn nothing_reads_as_nothing() {
        assert_eq!(draft("", 0).draft_text(), "");
    }
}
