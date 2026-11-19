use tokio::sync::watch;

/// A frame rarely fills less than this, and growing to it byte by byte is
/// what the old writer did: one buffer handed over per frame, a fresh one of
/// this size waiting behind it.
const FRAME_BUF: usize = 16 * 1024;

/// A frame's own synchronized-output markers, written through the backend's
/// `Write` around each draw. Crossterm itself never emits DEC 2026, so these
/// two sequences belong to the frame loop alone — seeing one is how the
/// writer knows a frame is being drawn.
const FRAME_BEGIN: &[u8] = b"\x1b[?2026h";
const FRAME_END: &[u8] = b"\x1b[?2026l";

pub struct ChannelWriter {
    tx: std::sync::mpsc::Sender<Vec<u8>>,
    /// Counts up as a batch is handed to the writer thread and down as it
    /// lands: the count the frame loop watches, so a slow terminal never
    /// lets a backlog of stale frames pile up behind it.
    pending: watch::Sender<usize>,
    buf: Vec<u8>,
    /// Set between a frame's markers. Every flush inside the frame — the
    /// draw's own, and the one each crossterm `execute!` (cursor show, hide,
    /// move, a resize's clear) forces — is swallowed into the buffer, so
    /// nothing of the frame escapes the synchronized update it ends with.
    syncing: bool,
}

impl ChannelWriter {
    pub fn new(tx: std::sync::mpsc::Sender<Vec<u8>>, pending: watch::Sender<usize>) -> Self {
        Self {
            tx,
            pending,
            buf: Vec::with_capacity(FRAME_BUF),
            syncing: false,
        }
    }
}

impl std::io::Write for ChannelWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.ends_with(FRAME_BEGIN) {
            self.syncing = true;
        } else if bytes.ends_with(FRAME_END) {
            self.syncing = false;
        }
        self.buf.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        // Inside a frame nothing is sent: the flushes the draw and its
        // commands force only grow the buffer. Outside one, the buffered
        // bytes leave whole — and the buffer keeps its capacity.
        if self.syncing || self.buf.is_empty() {
            return Ok(());
        }
        let bytes = self.buf.clone();
        self.buf.clear();
        self.hand(bytes)
    }
}

impl ChannelWriter {
    /// Hands one buffer to the writer thread, counted first: the byte stream
    /// itself is never dropped — only a frame the terminal has not caught up
    /// to yet.
    fn hand(&mut self, bytes: Vec<u8>) -> std::io::Result<()> {
        self.pending.send_modify(|count| *count += 1);
        if self.tx.send(bytes).is_err() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "writer thread died",
            ));
        }
        Ok(())
    }
}
