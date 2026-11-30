# viahost

viahost opens links that programs on a remote machine want opened, such as sign-in pages, in a
browser window on your own machine that goes online through the remote machine. Sites see the
remote machine's address, `localhost` in that window is the remote machine's, and the window keeps
its own profile for each remote machine, apart from your everyday browsing.

If the window can't be held to the remote machine's connection, nothing opens: the link is handed
over only to a browser that has come through the remote machine to ask for it.

By default the window is the managed browser: [Camoufox](https://github.com/daijro/camoufox), a
Firefox build that viahost downloads for itself and keeps apart from any browser you use. For each
remote machine it presents a made-up everyday computer of its own, drawn from real-traffic data
(screen, cores, fonts, voices, devices, language and time zone where the remote machine's
connection comes out), so sites see one ordinary person per remote machine rather than you. It
claims your machine's operating system, since pages are still drawn by your machine.
`viahost setup` downloads it: about 160 MB on macOS, 540 MB on Linux.

With `viahost serve --installed-browser`, the window is instead the installed browser: a new profile
of your default browser, going online through the remote machine the same way, WebRTC included.
Sites still see the remote machine's address, but the browser is yours, so they may recognize it;
only browsers built on Chromium or Firefox can be used.

```sh
viahost setup                                     # on this machine: download the managed browser
viahost serve --host myserver --socket ~/.viahost.sock
ssh -R /tmp/viahost.sock:$HOME/.viahost.sock myserver
# on the remote machine, with viahost installed as xdg-open:
VIAHOST_SOCKET=/tmp/viahost.sock xdg-open https://example.com
```

viahost runs on macOS and Linux. It is also a Rust library, which claudette uses to open its
remote machine's links. How it works, and what it protects against: [docs/design.md](docs/design.md).
