//! 8ms paste-burst coalescer turning rapid plain-character bursts into `HostInput::Paste`.

use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::input::HostInput;

const BURST_WINDOW: Duration = Duration::from_millis(8);
const MIN_BURST_CHARS: usize = 3;

#[derive(Debug, Default)]
pub struct PasteBurst {
    held: Vec<KeyEvent>,
    chars: String,
    last_at: Option<Instant>,
    active: bool,
}

impl PasteBurst {
    pub fn next_deadline(&self) -> Option<Instant> {
        let last = self.last_at?;
        if self.active || !self.held.is_empty() {
            Some(last + BURST_WINDOW + Duration::from_millis(1))
        } else {
            None
        }
    }

    pub fn is_pending(&self) -> bool {
        self.active || !self.held.is_empty()
    }

    /// Feeds one key event into the burst detector, returning any ready events
    /// that must be emitted immediately before holding or buffering continues.
    pub fn push_key(&mut self, key: KeyEvent, now: Instant) -> Vec<HostInput> {
        let is_plain = matches!(key.code, KeyCode::Char(_))
            && (key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT);

        if is_plain && let KeyCode::Char(ch) = key.code {
            let within = self
                .last_at
                .is_some_and(|prev| now.duration_since(prev) <= BURST_WINDOW);
            self.last_at = Some(now);

            if self.active && within {
                self.chars.push(ch);
                return Vec::new();
            }
            if !self.active && within && !self.held.is_empty() {
                self.active = true;
                self.held.push(key);
                self.chars.push(ch);
                return Vec::new();
            }

            let ready = self.flush_all();
            self.last_at = Some(now);
            self.held.push(key);
            self.chars.push(ch);
            return ready;
        }

        if self.active
            && matches!(key.code, KeyCode::Enter)
            && key.modifiers.is_empty()
            && self
                .last_at
                .is_some_and(|prev| now.duration_since(prev) <= BURST_WINDOW)
        {
            self.last_at = Some(now);
            self.chars.push('\n');
            return Vec::new();
        }

        let mut ready = self.flush_all();
        ready.push(HostInput::Key(key));
        ready
    }

    /// Flushes buffered input if the 8ms idle deadline has elapsed.
    pub fn flush_due(&mut self, now: Instant) -> Vec<HostInput> {
        let Some(last) = self.last_at else {
            return Vec::new();
        };
        if now.duration_since(last) <= BURST_WINDOW {
            return Vec::new();
        }
        self.flush_all()
    }

    /// Forces emission of whatever is currently buffered (as `Paste` or `Key`s).
    pub fn flush_all(&mut self) -> Vec<HostInput> {
        self.last_at = None;
        let held = std::mem::take(&mut self.held);
        let chars = std::mem::take(&mut self.chars);
        let was_active = std::mem::replace(&mut self.active, false);

        if was_active && (chars.chars().count() >= MIN_BURST_CHARS || chars.contains('\n')) {
            return vec![HostInput::Paste(chars)];
        }
        held.into_iter().map(HostInput::Key).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn char_key(ch: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE)
    }

    #[test]
    fn merges_fast_burst_into_paste_and_preserves_slow_typing_as_keys() {
        let mut burst = PasteBurst::default();
        let t0 = Instant::now();

        assert!(burst.push_key(char_key('a'), t0).is_empty());
        assert!(burst.flush_due(t0 + Duration::from_millis(20)).len() == 1);

        let t1 = t0 + Duration::from_millis(30);
        assert!(burst.push_key(char_key('p'), t1).is_empty());
        assert!(
            burst
                .push_key(char_key('a'), t1 + Duration::from_millis(2))
                .is_empty()
        );
        assert!(
            burst
                .push_key(char_key('s'), t1 + Duration::from_millis(4))
                .is_empty()
        );
        assert!(
            burst
                .push_key(
                    KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                    t1 + Duration::from_millis(6)
                )
                .is_empty()
        );
        assert!(
            burst
                .push_key(char_key('t'), t1 + Duration::from_millis(7))
                .is_empty()
        );

        let flushed = burst.flush_due(t1 + Duration::from_millis(20));
        assert_eq!(flushed, vec![HostInput::Paste("pas\nt".to_string())]);
    }

    #[test]
    fn two_fast_chars_fall_back_to_individual_keys() {
        let mut burst = PasteBurst::default();
        let t0 = Instant::now();
        assert!(burst.push_key(char_key('h'), t0).is_empty());
        assert!(
            burst
                .push_key(char_key('i'), t0 + Duration::from_millis(2))
                .is_empty()
        );
        let out = burst.flush_due(t0 + Duration::from_millis(15));
        assert_eq!(out.len(), 2);
        assert!(matches!(out[0], HostInput::Key(_)));
        assert!(matches!(out[1], HostInput::Key(_)));
    }
}
