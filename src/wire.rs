//! Lines and counted bytes over the connection the box hands us.

use wit_bindgen::{StreamReader, StreamResult, StreamWriter};

pub const CLOSED: &str = "the mail server closed the connection";

pub struct Lines {
    rx: StreamReader<u8>,
    buf: Vec<u8>,
    at: usize,
    closed: bool,
}

impl Lines {
    pub fn new(rx: StreamReader<u8>) -> Self {
        Lines {
            rx,
            buf: Vec::new(),
            at: 0,
            closed: false,
        }
    }

    async fn fill(&mut self) -> Result<(), String> {
        if self.closed {
            return Err(CLOSED.into());
        }
        if self.at > 0 && self.at == self.buf.len() {
            self.buf.clear();
            self.at = 0;
        }
        let (result, chunk) = self.rx.read(Vec::with_capacity(16 * 1024)).await;
        self.buf.extend_from_slice(&chunk);
        if matches!(result, StreamResult::Dropped) {
            self.closed = true;
            if chunk.is_empty() {
                return Err(CLOSED.into());
            }
        }
        // A mailbox is not allowed to fill the connector's memory.
        if self.buf.len() - self.at > 8 * 1024 * 1024 {
            return Err("the mail server sent more than this connector takes at once".into());
        }
        Ok(())
    }

    pub async fn line(&mut self) -> Result<String, String> {
        loop {
            if let Some(end) = self.buf[self.at..].windows(2).position(|w| w == b"\r\n") {
                let line = String::from_utf8_lossy(&self.buf[self.at..self.at + end]).into_owned();
                self.at += end + 2;
                return Ok(line);
            }
            self.fill().await?;
        }
    }

    /// The next `n` bytes. They are copied out as they arrive, so that a
    /// long stretch never sits here twice.
    pub async fn bytes(&mut self, n: usize) -> Result<Vec<u8>, String> {
        let mut out = Vec::with_capacity(n);
        loop {
            let have = (self.buf.len() - self.at).min(n - out.len());
            out.extend_from_slice(&self.buf[self.at..self.at + have]);
            self.at += have;
            if out.len() == n {
                return Ok(out);
            }
            self.fill().await?;
        }
    }
}

pub async fn send(tx: &mut StreamWriter<u8>, bytes: Vec<u8>) -> Result<(), String> {
    if tx.write_all(bytes).await.is_empty() { Ok(()) } else { Err(CLOSED.into()) }
}
