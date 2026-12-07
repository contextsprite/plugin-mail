//! Just enough SMTP to hand one message to a submission server over TLS.

use base64::Engine;
use wit_bindgen::{StreamReader, StreamWriter};

use crate::wire::{self, Lines};

pub struct Session {
    lines: Lines,
    tx: StreamWriter<u8>,
}

impl Session {
    pub fn new(rx: StreamReader<u8>, tx: StreamWriter<u8>) -> Self {
        Session { lines: Lines::new(rx), tx }
    }

    /// Read one reply, which may run over several lines (`250-...`, `250 ...`).
    async fn reply(&mut self) -> Result<(u16, String), String> {
        let mut text = String::new();
        loop {
            let line = self.lines.line().await?;
            let code = line
                .get(..3)
                .and_then(|c| c.parse().ok())
                .ok_or(format!("that does not look like a mail server: {line}"))?;
            text.push_str(line.get(4..).unwrap_or(""));
            if line.as_bytes().get(3) != Some(&b'-') {
                return Ok((code, text));
            }
            text.push(' ');
        }
    }

    /// Send a command and expect an answer in the 200s or 300s. `what`
    /// names the step in an error, since the command may hold the password.
    async fn step(&mut self, command: &str, what: &str) -> Result<(), String> {
        wire::send(&mut self.tx, format!("{command}\r\n").into_bytes()).await?;
        let (code, text) = self.reply().await?;
        if (200..400).contains(&code) {
            Ok(())
        } else {
            Err(format!("the mail server refused {what}: {code} {text}"))
        }
    }

    pub async fn deliver(&mut self, user: &str, password: &str, from: &str, to: &[String], message: &[u8]) -> Result<(), String> {
        let (code, text) = self.reply().await?;
        if code != 220 {
            return Err(format!("the mail server is not taking mail: {code} {text}"));
        }
        self.step("EHLO sprite.localdomain", "the greeting").await?;
        let login = base64::engine::general_purpose::STANDARD.encode(format!("\0{user}\0{password}"));
        self.step(&format!("AUTH PLAIN {login}"), "the sign-in").await?;
        self.step(&format!("MAIL FROM:<{from}>"), "the sender").await?;
        for address in to {
            self.step(&format!("RCPT TO:<{address}>"), &format!("the recipient {address}")).await?;
        }
        self.step("DATA", "the message").await?;
        // A line that is a lone dot would end the message early.
        let mut body = Vec::with_capacity(message.len() + 16);
        for line in message.split_inclusive(|b| *b == b'\n') {
            if line.first() == Some(&b'.') {
                body.push(b'.');
            }
            body.extend_from_slice(line);
        }
        if !body.ends_with(b"\r\n") {
            body.extend_from_slice(b"\r\n");
        }
        body.extend_from_slice(b".\r\n");
        wire::send(&mut self.tx, body).await?;
        let (code, text) = self.reply().await?;
        if !(200..300).contains(&code) {
            return Err(format!("the mail server did not take the message: {code} {text}"));
        }
        let _ = self.step("QUIT", "the goodbye").await;
        Ok(())
    }
}
