# Mail, a ContextSprite plugin

Brings a mail account's messages into a ContextSprite box over IMAP and
sends mail over SMTP, signed in with an app password. Sending always waits
for the person's approval on their phone.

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
