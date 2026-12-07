//! Mail, as a connector. It signs in with an app password, brings in the
//! messages it has not seen, then holds the connection open with IDLE so new
//! mail arrives as it lands. It sends over SMTP when the box asks it to.

mod imap;
mod smtp;
mod wire;

wit_bindgen::generate!({ path: "wit", world: "connector" });

use mail_parser::{AddressList, MessageParser};
use serde::Deserialize;
use serde_json::json;
use sprite::host::log::{self, Level};
use sprite::host::{connection, items, secrets, state};

struct Connector;

export!(Connector);

/// How much of one message is read. Enough for the text of nearly all
/// mail; attachments beyond it are left on the server.
const TAKE: usize = 96 * 1024;
/// How much text of one message is kept.
const KEEP_TEXT: usize = 32 * 1024;

fn need(name: &str) -> Result<String, String> {
    secrets::get(name).filter(|v| !v.is_empty()).ok_or(format!("the {name} setting is missing"))
}

fn number(name: &str, default: u64) -> u64 {
    secrets::get(name).and_then(|p| p.parse().ok()).unwrap_or(default)
}

fn people(list: Option<AddressList>) -> Vec<serde_json::Value> {
    list.map(|a| {
        a.mailboxes()
            .map(|p| json!({ "name": p.name().unwrap_or(""), "address": p.address().unwrap_or("") }))
            .collect()
    })
    .unwrap_or_default()
}

