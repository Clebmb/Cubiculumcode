<p align="center">
  <img src="extra/images/banner.svg" alt="Cubiculumcode" width="720">
</p>

<h4 align="center">A terminal-first code editor, forked from Lapce</h4>

Cubiculumcode started life as [Lapce](https://github.com/lapce/lapce). The text engine, the UI
toolkit and most of the editor are still Lapce's, and that is on purpose: it is native, it is
fast, and rewriting a good editor from scratch would have bought nothing. What changed is the
thing the window is built around.

Most editors assume you are looking at a file and occasionally open a terminal. This one
assumes the opposite. The terminals are the layout. The editor is a tab you switch to when you
need to read or change something, and the file tree and source control stay out of the way
until you ask for them.

That assumption comes from how the work goes now. A normal session is three or four coding
agents running in different checkouts, a test watcher, a dev server, and one file open to see
what an agent just wrote. Editors centred on a single focused buffer handle that badly. The
tools end up in tabs you cannot look at together, in a drawer that covers the code, or in a
second window that you then have to alt-tab between.

Cubiculumcode does not ship an agent and has no chat panel. It is a place to run agents, not a
wrapper around one. `claude`, `codex`, `freebuff`, `aider`, a plain `cargo watch` loop: if it
runs in a shell, it runs here, in a real PTY, with real scrollback and real key handling, and
you can watch several of them at once.

## What works today

The editor half is Lapce's and has been in use for years. The layout half is new and is where
the rough edges are.

**Solid**

- Editing, syntax highlighting, LSP completion, diagnostics, code actions and formatting
- Vim-style modal editing, toggleable per window
- Projects and workspaces in the left rail, reorderable by dragging a row above or below
  another
- Terminal groups in the stage, the bottom dock and the right dock, with tabs that move
  between them without losing their shell
- A split grid inside the terminal area (see below)
- Themes, keymaps and settings as plain TOML you can edit and commit
- WASI plugins, loaded from the Lapce plugin registry
- Remote development over SSH, inherited from Lapce

**Rough**

- The terminal grid is the newest code in the tree. The drop zones, the dividers and the
  collapse behaviour work, but they have not been through much real use yet.
- The stage hosts terminals but has no panel picker of its own, so a terminal in the stage is
  not yet pixel-identical to one in the bottom dock.
- The light theme is unfinished. Dark is the theme that gets looked at.
- Plugins still download from `plugins.lapce.dev`, so the plugin browser is Lapce's.
- Update checking is disabled. There is no auto-update and no signed installer yet, so
  building from source is currently the only way to run it.

**Not there yet**

- A PTY daemon that survives quitting or crashing. The design is written, not built: right now
  closing the app kills the shells, and relaunching restores the terminal text, not the
  processes.
- The rest of the planned layout work. It is tracked outside this repository for now, so the
  code and the `docs/` notes are the honest source of truth.

## The terminal grid

There are six places you can put a terminal: side by side with the top row, on either side of
it; the same for the bottom row; and a full-height column down either edge of the area.

```
                ┌───────────────┬───────────────┐
   full-height  │  top row      │  top row      │  full-height
   column  ←──→ │  left         │  right        │  column  ←──→
                ├───────────────┼───────────────┤
                │  bottom row   │  bottom row   │
                │  left         │  right        │
                └───────────────┴───────────────┘
```

Under the hood this is not six named slots. It is one binary split tree whose leaves are tab
groups, and a drop does one of two things: it joins a group, or it splits one. A full-height
column is a split at the root. A side-by-side pair is a split inside a row. Dragging a tab from
the top row to the bottom row is just a drop on the other group. That means any arrangement you
can build is also an arrangement the app can save, restore and collapse without special cases.

How it behaves:

1. Drag a tab by its title onto the middle of another group's tab bar. It joins that group and
   keeps its shell, scrollback and running process.
2. Drop on the left or right 30% of a bar to split that row and put the tab beside it.
3. Drag to the outer edge of the terminal area to open a full-height column. The edge strips
   only appear while you are dragging a tab, so they never get in the way otherwise.
4. Drag the thin divider between two groups to change their share. The split is saved when you
   let go.
5. When the last tab leaves a group that you created, the group collapses by itself. The two
   default rows stay where they are, because the bottom dock's own divider is what moves them.

The shape is saved per workspace and comes back on restart, including which tab was in which
group. If you would rather have the old single-group terminal, turn the feature off:

```toml
[terminal]
docked-groups = false
```

When something does not take, the debug log records `terminal-drag:` and `terminal-zone:` lines
for each drop, which is usually enough to say whether the tab missed a zone or the zone was
never there. The log lives under the data directory in `logs/cubiculumcode.<date>.log`.

## Building from source

You need a Rust toolchain, 1.98 or newer, from [rustup](https://rustup.rs/). The rest is
platform tooling.

| Platform | Prerequisites |
| -------- | ------------- |
| Windows | Visual Studio Build Tools with the C++ workload and a Windows 10/11 SDK. Build from a shell where `cargo` is on `PATH`. |
| Linux | `clang`, `pkg-config`, `libxkbcommon-x11-dev`, `libvulkan-dev`, `libwayland-dev`, `xorg-dev`, `libxcb-shape0-dev`, `libxcb-xfixes0-dev` (Debian/Ubuntu names; Fedora and Void equivalents are in [`docs/building-from-source.md`](docs/building-from-source.md)) |
| macOS | Xcode command line tools. |

Clone and build:

```sh
git clone https://github.com/clebmb/Cubiculumcode.git
cd Cubiculumcode
cargo build --bin cubiculumcode
```

The first build is slow. Floem and wgpu are compiled from source along with everything else,
and there is no way around that other than a warm target directory. Subsequent builds are much
quicker.

Run it:

```sh
cargo run --bin cubiculumcode -- .
```

The positional argument is a file or folder, and it accepts `path:line:column` so you can jump
straight to a spot:

```sh
cubiculumcode src/panel/terminal_view.rs:412:9
```

Other flags worth knowing: `--new` opens a new window even if one is already running, `--wait`
makes the command block until you are done editing (handy as `$EDITOR`), and `--plugin-path`
loads a plugin from a directory so you can test it without installing it.

For a build you intend to use every day, compile the dependencies optimised and your own code
unoptimised. It is a good middle ground between debug and a full release build:

```sh
cargo build --profile fastdev --bin cubiculumcode
```

To install it on `PATH`:

```sh
cargo install --path . --bin cubiculumcode --profile release-lto --locked
```

## Settings and where they live

Settings are plain TOML, the same format as Lapce's, and your existing Lapce or Pentacode
configuration is copied over on first launch.

| File | Holds |
| ---- | ----- |
| `settings.toml` | editor, terminal, UI and update settings |
| `keymaps.toml` | your keybindings, merged over the defaults in `defaults/` |
| `themes/` (folder) | colour themes, one TOML per theme |
| data directory | workspace database, saved layout, logs |

On Windows the config lives in `%APPDATA%\cubiculumcode\Cubiculumcode\config` and the data in
`%LOCALAPPDATA%\cubiculumcode\Cubiculumcode\data`. Debug builds use `Cubiculumcode-Debug` in
both paths, so a development build and an installed build do not fight over the same files. On
Linux these are under `~/.config` and `~/.local/share`; on macOS, under
`~/Library/Application Support`.

A minimal terminal configuration, which is the section this fork changes most:

```toml
[terminal]
font-family = "JetBrains Mono, monospace"
docked-groups = true

[terminal.default-profile]
windows = "default"
linux = "default"
macos = "default"
```

Profiles let you start a tab with a specific command, working directory and environment. This
is a convenient way to give the agent tabs a head start:

```toml
[terminal.profiles.agent]
command = "claude"
workdir = "/home/you/src/project"
environment = { "ANTHROPIC_LOG" = "warn" }
```

## Keys

The full list is in the command palette and in `defaults/keymaps-*.toml`. These are the ones
you will use before you have learned any others.

| Key | Does |
| --- | ---- |
| `Ctrl+P` | Open a file by name |
| `Ctrl+Shift+P` | Command palette |
| `Ctrl+O` | Open a file dialog |
| `Ctrl+S` | Save |
| ``Ctrl+` `` | Focus the terminal, and back |
| `Ctrl+F` | Search the terminal scrollback while it has focus |
| `Alt+PgUp` / `Alt+PgDn` | Jump to the previous or next shell prompt |
| `Ctrl+Shift+C` | Copy from the terminal on Linux and Windows |

On macOS, use `Cmd` where you would use `Ctrl`.

## Remote development

Lapce splits the app from a per-project backend (`lapce-proxy`) that owns the filesystem, the
PTYs and the language servers. That split is what makes remote projects work: the proxy runs on
the machine with the code and the UI connects to it, locally or over SSH.

This fork inherits that path and has not exercised it much. Local development is the supported
workflow today. There is a second binary, `cubiculumcode-ptyd`, which is meant to own PTYs so
that terminals survive the app exiting; it builds, and it is not wired into the app yet.

## Plugins

Plugins are WebAssembly modules built against Lapce's plugin API and described by a
`volt.toml`. They run in a WASI sandbox, they can be written in any language that targets
`wasm32-wasip1`, and the ones in the Lapce registry generally work here unchanged. While
developing one, point the app at the build directory instead of installing it:

```sh
cubiculumcode --plugin-path ./my-plugin/target/wasm32-wasip1/release
```

## Repository layout

| Path | What is in it |
| ---- | ------------- |
| `lapce-app/` | The UI: window, editor, docks, terminal views, panels |
| `lapce-core/` | Text buffer, configuration, platform directories |
| `lapce-proxy/` | Per-project backend: filesystem, PTY and language server host |
| `lapce-rpc/` | Message types passed between the app and the proxy |
| `defaults/` | Shipped settings, keymaps and themes |
| `docs/` | Design notes, including work that is only planned |
| `extra/` | Artwork, icons and packaging assets |
| `scripts/` | Build, release and check helpers |

The crates are still called `lapce-*` and a number of internal types are still named `Lapce*`.
The binary, the product name and everything a user sees were renamed; the internals will be
renamed as the layout work touches them, not in one sweeping commit.

`docs/` is worth reading before changing layout code. Each note starts with a status line
saying whether it describes something built, something being built, or something that only
exists on paper, and the verification sections say plainly what has been checked in a running
window and what has not.

## Contributing

Bug reports are most useful with the log lines around the failure, since the interesting state
tends to be about which dock, zone or tab was active. Pull requests are welcome; keep them
focused, and say in the description how you checked the change, especially for anything that
only shows up in the GUI.

Before sending a patch:

```sh
cargo fmt --all
cargo clippy
cargo test -p lapce-app --lib
```

The library tests are fast and cover the layout algebra: the split tree, tab strips, dock
projection and the drop rules.

## Licence and lineage

Cubiculumcode is licensed under the Apache License 2.0, the same licence as Lapce. It is a
derivative work: the original copyright belongs to the Lapce contributors, and the full text is
in [`LICENSE`](LICENSE). The changelog keeps the history of the work this fork started from,
alongside the changes made since.
