# How viahost works

## Two sides

viahost has a side on the remote machine and a side on this one, joined by a Unix socket the
embedding program forwards (with `ssh -R`, or its own connection).

On the remote machine, `viahost remote-open <url>` (or viahost installed as `xdg-open` or
`viahost-open`, with `VIAHOST_SOCKET` set) takes the link. Only `https` links open, and `http` only
to the remote machine's own `localhost`, `127.0.0.1` or `[::1]`: plain `http` elsewhere can be read
and changed by the machines it passes through. The link itself never reaches this machine. The
remote side listens on a free port of the remote machine's `127.0.0.1` and sends one line,
`open <port> <token> <time zone>`, with a random 32-digit token and the remote machine's time zone
(from `TZ`, `/etc/localtime` or `/etc/timezone`, else UTC). This machine opens
`http://127.0.0.1:<port>/<token>` in the browser. Only a browser whose traffic, loopback included,
goes through the remote machine reaches that address, and the remote side answers it with a
redirect to the link. If no browser asks within 30 seconds the remote side fails, so a browser that
ignores the proxy, whether by its version, a policy or another instance taking the window, never
gets the link.

This machine answers `ok` or `error: <reason>`.

## The managed browser

By default viahost opens links in the managed browser, [Camoufox](https://github.com/daijro/camoufox),
a Firefox build that can present another computer's characteristics from inside the browser engine,
where page scripts can't see the change. viahost pins one Camoufox release (`camoufox::RELEASE`).
Camoufox publishes one 1.3 GB archive per platform, nearly all of it copies of Windows, macOS and
Linux system fonts so an identity can claim any OS; viahost always claims this machine's, so `viahost
setup` (or the embedding program's setup, through `viahost::camoufox::download`) fetches only the
files it uses: it reads the archive's table of contents from the release on GitHub and downloads
just those files with HTTP range requests. On macOS that is the browser without any bundled fonts,
since a macOS identity draws with the Mac's own (about 160 MB, 370 MB unpacked); on Linux, the
browser and the font groups a Linux identity reads, those whose folder name contains `L` (about
540 MB, 1.3 GB unpacked). The files go into the data folder (`~/Library/Application Support/viahost`
on macOS, `$XDG_DATA_HOME/viahost` on Linux, `--dir`, or the folder the embedding program passes).

viahost carries one SHA-256 per platform over exactly those files (each file's name, mode, size and
contents, in archive order) and installs nothing unless the fetched files match. `cargo run
--release --example pin` computes these: it downloads each platform's whole archive, checks it
against the digest GitHub publishes for that release asset, and hashes the selected files with the
same code setup uses. Camoufox carries no maintainer signature and its macOS app is signed ad hoc,
so these digests are the only check. Camoufox doesn't update itself: a new viahost pins a newer
release, and opening a link with an older one fails with an error naming the setup command, as it
does when none is downloaded. Opening a link never downloads or asks anything.

## The identity

Each remote host's managed browser presents one made-up computer, kept in its profile
(`viahost-persona.json`), so everything the window does through that host looks like one ordinary
person's browser, and windows for different hosts look like different people. viahost draws it
the first time a link opens there, from a random seed, using the real-traffic data that Camoufox's
launcher ([camoucore](https://github.com/CamouBrowser/camoucore), MIT) publishes, bundled in
`data/camoucore.json`.

The claimed operating system is always this machine's, because pages are still drawn by this
machine's graphics stack and fonts: a macOS identity on a Mac, a Linux identity on Linux. The GPU,
canvas and audio output are this machine's real ones, which every machine of the same kind shares;
claiming others would mean returning random canvas data, which stock Firefox never does. Everything
else is drawn to fit together:

- On a Mac, a machine (MacBook Pro, MacBook Air, iMac, Mac mini or Mac Studio, weighted as
  measured), its panel's scaled resolutions or, for a Mac mini or Mac Studio, an external display
  from recorded fingerprints, the 76 px Firefox reserves for the menu bar and Dock, a core count that
  model ships with, the fonts every Mac has (an added font this Mac lacks would visibly fall back),
  macOS's stock 184 voices with occasional downloads, and the model's microphone, speakers and
  camera, plus headsets, displays and webcams at their measured rates.
- On Linux, an Ubuntu release, a screen and core count from recorded Linux fingerprints, that
  release's fonts plus software bundles at their measured rates (Camoufox ships the font files), its
  speech-dispatcher voices, and PulseAudio-style devices.
- Either way a window size within that screen and this machine's, and a light or dark colour scheme.

The screen resolution this machine actually has is never drawn. The place comes from the remote
host: when the browser starts, viahost asks `ipinfo.io` through the proxy where the remote host's
connection comes out, and the identity takes that time zone, coordinates near it for the
geolocation API, that IP for WebRTC, and a language spoken there, drawn from Unicode CLDR's
population figures (`data/territory-languages.json`) with the official languages weighted first.
If the exit moves to another country the place is drawn again; the computer stays. If the lookup
fails, the last place is kept, or, the first time, the remote host's own time zone with `en-US`.
The user agent follows the Camoufox version.

## The installed browser

With `--installed-browser` (`Window::Installed` in the library), links open in the installed
browser instead, the default browser on this machine: the `https` handler macOS's `NSWorkspace` names, or the desktop entry
`xdg-settings get default-web-browser` names on Linux, run with its `Exec` command. A Firefox is
recognized by the `omni.ja` in its app, a Chromium by a `* Framework.framework` in its macOS bundle
or an `icudtl.dat` beside its Linux program; any other browser, Safari included, opens nothing and
the error says why. The browser gets a profile of its own for each remote host and each browser,
`<data folder>/browser-<app>-<host>`, where `<app>` is the first 8 hex digits of the SHA-256 of the
browser's app path, and only what sends its traffic through the proxy: for a Chromium,
`--proxy-server=socks5://127.0.0.1:<port>`, `--proxy-bypass-list=<-loopback>` so `localhost` goes
through it too, the first-run screens skipped, and `webrtc.ip_handling_policy` set to
`disable_non_proxied_udp` in the profile's `Default/Preferences` so WebRTC sends no UDP around the
proxy; for a Firefox, a `user.js` with only the proxy
settings (the proxy for everything including `localhost`, remote DNS, no direct failover, WebRTC
limited to the proxy with no host addresses). Nothing else is changed, so the window has the
fingerprint, prefetching and time zone of that browser on this machine. A policy that sets the browser's proxy wins over these settings; such a
browser never comes through to ask for the link, so it isn't opened.

## The proxy

Each remote host has a profile in `<data folder>/managed-<host>` for the managed browser, or
`<data folder>/browser-<app>-<host>` for the installed browser, where `<host>` is the first 12 hex
digits of the host's SHA-256. The browser goes online through `ssh -N -D` to
that host: a SOCKS5 proxy on a loopback port kept in the profile (`viahost-proxy-port`), since a
running browser keeps the proxy it started with. While the browser isn't running, each start takes
a new port that no other host's profile holds. A running proxy is reused only while the process in
`viahost-proxy-pid` is still the ssh forwarding that port to that host. The ssh connection is its
own rather than a shared one, and never prompts. The remote machine's sshd has to allow TCP
forwarding (`AllowTcpForwarding`, on by default); where it doesn't, ssh fails and nothing opens.
Every process that opens a link records itself in
the profile (`viahost-sessions/<pid>`) under a lock, held while the proxy starts and the browser
launches; the proxy stops when the last of them ends.

## The managed browser's settings

Camoufox gets the identity through its `CAMOU_CONFIG` environment variable and the rest through
`user.js`: remote DNS through the proxy, its own DNS lookups and DNS over HTTPS off, the proxy for
`localhost`, no direct failover and no proxy bypass for its own requests
(`network.proxy.allow_bypass`), WebRTC limited to the proxy with no host addresses, HTTP/3 off
(UDP can't cross the proxy), the identity's languages (`intl.accept_languages`) and colour scheme,
its built-in VPN, telemetry and Normandy off, the first-run and terms-of-use screens skipped, the
crash reporter off, and downloads to `~/Downloads`. Nothing a page can read is changed beyond the
identity, so the window behaves like stock Firefox. It runs with `TZ` set to the identity's time
zone, and on macOS with `CFFIXED_USER_HOME` set to the profile's `viahost-home`, so what it would
otherwise keep in `~/Library` stays in the profile; viahost creates that home's standard folders
first, since macOS marks folders it creates there as undeletable.

The settings the browser was started with are kept in its profile (`viahost-launch`). When it is
already running with other settings, such as another version's, the link isn't opened and the
error asks to quit that window first.

## What a site can still tell

The browser runs on this machine, so two things show that its traffic is relayed: the connection to
the site starts at the remote machine's network stack, which may be another OS than the browser
claims, and a round trip a page measures from script includes the hop from the remote machine to
this one, which the network round trip doesn't. WebRTC's UDP and HTTP/3 can't pass through an ssh
SOCKS proxy and are blocked. The remote machine sees every site name and port the window visits.