fn names(list: Option<AddressList>) -> String {
    list.map(|a| {
        a.mailboxes()
            .map(|p| format!("{} {}", p.name().unwrap_or(""), p.address().unwrap_or("")).trim().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    })
    .unwrap_or_default()
}

fn clip(text: &str, max: usize) -> (&str, bool) {
    if text.len() <= max {
        return (text, false);
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    (&text[..end], true)
}

fn item(validity: &str, folder: &str, account: &str, mail: &imap::Fetched) -> items::Item {
    let parsed = MessageParser::default().parse(&mail.raw);
    let id = format!("{validity}-{}", mail.uid);
    let Some(message) = parsed else {
        let json = json!({ "folder": folder, "account": account, "size": mail.size, "unreadable": true });
        return items::Item {
            id,
            at: 0,
            title: "(a message that could not be read)".into(),
            text: String::new(),
            json: json.to_string(),
        };
    };
    let subject = message.subject().unwrap_or("").to_string();
    let body = message.body_text(0).unwrap_or_default();
    let (text, clipped) = clip(body.trim(), KEEP_TEXT);
    let at = message.date().map(|d| d.to_timestamp()).filter(|t| *t > 0).unwrap_or(0) as u64;
    let json = json!({
        "subject": subject,
        "from": people(message.from()),
        "to": people(message.to()),
        "cc": people(message.cc()),
        "date": message.date().map(|d| d.to_rfc3339()),
        "message_id": message.message_id(),
        "in_reply_to": message.in_reply_to().and_then(|l| l.iter().next().map(|t| t.to_string())),
        "folder": folder,
        "account": account,
        "unread": !mail.seen,
        "size": mail.size,
        "attachments": message.attachments().len(),
        "text": text,
        // True when the message was longer than what is kept here.
        "clipped": clipped || mail.size as usize > mail.raw.len(),
    });
    let search = format!("{}\n{}\n{}", names(message.from()), names(message.to()), text);
    items::Item {
        id,
        at,
        title: subject,
        text: search,
        json: json.to_string(),
    }
}

#[derive(Deserialize)]
struct Send {
    to: Vec<String>,
    #[serde(default)]
    cc: Vec<String>,
    subject: String,
    body: String,
    #[serde(default)]
    in_reply_to: Option<String>,
}

fn address_ok(address: &str) -> bool {
    let plain = address.bytes().all(|b| b.is_ascii_graphic() && !matches!(b, b'<' | b'>' | b',' | b';' | b'"'));
    plain && address.split_once('@').is_some_and(|(name, host)| !name.is_empty() && host.contains('.'))
}

impl Guest for Connector {
    async fn run() -> Result<(), String> {
        let (host, user, password) = (need("imap_host")?, need("user")?, need("password")?);
        let port = number("imap_port", 993) as u16;
        let folder = secrets::get("folder").filter(|f| !f.is_empty()).unwrap_or("INBOX".into());
        // How long one IDLE may last. Servers drop a silent connection
        // after about half an hour.
        let idle_secs = number("idle_secs", 25 * 60);
        // 0 means: keep going until the connection drops.
        let rounds = number("rounds", 0);
        let first_sync = number("first_sync", 200) as usize;

        let (tx, rx) = wit_stream::new();
        let incoming = connection::open(host, port, rx).await?;
        let mut session = imap::Session::new(incoming, tx);

        session.greeting().await?;
        session.login(&user, &password).await?;
        let validity = session.select(&folder).await?;
        // Says the account works, even when there is nothing new to bring in.
        log::write(Level::Debug, &format!("signed in, watching {folder}"));

        // A mailbox that was rebuilt numbers its messages afresh.
        let fresh = state::get("uidvalidity").as_deref() != Some(validity.as_str());
        if fresh {
            state::set("uidvalidity", &validity);
            state::set("seen_uid", "0");
        }

        let mut round = 0;
        loop {
            let seen: u64 = state::get("seen_uid").and_then(|s| s.parse().ok()).unwrap_or(0);
            let mut uids = session.uids_after(seen).await?;
            // The first time, only the newest: a mailbox can hold decades.
            if seen == 0 && uids.len() > first_sync {
                uids.drain(..uids.len() - first_sync);
            }
            let mut count = 0;
            for chunk in uids.chunks(10) {
                let mails = session.fetch(chunk, TAKE).await?;
                let batch: Vec<items::Item> = mails.iter().map(|m| item(&validity, &folder, &user, m)).collect();
                count += batch.len();
                items::put("email".into(), batch).await?;
                // Kept after each batch, so a dropped connection repeats little.
                state::set("seen_uid", &chunk[chunk.len() - 1].to_string());
            }
            if count > 0 {
                log::write(Level::Info, &format!("{count} new in {folder}"));
            }
            round += 1;
            if rounds != 0 && round >= rounds {
                break;
            }
            session.idle(idle_secs).await?;
        }
        session.logout().await;
        Ok(())
    }

    async fn act(name: String, input: String) -> Result<String, String> {
        if name != "send" {
            return Err(format!("mail has no action called {name}"));
        }
        let send: Send = serde_json::from_str(&input).map_err(|e| format!("that is not a message to send: {e}"))?;
        let (host, user, password) = (need("smtp_host")?, need("user")?, need("password")?);
        let port = number("smtp_port", 465) as u16;
        let from = secrets::get("from").filter(|f| !f.is_empty()).unwrap_or(user.clone());
        let name = secrets::get("name").unwrap_or_default();

        let everyone: Vec<String> = send.to.iter().chain(&send.cc).map(|a| a.trim().to_string()).collect();
        if send.to.is_empty() {
            return Err("a message needs someone to go to".into());
        }
        if let Some(bad) = everyone.iter().find(|a| !address_ok(a)) {
            return Err(format!("{bad} is not an email address"));
        }

        let domain = from.split_once('@').map(|(_, d)| d).unwrap_or("localhost");
        let id = format!(
            "{:016x}{:016x}@{domain}",
            wasip3::random::random::get_random_u64(),
            wasip3::random::random::get_random_u64()
        );
        let mut message = mail_builder::MessageBuilder::new()
            .from((name.as_str(), from.as_str()))
            .to(send.to.iter().map(|a| a.trim()).collect::<Vec<_>>())
            .subject(send.subject.as_str())
            .message_id(id.as_str())
            .text_body(send.body.as_str());
        if !send.cc.is_empty() {
            message = message.cc(send.cc.iter().map(|a| a.trim()).collect::<Vec<_>>());
        }
        if let Some(parent) = send.in_reply_to.as_deref().map(|p| p.trim_matches(['<', '>', ' '])).filter(|p| !p.is_empty()) {
            message = message.in_reply_to(parent).references(parent);
        }
        let bytes = message.write_to_vec().map_err(|e| format!("the message could not be put together: {e}"))?;

        let (tx, rx) = wit_stream::new();
        let incoming = connection::open(host, port, rx).await?;
        smtp::Session::new(incoming, tx).deliver(&user, &password, &from, &everyone, &bytes).await?;
        log::write(Level::Info, &format!("sent to {}", everyone.join(", ")));
        Ok(json!({ "message_id": id, "to": everyone }).to_string())
    }
}
