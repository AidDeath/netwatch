# netwatch

Console TUI monitor of network resource availability for Debian and other Linux systems.
Configured via a TOML file. Targets without `port` are checked with ICMP ping; targets with `port` are checked with TCP connect.

```
 NETWATCH  ● 2 up  ● 1 down       interval 5s  ·  12:04:31
┌ Targets · 3 ────────────────────────────────────────────────────────────────┐
│   Target             Address               Type   Latency  Uptime History   │
│                                                                             │
│ ▸ ● Gateway          192.168.1.1           ICMP    1.2 ms    100%  ▁▁▂▁▁▂▁ │
│                                                                             │
│   ● DNS              1.1.1.1:53            TCP     8.4 ms     99%  ▃▃▄▃▃▄▃ │
│                                                                             │
│   ● NAS              nas.lan:445          TCP         —       0%  ▅▅✕✕✕✕✕ │
└─────────────────────────────────────────────────────────────────────────────┘
┌ Selected: NAS ──────────────────────────────────────────────────────────────┐
│ nas.lan:445  ·  TCP connect  ·  timeout 2s  ·  checked 2 s ago               │
│ Error: timeout (2s)                                                         │
│ Latency: —   Uptime: 0.0%   Loss: 3/3                                       │
└─────────────────────────────────────────────────────────────────────────────┘
 q quit  ↑↓ select  Enter details  a add  r check  p pause  ? help
```

## Features

- **Checks**
  - no `port` — ICMP ping via the system `ping` (`iputils-ping`), with the locale forced to `LC_ALL=C` and the timeout enforced by netwatch itself;
  - `port` set — TCP connect with connect-time measurement, DNS timeout, and parallel attempts across multiple addresses of a host name.
- **TUI on ratatui**: status, address, check type, latency, window uptime and sparkline (latency bars, red `✕` for failures). Target rows are separated by a blank line so sparklines of adjacent rows do not visually merge.
- **Route in details**: opening details (`Enter`) starts a background route lookup to the target IP (TTL, hop IP, latency, `no reply` for silent hops). Press `t` to refresh; results are cached for 60 seconds. Monitoring is not affected and the UI never blocks.
- **Add targets from the UI**: press `a` to open the form (name, host, optional port). The new target is appended to the config file (`[[targets]]` at the end of the file; existing text and comments are preserved) and starts being checked without a restart.
- **Details**: `Enter` opens an overlay with statistics (min/avg/max latency, loss, window and total uptime, recent checks) and the route; `?` shows key help.
- **Controls**: pause/resume, immediate check of the selected target or all targets.
- **Reliability**: config errors are printed before the TUI starts; form errors (validation, duplicate name, write failure) are shown inside the form; the terminal is restored on exit, panic, and on `SIGINT`/`SIGTERM`/`SIGHUP`.
- **Terminal compatibility**: on Linux text consoles, iLO/serial terminals, and other limited terminals, Unicode box-drawing and block glyphs may be missing or have the wrong width, which garbles redraws. netwatch automatically falls back to ASCII-only glyphs in such environments, and `--ascii` / `--unicode` override the choice.

There are no `--once`/JSON modes: the application is interactive only.

## Terminal compatibility

On a normal UTF-8 terminal netwatch uses Unicode borders, status dots, and sparkline bars. On limited terminals it switches to ASCII glyphs (`+ - |`, `o / + / x` status markers, `_ . : - = + * #` sparkline bars). Detection is automatic when either:

- `TERM` is `linux`, `vt*`, `ansi`, `dumb`, or empty;
- the effective locale (`LC_ALL`, then `LC_CTYPE`, then `LANG`) is not UTF-8.

Use `--ascii` to force ASCII glyphs on any terminal (for example, an old SSH client, iLO remote console, or serial console) and `--unicode` to force Unicode if auto-detection is too conservative. Monitoring, routes, and all controls work identically in both modes.

The first frame and the first frame after a resize always rewrite every screen cell, including blank ones. This prevents text that was on screen before launch from remaining visible on terminals that do not clear the alternate screen (or ignore the clear sequence).

## Build

Requires Rust (edition 2024, rustc ≥ 1.88) and `ping` for ICMP checks.

```sh
cargo build --release
./target/release/netwatch --config config.example.toml
./target/release/netwatch --ascii    # force ASCII glyphs on a limited terminal
./target/release/netwatch --help
```

## Configuration

By default, netwatch uses a per-user config in the home directory: `$XDG_CONFIG_HOME/netwatch/config.toml` when `XDG_CONFIG_HOME` is set and absolute, otherwise `~/.config/netwatch/config.toml`. Another path can be passed with `--config FILE` (`-c FILE`). The format is TOML; unknown fields are rejected. Root/sudo is not needed for normal use.

