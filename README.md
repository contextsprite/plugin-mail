# Mail, a ContextSprite plugin

Brings a mail account's messages into a ContextSprite box over IMAP and
sends mail over SMTP, signed in with an app password. Sending always waits
for the person's approval on their phone.

A box brings in only the newest mail at first, and what arrives after.
It also keeps a list of the past year's mail as `mail_index` items: for
each message who it is from and to, its subject, its day and its first
lines, read from the head of the message and a few hundred bytes each. The
list grows a few hundred messages a round until it reaches back the days
set, and then follows what arrives.

For the whole of a message, or anything else, `search` asks the mail server itself: words in a
message, who it is from, days to look between. It looks in all mail where
the server has such a folder, so archived mail is found too. The newest
matches come back a page at a time and are kept on the box as `found_email` items, the latest few hundred
over all searches, and the same search within a day is answered from
memory without asking the server again.

What is attached to a message stays on the mail server until it is asked
for. `attachments` takes a message's `message_id`, fetches the whole
message (up to 25 MB) and hands each attached file (up to 8 MB, ten a
message) to the box, which reads it as it reads a file handed over in a
conversation and keeps it. Small pictures shown in the text of a message
are left out. The answer is remembered, so asking again keeps nothing twice.

A plugin is a WebAssembly component plus a manifest. The box runs it in a
sandbox: it reaches only the servers its manifest names, through the box,
and writes only the item types its manifest lists. The interface it is
built against is in `wit/host.wit`, copied from
[contextsprite/hub](https://github.com/contextsprite/hub).

    rustup target add wasm32-wasip2
    ./build.sh          # out/mail.wasm, out/mail.json

A tag `vX.Y.Z` matching the manifest's version makes a release with both
files and their checksums. The box image ships the release the hub pins.

Its end-to-end tests live in the hub, which runs the released component
against a stand-in mail server.
