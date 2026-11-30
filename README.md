# viahost

viahost opens links that programs on a remote machine want opened, such as sign-in pages, in a
browser window on this machine that goes online through the remote machine. Sites see the remote
machine's address, `localhost` in that window is the remote machine's, and the window keeps its own
profile for each remote machine, apart from your everyday browsing.

If the window can't be made to go online through the remote machine, the link doesn't open.

By default the window is the managed browser: [Camoufox](https://github.com/daijro/camoufox), a
Firefox build that viahost downloads for itself and keeps apart from any browser you use. To sites
it looks like an ordinary person's computer, a different one for each remote machine.
`viahost setup` downloads it: about 160 MB on macOS, 540 MB on Linux.

With `viahost serve --installed-browser`, the window is the installed browser: your default browser
in a separate profile, going online through the remote machine the same way. Sites see the remote
machine's address, but the browser is yours, so they may recognize it. Only browsers built on
Chromium or Firefox can be used.

```sh
viahost setup                                     # on this machine: download the managed browser
viahost serve --host myserver --socket ~/.viahost.sock
ssh -R /tmp/viahost.sock:$HOME/.viahost.sock myserver
# on the remote machine, with viahost installed as xdg-open:
VIAHOST_SOCKET=/tmp/viahost.sock xdg-open https://example.com
```

viahost runs on macOS and Linux. It is also a Rust library, which claudette uses to open its
remote machine's links. How it works, and what a site can tell: [docs/design.md](docs/design.md).
