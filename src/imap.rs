//! Just enough IMAP4rev1: LOGIN, LIST, SELECT, UID SEARCH, UID FETCH, IDLE.

use futures::future::{Either, select};
use wit_bindgen::{StreamReader, StreamWriter};

use crate::wire::{self, Lines};

pub struct Session {
    lines: Lines,
    tx: StreamWriter<u8>,
    tag: u32,
    /// The most bytes one counted stretch of an answer may be.
    most: usize,
}

/// The most one counted stretch may be, unless a whole message is asked for.
const MOST: usize = 8 * 1024 * 1024;

/// One message as the server gave it: where it is, and its first bytes.
pub struct Fetched {
    pub uid: u64,
    pub size: u64,
    pub seen: bool,
    pub raw: Vec<u8>,
}

/// One line from the server and the literals (`{n}` bytes) it carried, if
/// any: the one that came as `BODY[TEXT]`, and the first of the others.
struct Reply {
    line: String,
    literal: Vec<u8>,
    text: Vec<u8>,
}

/// A quoted IMAP string.
pub fn quoted(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

fn word_after<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let rest = &line[line.find(key)? + key.len()..];
    Some(rest.split([' ', ')']).next().unwrap_or(""))
}

async fn reply(lines: &mut Lines, most: usize) -> Result<Reply, String> {
    let mut line = lines.line().await?;
    let mut literal = Vec::new();
    let mut text = Vec::new();
    // `... {123}` at the end of a line: 123 raw bytes follow, then more line.
    while let Some(n) = line
        .strip_suffix('}')
        .and_then(|l| l.rsplit_once('{'))
        .and_then(|(_, n)| n.parse::<usize>().ok())
    {
        let of_text = line.rsplit_once('{').is_some_and(|(before, _)| before.trim_end().ends_with("BODY[TEXT]<0>"));
        // A mailbox is not allowed to fill the connector's memory.
        if n > most {
            return Err("the mail server sent more than this connector takes at once".into());
        }
        let data = lines.bytes(n).await?;
        if of_text {
            text = data;
        } else if literal.is_empty() {
            literal = data;
        }
        line.push(' ');
        line.push_str(&lines.line().await?);
    }
    Ok(Reply { line, literal, text })
}

impl Session {
    pub fn new(rx: StreamReader<u8>, tx: StreamWriter<u8>) -> Self {
        Session {
            lines: Lines::new(rx),
            tx,
            tag: 0,
            most: MOST,
        }
    }

    async fn send(&mut self, text: &str) -> Result<(), String> {
        wire::send(&mut self.tx, format!("{text}\r\n").into_bytes()).await
    }

    /// Send a command; return the untagged lines of its answer.
    async fn command(&mut self, text: &str) -> Result<Vec<Reply>, String> {
        self.tag += 1;
        let tag = format!("s{}", self.tag);
        self.send(&format!("{tag} {text}")).await?;
        let mut replies = Vec::new();
        loop {
            let reply = reply(&mut self.lines, self.most).await?;
            if let Some(rest) = reply.line.strip_prefix(&format!("{tag} ")) {
                if rest.starts_with("OK") {
                    return Ok(replies);
                }
                // Never echo the command: it may hold the password.
                let verb = text.split(' ').next().unwrap_or("");
                return Err(format!("the mail server refused {verb}: {rest}"));
            }
            replies.push(reply);
        }
    }

    pub async fn greeting(&mut self) -> Result<(), String> {
        let hello = reply(&mut self.lines, self.most).await?;
        if hello.line.starts_with("* OK") || hello.line.starts_with("* PREAUTH") {
            Ok(())
        } else {
            Err(format!("that does not look like a mail server: {}", hello.line))
        }
    }

    pub async fn login(&mut self, user: &str, password: &str) -> Result<(), String> {
        self.command(&format!("LOGIN {} {}", quoted(user), quoted(password))).await.map(|_| ())
    }

