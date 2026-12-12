# SSH Tunnel Manager

A small cross-platform desktop app (Rust, egui) for managing SSH port forwards without touching `~/.ssh/config`. It lives in the system tray, keeps a history of sessions, shows which local ports are in use, and offers the hosts it finds in your SSH config.

![SSH Tunnel Manager](docs/screenshot.png)

## Features

- **Forwards:** local (`-L`), remote (`-R`) and dynamic (`-D`), with a live preview of the exact `ssh` command.
- **Forwards list:** grouped by SSH server, with Start all / Stop all per server and an expander to start or stop one forward. The Add dialog asks for host first, then one Port field (`3000`, or `8080:80` for local:remote), offers ports you used with that host, and hides the rest under Advanced (prefilled from your last forward to that host).
- **Profiles:** a named set of forwards and groups ("work", "staging") that start and stop together, from the Forwards tab or the tray menu.
- **Import / export:** Settings can export forwards, groups and profiles to a JSON file and import one (new items are added, ones already present are skipped). "Import from ~/.ssh/config" turns `LocalForward`, `RemoteForward` and `DynamicForward` lines under a `Host` into forwards; the app still never edits that file.
- **Favorite groups:** one server plus several ports (`3000 9002 80`, or `8080:80` for local:remote), started and stopped with one click. Each port is its own `ssh` process with its own status.
- **Tray:** closing the window hides it; the tray menu has one submenu per server (an "All" toggle plus its forwards and groups) and a top-level entry per profile. Optional start-minimized and launch-at-login.
- **Far-end check:** every 30s (Settings, 0 = off) each running `-L`/`-R` forward is probed. If nothing is listening at the target, the dot turns orange with a "no listener at target" note, also on the server and group rows. The probe connects to the local port and treats an instant close by `ssh` as a refused target, so the target service sees a short connect/disconnect. The same tick shows the TCP connect time to each running server (for example "42 ms") next to its name; behind a `ProxyJump` host it may be missing.
- **Open and copy:** a "⋯" menu on each local forward opens it in the browser (`https` for target ports 443/8443) or copies `localhost:port`. Well-known target ports (Postgres, MySQL, Redis, MongoDB, HTTP and more) get a label, and non-web ones offer "Copy connection string" (`postgresql://localhost:port`) instead of "Open in browser".
- **Auto-reconnect:** exponential backoff from 1s to 60s, per forward or group.
- **Ports tab:** TCP listeners on this machine, which ones belong to your tunnels, and conflict warnings when you pick a port.
- **History:** every session, with Re-run.
- **Hosts:** aliases from `~/.ssh/config` (including `Include`s) resolved with `ssh -G`, hostnames from `known_hosts`, and hosts you used before.
- Desktop notification when a tunnel fails; single-instance (a second launch shows the first window).

## Requirements

- An OpenSSH client (`ssh`) on `PATH` (Windows 10+ ships one). Override the path in Settings.
- **Key or agent authentication only.** Tunnels run with `BatchMode=yes`, so there are no password prompts. Passphrase-protected keys must be loaded in an agent. On macOS apps launched from Finder have no `SSH_AUTH_SOCK`; the app asks `launchd` for it, or set it in Settings.
- Windows 10+, macOS 12+, or Linux with a system tray (GNOME needs the AppIndicator extension).
- Building on Linux: `libgtk-3-dev libayatana-appindicator3-dev libxdo-dev`.

## Build and run

```
cargo run
cargo test
cargo clippy --all-targets -- -D warnings
```

There is no CI; run these checks locally before a release. Only macOS has been run by hand. Windows compiles, and the Linux tray (GTK thread) is untested.

Installers (`.msi`, `.dmg`/`.app`, `.deb`, AppImage) via [cargo-packager](https://github.com/crabnebula-dev/cargo-packager): `cargo install cargo-packager --locked && cargo packager --release`.

## Where things are stored

| File | Location |
|---|---|
| `forwards.json`, `groups.json`, `profiles.json`, `settings.json` | config dir |
| `history.jsonl`, `app.log` | data dir |

Both are under the OS-standard app directories for `dev.kratos.ssh-tunnel-manager`; Settings has buttons to open them.

## Known limits

- Password / keyboard-interactive auth is not supported.
- A hard kill (`kill -9`) of the app orphans its `ssh` children on macOS; Windows (job object) and Linux (parent-death signal) clean up.
- Extra options are split on whitespace, with no shell quoting.
