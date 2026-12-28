//! The links of a message that lead to where a parcel can be followed. The
//! text of a message written as a web page loses its links; these few are
//! kept beside it.

/// So many are kept, and none longer than this.
const MOST: usize = 5;
const LONG: usize = 1500;
const WORDS: [&str; 14] = [
    "track", "trace", "volg", "zending", "pakket", "pakje", "parcel", "package", "shipment", "delivery", "bezorg", "levering", "sendung", "colis",
];
const NEVER: [&str; 6] = ["unsubscribe", "afmelden", "uitschrijven", "privacy", "retour", "return"];

fn plain(html: &str) -> String {
    let mut out = String::new();
    let mut tag = false;
    for c in html.chars() {
        match c {
            '<' => tag = true,
            '>' => {
                tag = false;
                out.push(' ');
            }
            _ if !tag => out.push(c),
            _ => {}
        }
    }
    let out = out.replace("&nbsp;", " ").replace("&amp;", "&");
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The value of `href` in the inside of a tag.
fn href(tag: &str) -> Option<String> {
    let low = tag.to_ascii_lowercase();
    let mut from = 0;
    loop {
        let at = from + low[from..].find("href")?;
        let own = low[..at].ends_with(|c: char| c.is_ascii_whitespace() || c == '"' || c == '\'');
        let rest = tag[at + 4..].trim_start();
        from = at + 4;
        let Some(rest) = rest.strip_prefix('=').filter(|_| own) else { continue };
        let rest = rest.trim_start();
        let value = match rest.chars().next()? {
            q @ ('"' | '\'') => rest[1..].split(q).next()?,
            _ => rest.split(|c: char| c.is_ascii_whitespace()).next()?,
        };
        return Some(
            value
                .trim()
                .replace("&amp;", "&")
                .replace("&#38;", "&")
                .replace("&#x3D;", "=")
                .replace("&#61;", "="),
        );
    }
}

/// One a line, as `what it says: address`: those whose words say so first,
/// then those whose address does.
pub fn follow(html: &str) -> String {
    let low = html.to_ascii_lowercase();
    let (mut said, mut led) = (Vec::new(), Vec::new());
    let mut at = 0;
    while let Some(found) = low[at..].find("<a") {
        let open = at + found + 2;
        at = open;
        if !low[open..].starts_with(|c: char| c.is_ascii_whitespace()) {
            continue;
        }
        let Some(close) = low[open..].find('>').map(|i| open + i) else { break };
        let end = low[close..].find("</a").map_or(html.len(), |i| close + i);
        at = close;
        let Some(url) = href(&html[open..close]).filter(|u| u.starts_with("https://") && u.len() <= LONG && !u.contains(char::is_whitespace)) else {
            continue;
        };
        let words: String = plain(&html[close + 1..end]).chars().take(80).collect();
        let text = words.to_lowercase();
        if NEVER.iter().any(|w| text.contains(w)) {
            continue;
        }
        // Many shops count every tap through a website named "track…": only
        // what comes after the name of the website says where a link leads.
        let path = url[8..].split_once('/').map(|(_, p)| p.to_lowercase()).unwrap_or_default();
        let line = format!("{}: {url}", if words.is_empty() { "link" } else { &words });
        let list = if WORDS.iter().any(|w| text.contains(w)) {
            &mut said
        } else if WORDS.iter().any(|w| path.contains(w)) {
            &mut led
        } else {
            continue;
        };
        if !list.contains(&line) {
            list.push(line);
        }
    }
    said.append(&mut led);
    said.truncate(MOST);
    said.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_links_that_follow_a_parcel_are_kept() {
        let html = r#"<article><a class="x" data-href="no" HREF='https://track.shop.example/c?a=1&amp;b=2'><b>Volg</b> je&nbsp;pakket</a>
            <a href="https://track.shop.example/c?z=9">Our summer sale</a>
            <a href="https://carrier.example/en/parcel/123"><img src="x.png"></a>
            <a href="https://shop.example/track/stop">Unsubscribe</a>
            <a href="http://carrier.example/track">Track it</a><a href="https://broken.example/track"#;
        assert_eq!(
            follow(html),
            "Volg je pakket: https://track.shop.example/c?a=1&b=2\nlink: https://carrier.example/en/parcel/123"
        );
        assert_eq!(follow("no links <a"), "");
        assert_eq!(follow("<a href>é track</a><a href=>x</a>"), "");
    }
}