    /// Open a folder. Nothing here changes it: every fetch is a PEEK.
    /// Returns UIDVALIDITY.
    pub async fn select(&mut self, folder: &str) -> Result<String, String> {
        let replies = self.command(&format!("EXAMINE {}", quoted(folder))).await?;
        for reply in &replies {
            if let Some(at) = reply.line.find("[UIDVALIDITY ") {
                let rest = &reply.line[at + 13..];
                return Ok(rest.split(']').next().unwrap_or("").to_string());
            }
        }
        Ok("0".into())
    }

    /// The folder that holds all mail, archived or not, where the server
    /// names one (Gmail's "All Mail", whatever it is called in the
    /// person's language).
    pub async fn all_folder(&mut self) -> Result<Option<String>, String> {
        let replies = self.command("LIST \"\" \"*\"").await?;
        for reply in &replies {
            let Some(rest) = reply.line.strip_prefix("* LIST (") else {
                continue;
            };
            let Some((flags, after)) = rest.split_once(')') else {
                continue;
            };
            if !flags.split(' ').any(|f| f.eq_ignore_ascii_case("\\All")) {
                continue;
            }
            // What follows is the separator, then the name.
            let name = after.trim().split_once(' ').map(|(_, name)| name.trim()).unwrap_or("");
            let name = match name.strip_prefix('"').and_then(|n| n.strip_suffix('"')) {
                Some(inner) => inner.replace("\\\"", "\"").replace("\\\\", "\\"),
                None => name.to_string(),
            };
            if !name.is_empty() {
                return Ok(Some(name));
            }
        }
        Ok(None)
    }

    /// The UIDs of the messages in the open folder that the server finds
    /// for these search keys, oldest first.
    pub async fn search(&mut self, keys: &str) -> Result<Vec<u64>, String> {
        let replies = self.command(&format!("UID SEARCH {keys}")).await?;
        let mut uids: Vec<u64> = replies
            .iter()
            .filter_map(|r| r.line.strip_prefix("* SEARCH"))
            .flat_map(|rest| rest.split_whitespace().filter_map(|n| n.parse().ok()))
            .collect();
        uids.sort_unstable();
        uids.dedup();
        Ok(uids)
    }

    /// The UIDs above `seen`, oldest first.
    pub async fn uids_after(&mut self, seen: u64) -> Result<Vec<u64>, String> {
        let replies = self.command(&format!("UID SEARCH UID {}:*", seen + 1)).await?;
        let mut uids: Vec<u64> = replies
            .iter()
            .filter_map(|r| r.line.strip_prefix("* SEARCH"))
            .flat_map(|rest| rest.split_whitespace().filter_map(|n| n.parse().ok()))
            // `n:*` always matches the newest message, even an old one.
            .filter(|uid| *uid > seen)
            .collect();
        uids.sort_unstable();
        uids.dedup();
        Ok(uids)
    }

    /// The first `limit` bytes of each of these messages.
    pub async fn fetch(&mut self, uids: &[u64], limit: usize) -> Result<Vec<Fetched>, String> {
        let set = uids.iter().map(u64::to_string).collect::<Vec<_>>().join(",");
        let replies = self.command(&format!("UID FETCH {set} (UID RFC822.SIZE FLAGS BODY.PEEK[]<0.{limit}>)")).await?;
        let mut out = Vec::new();
        for reply in replies {
            if !reply.line.contains(" FETCH (") {
                continue;
            }
            let Some(uid) = word_after(&reply.line, "UID ").and_then(|w| w.parse().ok()) else {
                continue;
            };
            let size = word_after(&reply.line, "RFC822.SIZE ").and_then(|w| w.parse().ok()).unwrap_or(0);
            let seen = reply.line.contains("\\Seen");
            out.push(Fetched {
                uid,
                size,
                seen,
                raw: reply.literal,
            });
        }
        out.sort_by_key(|m| m.uid);
        Ok(out)
    }

