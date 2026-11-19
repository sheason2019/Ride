use tokio::sync::watch;

pub struct ChannelWriter {
    tx: std::sync::mpsc::Sender<Vec<u8>>,
    /// Counts up as a batch is handed to the writer thread and down as it
    /// lands: the count the frame loop watches, so a slow terminal never
    /// lets a backlog of stale frames pile up behind it.
    pending: watch::Sender<usize>,
    buf: Vec<u8>,
}

impl ChannelWriter {
    pub fn new(tx: std::sync::mpsc::Sender<Vec<u8>>, pending: watch::Sender<usize>) -> Self {
        Self {
            tx,
            pending,
            buf: Vec::new(),
        }
    }
}

impl std::io::Write for ChannelWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.buf.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        if !self.buf.is_empty() {
            let bytes = std::mem::take(&mut self.buf);
            // Counted before the send: the byte stream itself is never
            // dropped — only a frame the terminal has not caught up to yet.
            self.pending.send_modify(|count| *count += 1);
            if self.tx.send(bytes).is_err() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "writer thread died",
                ));
            }
        }
        Ok(())
    }
}
