<div align="center">

<img src="assets/icons/uplink-128.png" width="96" alt="uplink icon">

# uplink

**A GPU-rendered native Linux client for the Rex terminal multiplexer.**<br>
Sessions, tabs and splits that live on the Rex server, behind a CRT-styled interface.

[![CI](https://github.com/Mel-Raeven/rex-uplink/actions/workflows/ci.yml/badge.svg)](https://github.com/Mel-Raeven/rex-uplink/actions/workflows/ci.yml)
[![Latest release](https://img.shields.io/github/v/release/Mel-Raeven/rex-uplink?include_prereleases&sort=semver)](https://github.com/Mel-Raeven/rex-uplink/releases/latest)

![uplink with a session open: a git log, a colour test and htop in three panes](docs/screenshots/hero.png)

</div>

---

## What it is

Rex keeps your terminals alive on a server: sessions, windows and split panes keep running
whether or not anything is attached. **uplink** is a desktop window onto that server. It mirrors
every pane locally, renders it on the GPU with `wgpu`, and sends your keys, mouse and clipboard
back to Rex.

Close uplink and your shells keep running. Open it again and they are all still there.

## Features

- **All your sessions in one window.** A sidebar lists every Rex session with its tab count.
  Switch with <kbd>Ctrl</kbd>+<kbd>1</kbd>–<kbd>9</kbd>, double-click a session to rename it,
  and undo an accidental close.
- **Tabs and splits.** Split right or down, zoom one pane to fill the window, and move focus
  between panes with the arrow keys.
- **GPU rendering.** Text is drawn as instanced quads through `wgpu` (Vulkan/GL), shaped with
  `cosmic-text`. JetBrains Mono and Nerd Font symbols are bundled.
- **A CRT look you can tune.** Scanlines, phosphor glow, chromatic aberration, vignette and
  optional screen curvature, all in a post-processing shader. Set it anywhere from off to
  strongest.
- **Animations.** A CRT power-on, scan-line reveals, glitches when panes come and go, text
  that resolves out of noise, and a cursor trail (like Ghostty's `cursor_smear`).
- **A full terminal.** Terminal state comes from `alacritty_terminal`: truecolor, mouse
  reporting, bracketed paste, IME composition, OSC 8 hyperlinks and clickable URLs
  (<kbd>Ctrl</kbd>+click), OSC 52 clipboard, and OSC 9/777 desktop notifications.
- **A live status bar.** It shows the session, tab and pane, the pane count, a sparkline of
  incoming bytes, connection state and the clock.
- **Hot-reloaded config.** Edit `~/.config/uplink/config.toml` and the window updates as soon
  as you save.

## Screenshots

<table>
<tr>
<td width="50%"><img src="docs/screenshots/sessions.png" alt="A session with streaming logs, git status and htop"></td>
<td width="50%"><img src="docs/screenshots/decode.png" alt="Pane contents resolving out of noise during the opening animation"></td>
</tr>
<tr>
<td align="center"><sub><b>Multiple sessions</b>: switch between them from the sidebar</sub></td>
<td align="center"><sub><b>Decode effect</b>: panes resolve out of noise when they appear</sub></td>
</tr>
<tr>
<td width="50%"><img src="docs/screenshots/crt-off.png" alt="uplink with the CRT effect turned off"></td>
<td width="50%"><img src="docs/screenshots/crt-max.png" alt="uplink with the CRT effect at full strength and curvature"></td>
</tr>
<tr>
<td align="center"><sub><code>crt = 0</code>: clean and flat</sub></td>
<td align="center"><sub><code>crt = 2</code>, <code>curvature = 0.08</code>: full tube</sub></td>
</tr>
</table>

## Installation

You need:

- Linux on x86_64 (developed on Wayland) and a GPU with Vulkan or OpenGL
- Rex, with the `rex` command on your `PATH`

### Download a release

Get the latest `uplink-<version>-x86_64-linux.tar.gz` from the
[releases page](https://github.com/Mel-Raeven/rex-uplink/releases/latest), then run:

```sh
tar xzf uplink-*-x86_64-linux.tar.gz
cd uplink-*-x86_64-linux
./install.sh
```

Each archive has a `.sha256` file next to it. Check the download with
`sha256sum -c uplink-*.tar.gz.sha256`.

### Build from source

This needs Rust 1.90 or newer.

```sh
git clone https://github.com/Mel-Raeven/rex-uplink.git uplink
cd uplink
./install.sh
```

From a source checkout, `install.sh` builds the binary first. Either way, it installs the
binary, icons and a desktop entry for your user only:

| What          | Where                                             |
| ------------- | ------------------------------------------------- |
| Binary        | `~/.local/bin/uplink`                             |
| Desktop entry | `~/.local/share/applications/uplink.desktop`      |
| Icons         | `~/.local/share/icons/hicolor/*/apps/uplink.*`    |

Run it again to update. To build without installing, run `cargo build --release`.

## Usage

```sh
uplink              # attach to your Rex server and open the last session
uplink SESSION_ID   # open a specific session
```

If no Rex server is running, uplink starts one with `rex server start`. It connects to
`$XDG_RUNTIME_DIR/rex/server.sock`; set `UPLINK_SOCKET` to use a different socket.

### Keybindings

The defaults follow Ghostty's Linux bindings where Ghostty has one.

| Keys | Action |
| --- | --- |
| <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>C</kbd> / <kbd>V</kbd> | Copy / paste |
| <kbd>Shift</kbd>+<kbd>Insert</kbd> | Paste the primary selection |
| <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>T</kbd> | New tab |
| <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>W</kbd> | Close pane |
| <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>O</kbd> / <kbd>E</kbd> | Split right / split down |
| <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>Z</kbd> | Zoom pane |
| <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>←</kbd><kbd>→</kbd><kbd>↑</kbd><kbd>↓</kbd> | Move focus between panes |
| <kbd>Ctrl</kbd>+<kbd>Tab</kbd> / <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>Tab</kbd> | Next / previous tab |
| <kbd>Alt</kbd>+<kbd>1</kbd>–<kbd>9</kbd> | Go to tab *n* |
| <kbd>Ctrl</kbd>+<kbd>1</kbd>–<kbd>9</kbd> | Go to session *n* |
| <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>PgDn</kbd> / <kbd>PgUp</kbd> | Next / previous session |
| <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>N</kbd> | New session |
| <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>X</kbd> | Close session (asks for confirmation) |
| <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>R</kbd> | Rename session |
| <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>U</kbd> | Undo close |
| <kbd>Ctrl</kbd>+<kbd>=</kbd> / <kbd>-</kbd> / <kbd>0</kbd> | Font bigger / smaller / reset |
| <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>,</kbd> | Reload config |
| <kbd>Ctrl</kbd>+click | Open link |

## Configuration

On first run, uplink writes `~/.config/uplink/config.toml` with every option commented out.
Every option is optional, and the file reloads when you save it.

```toml
font_family = "JetBrains Mono"   # any installed monospace font
font_size = 13                   # points
crt = 1.0                        # CRT look: 0 off, 1 default, 2 strongest
curvature = 0.0                  # screen curvature, try 0.04 (softens text)
animations = true
cursor_blink = true
cursor_trail = true              # smear from the cursor's old place to its new one
copy_on_select = true            # selecting copies to the primary selection
notifications = true             # desktop notifications from programs (OSC 9 / 777)
clipboard_write = true           # let programs set the clipboard (OSC 52)

[keybinds]
"ctrl+shift+t" = "new_tab"       # add or override a binding
"ctrl+shift+w" = "unbind"        # remove a default
```

<details>
<summary><b>All keybinding actions</b></summary>

`copy`, `paste`, `paste_selection`, `new_tab`, `close_pane`, `split_right`, `split_down`,
`zoom`, `focus_left`, `focus_right`, `focus_up`, `focus_down`, `next_tab`, `previous_tab`,
`tab_1` … `tab_9`, `new_session`, `close_session`, `rename_session`, `undo_close`,
`next_session`, `previous_session`, `session_1` … `session_9`, `font_bigger`,
`font_smaller`, `font_reset`, `reload_config`, `unbind`

</details>

### Environment variables

| Variable | Effect |
| --- | --- |
| `UPLINK_FONT_SIZE` | Overrides `font_size` |
| `UPLINK_CRT` | Overrides `crt` |
| `UPLINK_CURVE` | Overrides `curvature` |
| `UPLINK_SOCKET` | Path to the Rex server socket |
| `RUST_LOG` | Log filter, for example `RUST_LOG=uplink=debug` |

Send uplink `SIGUSR1` to save its next frame to `$XDG_RUNTIME_DIR/uplink-snapshot.png`.
That is how the screenshots above were taken:

```sh
pkill -USR1 uplink
```

## Development

```sh
cargo run --release              # run from source
cargo test                       # unit tests, including a WGSL shader validation check
cargo run --bin uplink-dump      # headless protocol check (see below)
```

### CI and releases

Every push to `master` and every pull request runs `cargo fmt --check`, `cargo clippy` with
warnings treated as errors, the tests, and a build on the minimum Rust version
(`rust-version` in `Cargo.toml`). To check locally before pushing:

```sh
cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
```

To publish a release, set `version` in `Cargo.toml`, commit, and push a matching tag:

```sh
git tag v0.2.0
git push origin v0.2.0
```

The release workflow tests and builds the app, packages it as
`uplink-v0.2.0-x86_64-linux.tar.gz` with a checksum, and publishes a GitHub release with
generated notes. A tag with a suffix, such as `v0.2.0-rc.1`, becomes a pre-release.

`uplink-dump` connects to Rex without opening a window. It lists your sessions, prints a
session's layout, mirrors the focused pane and prints its screen. Use it to debug the
protocol layer:

```sh
uplink-dump [SESSION_ID] [--type TEXT] [--follow SECS]
```

### How it's built

```
┌──────────── main thread (winit) ────────────┐      ┌──── tokio runtime ────┐
│ window · input · layout (mux) · rendering   │◄─────│ Rex control channel   │
│   gfx/      wgpu pipeline, glyph atlas      │ User │   /api/control (WS)   │
│   gfx/post  glow + CRT composite shader     │Event │ Rex data streams      │
│   fx        animations                      │─────►│   /api/data (WS)      │
│   term      alacritty_terminal mirrors      │ calls│ over a Unix socket    │
└─────────────────────────────────────────────┘      └───────────────────────┘
```

The main thread never blocks on the network. The tokio side forwards everything to it as
events, and the main thread sends calls back without waiting for the replies.

| Module | Role |
| --- | --- |
| `src/main.rs` | App state, event loop, input handling, frame composition |
| `src/rex/` | Rex protocol: control channel, data streams, socket discovery |
| `src/term.rs` | A local `alacritty_terminal` mirror of each remote pane |
| `src/mux.rs` | Sessions, windows and pane layout |
| `src/gfx/` | `wgpu` renderer, font atlas, WGSL shaders, post-processing |
| `src/fx.rs` | Animation scheduling (CRT open, scan, glitch, flash, decode) |
| `src/ui.rs` | Drawing helpers: text, frames, terminal grids |
| `src/palette.rs` | The *Signal* colour palette |
| `src/bindings.rs`, `src/keys.rs` | Keybindings and key encoding |
| `src/config.rs` | Config file loading and hot reload |

## Credits

- [JetBrains Mono](https://www.jetbrains.com/lp/mono/), under the SIL Open Font License (`assets/fonts/JetBrainsMono-OFL.txt`)
- [Nerd Fonts](https://www.nerdfonts.com/) symbols (`assets/fonts/NerdFontsSymbols-LICENSE`)
- Built on [`alacritty_terminal`](https://github.com/alacritty/alacritty), [`wgpu`](https://wgpu.rs), [`winit`](https://github.com/rust-windowing/winit) and [`cosmic-text`](https://github.com/pop-os/cosmic-text)