    /// The whole of one message, attachments and all, when it is no
    /// larger than `most` bytes; its size alone when it is.
    pub async fn whole(&mut self, uid: u64, most: usize) -> Result<Fetched, String> {
        let replies = self.command(&format!("UID FETCH {uid} (UID RFC822.SIZE)")).await?;
        let size: u64 = replies
            .iter()
            .filter(|r| r.line.contains(" FETCH ("))
            .find_map(|r| word_after(&r.line, "RFC822.SIZE ").and_then(|w| w.parse().ok()))
            .ok_or("the mail server does not have that message any more")?;
        let mut whole = Fetched {
            uid,
            size,
            seen: true,
            raw: Vec::new(),
        };
        if size as usize > most {
            return Ok(whole);
        }
        // Room for the one long answer, and a little more than its size says.
        self.most = most + 64 * 1024;
        let replies = self.command(&format!("UID FETCH {uid} (UID BODY.PEEK[])")).await;
        self.most = MOST;
        whole.raw = replies?
            .into_iter()
            .find(|r| r.line.contains(" FETCH ("))
            .map(|r| r.literal)
            .ok_or("the mail server does not have that message any more")?;
        Ok(whole)
    }

    /// The head of each of these messages: the header lines that say who,
    /// what and when and how the text is written, then the first `text`
    /// bytes of what follows them. Together they read as the start of the
    /// message, at a fraction of its size.
    pub async fn heads(&mut self, uids: &[u64], text: usize) -> Result<Vec<Fetched>, String> {
        let set = uids.iter().map(u64::to_string).collect::<Vec<_>>().join(",");
        let lines = "FROM TO CC SUBJECT DATE MESSAGE-ID MIME-VERSION CONTENT-TYPE CONTENT-TRANSFER-ENCODING";
        let replies = self
            .command(&format!(
                "UID FETCH {set} (UID RFC822.SIZE FLAGS BODY.PEEK[HEADER.FIELDS ({lines})] BODY.PEEK[TEXT]<0.{text}>)"
            ))
            .await?;
        let mut out = Vec::new();
        for reply in replies {
            if !reply.line.contains(" FETCH (") {
                continue;
            }
            let Some(uid) = word_after(&reply.line, "UID ").and_then(|w| w.parse().ok()) else {
                continue;
            };
            let size = word_after(&reply.line, "RFC822.SIZE ").and_then(|w| w.parse().ok()).unwrap_or(0);
            let seen = reply.line.contains("\\Seen");
            // The header lines end with the empty line that the text follows.
            let mut raw = reply.literal;
            if !raw.ends_with(b"\r\n\r\n") {
                raw.extend_from_slice(if raw.ends_with(b"\r\n") { b"\r\n" } else { b"\r\n\r\n" });
            }
            raw.extend_from_slice(&reply.text);
            out.push(Fetched { uid, size, seen, raw });
        }
        out.sort_by_key(|m| m.uid);
        Ok(out)
    }

    /// Wait in IDLE until the server says something arrived, or `secs` pass.
    pub async fn idle(&mut self, secs: u64) -> Result<(), String> {
        self.tag += 1;
        let tag = format!("s{}", self.tag);
        self.send(&format!("{tag} IDLE")).await?;
        let mut timer = std::pin::pin!(wasip3::clocks::monotonic_clock::wait_for(secs * 1_000_000_000));
        let mut done = false;
        loop {
            let reply = if done {
                reply(&mut self.lines, self.most).await?
            } else {
                // The read is never dropped half-way: when the timer wins,
                // the same read goes on after DONE is sent.
                match select(Box::pin(reply(&mut self.lines, self.most)), timer.as_mut()).await {
                    Either::Left((reply, _)) => reply?,
                    Either::Right((_, reading)) => {
                        wire::send(&mut self.tx, b"DONE\r\n".to_vec()).await?;
                        done = true;
                        reading.await?
                    }
                }
            };
            if let Some(rest) = reply.line.strip_prefix(&format!("{tag} ")) {
                return if rest.starts_with("OK") {
                    Ok(())
                } else {
                    Err(format!("the mail server refused IDLE: {rest}"))
                };
            }
            if !done && reply.line.starts_with("* ") && (reply.line.ends_with(" EXISTS") || reply.line.ends_with(" RECENT")) {
                self.send("DONE").await?;
                done = true;
            }
        }
    }

    pub async fn logout(&mut self) {
        let _ = self.command("LOGOUT").await;
    }
}