If the file at the chosen path does not exist at startup, `netwatch` creates an **empty file** (0 bytes) and its parent directories when needed, then starts with the default settings (`interval = 5s`, `timeout = 2s`, `history = 60`) and an empty target list. An empty file or a file with only `[settings]` and no `[[targets]]` is also valid. In that case the TUI shows a "No targets yet" hint: press `a` to add the first target (it is appended to the file), or add `[[targets]]` manually and restart `netwatch`. An existing file is never overwritten; a creation error (for example, no permission to create a directory) is printed and exits with code `2`.

If the user config does not exist yet but a valid legacy `/etc/netwatch/config.toml` is present (from an older version or package), it is copied once into the user path — an existing user config is never overwritten. After that, netwatch only uses the file in the home directory; `/etc` is no longer required.

```toml
[settings]
interval = "5s"   # polling interval (ms, s, m)
timeout  = "2s"   # timeout for a single check
history  = 60     # number of recent checks kept per target

[[targets]]
name = "localhost"
host = "127.0.0.1"       # no port → ICMP ping

[[targets]]
name = "Web server"
host = "example.com"
port = 443               # port set → TCP connect
```

- `name` and `host` are required; target names must be unique.
- The `[[targets]]` list may be empty — netwatch then starts in the "No targets yet" state.
- `host` is a host name or IP (IPv4/IPv6) without a scheme, path, or spaces; IPv6 addresses are written without square brackets (`::1`).
- `port` is an integer 1–65535; `0` is rejected.
- Defaults: `interval = "5s"`, `timeout = "2s"`, `history = 60`.
- Durations: a number with the unit `ms`, `s`, or `m` (for example `500ms`, `1.5s`, `1m`), from 1 ms to 24 hours.
- `history` is the window size for uptime and the sparkline; overall statistics (total checks, successful, total uptime) are counted since startup.

See [`config.example.toml`](config.example.toml) for an example.

## Controls

| Key | Action |
|---|---|
| `q`, `Ctrl+C` | quit |
| `↑`/`↓`, `k`/`j` | select target |
| `Home`/`End`, `g`/`G` | first/last target |
| `Enter` | details of the selected target (and route lookup) |
| `t` (in details) | refresh the route to the target |
| `a` | add target (form; saves to the config file) |
| `r` | check the selected target now |
| `R` | check all targets now |
| `p`, `Space` | pause / resume (resume starts checks immediately) |
| `?` | help |
| `Esc` | close overlay |

In the details overlay, `Esc`, `Enter`, `q`, or `?` close it. The minimum terminal size is 76×12.

### Adding a target (`a`)

Fields: **Name** (required), **Host** (required), **Port** (optional; empty port means ICMP ping, filled means TCP connect).

- `Tab` / `↓` and `Shift+Tab` / `↑` move between fields;
- `←`/`→`, `Home`/`End`, `Backspace`/`Delete` edit text (the field scrolls horizontally to keep the cursor visible);
- `Enter` validates and saves;
- `Esc` cancels without changes;
- the "Port" field accepts digits only (1–65535).

On save, the target is appended to the end of the config file as a separate `[[targets]]` block; comments and the rest of the file are left untouched. The new block is first validated together with the whole file, so a broken config cannot be written. The config file must be writable — for the user config in `~/.config/netwatch/config.toml` it is writable by default without sudo (an explicitly passed `--config` in a system directory may still require sudo).

Immediately after saving, the target is added to the table, selected, and a probe thread is started for it. If monitoring was paused, the new target starts paused as well. Duplicate names are rejected. Editing and deleting existing targets via the TUI is not supported yet — only adding.

### Route in details

The details overlay is split into two columns: the left one shows the target state and statistics, the right one shows the route to its IP. The route is not part of periodic checks: it is requested only when details are opened (`Enter`) or when `t` is pressed, and it runs in a separate background thread so the interface keeps updating.

- The target IP is resolved first (if a host name has several addresses, IPv4 is preferred). The heading shows `Route to <IP>`.
- `traceroute -n -q 1 -w 1 -m 20` is tried first (with explicit `-4` or `-6`): it has a per-hop timeout and works over tunnels such as `tun0` (VPN). If `traceroute` is unavailable or returns no hops, `tracepath` is used (it usually needs no privileges). The Debian package depends on `traceroute | iputils-tracepath`; install `traceroute` (or `iputils-tracepath`) manually on other systems.
- At most 20 hops; the total route lookup budget is 25 seconds. Output is parsed into `TTL  IP  latency` lines; silent hops are shown as `*  no reply`, annotations such as `!H` appear in yellow. The final hop matching the destination IP is highlighted in green.
- The result is cached for 60 seconds: reopening details does not start a new lookup. Pressing `t` forces a refresh (no duplicate request is started if one is already running).
- Errors (missing tool, insufficient privileges, timeout, unresolvable host name) are shown in the right column and do not affect monitoring or its statuses.

