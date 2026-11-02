use std::sync::OnceLock;
use std::time::{Duration, Instant};

pub const SPINNER_FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

pub const SPINNER_INTERVAL: Duration = Duration::from_millis(100);

pub fn frame_at(t: usize) -> &'static str {
    SPINNER_FRAMES[t % SPINNER_FRAMES.len()]
}

pub fn frame_now() -> &'static str {
    static ANCHOR: OnceLock<Instant> = OnceLock::new();
    let t = ANCHOR.get_or_init(Instant::now).elapsed().as_millis() / SPINNER_INTERVAL.as_millis();
    frame_at(t as usize)
}