Example right column:

```
Route to 93.184.216.34
traceroute · 10 hops
 1  192.168.1.1        0.51 ms
 2  93.85.208.1       26.22 ms
 3  93.84.80.226      24.72 ms
 4  *                 no reply
...
10  93.184.216.34     24.72 ms
```

## How it works

- `src/config.rs` — loading and validating TOML, choosing the user config path, creating an empty config when the file is missing, parsing durations, validating target fields, and safely appending a target to the config file.
- `src/probe.rs` — checks: TCP connect and invoking `ping` with output parsing (`time=X ms`, IPv4/IPv6) and error classification (timeout, connection refused, DNS, unreachable, etc.).
- `src/monitor.rs` — one background thread per target; adding a worker for a new target at runtime; `check now` / `pause` / `resume` commands; results go through a channel.
- `src/route.rs` — background route lookup: IP resolution, running `traceroute`/`tracepath` within a shared time budget, parsing and deduplicating output.
- `src/app.rs` — application state, history and statistics, route cache and background refreshes, key handling, add-target form and saving, event loop, terminal setup/restore, and signal handling.
- `src/ui.rs` — ratatui rendering: header, table, details panel, details overlay (two columns: statistics and route), help and add-target overlays.

Behavior notes:

- Each target thread runs a check immediately at startup and then once per `interval`.
- `r`/`R` run an immediate check and reset that target's schedule.
- Pausing stops scheduled checks; an in-flight check still completes and is displayed.
- A TCP connection is closed immediately after a successful connect; no data is sent.
- If `ping` is missing or ICMP is not permitted, the target goes `DOWN` with an error message (for example `ping not found (install iputils-ping)`).
- Time in the interface is local; "checked N s ago" is measured from when the result arrived.
- Targets added via the form are saved to the same file the app uses: by default `~/.config/netwatch/config.toml` (or `$XDG_CONFIG_HOME/netwatch/config.toml`), or the path from `--config`. `[settings]` are not changed from the UI.
- The route is built only on demand (opening details or `t`) and does not replace availability checks: ICMP ping and TCP connect work as before. The cache keeps one latest result per target.

Exit codes: `0` — normal exit, `1` — terminal/I/O error, `2` — config error, path error, or config creation error.

## Debian package

`Cargo.toml` contains `cargo-deb` metadata:

- `/usr/bin/netwatch`;
- `/usr/share/man/man1/netwatch.1`;
- `/usr/share/doc/netwatch/README.md` and `config.example.toml`;
- bash, zsh, and fish completions;
- dependencies `iputils-ping` and `traceroute | iputils-tracepath`.

The package creates no files in `/etc`: the config lives in the user directory (`~/.config/netwatch/config.toml` or `$XDG_CONFIG_HOME/netwatch/config.toml`) and is created automatically on first run without sudo.

```sh
cargo install cargo-deb
cargo deb
```

Build the `.deb` in a Debian stable container (for example `debian:stable`) so the binary is compatible with the target distribution's glibc. Rust and `cargo-deb` are needed inside the container; verify the resulting package with `dpkg -i target/debian/netwatch_*.deb`.

## Tests

```sh
cargo test
cargo test ping_localhost_works -- --ignored   # requires system ping and ICMP permission
cargo test route_lookup_completes_for_localhost -- --ignored  # requires traceroute or tracepath
```

Covered: config parsing and errors, user config path selection (`XDG_CONFIG_HOME` / `~/.config`), legacy `/etc` migration, creating an empty config and directories when the file is missing (without overwriting an existing file), appending a target while preserving comments, ping output parsing, error classification, TCP connect (success and `connection refused`), `traceroute` and `tracepath` parsers (including TTL deduplication and `no reply`), route cache, selection/pause/history/statistics logic, text input with a cursor, add-target form (navigation, validation, duplicates, saving and adding a row, including the first target in an empty config), ASCII fallback detection and ASCII-mode rendering, and TUI rendering via `ratatui::backend::TestBackend` (waiting state, empty target list, up/down, help, details with route/loading/error, add-target form, terminal too small).

## Limitations and possible future work

- Linux only (uses the system `ping`, `tracepath`/`traceroute`, and the user config `~/.config/netwatch/config.toml`).
- The TUI can only add targets; editing/deleting existing targets and changing `[settings]` must be done manually in the file.
- Route lookup requires `traceroute` or `tracepath`; without them an error is shown in details. If only `tracepath` is available and it fails (for example hangs on a VPN tunnel), install `traceroute`. If only `traceroute` is available and it lacks raw socket privileges, install `iputils-tracepath`.
- No HTTP/HTTPS checks, notifications, logs, or metrics export.
- No config hot-reload on `SIGHUP`: the signal currently exits the application.
- For a large number of targets (hundreds), an async engine would be preferable; the current model is one thread per target.
